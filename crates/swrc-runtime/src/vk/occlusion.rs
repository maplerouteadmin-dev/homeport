//! Occlusion tests the game reads back as render conditions (Super Mario
//! Odyssey): it draws an object's bounding box between a samples-passed
//! counter reset and a report, then draws the object's meshes under a
//! render condition on that report, so hidden objects cost the console's
//! GPU nothing. Recording a draw is the expensive part here, so the box's
//! samples are counted with a Vulkan occlusion query and the result read
//! back as soon as its submission completes; a later condition on the same
//! report address whose last result was no samples skips its draws on the
//! CPU. The result is a frame or two old: an object coming out from behind
//! a wall shows that much late. The guest's own report memory is unchanged.

use ash::vk;

/// Queries per submission; boxes past this are not tested (their objects
/// are drawn).
const MAX_QUERIES: u32 = 1024;
/// A result older than this many frames is not trusted.
const MAX_AGE: u64 = 3;
/// A query whose render pass ended before its report: no result.
const NO_ADDR: u64 = u64::MAX;

pub struct Occlusion {
    pools: Vec<vk::QueryPool>,
    /// Per slot: the report address of each query begun, and the frame.
    addrs: Vec<Vec<(u64, u64)>>,
    /// Per slot: the timeline value its submission signals, until its
    /// results are taken.
    done_at: Vec<Option<u64>>,
    /// A counter reset was seen: the next draw begins a query.
    armed: bool,
    /// The query open in the current slot.
    open: Option<u32>,
    /// Report address -> (samples passed by the last two tests, frame the
    /// last result came in).
    results: crate::fasthash::FastMap<u64, (u64, u64)>,
    pub tested: u64,
    pub skipped: u64,
    /// Skips the same frame's test showed visible (objects drawn late).
    pub missed: u64,
    /// Report address -> the frame its draws were last skipped in.
    skipped_in: crate::fasthash::FastMap<u64, u64>,
    /// The frame results were last polled in.
    polled: u64,
    /// The current slot's pool has not been reset for this submission yet
    /// (`begin` not called since the last `submitted`).
    pub needs_reset: bool,
}

/// A query command for the caller to record in the render pass's command
/// buffer (on whichever thread records the pass).
#[derive(Clone, Copy)]
pub enum QueryCmd {
    Begin(vk::QueryPool, u32),
    End(vk::QueryPool, u32),
}

impl QueryCmd {
    pub fn record(self, d: &ash::Device, cb: vk::CommandBuffer) {
        unsafe {
            match self {
                QueryCmd::Begin(p, n) => d.cmd_begin_query(cb, p, n, vk::QueryControlFlags::empty()),
                QueryCmd::End(p, n) => d.cmd_end_query(cb, p, n),
            }
        }
    }
}

impl Occlusion {
    pub fn new(d: &ash::Device, slots: usize) -> Option<Occlusion> {
        let info = vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::OCCLUSION).query_count(MAX_QUERIES);
        let pools = (0..slots)
            .map(|_| unsafe { d.create_query_pool(&info, None) })
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some(Occlusion {
            pools,
            addrs: vec![Vec::new(); slots],
            done_at: vec![None; slots],
            armed: false,
            open: None,
            results: Default::default(),
            tested: 0,
            skipped: 0,
            missed: 0,
            skipped_in: Default::default(),
            polled: 0,
            needs_reset: true,
        })
    }

    /// A new submission in `slot`: resets its pool in `cb`, which must be
    /// outside any render pass and come before the passes of this
    /// submission (the slot's last submission has completed and its
    /// results were taken: `Backend::finish`).
    pub fn begin(&mut self, d: &ash::Device, cb: vk::CommandBuffer, slot: usize) {
        unsafe { d.cmd_reset_query_pool(cb, self.pools[slot], 0, MAX_QUERIES) };
        self.addrs[slot].clear();
        self.done_at[slot] = None;
        self.open = None;
        self.needs_reset = false;
    }

    /// The samples-passed counter was reset.
    pub fn reset(&mut self) {
        self.armed = true;
    }

    /// Before a draw inside a render pass: begins the armed query (the
    /// command to record before the draw).
    pub fn before_draw(&mut self, slot: usize) -> Option<QueryCmd> {
        if !self.armed || self.open.is_some() || self.needs_reset {
            return None;
        }
        self.armed = false;
        let n = self.addrs[slot].len() as u32;
        if n >= MAX_QUERIES {
            return None;
        }
        self.addrs[slot].push((NO_ADDR, crate::nvn::presents()));
        self.open = Some(n);
        Some(QueryCmd::Begin(self.pools[slot], n))
    }

    /// The samples-passed counter was reported to `addr`: the open query
    /// ends and its result will belong to `addr`.
    pub fn report(&mut self, slot: usize, addr: u64) -> Option<QueryCmd> {
        self.armed = false;
        let n = self.open.take()?;
        self.addrs[slot][n as usize].0 = addr;
        Some(QueryCmd::End(self.pools[slot], n))
    }

    /// The render pass is ending: an open query must end inside it (its
    /// result is not used).
    pub fn end_pass(&mut self, slot: usize) -> Option<QueryCmd> {
        let n = self.open.take()?;
        Some(QueryCmd::End(self.pools[slot], n))
    }

    /// `slot` was submitted, signalling `value` on the timeline when done.
    pub fn submitted(&mut self, slot: usize, value: Option<u64>) {
        self.done_at[slot] = value.filter(|_| !self.addrs[slot].is_empty());
        self.open = None;
        self.needs_reset = true;
    }

    /// Takes the results of every submission the timeline has passed.
    pub fn poll(&mut self, d: &ash::Device, timeline: Option<vk::Semaphore>) {
        let Some(sem) = timeline else { return };
        if self.done_at.iter().all(Option::is_none) {
            return;
        }
        let Ok(now) = (unsafe { d.get_semaphore_counter_value(sem) }) else { return };
        for s in 0..self.pools.len() {
            if self.done_at[s].is_some_and(|v| v <= now) {
                self.collect(d, s);
            }
        }
    }

    /// `slot`'s submission completed: its results are taken.
    pub fn collect(&mut self, d: &ash::Device, slot: usize) {
        self.done_at[slot] = None;
        let addrs = std::mem::take(&mut self.addrs[slot]);
        if addrs.is_empty() {
            return;
        }
        let mut samples = vec![0u64; addrs.len()];
        if unsafe { d.get_query_pool_results(self.pools[slot], 0, &mut samples, vk::QueryResultFlags::TYPE_64) }.is_err() {
            return;
        }
        let frame = crate::nvn::presents();
        for ((a, at), n) in addrs.iter().zip(samples) {
            if *a != NO_ADDR {
                // Both of the last two tests hidden: an object at the edge
                // of a wall, seen one frame and not the next, is drawn.
                let last = self.results.get(a).map_or(u64::MAX, |r| r.0 & 0xFFFF_FFFF);
                self.results.insert(*a, ((n.min(0xFFFF_FFFF)) | (last.min(0xFFFF_FFFF) << 32), frame));
                // Skipped in the frame this test was drawn in, yet visible:
                // the object was missing for that frame.
                if n > 0 && self.skipped_in.get(a) == Some(at) {
                    self.missed += 1;
                }
            }
        }
        if self.results.len() > 65536 {
            self.results.retain(|_, (_, f)| *f + MAX_AGE >= frame);
            self.skipped_in.retain(|_, f| *f + MAX_AGE >= frame);
        }
    }

    /// Whether the last test reported to `addr` passed no samples, recently.
    pub fn hidden(&mut self, d: &ash::Device, timeline: Option<vk::Semaphore>, addr: u64) -> bool {
        self.tested += 1;
        let now = crate::nvn::presents();
        if self.polled != now {
            self.polled = now;
            self.poll(d, timeline);
        }
        let hidden = self.results.get(&addr).is_some_and(|(n, f)| *n == 0 && *f + MAX_AGE >= now);
        if hidden {
            self.skipped += 1;
            self.skipped_in.insert(addr, now);
        }
        hidden
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        for p in self.pools.drain(..) {
            unsafe { d.destroy_query_pool(p, None) };
        }
    }
}
