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
use std::sync::mpsc;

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
    },
    Draw(RecDraw),
    Clear(vk::ClearAttachment, vk::ClearRect),
    /// Begins or ends an occlusion query in the pass (Odyssey's occlusion
    /// tests; the pool is reset by the queue thread before the pass).
    Query(super::occlusion::QueryCmd),
    /// Ends the pass and its command buffer.
    End,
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
        self.draws = 0;
    }
}

// Handles and numbers only (the union in ClearAttachment is plain data).
unsafe impl Send for Batch {}

enum Msg {
    Batch(Box<Batch>),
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
        let mut w = Worker {
            d,
            push: dev.push.clone(),
            pool,
            cbs: (0..slots).map(|_| Vec::new()).collect(),
            used: 0,
            cur: None,
            done: Vec::new(),
            k: DynCache::default(),
            writes: Vec::new(),
        };
        let thread = std::thread::Builder::new()
            .name("gpu record".into())
            .spawn(move || {
                crate::crash::profile_this_thread();
                w.run(rx, back_tx);
            })
            .map_err(|e| format!("spawning the GPU recording thread: {e}"))?;
        Ok(Recorder {
            tx,
            back,
            batch: Default::default(),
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

impl Worker {
    fn run(&mut self, rx: mpsc::Receiver<Msg>, back: mpsc::Sender<Box<Batch>>) {
        loop {
            // The next list usually follows within microseconds: look for
            // it a little before sleeping (a sleep costs the sender a wake).
            let mut msg = None;
            for _ in 0..2000 {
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
                    // A pass is always ended before a submission; one left
                    // open would be a bug upstream, closed here so the
                    // command buffer is valid.
                    if self.cur.is_some() {
                        self.end();
                    }
                    self.used = 0;
                    let _ = reply.send(std::mem::take(&mut self.done));
                }
                Msg::Quit => return,
            }
        }
    }

    fn end(&mut self) {
        if let Some(cb) = self.cur.take() {
            unsafe {
                self.d.cmd_end_rendering(cb);
                self.d.end_command_buffer(cb).expect("vkEndCommandBuffer");
            }
            self.done.push(cb);
        }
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
                    .map(|v| {
                        if *v == vk::ImageView::null() {
                            vk::RenderingAttachmentInfo::default().image_view(vk::ImageView::null())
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
            }
            Cmd::End => self.end(),
            Cmd::Query(q) => {
                if let Some(cb) = self.cur {
                    q.record(&self.d, cb);
                }
            }
            Cmd::Clear(att, rect) => {
                if let Some(cb) = self.cur {
                    unsafe { self.d.cmd_clear_attachments(cb, &[*att], &[*rect]) };
                }
            }
            Cmd::Draw(r) => {
                let Some(cb) = self.cur else { return };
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
                    &mut self.k,
                    r.layout,
                    r.push,
                    r.set,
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
                );
            }
        }
    }
}
