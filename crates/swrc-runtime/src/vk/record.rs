//! The second GPU thread: records render passes into Vulkan command buffers
//! beside the thread that translates the game's NVN commands.
//!
//! The GPU queue thread (nvn::cmd) keeps doing everything that needs the
//! back end's state or guest memory: it resolves each draw to Vulkan handles
//! (pipeline, buffers and offsets, image views, samplers) and copies what
//! the draw reads out of guest memory, exactly where it did before. What it
//! no longer does is make the Vulkan calls of a render pass (the dynamic
//! state, the descriptors, the buffer bindings, the draw): those go in a
//! list to this thread, which records them into a command buffer of its
//! own, one per render pass. Commands outside a pass (uploads, copies,
//! barriers) are still recorded by the queue thread, in a command buffer of
//! its own for each stretch between two passes. A submission is all of them
//! in the order they were begun, so the GPU sees the same commands in the
//! same order as with one thread.
//!
//! Nothing here reads guest memory or the back end's state: a list entry
//! holds only handles and numbers. Objects named in it stay alive as they
//! did before, until the submission that uses them has completed.
//!
//! SWRC_GPU_THREADS=1 keeps everything on the queue thread (the path
//! before this one, unchanged).

use super::draw::{DynCache, Dynamic};
use ash::vk;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

/// Nanoseconds the recording thread spent recording.
pub static RECORD_NS: AtomicU64 = AtomicU64::new(0);
/// Nanoseconds the queue thread waited for it at submissions.
pub static SYNC_WAIT_NS: AtomicU64 = AtomicU64::new(0);

/// Draws per list sent (a wake-up per draw would cost more than it saves).
const BATCH_DRAWS: usize = 24;

/// Whether passes are recorded on a second thread: SWRC_GPU_THREADS=1 turns
/// it off, =2 on (the default).
pub fn threaded() -> bool {
    static V: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| match crate::envs::var("SWRC_GPU_THREADS") {
        Some("1") => false,
        Some("2") => true,
        _ => DEFAULT_THREADED,
    });
    *V
}

const DEFAULT_THREADED: bool = true;

/// One descriptor write of a draw: `n` entries from `start` in the list's
/// buffer (or image) infos.
#[derive(Clone, Copy)]
pub struct Span {
    pub binding: u32,
    pub ty: vk::DescriptorType,
    pub buffer: bool,
    pub start: u32,
    pub n: u32,
}

/// A draw with everything resolved. Ranges index the list's arenas.
#[derive(Clone, Copy)]
pub struct RecDraw {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    /// The pipeline takes pushed descriptors.
    pub push: bool,
    /// The set to write and bind otherwise.
    pub set: vk::DescriptorSet,
    /// A linked pipeline's second set (fragment bindings), or null.
    pub frag_set: vk::DescriptorSet,
    pub spans: (u32, u32),
    pub buffers: (u32, u32),
    pub images: (u32, u32),
    pub vbs: (u32, u32),
    pub index: Option<(vk::Buffer, u64, vk::IndexType)>,
    pub count: u32,
    pub instances: u32,
    /// First index (indexed) or first vertex.
    pub first: u32,
    pub base_vertex: i32,
    pub base_instance: u32,
    pub indirect: Option<super::draw::Indirect>,
    pub dynamic: Dynamic,
    /// The scissor, already clamped to the targets.
    pub scissor: vk::Rect2D,
}

#[derive(Clone, Copy)]
pub enum Cmd {
    /// Begins a pass in a new command buffer of `slot`: `colors` views from
    /// `views.0` (null: no attachment), then depth and stencil.
    Begin {
        slot: usize,
        extent: vk::Extent2D,
        /// Layers rendered (layered targets bound whole: more than 1).
        layers: u32,
        views: (u32, u32),
        depth: vk::ImageView,
        stencil: vk::ImageView,
        /// Bit n: colour target n is in the feedback loop layout.
        loops: u32,
    },
    /// What the pass has drawn so far is seen by the next draw's samples of
    /// the pass's own targets (`loop_barrier`).
    LoopBarrier,
    Draw(RecDraw),
    Clear(vk::ClearAttachment, vk::ClearRect),
    /// A colour clear of some channels only, drawn (masked_clear.rs).
    MaskedClear {
        pipeline: vk::Pipeline,
        layout: vk::PipelineLayout,
        extent: vk::Extent2D,
        rect: vk::Rect2D,
        value: [u32; 4],
    },
    /// Begins or ends an occlusion query in the pass (Odyssey's occlusion
    /// tests; the pool is reset by the queue thread before the pass).
    Query(super::occlusion::QueryCmd),
    /// A time stamp or sample query in the pass (counters.rs).
    Counter(super::counters::CounterCmd),
    /// Ends the pass. Its command buffer stays open for `Update` and
    /// `Barrier` (see `tails`) until the next pass or submission.
    End,
    /// After `End`: vkCmdUpdateBuffer of `data` (a range of the list's
    /// bytes) at `offset` in `buffer`.
    Update { buffer: vk::Buffer, offset: u64, data: (u32, u32) },
    /// After `End`: a full memory barrier (`full_barrier`).
    Barrier,
}

/// Whether a pass's command buffer also takes the buffer updates and
/// barriers recorded right after it (`Cmd::Update`, `Cmd::Barrier`), instead
/// of the queue thread opening a command buffer of its own for them: Breath
/// of the Wild updates uniform buffers between some 400 passes a frame, and
/// beginning those command buffers was a sixth of its queue thread. The same
/// commands in the same order, in fewer command buffers. On for titles that
/// ask (quirks.rs); SWRC_PASS_TAILS=1/0: on/off for any.
static TAILS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_tails(on: bool) {
    TAILS.store(on, Ordering::Relaxed);
}

pub fn tails() -> bool {
    static FORCED: std::sync::LazyLock<Option<bool>> = std::sync::LazyLock::new(|| match crate::envs::var("SWRC_PASS_TAILS") {
        Some("1") => Some(true),
        Some("0") => Some(false),
        _ => None,
    });
    (*FORCED).unwrap_or_else(|| TAILS.load(Ordering::Relaxed))
}

/// A barrier between everything before it and everything after.
pub fn full_barrier(d: &ash::Device, cb: vk::CommandBuffer) {
    let b = [vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
    unsafe { d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b)) };
}

/// (stream, buffer, offset, size, stride)
pub type Vb = (u32, vk::Buffer, u64, u64, u64);

/// A list of pass commands with the arrays they index.
#[derive(Default)]
pub struct Batch {
    pub cmds: Vec<Cmd>,
    pub buffers: Vec<vk::DescriptorBufferInfo>,
    pub images: Vec<vk::DescriptorImageInfo>,
    pub spans: Vec<Span>,
    pub vbs: Vec<Vb>,
    pub views: Vec<vk::ImageView>,
    /// `Cmd::Update`'s data.
    pub bytes: Vec<u8>,
    draws: usize,
}

impl Batch {
    fn clear(&mut self) {
        self.cmds.clear();
        self.buffers.clear();
        self.images.clear();
        self.spans.clear();
        self.vbs.clear();
        self.views.clear();
        self.bytes.clear();
        self.draws = 0;
    }
}

// Handles and numbers only (the union in ClearAttachment is plain data).
unsafe impl Send for Batch {}

/// A submission for this thread to make: the queue thread's command
/// buffers, with None where one of the passes recorded here goes.
pub struct Submission {
    pub segs: Vec<Option<vk::CommandBuffer>>,
    pub queue: vk::Queue,
    pub fence: vk::Fence,
    /// The timeline, its value for this submission, and the tag its
    /// completion reports.
    pub timeline: Option<(Arc<super::backend::Timeline>, u64, u64)>,
}

/// Whether submissions are made by the recording thread. The kernel's share
/// of one is about half a millisecond on a Steam Deck, and Breath of the Wild
/// makes six a frame. SWRC_QUEUE_SUBMITS=1: by the queue thread, as elsewhere.
/// Elsewhere only for titles that ask (`set_submits_here`).
pub fn submits_here() -> bool {
    (cfg!(target_os = "linux") || SUBMITS_HERE.load(Ordering::Relaxed)) && !crate::env_flag!("SWRC_QUEUE_SUBMITS")
}

static SUBMITS_HERE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Submissions by the recording thread on every system (set before the
/// first submission).
pub fn set_submits_here(on: bool) {
    SUBMITS_HERE.store(on, Ordering::Relaxed);
}

/// SWRC_SLOWFRAMES: when each timeline value was submitted, for the time
/// from vkQueueSubmit until the completion thread sees it done
/// ("gpu: submit to done").
pub static SENT_AT: std::sync::Mutex<std::collections::VecDeque<(u64, std::time::Instant)>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// The submissions up to timeline value `done` completed: their time from
/// vkQueueSubmit on goes to the "gpu: submit to done" span.
pub fn seen_done(done: u64) {
    if !crate::env_flag!("SWRC_SLOWFRAMES") {
        return;
    }
    let now = std::time::Instant::now();
    let mut s = SENT_AT.lock().unwrap();
    while s.front().is_some_and(|(v, _)| *v <= done) {
        let (_, t) = s.pop_front().unwrap();
        crate::stats::span_add("gpu: submit to done", now.duration_since(t).as_nanos() as u64);
    }
}

/// Submits `cbs`; the completion thread hears of it once it is made.
pub fn submit(
    d: &ash::Device,
    cbs: &[vk::CommandBuffer],
    queue: vk::Queue,
    fence: vk::Fence,
    timeline: Option<(&super::backend::Timeline, u64, u64)>,
) {
    let failed = |e| super::fault::lost("vkQueueSubmit", e);
    match timeline {
        Some((t, value, tag)) => {
            let (values, sems) = ([value], [t.semaphore]);
            let mut ts = vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&values);
            let info = vk::SubmitInfo::default().command_buffers(cbs).signal_semaphores(&sems).push_next(&mut ts);
            let t0 = super::subtrace::now_ns();
            unsafe { d.queue_submit(queue, &[info], fence) }.unwrap_or_else(failed);
            super::subtrace::event_at(t0, || format!("vkQueueSubmit v{value} (job {tag}, {} command buffers) took {:.2} ms", cbs.len(), (super::subtrace::now_ns() - t0) as f64 / 1e6));
            if crate::env_flag!("SWRC_SLOWFRAMES") {
                SENT_AT.lock().unwrap().push_back((value, std::time::Instant::now()));
            }
            t.pending.lock().unwrap().push_back((value, tag));
            t.cv.notify_all();
        }
        None => unsafe { d.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(cbs)], fence) }.unwrap_or_else(failed),
    }
}

enum Msg {
    Batch(Box<Batch>),
    Submit(Submission),
    /// Replies once everything sent before it is done.
    Wait(mpsc::SyncSender<()>),
    /// Replies with the command buffers recorded since the last one, in order.
    Sync(mpsc::SyncSender<Vec<vk::CommandBuffer>>),
    Quit,
}

/// The queue thread's end.
pub struct Recorder {
    tx: mpsc::Sender<Msg>,
    back: mpsc::Receiver<Box<Batch>>,
    /// The list being filled.
    pub batch: Box<Batch>,
    /// Submissions sent, and made so far.
    sent: u64,
    made: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    pub fn new(dev: &super::Device, slots: usize) -> Result<Recorder, String> {
        let d = dev.device.clone();
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(dev.queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|e| format!("vkCreateCommandPool: {e}"))?;
        let (tx, rx) = mpsc::channel::<Msg>();
        let (back_tx, back) = mpsc::channel::<Box<Batch>>();
        let made = Arc::new(AtomicU64::new(0));
        let mut w = Worker {
            made: made.clone(),
            d,
            push: dev.push.clone(),
            pool,
            cbs: (0..slots).map(|_| Vec::new()).collect(),
            used: 0,
            cur: None,
            in_pass: false,
            done: Vec::new(),
            k: DynCache::default(),
            writes: Vec::new(),
        };
        let thread = std::thread::Builder::new()
            .name("gpu record".into())
            .spawn(move || {
                let _stop = super::fault::StopOnPanic("GPU recording");
                crate::crash::profile_this_thread();
                w.run(rx, back_tx);
            })
            .map_err(|e| format!("spawning the GPU recording thread: {e}"))?;
        Ok(Recorder {
            tx,
            back,
            batch: Default::default(),
            sent: 0,
            made,
            thread: Some(thread),
        })
    }

    pub fn push(&mut self, c: Cmd) {
        let draw = matches!(c, Cmd::Draw(_));
        let end = matches!(c, Cmd::End);
        self.batch.cmds.push(c);
        self.batch.draws += draw as usize;
        if end || self.batch.draws >= BATCH_DRAWS {
            self.flush();
        }
    }

    /// Sends the list so far.
    pub fn flush(&mut self) {
        if self.batch.cmds.is_empty() {
            return;
        }
        let next = self.back.try_recv().unwrap_or_default();
        let full = std::mem::replace(&mut self.batch, next);
        let _ = self.tx.send(Msg::Batch(full));
    }

    /// Has the recording thread make a submission, after the passes sent so
    /// far; its number, for `submitted`.
    pub fn submit(&mut self, s: Submission) -> u64 {
        self.flush();
        self.sent += 1;
        self.tx.send(Msg::Submit(s)).expect("the GPU recording thread stopped");
        self.sent
    }

    /// Whether submission `n` has been made (its fence may be waited for,
    /// and the device's queue is not in use for it).
    pub fn submitted(&self, n: u64) -> bool {
        self.made.load(Ordering::Acquire) >= n
    }

    /// Waits until every submission sent has been made.
    pub fn wait_submitted(&self) {
        if !self.submitted(self.sent) {
            let (tx, rx) = mpsc::sync_channel(1);
            self.tx.send(Msg::Wait(tx)).expect("the GPU recording thread stopped");
            rx.recv().expect("the GPU recording thread stopped");
        }
    }

    /// Waits until everything sent is recorded; the passes' command buffers
    /// since the last call, in order (each ended).
    pub fn sync(&mut self) -> Vec<vk::CommandBuffer> {
        self.flush();
        let t = std::time::Instant::now();
        let (rtx, rrx) = mpsc::sync_channel(1);
        // A recording thread that stopped (a Vulkan call failed there) is
        // fatal, as the same failure is on one thread: submitting without
        // its passes would drop their draws silently.
        self.tx.send(Msg::Sync(rtx)).expect("the GPU recording thread stopped");
        let cbs = rrx.recv().expect("the GPU recording thread stopped");
        SYNC_WAIT_NS.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        cbs
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    made: Arc<AtomicU64>,
    d: ash::Device,
    push: Option<ash::khr::push_descriptor::Device>,
    pool: vk::CommandPool,
    /// Each slot's command buffers, reused when the slot comes round again
    /// (its last submission has completed by then: the queue thread waits
    /// for a slot before it records into it).
    cbs: Vec<Vec<vk::CommandBuffer>>,
    /// How many of the current slot's are taken in this submission.
    used: usize,
    cur: Option<vk::CommandBuffer>,
    /// `cur` is inside its pass (after `End`, only its tail is recorded).
    in_pass: bool,
    done: Vec<vk::CommandBuffer>,
    k: DynCache,
    writes: Vec<vk::WriteDescriptorSet<'static>>,
}

// Handles; only this thread uses them.
unsafe impl Send for Worker {}

impl Drop for Worker {
    /// The command pool goes with the thread (or with a thread that could
    /// not be started), its command buffers with it.
    fn drop(&mut self) {
        unsafe { self.d.destroy_command_pool(self.pool, None) };
    }
}

/// How many times the recording thread looks for its next list before it
/// sleeps (SWRC_RECORD_SPINS, default 2000).
fn spins() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| crate::envs::var("SWRC_RECORD_SPINS").and_then(|v| v.parse().ok()).unwrap_or(2000))
}

impl Worker {
    fn run(&mut self, rx: mpsc::Receiver<Msg>, back: mpsc::Sender<Box<Batch>>) {
        loop {
            // The next list usually follows within microseconds: look for
            // it a little before sleeping (a sleep costs the sender a wake).
            let mut msg = None;
            for _ in 0..spins() {
                match rx.try_recv() {
                    Ok(m) => {
                        msg = Some(m);
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => std::hint::spin_loop(),
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            let msg = match msg {
                Some(m) => m,
                None => match rx.recv() {
                    Ok(m) => m,
                    Err(_) => return,
                },
            };
            match msg {
                Msg::Batch(mut b) => {
                    let t = std::time::Instant::now();
                    for c in &b.cmds {
                        self.record(&b, c);
                    }
                    RECORD_NS.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    b.clear();
                    let _ = back.send(b);
                }
                Msg::Sync(reply) => {
                    let _ = reply.send(self.passes());
                }
                Msg::Submit(s) => {
                    let mut passes = self.passes().into_iter();
                    let cbs: Vec<_> = s.segs.iter().filter_map(|seg| seg.or_else(|| passes.next())).collect();
                    let timeline = s.timeline.as_ref().map(|(t, value, tag)| (&**t, *value, *tag));
                    submit(&self.d, &cbs, s.queue, s.fence, timeline);
                    self.made.fetch_add(1, Ordering::Release);
                }
                Msg::Wait(reply) => {
                    let _ = reply.send(());
                }
                Msg::Quit => return,
            }
        }
    }

    /// The command buffers of the passes recorded since the last call.
    fn passes(&mut self) -> Vec<vk::CommandBuffer> {
        // The last pass's command buffer (kept open for its tail, `tails`)
        // is ended here; a pass left open would be a bug upstream, closed
        // here so the command buffer is valid.
        if self.cur.is_some() {
            self.end();
        }
        self.used = 0;
        std::mem::take(&mut self.done)
    }

    fn end(&mut self) {
        if let Some(cb) = self.cur.take() {
            unsafe {
                if std::mem::take(&mut self.in_pass) {
                    self.d.cmd_end_rendering(cb);
                }
                self.d.end_command_buffer(cb).expect("vkEndCommandBuffer");
            }
            self.done.push(cb);
        }
    }

    /// The command buffer of the pass just ended, for its tail.
    fn tail(&self) -> Option<vk::CommandBuffer> {
        let cb = self.cur.filter(|_| !self.in_pass);
        if cb.is_none() {
            // (The queue thread only sends a tail after a pass's End.)
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[vk] a pass tail without its pass: commands lost"));
        }
        cb
    }

    /// The open pass's command buffer.
    fn pass(&self) -> Option<vk::CommandBuffer> {
        self.cur.filter(|_| self.in_pass)
    }

    fn record(&mut self, b: &Batch, c: &Cmd) {
        match c {
            Cmd::Begin {
                slot,
                extent,
                layers,
                views,
                depth,
                stencil,
                loops,
            } => {
                if self.cur.is_some() {
                    self.end();
                }
                let list = &mut self.cbs[*slot];
                if self.used == list.len() {
                    let cb = unsafe {
                        self.d
                            .allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1))
                    }
                    .expect("vkAllocateCommandBuffers");
                    list.push(cb[0]);
                }
                let cb = list[self.used];
                self.used += 1;
                let attachment = |view: vk::ImageView| {
                    vk::RenderingAttachmentInfo::default()
                        .image_view(view)
                        .image_layout(vk::ImageLayout::GENERAL)
                        .load_op(vk::AttachmentLoadOp::LOAD)
                        .store_op(vk::AttachmentStoreOp::STORE)
                };
                let colors: Vec<vk::RenderingAttachmentInfo> = b.views[views.0 as usize..views.1 as usize]
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        if *v == vk::ImageView::null() {
                            vk::RenderingAttachmentInfo::default().image_view(vk::ImageView::null())
                        } else if loops >> i & 1 != 0 {
                            attachment(*v).image_layout(vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT)
                        } else {
                            attachment(*v)
                        }
                    })
                    .collect();
                let depth = (*depth != vk::ImageView::null()).then(|| attachment(*depth));
                let stencil = (*stencil != vk::ImageView::null()).then(|| attachment(*stencil));
                let mut info = vk::RenderingInfo::default()
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D::default(),
                        extent: *extent,
                    })
                    .layer_count((*layers).max(1))
                    .color_attachments(&colors);
                if let Some(d) = depth.as_ref() {
                    info = info.depth_attachment(d);
                }
                if let Some(s) = stencil.as_ref() {
                    info = info.stencil_attachment(s);
                }
                unsafe {
                    self.d
                        .reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())
                        .expect("vkResetCommandBuffer");
                    self.d
                        .begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))
                        .expect("vkBeginCommandBuffer");
                    self.d.cmd_begin_rendering(cb, &info);
                }
                self.k = DynCache::default();
                self.cur = Some(cb);
                self.in_pass = true;
            }
            Cmd::End => {
                if tails() {
                    if let Some(cb) = self.pass() {
                        unsafe { self.d.cmd_end_rendering(cb) };
                        self.in_pass = false;
                    }
                } else {
                    self.end();
                }
            }
            Cmd::Update { buffer, offset, data } => {
                if let Some(cb) = self.tail() {
                    unsafe { self.d.cmd_update_buffer(cb, *buffer, *offset, &b.bytes[data.0 as usize..data.1 as usize]) };
                }
            }
            Cmd::Barrier => {
                if let Some(cb) = self.tail() {
                    full_barrier(&self.d, cb);
                }
            }
            Cmd::LoopBarrier => {
                if let Some(cb) = self.pass() {
                    super::draw::loop_barrier(&self.d, cb);
                }
            }
            Cmd::Query(q) => {
                if let Some(cb) = self.pass() {
                    q.record(&self.d, cb);
                }
            }
            Cmd::Counter(q) => {
                if let Some(cb) = self.pass() {
                    q.record(&self.d, cb);
                }
            }
            Cmd::Clear(att, rect) => {
                if let Some(cb) = self.pass() {
                    unsafe { self.d.cmd_clear_attachments(cb, &[*att], &[*rect]) };
                }
            }
            Cmd::MaskedClear {
                pipeline,
                layout,
                extent,
                rect,
                value,
            } => {
                if let Some(cb) = self.pass() {
                    super::masked_clear::record(&self.d, cb, *pipeline, *layout, *extent, *rect, *value);
                    // Its pipeline replaced the draws' state.
                    self.k = DynCache::default();
                }
            }
            Cmd::Draw(r) => {
                let Some(cb) = self.pass() else { return };
                let buffers = &b.buffers[r.buffers.0 as usize..r.buffers.1 as usize];
                let images = &b.images[r.images.0 as usize..r.images.1 as usize];
                let spans = &b.spans[r.spans.0 as usize..r.spans.1 as usize];
                let (b0, i0) = (r.buffers.0 as usize, r.images.0 as usize);
                let mut writes = std::mem::take(&mut self.writes);
                writes.clear();
                super::draw::record_descriptors(
                    &self.d,
                    self.push.as_ref(),
                    cb,
                    vk::PipelineBindPoint::GRAPHICS,
                    r.pipeline,
                    &mut self.k,
                    r.layout,
                    r.push,
                    r.set,
                    r.frag_set,
                    buffers,
                    images,
                    spans
                        .iter()
                        .map(|s| (s.binding, s.ty, s.buffer, s.start as usize - if s.buffer { b0 } else { i0 }, s.n as usize)),
                    &mut writes,
                );
                self.writes = writes;
                let vbs = &b.vbs[r.vbs.0 as usize..r.vbs.1 as usize];
                super::draw::record_state_and_draw(
                    &self.d,
                    cb,
                    &mut self.k,
                    r.pipeline,
                    &r.dynamic,
                    r.scissor,
                    vbs,
                    r.index,
                    r.count,
                    r.instances,
                    r.first,
                    r.base_vertex,
                    r.base_instance,
                    r.indirect,
                );
            }
        }
    }
}
