//! What nvnCommandBufferReportCounter reports, measured by the GPU: the time
//! (counter types 0 and 16) and the samples that passed the depth and
//! stencil tests since nvnCommandBufferResetCounter (type 1).
//!
//! Without this (other titles; quirks.rs) the queue thread's clock and "one
//! sample" are written as the command is executed. A title that steers by
//! its GPU time (Breath of the Wild takes the longer of its CPU and GPU time
//! to choose between 30 and 20 frames a second, and draws at a lower
//! resolution when the GPU is slow) then reads how long *recording* the frame
//! took here.
//!
//! Nothing waits for the GPU: a report is a Vulkan query, and its {value,
//! time} is written to the title's memory once the submission it is in has
//! completed, before the title hears of that completion through a sync
//! (`land`, from the completion thread, and `Backend::finish`). A console
//! does the same: the report is there when the fence after it is.
//!
//! The time is the GPU's busy time, not the wall clock: the title's commands
//! reach the GPU in pieces while later ones are still being recorded, and
//! the gaps in between, in which the GPU has nothing to do, are our
//! recording, not the title's GPU work. Each submission is stamped at its
//! start and end, and the clock stands still from one's end to the next's
//! start.
//!
//! Counting samples around each draw between a reset and a report, and what
//! Breath of the Wild does with the result (its sun's glare), follow Savage
//! Wind Recomp (runtime/nvn/vulkan/exec.c; MIT, see LICENSE).

use ash::vk;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Time stamps per submission (its start and end too). Past this, reports
/// share the last one.
const MAX_STAMPS: u32 = 256;
/// Sample queries per submission (one per render pass and count).
const MAX_COUNTS: u32 = 256;

static ON: AtomicBool = AtomicBool::new(false);

/// The most GPU time reported for one frame, in µs (0: no limit).
static FRAME_CAP_US: AtomicU32 = AtomicU32::new(0);

/// The GPU time the title is told one frame took is at most `us` µs
/// (quirks.rs: Mario Tennis Aces). A title that picks its render size from
/// its GPU time then keeps its full size when the host's GPU is slower than
/// its budget for a while (a load, the resolution scale the player chose):
/// the player's resolution setting decides how much work a frame is, not
/// the title. SWRC_GPU_FRAME_CAP_US=<µs> sets it (0: off).
pub fn set_frame_cap_us(us: u32) {
    FRAME_CAP_US.store(us, Ordering::Relaxed);
}

fn frame_cap_ns() -> Option<u64> {
    static ENV: OnceLock<Option<u32>> = OnceLock::new();
    let us = ENV
        .get_or_init(|| crate::envs::var("SWRC_GPU_FRAME_CAP_US").and_then(|v| v.parse().ok()))
        .unwrap_or_else(|| FRAME_CAP_US.load(Ordering::Relaxed));
    (us > 0).then_some(us as u64 * 1000)
}

/// Counters are the GPU's own (quirks.rs). SWRC_GPU_COUNTERS=1 turns it on
/// for any title, SWRC_NO_GPU_COUNTERS=1 off.
pub fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn on() -> bool {
    (ON.load(Ordering::Relaxed) || crate::env_flag!("SWRC_GPU_COUNTERS")) && !crate::env_flag!("SWRC_NO_GPU_COUNTERS")
}

/// Samples are being counted (between a reset and a report).
static COUNTING: AtomicBool = AtomicBool::new(false);
/// Draws the title asked for while counting.
static ASKED: AtomicU32 = AtomicU32::new(0);

/// The title draws (called for every draw command, whether or not it ends up
/// drawn: its pipeline may not be ready).
pub fn draw_asked() {
    if COUNTING.load(Ordering::Relaxed) {
        ASKED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Something that happens to the counters at one point of a submission.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Event {
    /// Samples counted from here on.
    Reset,
    /// Adds sample query `.0`, whose target has `.1` pixels for each of the
    /// title's.
    Count(u32, f32),
    /// Writes the samples counted and the time of stamp `stamp` to `addr`.
    /// `sure` is false when a draw being counted was left out: "none" is
    /// then not known, and one sample (visible) is reported.
    Samples { addr: u64, stamp: u32, sure: bool },
    /// Writes the time of stamp `stamp` to `addr`, as the value too if
    /// `value` (a time counter; others read 0).
    Time { addr: u64, stamp: u32, value: bool },
}

/// The counters of a submission on its way.
struct Submitted {
    slot: usize,
    /// The timeline value that says it is done (0: no timeline).
    value: u64,
    events: Vec<Event>,
    /// Stamps and sample queries used; the last stamp is the end.
    stamps: u32,
    counts: u32,
    /// The frame (presents so far) it was recorded in.
    frame: u64,
}

/// The state that carries on from one submission to the next.
#[derive(Default)]
struct Clock {
    /// Nanoseconds of GPU work up to the end of the last submission.
    busy: u64,
    /// Samples counted since the last reset.
    samples: f64,
    /// The frame of the last submission applied, and `busy` when it began.
    frame: u64,
    frame_start: u64,
}

impl Clock {
    /// Applies a completed submission: what to write where ({address, value,
    /// time}). `stamps` are in ticks of `period` ns, counted modulo `mask`.
    fn apply(&mut self, events: &[Event], stamps: &[u64], counts: &[u64], period: f64, mask: u64, frame: u64, cap: Option<u64>) -> Vec<(u64, u64, u64)> {
        let (Some(first), Some(last)) = (stamps.first(), stamps.last()) else { return Vec::new() };
        if frame != self.frame {
            (self.frame, self.frame_start) = (frame, self.busy);
        }
        // (The clock stops at the frame's cap until the next frame.)
        let limit = cap.map_or(u64::MAX, |c| self.frame_start.saturating_add(c));
        let ns = |from: u64, to: u64| {
            let d = to.wrapping_sub(from) & mask;
            // (A stamp before `from`: out of order by a hair, not a lap.)
            if d > mask / 2 { 0 } else { (d as f64 * period) as u64 }
        };
        // Its start is stamped once the work before it is done, so a GPU that
        // went straight on starts at the last end.
        let start = self.busy;
        let at = |n: u32| (start + stamps.get(n as usize).map_or(0, |t| ns(*first, *t))).min(limit).max(start);
        let mut out = Vec::new();
        for e in events {
            match *e {
                Event::Reset => self.samples = 0.0,
                Event::Count(q, scale) => self.samples += counts.get(q as usize).copied().unwrap_or(0) as f64 / scale.max(0.01) as f64,
                Event::Samples { addr, stamp, sure } => {
                    // (Any sample at all counts as one, at any scale.)
                    let n = if self.samples > 0.0 { (self.samples + 0.5).max(1.0) as u64 } else { !sure as u64 };
                    out.push((addr, n, at(stamp)));
                }
                Event::Time { addr, stamp, value } => {
                    let t = at(stamp);
                    out.push((addr, if value { t } else { 0 }, t));
                }
            }
        }
        self.busy = (start + ns(*first, *last)).min(limit).max(start);
        out
    }
}

struct Pools {
    device: ash::Device,
    stamps: Vec<vk::QueryPool>,
    counts: Vec<vk::QueryPool>,
    period: f64,
    mask: u64,
    /// Submissions on their way, oldest first, and the running totals.
    pending: Mutex<(VecDeque<Submitted>, Clock)>,
}

/// The backend's pools, for the completion thread.
static POOLS: OnceLock<Arc<Pools>> = OnceLock::new();

/// Writes the counters of every submission up to timeline value `done` to
/// the title's memory. To be called before anyone hears of the completion.
pub fn land(done: u64) {
    if let Some(p) = POOLS.get() {
        p.land(|q| q.iter().take_while(|s| s.value != 0 && s.value <= done).count());
    }
}

impl Pools {
    /// Lands the oldest submissions, as many as `done` says are complete.
    fn land(&self, done: impl Fn(&VecDeque<Submitted>) -> usize) {
        // Held while writing: whoever comes second finds it all written.
        let mut g = self.pending.lock().unwrap();
        let (pending, clock) = &mut *g;
        let n = done(pending);
        for s in pending.drain(..n) {
            let read = |pool: vk::QueryPool, n: u32| {
                let mut v = vec![0u64; n as usize];
                let r = if n == 0 {
                    Ok(())
                } else {
                    unsafe { self.device.get_query_pool_results(pool, 0, &mut v, vk::QueryResultFlags::TYPE_64) }
                };
                r.ok().map(|_| v)
            };
            let (Some(stamps), Some(counts)) = (read(self.stamps[s.slot], s.stamps), read(self.counts[s.slot], s.counts)) else {
                continue;
            };
            for (addr, value, time) in clock.apply(&s.events, &stamps, &counts, self.period, self.mask, s.frame, frame_cap_ns()) {
                write(addr, value, time);
            }
        }
    }
}

/// {value, time} at `addr`, if the title still has memory there.
fn write(addr: u64, value: u64, time: u64) {
    let base = crate::memory::HOST_BASE.load(Ordering::Relaxed);
    if base == 0 || !crate::memory::mapped_now(addr, 16) {
        return;
    }
    if crate::env_flag!("SWRC_COUNTERLOG") {
        eprintln!("[counter] f{} 0x{addr:x}: {value} at {:.3} ms", crate::nvn::presents(), time as f64 / 1e6);
    }
    let p = (base + addr as usize) as *mut u64;
    unsafe {
        p.write_unaligned(value);
        p.add(1).write_unaligned(time);
    }
}

/// A query command, for the caller to record on whichever thread records
/// the command buffer it goes into.
#[derive(Clone, Copy)]
pub enum CounterCmd {
    Stamp(vk::QueryPool, u32),
    Begin(vk::QueryPool, u32, bool),
    End(vk::QueryPool, u32),
}

impl CounterCmd {
    pub fn record(self, d: &ash::Device, cb: vk::CommandBuffer) {
        unsafe {
            match self {
                // After all work before it, for both kinds of time stamp: a
                // stamp at the top of the pipe is passed while the GPU still
                // works on the frame before.
                CounterCmd::Stamp(p, n) => d.cmd_write_timestamp2(cb, vk::PipelineStageFlags2::ALL_COMMANDS, p, n),
                CounterCmd::Begin(p, n, precise) => {
                    let flags = if precise { vk::QueryControlFlags::PRECISE } else { vk::QueryControlFlags::empty() };
                    d.cmd_begin_query(cb, p, n, flags)
                }
                CounterCmd::End(p, n) => d.cmd_end_query(cb, p, n),
            }
        }
    }
}

/// The recording side, the backend's.
pub struct Counters {
    pools: Arc<Pools>,
    precise: bool,
    events: Vec<Event>,
    stamps: u32,
    counts: u32,
    /// The sample query open in the current pass, and its target's scale.
    open: Option<(u32, f32)>,
    /// Draws counted since the reset.
    drawn: u32,
    /// The submission being recorded hasn't been started (`begin`) yet.
    pub needs_begin: bool,
}

impl Counters {
    /// `bits`: how many bits of a time stamp the queue fills in.
    pub fn new(d: &ash::Device, slots: usize, period: f32, bits: u32, precise: bool) -> Option<Counters> {
        if !on() || period <= 0.0 || bits < 32 {
            return None;
        }
        let pools = |ty, n| {
            let info = vk::QueryPoolCreateInfo::default().query_type(ty).query_count(n);
            (0..slots).map(|_| unsafe { d.create_query_pool(&info, None) }).collect::<Result<Vec<_>, _>>().ok()
        };
        let pools = Arc::new(Pools {
            device: d.clone(),
            stamps: pools(vk::QueryType::TIMESTAMP, MAX_STAMPS)?,
            counts: pools(vk::QueryType::OCCLUSION, MAX_COUNTS)?,
            period: period as f64,
            mask: if bits >= 64 { u64::MAX } else { (1 << bits) - 1 },
            // (Not 0: a title could take that for "no time yet".)
            pending: Mutex::new((VecDeque::new(), Clock { busy: 1_000_000, ..Default::default() })),
        });
        if POOLS.set(pools.clone()).is_err() {
            return None;
        }
        eprintln!("[vk] counters reported to the game are the GPU's (SWRC_NO_GPU_COUNTERS=1: off)");
        Some(Counters { pools, precise, events: Vec::new(), stamps: 0, counts: 0, open: None, drawn: 0, needs_begin: true })
    }

    /// The submission's first commands, outside any render pass.
    pub fn begin(&mut self, cb: vk::CommandBuffer, slot: usize) {
        let d = &self.pools.device;
        unsafe {
            d.cmd_reset_query_pool(cb, self.pools.stamps[slot], 0, MAX_STAMPS);
            d.cmd_reset_query_pool(cb, self.pools.counts[slot], 0, MAX_COUNTS);
        }
        CounterCmd::Stamp(self.pools.stamps[slot], 0).record(d, cb);
        (self.stamps, self.counts, self.needs_begin) = (1, 0, false);
    }

    /// The submission's last command, outside any render pass; then, before
    /// it is handed to the GPU, its counters are put in line.
    pub fn end(&mut self, cb: vk::CommandBuffer, slot: usize, value: u64) {
        CounterCmd::Stamp(self.pools.stamps[slot], self.stamps).record(&self.pools.device, cb);
        let s = Submitted {
            slot,
            value,
            events: std::mem::take(&mut self.events),
            stamps: self.stamps + 1,
            counts: self.counts,
            frame: crate::nvn::presents(),
        };
        self.pools.pending.lock().unwrap().0.push_back(s);
        self.needs_begin = true;
    }

    /// `slot`'s submission has completed (and so have all before it).
    pub fn finish(&self, slot: usize) {
        self.pools.land(|q| q.iter().position(|s| s.slot == slot).map_or(0, |i| i + 1));
    }

    /// The sample counter was reset: draws count from here.
    pub fn reset(&mut self, slot: usize) -> Option<CounterCmd> {
        let end = self.end_pass(slot);
        self.events.push(Event::Reset);
        self.drawn = 0;
        ASKED.store(0, Ordering::Relaxed);
        COUNTING.store(true, Ordering::Relaxed);
        end
    }

    /// Before a draw in a render pass to targets of `scale`.
    pub fn before_draw(&mut self, slot: usize, scale: f32) -> Option<CounterCmd> {
        if !COUNTING.load(Ordering::Relaxed) || self.needs_begin || (self.open.is_none() && self.counts >= MAX_COUNTS) {
            return None;
        }
        self.drawn += 1;
        if self.open.is_some() {
            return None;
        }
        let n = self.counts;
        self.counts += 1;
        self.open = Some((n, scale * scale));
        Some(CounterCmd::Begin(self.pools.counts[slot], n, self.precise))
    }

    /// The render pass is ending: a query ends inside the pass it began in
    /// (the count goes on in the next).
    pub fn end_pass(&mut self, slot: usize) -> Option<CounterCmd> {
        let (n, scale) = self.open.take()?;
        self.events.push(Event::Count(n, scale));
        Some(CounterCmd::End(self.pools.counts[slot], n))
    }

    /// Counter `kind` is reported to `addr`: what to record, in this order.
    /// `again`: nothing came between this report and the one before, so they
    /// share a time.
    pub fn report(&mut self, slot: usize, kind: u32, addr: u64, again: bool) -> [Option<CounterCmd>; 2] {
        // Samples stop counting at their report. (NVN's counter goes on, but
        // then every draw of the frame would be counted.)
        let end = if kind == 1 { self.end_pass(slot) } else { None };
        let mut cmd = None;
        // (The last one is the submission's end.)
        if !(again && self.stamps > 1) && self.stamps < MAX_STAMPS - 1 {
            cmd = Some(CounterCmd::Stamp(self.pools.stamps[slot], self.stamps));
            self.stamps += 1;
        }
        let stamp = self.stamps - 1;
        self.events.push(if kind == 1 {
            COUNTING.store(false, Ordering::Relaxed);
            Event::Samples { addr, stamp, sure: self.drawn >= ASKED.load(Ordering::Relaxed) }
        } else {
            Event::Time { addr, stamp, value: matches!(kind, 0 | 16) }
        });
        [end, cmd]
    }

    pub fn destroy(&mut self) {
        let mut g = self.pools.pending.lock().unwrap();
        g.0.clear();
        for p in self.pools.stamps.iter().chain(&self.pools.counts) {
            unsafe { self.pools.device.destroy_query_pool(*p, None) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, Event};

    fn time(addr: u64, stamp: u32) -> Event {
        Event::Time { addr, stamp, value: true }
    }

    #[test]
    fn time_is_the_gpus_busy_time() {
        let mut c = Clock::default();
        // 2 ns a tick; a frame in two submissions: 100 ticks of work, the
        // GPU idle for 10000, then 50 more.
        let a = c.apply(&[time(0x10, 1)], &[1000, 1010, 1100], &[], 2.0, u64::MAX, 0, None);
        assert_eq!(a, [(0x10, 20, 20)]);
        let b = c.apply(&[time(0x20, 1)], &[11100, 11150, 11150], &[], 2.0, u64::MAX, 0, None);
        assert_eq!(b, [(0x20, 300, 300)]);
    }

    #[test]
    fn a_frames_time_stops_at_the_cap() {
        let mut c = Clock::default();
        // 1 ns a tick, cap 100: frame 1 takes 300 in two submissions.
        let a = c.apply(&[time(0x10, 1)], &[0, 50, 200], &[], 1.0, u64::MAX, 1, Some(100));
        assert_eq!(a, [(0x10, 50, 50)]);
        let b = c.apply(&[time(0x20, 1)], &[0, 100, 100], &[], 1.0, u64::MAX, 1, Some(100));
        assert_eq!(b, [(0x20, 100, 100)]);
        // Frame 2 starts where frame 1's clock stopped.
        let d = c.apply(&[time(0x30, 1)], &[0, 30, 40], &[], 1.0, u64::MAX, 2, Some(100));
        assert_eq!(d, [(0x30, 130, 130)]);
        assert_eq!(c.busy, 140);
    }

    #[test]
    fn stamps_wrap_around() {
        let mut c = Clock::default();
        let mask = (1 << 36) - 1;
        let w = c.apply(&[time(0x10, 1)], &[mask - 9, 10, 20], &[], 1.0, mask, 0, None);
        assert_eq!(w, [(0x10, 20, 20)]);
        assert_eq!(c.busy, 30);
    }

    #[test]
    fn samples_add_up_over_passes_and_submissions() {
        let mut c = Clock::default();
        let report = |sure| Event::Samples { addr: 0x40, stamp: 1, sure };
        let stamps = [0, 5, 5];
        // Counted in two passes at twice the size (four pixels for one).
        c.apply(&[Event::Reset, Event::Count(0, 4.0)], &[0, 5], &[400], 1.0, u64::MAX, 0, None);
        let w = c.apply(&[Event::Count(0, 4.0), report(true)], &stamps, &[200], 1.0, u64::MAX, 0, None);
        assert_eq!(w, [(0x40, 150, 10)]);
        // Hidden; and not known, as a draw was left out.
        assert_eq!(c.apply(&[Event::Reset, Event::Count(0, 1.0), report(true)], &stamps, &[0], 1.0, u64::MAX, 0, None)[0].1, 0);
        assert_eq!(c.apply(&[Event::Reset, report(false)], &stamps, &[], 1.0, u64::MAX, 0, None)[0].1, 1);
        // One pixel at four times the size is still seen.
        assert_eq!(c.apply(&[Event::Reset, Event::Count(0, 16.0), report(true)], &stamps, &[1], 1.0, u64::MAX, 0, None)[0].1, 1);
    }
}
