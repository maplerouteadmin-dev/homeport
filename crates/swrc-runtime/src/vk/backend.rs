//! Executes rendering on the Vulkan device.
//!
//! One command buffer records a queue submission; `submit` runs it and waits
//! (correctness first: the title's next commands see finished results).
//! Every image stays in the GENERAL layout and operations are separated by
//! full memory barriers, so no per-use layout or hazard tracking is needed.
//!
//! Images are GPU-resident: an image created for a guest surface is loaded
//! from guest memory once, and written back to guest memory only when
//! something on the CPU side needs it (presenting a window texture, reading
//! texels).

use super::Device;
use super::target::{Image, Kind, Surface};
use crate::memory::GuestMemory;
use ash::vk;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

#[path = "side_writes.rs"]
mod side_writes;

/// Guest memory pools the GPU may read (base -> size), registered by NVN.
pub fn pools() -> &'static Mutex<BTreeMap<u64, u64>> {
    static P: OnceLock<Mutex<BTreeMap<u64, u64>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Changes whenever `pools` changes. `Resources` uses it to validate its
/// last-pool fast path without taking the mutex on every buffer binding.
static POOLS_GENERATION: AtomicU64 = AtomicU64::new(1);

pub fn pools_generation() -> u64 {
    POOLS_GENERATION.load(Ordering::Acquire)
}

pub fn register_pool(base: u64, size: u64) {
    if crate::env_flag!("SWRC_POOLLOG") {
        eprintln!("[vk] pool 0x{base:x} + 0x{size:x}");
    }
    let mut p = pools().lock().unwrap();
    p.insert(base, size);
    POOLS_GENERATION.fetch_add(1, Ordering::Release);
    drop(p);
    super::draw::pre_import(base, size);
}

pub fn unregister_pool(base: u64) {
    let mut p = pools().lock().unwrap();
    p.remove(&base);
    POOLS_GENERATION.fetch_add(1, Ordering::Release);
    drop(p);
    super::draw::forget_import(base);
}

/// Storage addresses of textures the title (re)initialised since the GPU
/// thread last looked (`take_reinitialised`), and whether some were dropped
/// (more than `REINIT_MAX`: every CPU-written texture is checked again).
static REINIT: Mutex<(Vec<u64>, bool)> = Mutex::new((Vec::new(), false));
const REINIT_MAX: usize = 1 << 14;

/// nvnTextureInitialize at `addr`: the memory may hold a new texture of the
/// same shape as one cached there before (a scene change loading into
/// memory the last scene used). Without page write tracking (Linux) such a
/// texture is only found by its periodic check, which for one long
/// unchanged comes every 64 submissions (a slice at a time for big ones),
/// and the old texels show meanwhile. The cached image is checked again, in
/// full, at its next use.
pub fn texture_initialized(addr: u64) {
    if addr == 0 {
        return;
    }
    let mut r = REINIT.lock().unwrap();
    if r.0.len() >= REINIT_MAX {
        r.0.clear();
        r.1 = true;
    } else {
        r.0.push(addr);
    }
}

fn take_reinitialised() -> (Vec<u64>, bool) {
    let mut r = REINIT.lock().unwrap();
    if r.0.is_empty() && !r.1 {
        return (Vec::new(), false);
    }
    (std::mem::take(&mut r.0), std::mem::replace(&mut r.1, false))
}

/// Submissions signal a timeline semaphore; a watcher learns of each
/// completion as it happens (the submitting thread may be busy recording).
pub struct Timeline {
    pub device: ash::Device,
    pub semaphore: vk::Semaphore,
    /// (semaphore value, tag) of submissions not yet seen complete.
    pub pending: std::sync::Mutex<std::collections::VecDeque<(u64, u64)>>,
    pub cv: std::sync::Condvar,
}

/// A memory pool's geometry kept in GPU memory: vertex and index data are
/// read from here instead of across the bus from guest memory. Pages are
/// copied in when first used and again after the CPU writes them; pages the
/// CPU keeps rewriting, or the GPU writes, are read from guest memory.
struct Mirror {
    base: u64,
    size: u64,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    /// Placed in shared block `.0` (`mirror_blocks`) at offset `.1`, `.2`
    /// bytes; None: `memory` is its own.
    sub: Option<(usize, u64, u64)>,
    /// Per page: copied and unchanged since.
    valid: Vec<bool>,
    /// Per page: times the CPU changed it after it was copied.
    changes: Vec<u8>,
    /// Per page: read from guest memory instead (changes often, or the GPU
    /// writes it).
    direct: Vec<bool>,
    /// Bumped whenever a page stops being valid or becomes direct.
    version: u64,
}

/// Pool copies up to `MIRROR_SUB_MOST` bytes go side by side into shared
/// blocks of `MIRROR_BLOCK` (super::suballoc). SWRC_NO_MIRROR_BLOCKS=1:
/// one allocation each, as before.
const MIRROR_BLOCK: u64 = 32 << 20;
const MIRROR_SUB_MOST: u64 = 8 << 20;

struct MirrorBlock {
    memory: vk::DeviceMemory,
    type_index: u32,
    ranges: super::suballoc::Ranges,
}

/// A storage buffer kept in GPU memory (set_resident_storage).
struct Resident {
    buffer: vk::Buffer,
    _memory: vk::DeviceMemory,
    /// The CPU write count when guest memory was last copied in.
    writes: u64,
    /// Guest memory must be copied in (new, or the CPU wrote it, or a draw
    /// used guest memory in place meanwhile).
    stale: bool,
    /// Bound since the last copy back to guest memory.
    used: bool,
}

static RESIDENT_STORAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, where guest memory is imported (a PC): storage buffers stay in
/// GPU memory, copied in from guest memory when the CPU has written it, and
/// copied back at the end of every submission they were used in (so a CPU
/// that waits for the GPU reads the results). Tears of the Kingdom's
/// lighting pass adds atomically into one in a loop: 65 ms a frame in system
/// memory. SWRC_NO_RESIDENT_STORAGE=1: off; SWRC_RESIDENT_STORAGE=1: on.
pub fn set_resident_storage(on: bool) {
    RESIDENT_STORAGE.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn resident_storage_on() -> bool {
    (RESIDENT_STORAGE.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_RESIDENT_STORAGE")) && !crate::env_flag!("SWRC_NO_RESIDENT_STORAGE")
}

const MIRROR_CHANGES: u8 = 4;

/// Unions spans closer than `gap`.
fn merge_spans(mut spans: Vec<(u64, u64)>, gap: u64) -> Vec<(u64, u64)> {
    spans.sort_unstable();
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        match merged.last_mut() {
            Some((_, end)) if s <= *end + gap => *end = (*end).max(e),
            _ => merged.push((s, e)),
        }
    }
    merged
}

/// The CPU-written images' memory, made again only when they change: a
/// golf course keeps some 22,000 small textures, and listing and sorting
/// them for each poll took 1 to 2 ms (several polls a frame).
#[derive(Default)]
struct PollCache {
    /// Of the images it was made from (address, surface, bpp, kind).
    signature: u64,
    /// The backend's `images_gen` it was made at.
    made_at: u64,
    /// Polls since then (a full check now and then, see `refresh`).
    polls: u32,
    /// Their page spans, merged as polled.
    spans: Vec<(u64, u64)>,
    /// (start, end, key) by start ...
    images: Vec<(u64, u64, u64)>,
    /// ... and the greatest end up to each.
    reach: Vec<u64>,
}

impl PollCache {
    /// Made again when an image came or went or was first rendered to
    /// (the backend counts those in `images_gen`). Hashing every image for each
    /// poll instead was all of the polls' time on a Steam Deck (Mario Tennis
    /// Aces: ~0.3 ms a frame of the GPU queue thread). Every 64th poll the
    /// images are hashed anyway, in case a change didn't count.
    fn refresh(&mut self, images: &crate::fasthash::FastMap<u64, Image>, images_gen: u64, gap: u64) {
        self.polls = self.polls.wrapping_add(1);
        if images_gen == self.made_at && !self.images.is_empty() && !self.polls.is_multiple_of(64) {
            return;
        }
        let missed = images_gen == self.made_at && !self.images.is_empty();
        self.made_at = images_gen;
        use std::hash::{Hash, Hasher};
        let mut signature = images.len() as u64;
        for (k, i) in images {
            if i.rendered || i.depth {
                continue;
            }
            let mut h = crate::fasthash::Fx::default();
            k.hash(&mut h);
            i.surface.hash(&mut h);
            i.bpp.hash(&mut h);
            // Summed: the same for any order.
            signature = signature.wrapping_add(h.finish() | 1);
        }
        if signature == self.signature && !self.images.is_empty() {
            return;
        }
        if missed {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[vk] polled images changed without images_gen (a missed count)"));
        }
        self.signature = signature;
        let page = crate::memory::PAGE;
        self.images = images
            .iter()
            .filter(|(_, i)| !i.rendered && !i.depth)
            .map(|(k, i)| (i.surface.addr, i.surface.addr + i.surface.total_size(i.bpp), *k))
            .collect();
        self.images.sort_unstable();
        let mut reach = 0;
        self.reach = self
            .images
            .iter()
            .map(|(_, e, _)| {
                reach = reach.max(*e);
                reach
            })
            .collect();
        self.spans = merge_spans(
            self.images
                .iter()
                .map(|(s, e, _)| (s & !(page - 1), e.next_multiple_of(page)))
                .collect(),
            gap,
        );
    }
}

/// Bound render targets: colours, depth, and each one's (layer, level).
pub type Bound = (Vec<Option<u64>>, Option<u64>, Vec<(u32, u32)>);

/// Whether the GPU samples `format` with depth comparison (formats lacking
/// it read through a depth copy, `Backend::compare_view`). Asked once each.
fn compares(dev: &Device, format: vk::Format) -> bool {
    static KNOWN: std::sync::Mutex<Vec<(vk::Format, bool)>> = std::sync::Mutex::new(Vec::new());
    let mut known = KNOWN.lock().unwrap();
    if let Some(&(_, c)) = known.iter().find(|(f, _)| *f == format) {
        return c;
    }
    let mut p3 = vk::FormatProperties3::default();
    let mut p2 = vk::FormatProperties2::default().push_next(&mut p3);
    unsafe { dev.instance.get_physical_device_format_properties2(dev.physical, format, &mut p2) };
    let c = p3.optimal_tiling_features.contains(vk::FormatFeatureFlags2::SAMPLED_IMAGE_DEPTH_COMPARISON);
    known.push((format, c));
    c
}

/// Whether depth twins are made on this GPU: AMD on Windows only, where an
/// RX 9070 XT lost the device on Breath of the Wild's shadow map. NVIDIA
/// and the Steam Deck sampled it fine as it was, so nothing changes there.
/// SWRC_DEPTH_TWINS=1 makes them on any GPU.
fn twins_here(dev: &Device) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let vendor = unsafe { dev.instance.get_physical_device_properties(dev.physical) }.vendor_id;
        crate::env_flag!("SWRC_DEPTH_TWINS") || (cfg!(windows) && vendor == 0x1002)
    })
}

/// A host-visible buffer.
struct Staging {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    /// Upload buffers: the power-of-two size they were made at, to be
    /// reused (0: freed after use).
    class: u64,
}

/// A region `read_region` copied: `rows` rows of `row_bytes`, `stride`
/// bytes apart, for guest memory at `addr`.
struct PendingRead {
    st: Staging,
    /// Depth stored another way than the guest's: `st` has the depth alone
    /// (rows of `row_bytes` in the guest's size), this how to join them.
    depth: Option<DepthRead>,
    addr: u64,
    rows: u64,
    row_bytes: u64,
    stride: u64,
}

struct DepthRead {
    stencil: Option<Staging>,
    guest: u32,
    host: vk::Format,
    width: usize,
}

/// Whether a depth image's texels must be converted between the guest's
/// bytes and buffer copies: those with a stencil (Vulkan copies one aspect at
/// a time), and 24-bit depth where the GPU has none (a float then: AMD).
fn depth_converts(guest: u32, host: vk::Format) -> bool {
    matches!(guest, 0x35 | 0x36) || (guest == 0x33 && host != vk::Format::X8_D24_UNORM_PACK32)
}

/// Whether a buffer copy of `host`'s depth is a float (or 24 bits, the lowest
/// of a word).
fn depth_is_float(host: vk::Format) -> bool {
    matches!(host, vk::Format::D32_SFLOAT | vk::Format::D32_SFLOAT_S8_UINT)
}

/// The guest's bytes for a texel of depth `d` (as copied from the GPU) and
/// stencil `s`: 24 bits of depth, the lowest, and 8 of stencil; or a float,
/// the stencil and padding.
fn guest_depth(guest: u32, host: vk::Format, d: [u8; 4], s: u8, out: &mut Vec<u8>) {
    if guest == 0x36 {
        out.extend(d);
        out.extend([s, 0, 0, 0]);
        return;
    }
    let d = if depth_is_float(host) {
        (f32::from_le_bytes(d).clamp(0.0, 1.0) as f64 * 0xFF_FFFF as f64).round() as u32
    } else {
        u32::from_le_bytes(d) & 0xFF_FFFF
    };
    out.extend((d | (s as u32) << 24).to_le_bytes());
}

/// The depth to copy to the GPU, and the stencil, of a texel of the guest's.
fn host_depth(guest: u32, host: vk::Format, t: &[u8]) -> ([u8; 4], u8) {
    let w: [u8; 4] = t[..4].try_into().unwrap();
    if guest == 0x36 {
        return (w, t[4]);
    }
    let v = u32::from_le_bytes(w);
    let d = v & 0xFF_FFFF;
    let d = if depth_is_float(host) { ((d as f64 / 0xFF_FFFF as f64) as f32).to_le_bytes() } else { d.to_le_bytes() };
    (d, (v >> 24) as u8)
}

/// Upload staging kept for reuse, at most this many bytes.
const STAGING_POOL_MAX: u64 = 256 << 20;

/// Texture uploads up to `ARENA_MOST` bytes take their staging from shared
/// blocks of `ARENA_BLOCK`, one after another (`Backend::upload_space`):
/// a buffer of their own each was a driver allocation per texture once the
/// pool ran dry (Mario Tennis Aces' scene loads: ~650 textures in a frame;
/// 7% of the PC's GPU thread there in the kernel's allocation call).
/// `ARENA_KEEP` free blocks are kept. SWRC_NO_STAGING_ARENA=1: off.
const ARENA_BLOCK: u64 = 16 << 20;
const ARENA_MOST: u64 = 4 << 20;
const ARENA_KEEP: usize = 6;

/// Where an upload's staging bytes go.
struct Space {
    buffer: vk::Buffer,
    ptr: *mut u8,
    offset: u64,
    /// A buffer of its own (freed or pooled after the submission).
    own: Option<Staging>,
}

/// An image readback in flight (read_rows_async).
pub struct Readback {
    surface: Surface,
    size: u64,
    staging: Staging,
    /// Done once the backend's completed_tag reaches this.
    pub tag: u64,
}

// The buffer is only touched by the backend's owner.
unsafe impl Send for Readback {}

/// Images the CPU reads texels of every frame (Super Mario Odyssey's fog
/// heights: smo.rs). After each submission that drew one, a copy of it goes
/// to the GPU with that submission (`copy_watched`, on the GPU thread); the
/// game's thread takes the newest finished copy into guest memory
/// (`take_late`) without waiting for the GPU or for the backend. Super
/// Odyssey PC Recomp reads its fog the same way: a copy a frame or so old.
static WATCHED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
/// Copies in flight or finished, and staging buffers free for reuse.
static LATE: std::sync::Mutex<(Vec<LateCopy>, Vec<(u64, Staging)>)> = std::sync::Mutex::new((Vec::new(), Vec::new()));
/// The backend's timeline (when a copy is done).
static LATE_TIMELINE: OnceLock<Arc<Timeline>> = OnceLock::new();
/// Copies of one image kept in flight (`copy_watched`).
const LATE_PER_IMAGE: usize = 6;

struct LateCopy {
    addr: u64,
    surface: Surface,
    bpp: u32,
    size: u64,
    staging: Staging,
    /// The timeline value of the submission carrying the copy.
    value: u64,
    /// The presented frame it was made in.
    frame: u64,
}

// The staging memory is written by the GPU and read under LATE's lock.
unsafe impl Send for LateCopy {}
unsafe impl Send for Staging {}

/// Copies taken, and the frames they were old in all (SWRC_SMO_FOG_STATS).
pub static LATE_LANDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static LATE_AGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Starts copying image `addr` after each submission that draws to it
/// (see WATCHED). True the first time (the caller reads it now, waiting).
pub fn watch_readback(addr: u64) -> bool {
    let mut w = WATCHED.lock().unwrap();
    if w.contains(&addr) {
        return false;
    }
    w.push(addr);
    true
}

/// Stops what `watch_readback` started (another image is there now).
pub fn unwatch_readback(addr: u64) {
    WATCHED.lock().unwrap().retain(|a| *a != addr);
    let mut g = LATE.lock().unwrap();
    let (copies, free) = &mut *g;
    for i in (0..copies.len()).rev().filter(|i| copies[*i].addr == addr).collect::<Vec<_>>() {
        let c = copies.swap_remove(i);
        free.push((c.size, c.staging));
    }
}

/// Whether a copy of image `addr` is on its way (`watch_readback`).
pub fn late_pending(addr: u64) -> bool {
    LATE.lock().unwrap().0.iter().any(|c| c.addr == addr)
}

/// Writes the newest finished copy of image `addr` to guest memory, if one
/// has finished since the last call; older finished copies are dropped.
pub fn take_late(mem: &mut GuestMemory, addr: u64) -> Result<(), String> {
    let Some(t) = LATE_TIMELINE.get() else { return Ok(()) };
    // The newest copy asked for is waited for (up to 4 ms), not the queue:
    // the GPU is usually done with it or nearly. A copy two frames old let
    // the fog cover Mario again in some runs (m_late6).
    let newest = LATE.lock().unwrap().0.iter().filter(|c| c.addr == addr).map(|c| c.value).max();
    if let Some(v) = newest
        && !crate::env_flag!("SWRC_SMO_FOG_NOWAIT")
    {
        let (sems, values) = ([t.semaphore], [v]);
        let info = vk::SemaphoreWaitInfo::default().semaphores(&sems).values(&values);
        let _ = unsafe { t.device.wait_semaphores(&info, 4_000_000) };
    }
    take_late_done(mem, addr)
}

/// `take_late` without any wait.
pub fn take_late_done(mem: &mut GuestMemory, addr: u64) -> Result<(), String> {
    let Some(t) = LATE_TIMELINE.get() else { return Ok(()) };
    let done = unsafe { t.device.get_semaphore_counter_value(t.semaphore) }.map_err(|e| format!("{e}"))?;
    let mut g = LATE.lock().unwrap();
    let (copies, free) = &mut *g;
    let mut newest: Option<LateCopy> = None;
    let mut i = 0;
    while i < copies.len() {
        if copies[i].addr == addr && copies[i].value <= done {
            let c = copies.swap_remove(i);
            match newest.take() {
                Some(n) if n.value > c.value => {
                    free.push((c.size, c.staging));
                    newest = Some(n);
                }
                Some(n) => {
                    free.push((n.size, n.staging));
                    newest = Some(c);
                }
                None => newest = Some(c),
            }
        } else {
            i += 1;
        }
    }
    let Some(l) = newest else { return Ok(()) };
    LATE_LANDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    LATE_AGE.fetch_add(crate::input::presented().saturating_sub(l.frame), std::sync::atomic::Ordering::Relaxed);
    let rows = unsafe { std::slice::from_raw_parts(l.staging.ptr, l.size as usize) };
    let r = mem
        .read_vec(l.surface.addr, l.surface.guest_size(l.bpp) as usize)
        .map_err(|e| format!("0x{e:x}"))
        .and_then(|mut guest| {
            l.surface.pack(l.bpp, rows, &mut guest);
            mem.write(l.surface.addr, &guest).map_err(|e| format!("writing texture at 0x{:x}: 0x{e:x}", l.surface.addr))
        });
    free.push((l.size, l.staging));
    r
}

/// A colour or depth-stencil clear value.
#[derive(Clone, Copy)]
pub enum Clear {
    Color { index: usize, value: vk::ClearColorValue },
    DepthStencil { depth: Option<f32>, stencil: Option<u32> },
}

/// A rectangle in pixels (upper-left origin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    /// In pixels of an image at `scale`.
    pub fn scaled(self, scale: f32) -> Rect {
        if scale == 1.0 || self.w == u32::MAX {
            return self;
        }
        let f = |v: i32| (v as f32 * scale).round() as i32;
        let x1 = f(self.x.saturating_add(self.w.min(i32::MAX as u32) as i32));
        let y1 = f(self.y.saturating_add(self.h.min(i32::MAX as u32) as i32));
        let (x, y) = (f(self.x), f(self.y));
        Rect {
            x,
            y,
            w: (x1 - x).max(0) as u32,
            h: (y1 - y).max(0) as u32,
        }
    }

    pub fn full() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: i32::MAX as u32,
            h: i32::MAX as u32,
        }
    }
    /// Clipped to [0, w) x [0, h).
    pub fn clip(&self, w: u32, h: u32) -> Option<vk::Rect2D> {
        let (x0, y0) = (self.x.max(0) as i64, self.y.max(0) as i64);
        let x1 = (self.x as i64 + self.w as i64).min(w as i64);
        let y1 = (self.y as i64 + self.h as i64).min(h as i64);
        (x1 > x0 && y1 > y0).then(|| vk::Rect2D {
            offset: vk::Offset2D { x: x0 as i32, y: y0 as i32 },
            extent: vk::Extent2D {
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            },
        })
    }
}

/// A copy region (NVNcopyRegion: x, y, z, width, height, depth).
#[derive(Clone, Copy, Debug, Default)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// First layer (or 3D slice) and how many.
    pub z: i32,
    pub d: i32,
}

impl Region {
    /// In pixels of an image at `scale` (layers unchanged).
    pub fn scaled(self, scale: f32) -> Region {
        if scale == 1.0 {
            return self;
        }
        let f = |v: i32| (v as f32 * scale).round() as i32;
        let (x, y) = (f(self.x), f(self.y));
        Region {
            x,
            y,
            w: f(self.x + self.w) - x,
            h: f(self.y + self.h) - y,
            ..self
        }
    }
}

/// Submission slots: one records while the others' submissions run on the
/// GPU. The game submits ~1.7 times a frame; with two slots each submission
/// waited for the previous one to finish (9 ms a frame outdoors).
pub const SLOTS: usize = 16;

pub struct Backend {
    pub dev: Device,
    pool: vk::CommandPool,
    cbs: [vk::CommandBuffer; SLOTS],
    fences: [vk::Fence; SLOTS],
    in_flight: [bool; SLOTS],
    /// Each slot's submission by number, where the recording thread makes
    /// them (record.rs `submitted`).
    sent: [u64; SLOTS],
    pub(super) slot: usize,
    recording: bool,
    /// Caller's tag for the next submission; the newest tag whose submission
    /// has completed.
    pub tag: u64,
    tags: [u64; SLOTS],
    pub completed_tag: u64,
    pub timeline: Option<Arc<Timeline>>,
    pub(super) timeline_value: u64,
    /// Guest address -> image.
    images: crate::fasthash::FastMap<u64, Image>,
    /// Counts images coming, going and first rendered to (`PollCache`).
    images_gen: u64,
    /// FSR 1 for showing frames larger than rendered (made on first use;
    /// Err: not available on this GPU).
    fsr: Option<Result<super::fsr::Fsr, String>>,
    /// FXAA for presented frames (made on first use; Err: not available on
    /// this GPU).
    fxaa: Option<Result<super::fxaa::Fxaa, String>>,
    /// Colour clears with a channel mask (masked_clear.rs; made on first
    /// use, Err: could not be made).
    masked_clear: Option<Result<super::masked_clear::MaskedClear, String>>,
    /// Dynamic state already set in the recording command buffer.
    pub dyn_cache: super::draw::DynCache,
    /// Lists `descriptors` fills on every draw, kept to skip allocating.
    pub(crate) descriptor_scratch: super::draw::DescriptorScratch,
    /// Draws recorded since the last submission (see draw()).
    pub chunk_draws: u32,
    /// Draws this frame (about: counted on this thread), for a title's
    /// smaller pieces in busy frames (see draw()).
    pub frame_draws: u32,
    /// The frame before's count.
    pub last_frame_draws: u32,
    /// The frame (presents so far) and the draw-count submissions made in
    /// it, for the larger later pieces on Linux (see draw()).
    pub chunk_frame: (u64, u32),
    /// SWRC_GPUPROF: GPU time per render pass, and the draw count when the
    /// current pass began.
    pub(super) gpuprof: Option<super::gpuprof::GpuProf>,
    /// Occlusion tests read back for render conditions (enable_occlusion).
    occlusion: Option<super::occlusion::Occlusion>,
    /// Time and samples the title has reported (counters.rs), if it is told
    /// the GPU's own.
    counters: Option<super::counters::Counters>,
    pass_draws: u32,
    /// Readback buffers for reuse, by size.
    readbacks: Vec<(u64, Staging)>,
    /// Image regions copied for guest memory, written there by `flush_reads`.
    pending_reads: Vec<PendingRead>,
    /// Pool base -> its GPU copy (None: could not be made).
    mirrors: crate::fasthash::FastMap<u64, Option<Mirror>>,
    /// Shared GPU memory blocks the smaller mirrors are placed in.
    mirror_blocks: Vec<MirrorBlock>,
    /// Storage buffers kept in GPU memory (set_resident_storage), by guest range.
    resident: std::collections::HashMap<(u64, u64), Resident>,
    /// GPU-side copies of the buffers the GPU writes (side_writes.rs).
    side: side_writes::SideWrites,
    /// The CPU-written images' spans as of the last poll (`poll_writes`).
    poll_cache: PollCache,
    /// Pool pages written by the GPU before the pool was mirrored.
    gpu_written: Vec<(u64, u64)>,
    /// (address, size) -> mirror version when the range was last all valid.
    ranges: crate::fasthash::FastMap<(u64, u64), u64>,
    /// (pool base, first page, page count) copies waiting for a pass break.
    pending: Vec<(u64, usize, usize)>,
    /// Guest memory as of the last poll (for copies at pass breaks).
    mem_view: Option<GuestMemory>,
    /// Freed once the slot's submission completes.
    transient: [Vec<Staging>; SLOTS],
    /// GPU memory a compute dispatch's storage buffers are copied into
    /// (`super::compute_shadow`): buffer, memory, size.
    pub(super) shadow: Option<(vk::Buffer, vk::DeviceMemory, u64)>,
    /// For the dispatch being recorded: guest address -> (buffer, offset,
    /// size) of its copy.
    pub(super) shadow_map: Vec<(u64, vk::Buffer, u64, u64)>,
    /// Finished upload staging buffers by size class (allocating one per
    /// upload was a good part of area-load hitches).
    staging_pool: crate::fasthash::FastMap<u64, Vec<Staging>>,
    staging_pooled: u64,
    /// Each slot's staging blocks (`ARENA_BLOCK`), the last being filled
    /// (`arena_used` bytes), and free ones.
    arena: [Vec<Staging>; SLOTS],
    arena_used: u64,
    arena_free: Vec<Staging>,
    /// Fingerprints of textures uploaded in this submission, being hashed by
    /// the unpack workers (`upload_inner`): set on their images once those
    /// are done (`submit`).
    pending_fps: Vec<(u64, vk::Image, std::sync::Arc<std::sync::Mutex<(u64, Vec<u64>)>>)>,
    /// The title's button-prompt icons uploaded so far, and the prompt
    /// generation they were drawn for (crate::prompts).
    prompt_icons: Vec<u64>,
    prompt_gen: u64,
    retired: [Vec<Image>; SLOTS],
    /// Images set aside when their memory was redefined as another texture:
    /// the game reuses memory for different temporary targets within a frame
    /// (Animal Crossing: ~20 a frame); one shape coming back takes its image
    /// again instead of a new image and an upload. Oldest first, bounded.
    parked: Vec<Image>,
    /// An image couldn't be made since the last `make_room`.
    starved: bool,
    /// Between where `make_room` starts and where it stops.
    making_room: bool,
    /// Bound render targets.
    colors: Vec<Option<u64>>,
    depth: Option<u64>,
    /// What the depth target was when it was bound (`restore_depth`).
    depth_surface: Option<Surface>,
    /// (layer, level) rendered for each colour target, then depth.
    subs: Vec<(u32, u32)>,
    /// Layers a pass renders (gl_Layer picks one): 1, or every layer of
    /// layered targets bound whole (`set_targets_layered`).
    layers: u32,
    /// Inside vkCmdBeginRendering for the bound targets.
    rendering: bool,
    /// The open pass's `target_extent` (asked for by every draw): set when
    /// a pass begins, dropped when it ends or an image is made or replaced.
    pass_extent: Option<vk::Extent2D>,
    /// Copies of colour targets for the draws that sample what they render
    /// into (`super::self_reads`), by image.
    self_copies: std::collections::HashMap<u64, Image>,
    /// Depth copies of colour images sampled with depth comparison
    /// (`compare_view`), by image: the copy, the image it was made from
    /// and that image's `writes` when it was last copied.
    depth_twins: std::collections::HashMap<u64, (Image, vk::Image, u64)>,
    /// Targets the draw being resolved samples in place: the next pass to
    /// begin has them in the feedback loop layout.
    loop_next: Vec<u64>,
    /// Guest ranges written by the buffer updates recorded last, with no
    /// barrier after them yet.
    updates: Vec<(u64, u64)>,
    /// An image was ever made at another scale than 1.
    pub(crate) scaled: bool,
    /// A draw's lists, kept for the next one.
    pub(crate) used_scratch: Vec<u64>,
    pub(crate) vbs_scratch: Vec<(u32, vk::Buffer, u64, u64, u64)>,
    pub(crate) views_scratch: super::draw::Views,
    /// The open pass's targets in that layout.
    loops: Vec<u64>,
    /// The open pass wrote its targets since it began or its last barrier.
    pub(crate) pass_drawn: bool,
    /// The next draw's indirect arguments in guest memory (vk::gpu_indirect)
    /// and the first index they give.
    pub(crate) next_indirect: Option<(u64, u32)>,
    /// With `next_indirect`: several draws, as many as the GPU finds at the
    /// address (first), but no more than the second, their arguments the
    /// third apart (MultiDrawElementsIndirectCount).
    pub(crate) next_multi: Option<(u64, u32, u32)>,
    /// The render area of a draw with no targets bound (its viewport), for
    /// the titles that draw so (vk::empty_targets): the fragment shader
    /// writes storage buffers only.
    pub(crate) empty_extent: Option<vk::Extent2D>,
    /// The open pass has no targets: what its draws wrote to storage
    /// buffers needs a barrier at its end.
    empty_pass: bool,
    /// Images render passes wrote since the last barrier: a later pass that
    /// renders to or samples one needs a barrier first (others do not).
    unsynced: crate::fasthash::FastSet<u64>,
    /// Images sampled since the last barrier: rendering into one of them
    /// waits for those reads first (write after read). AMD GPUs overlap
    /// consecutive passes, so without the wait a pass could overwrite a
    /// texture an earlier pass was still reading (black flashes on a Steam
    /// Deck); NVIDIA happened to run them one after the other.
    sampled: crate::fasthash::FastSet<u64>,
    pub stats: Stats,
    /// Draw resources (pipelines, samplers, transient memory...).
    pub res: super::draw::Resources,
    /// Guest page writes are tracked (MEM_WRITE_WATCH).
    write_tracking: bool,
    /// The second GPU thread, which records the render passes (see
    /// vk::record). None: everything is recorded here, into `cbs`.
    pub(crate) rec: Option<super::record::Recorder>,
    /// Written-page checks before CPU texture comparisons (Linux).
    pub(super) watch: TexWatch,
    /// Copies of geometry kept between submissions (geometry.rs).
    pub(super) geo: super::geometry::GeometryCache,
    geo_on: bool,
    /// With `rec`: the descriptors of the draw being resolved.
    pub(crate) rec_descriptors: Option<super::draw::RecDescriptors>,
    /// With `rec`: this submission's command buffers in order. Some: one
    /// recorded here (the commands between two passes); None: a pass, in
    /// the recording thread's next command buffer.
    segs: Vec<Option<vk::CommandBuffer>>,
    /// The command buffer being recorded here, if one is open.
    seg: Option<vk::CommandBuffer>,
    /// Each slot's command buffers after `cbs[slot]`, and how many this
    /// submission has taken (counting `cbs[slot]`).
    extra: [Vec<vk::CommandBuffer>; SLOTS],
    segs_used: usize,
    /// Each slot's command buffer run first in its submission (new textures'
    /// layouts and texels: `cmd_pre`), and whether it is being recorded.
    pre: [vk::CommandBuffer; SLOTS],
    pre_open: bool,
    /// The recording thread's command buffer of the pass just ended is
    /// still open, and nothing was recorded here since: buffer updates and
    /// barriers go there (`record::tails`).
    rec_tail: bool,
    /// Buffer updates kept back so the render pass goes on (updates.rs).
    pub(super) deferred: super::updates::Deferred,
    pub(super) landing: super::updates::Landing,
    /// Guest ranges (start, end) draws wrote as storage buffers since the
    /// last barrier, with updates kept back (`order_storage`).
    pub(super) storage_written: Vec<(u64, u64)>,
    pub(super) uniform_scratch: Vec<u8>,
    /// Why passes ended (SWRC_PASSLOG=1).
    pub pass_log: super::updates::PassLog,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub submits: u64,
    pub uploads: u64,
    pub downloads: u64,
    pub clears: u64,
    pub copies: u64,
    /// Textures reloaded because the CPU changed them.
    pub reloads: u64,
    /// Render targets taken back from the parked set (memory reused for
    /// another texture and back).
    pub unparked: u64,
    /// Small depth targets cleared as fresh (`super::fresh_depth_clears`).
    pub depth_clears: u64,
    /// Microseconds spent waiting for the GPU at submissions.
    pub wait_us: u64,
    /// Microseconds spent recording draws (host side).
    pub draw_us: u64,
    /// Microseconds polling guest page writes, and loading textures.
    pub poll_us: u64,
    pub upload_us: u64,
    /// Render passes begun and full barriers recorded.
    pub passes: u64,
    pub barriers: u64,
    /// Draws that sampled their own target in place, and copies made for
    /// such draws.
    pub loops: u64,
    pub self_copies: u64,
    /// CPU-texture change checks (no write tracking): checks, bytes
    /// hashed, the checks of textures seen changing before, and changes.
    pub tex_checks: u64,
    pub tex_check_bytes: u64,
    pub tex_checks_dynamic: u64,
    pub tex_changes: u64,
    /// Texture checks skipped because no page of the slice was written.
    pub tex_unwritten: u64,
}

/// A texture slice's written-page state when it was last hashed: the
/// `TexWatch` count and epoch, and the submission count then.
#[derive(Clone, Copy, Default)]
pub struct Watched {
    count: u64,
    epoch: u64,
    submit: u64,
}

/// Linux without full write tracking: a CPU texture's periodic content
/// check first asks the kernel whether any page of what it would hash was
/// written (GuestMemory::texture_pages_written, which watches only the
/// pages asked about), and skips the hash when none was. Pages written are
/// remembered here by number (slots shared modulo the table: a shared slot
/// only costs a needless hash), so a scan for one texture doesn't lose a
/// write for a neighbour sharing a page. Writes the kernel can't see make
/// the hash run as before: GPU writes into guest memory (until their
/// submission has surely completed) and decommitted (zeroed) memory.
/// SWRC_NO_TEXTURE_WATCH=1: off (hash every time, as before).
pub struct TexWatch {
    count: u64,
    /// Memory decommitted before the last scan (memory::decommitted_since):
    /// its pages count as written. The epoch changes when more was than is
    /// remembered; nothing seen before it is trusted.
    decommits: u64,
    epoch: u64,
    /// The count when each page was last seen written.
    cpu: Box<[u64]>,
    /// The latest of `cpu` in each run of 64 slots: a texture or mesh of
    /// many pages is mostly answered from these (looping over every page of
    /// the large ones was 3% of the queue thread on a Steam Deck).
    groups: Box<[u64]>,
    /// Guest ranges the GPU writes (storage buffers, copies into guest
    /// memory) and the last submission that wrote each, kept for
    /// `GPU_HORIZON` submissions. In address order, with the longest
    /// range's length: a check looks only at those that can overlap it (it
    /// went through all of them, thousands, for every texture checked).
    gpu: std::collections::BTreeMap<(u64, u64), u64>,
    gpu_longest: u64,
    /// The size at which `gpu` is next pruned: twice what was left after
    /// the last prune (at least 4096). Pruning at a fixed 4096 went through
    /// the whole map for every write once more than that stayed inside the
    /// horizon (Mario Strikers' matches: 60% of the queue thread).
    gpu_prune_at: usize,
}

/// Submissions a GPU write is remembered for: a slice last hashed longer
/// ago than this is hashed again rather than trusted.
const GPU_HORIZON: u64 = 1024;

const WATCH_SLOTS: usize = 1 << 16;

/// Nanoseconds in written-page scans (debug).
pub static WATCH_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Why hashes were not skipped (debug): unknown, decommit, horizon, CPU write, GPU write.
pub static WHY: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

impl TexWatch {
    pub(super) fn new() -> TexWatch {
        TexWatch {
            count: 1,
            decommits: 0,
            epoch: 0,
            cpu: vec![0; WATCH_SLOTS].into_boxed_slice(),
            groups: vec![0; WATCH_SLOTS / 64].into_boxed_slice(),
            gpu: std::collections::BTreeMap::new(),
            gpu_longest: 0,
            gpu_prune_at: 4096,
        }
    }

    fn pages(addr: u64, len: u64) -> impl Iterator<Item = usize> {
        let page = crate::memory::PAGE;
        let (first, last) = (addr / page, (addr + len.max(1) - 1) / page);
        let n = (last - first + 1).min(WATCH_SLOTS as u64);
        (first..first + n).map(|p| p as usize % WATCH_SLOTS)
    }

    /// Notes the pages of [addr, addr + len) written now (at `count`).
    fn mark(&mut self, addr: u64, len: u64) {
        for i in Self::pages(addr, len) {
            self.cpu[i] = self.count;
            self.groups[i / 64] = self.count;
        }
    }

    /// Whether no page of [addr, addr + len) was seen written after `count`
    /// (`pages(addr, len).all(|i| cpu[i] <= count)`, a run of 64 at a time
    /// where it can).
    fn clean_since(&self, addr: u64, len: u64, count: u64) -> bool {
        let page = crate::memory::PAGE;
        let (first, last) = (addr / page, (addr + len.max(1) - 1) / page);
        let mut left = (last - first + 1).min(WATCH_SLOTS as u64) as usize;
        let mut i = first as usize % WATCH_SLOTS;
        while left > 0 {
            if i % 64 == 0 && left >= 64 && self.groups[i / 64] <= count {
                i = (i + 64) % WATCH_SLOTS;
                left -= 64;
                continue;
            }
            if self.cpu[i] > count {
                return false;
            }
            i = (i + 1) % WATCH_SLOTS;
            left -= 1;
        }
        true
    }

    /// The GPU writes [addr, addr + len) in submission `submit`.
    fn gpu_wrote(&mut self, addr: u64, len: u64, submit: u64) {
        if self.gpu.len() >= self.gpu_prune_at {
            self.gpu.retain(|_, s| *s + GPU_HORIZON > submit);
            self.gpu_longest = self.gpu.keys().map(|k| k.1).max().unwrap_or(0);
            self.gpu_prune_at = (self.gpu.len() * 2).max(4096);
        }
        self.gpu.insert((addr, len), submit);
        self.gpu_longest = self.gpu_longest.max(len);
    }

    /// The GPU writes remembered that may overlap [addr, end): those
    /// starting below `end` and no further below `addr` than the longest.
    fn gpu_near(&self, addr: u64, end: u64) -> std::collections::btree_map::Range<'_, (u64, u64), u64> {
        let from = addr.saturating_sub(self.gpu_longest);
        self.gpu.range((from, 0)..(end.max(from), 0))
    }

    /// Whether an overlapping GPU write may still be in flight. This uses
    /// the same conservative completion horizon as `unwritten`.
    pub(super) fn gpu_write_pending(&self, addr: u64, len: u64, submit: u64) -> bool {
        if len == 0 {
            return false;
        }
        let end = addr.saturating_add(len);
        self.gpu_near(addr, end).any(|(&(a, n), &s)| {
            a < end && addr < a.saturating_add(n) && s.saturating_add(SLOTS as u64 + 1) > submit
        })
    }

    /// Takes in what was decommitted since the last scan. Before each scan:
    /// what is decommitted later shows at the next check.
    fn take_decommits(&mut self) {
        match crate::memory::decommitted_since(&mut self.decommits) {
            Some(r) if r.is_empty() => {}
            Some(ranges) => {
                self.count += 1;
                for (a, e) in ranges {
                    self.mark(a, e - a);
                }
            }
            None => self.epoch += 1,
        }
    }

    /// Scans [addr, addr + len) for written pages, then: whether it is
    /// surely unchanged since `w` (a slice's state at its last hash).
    fn unwritten(&mut self, mem: &GuestMemory, addr: u64, len: u64, w: Option<Watched>, submit: u64) -> bool {
        self.take_decommits();
        let t = std::time::Instant::now();
        let pages = mem.texture_pages_written(addr, len);
        WATCH_NS.fetch_add(t.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        let Some(pages) = pages else {
            self.lost(mem, addr, len);
            return false;
        };
        self.count += 1;
        for p in pages {
            self.mark(p, 1);
        }
        let r = &WHY;
        use std::sync::atomic::Ordering::Relaxed;
        let Some(w) = w.filter(|w| w.count != 0) else {
            r[0].fetch_add(1, Relaxed);
            return false;
        };
        if self.epoch != w.epoch {
            r[1].fetch_add(1, Relaxed);
            return false;
        }
        if submit.saturating_sub(w.submit) >= GPU_HORIZON / 2 {
            r[2].fetch_add(1, Relaxed);
            return false;
        }
        if !self.clean_since(addr, len, w.count) {
            r[3].fetch_add(1, Relaxed);
            return false;
        }
        // GPU writes: only once their submission completed before the hash
        // (a slot is waited for before it is reused, SLOTS submissions on).
        let end = addr + len;
        let ok = self
            .gpu_near(addr, end)
            .all(|(&(a, n), &s)| a + n <= addr || a >= end || s + SLOTS as u64 + 1 <= w.submit);
        if !ok {
            r[4].fetch_add(1, Relaxed);
        }
        ok
    }

    /// A scan of [addr, addr + len) failed, maybe partway: the pages written
    /// in its first part are watched anew and won't be told again, so all of
    /// them count as written. Not when its first page can't be asked about
    /// either: then none was passed. That is every check on Windows, and on a
    /// Steam Deck every check of a texture in a pool moved to the GPU's
    /// memory; marked each time, those pages also made the pages 256 MB
    /// further on (the same slots) look written, and kept meshes there were
    /// copied again.
    fn lost(&mut self, mem: &GuestMemory, addr: u64, len: u64) {
        if mem.texture_pages_written(addr, 1).is_some() {
            self.count += 1;
            self.mark(addr, len);
        }
    }

    /// Asks the kernel which pages of [addr, addr + len) the title wrote
    /// since they were last asked about, and remembers them. None when the
    /// host can't say.
    pub(super) fn scan(&mut self, mem: &GuestMemory, addr: u64, len: u64) -> Option<()> {
        self.take_decommits();
        let Some(pages) = mem.texture_pages_written(addr, len) else {
            self.lost(mem, addr, len);
            return None;
        };
        if !pages.is_empty() {
            self.count += 1;
            for p in pages {
                self.mark(p, 1);
            }
        }
        Some(())
    }

    /// Whether the title had written none of [addr, addr + len) since `seen`
    /// (None: never asked) when its pages were last scanned, and the state
    /// to ask with the next time. For memory the GPU doesn't write.
    pub(super) fn cpu_unwritten(&self, addr: u64, len: u64, seen: Option<(u64, u64)>) -> (bool, (u64, u64)) {
        let ok = seen.is_some_and(|(count, epoch)| epoch == self.epoch && self.clean_since(addr, len, count));
        (ok, (self.count, self.epoch))
    }

    /// The state to keep for a slice hashed now (after `unwritten`).
    fn now(&self, submit: u64) -> Watched {
        Watched {
            count: self.count,
            epoch: self.epoch,
            submit,
        }
    }
}

// The handles are plain values; all use happens under the owner's lock.
unsafe impl Send for Backend {}

impl Backend {
    pub fn new() -> Result<Backend, String> {
        let dev = Device::new()?;
        let d = &dev.device;
        let pool = unsafe {
            d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .queue_family_index(dev.queue_family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|e| format!("vkCreateCommandPool: {e}"))?;
        let cbs = unsafe { d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(SLOTS as u32)) }
            .map_err(|e| format!("vkAllocateCommandBuffers: {e}"))?;
        let fence = || unsafe { d.create_fence(&vk::FenceCreateInfo::default(), None) }.map_err(|e| format!("vkCreateFence: {e}"));
        let mut fences = [vk::Fence::null(); SLOTS];
        for f in &mut fences {
            *f = fence()?;
        }
        let mut ty = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(0);
        let timeline = unsafe { d.create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut ty), None) }
            .ok()
            .map(|semaphore| {
                Arc::new(Timeline {
                    device: d.clone(),
                    semaphore,
                    pending: Default::default(),
                    cv: Default::default(),
                })
            });
        let res = super::draw::Resources::new(&dev)?;
        if super::trail::wanted() {
            let has_marker = unsafe { dev.instance.enumerate_device_extension_properties(dev.physical) }
                .unwrap_or_default()
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(c"VK_AMD_buffer_marker"));
            super::trail::init(&dev, has_marker.then(|| ash::amd::buffer_marker::Device::new(&dev.instance, &dev.device)));
        }
        let geo_on = cfg!(target_os = "linux") && !dev.import_all && !crate::env_flag!("SWRC_NO_GEOMETRY_CACHE");
        let gpuprof = super::gpuprof::GpuProf::new(d, SLOTS, dev.limits.timestamp_period);
        if let Some(p) = &gpuprof {
            p.calibrate(&dev);
        }
        let bits = unsafe { dev.instance.get_physical_device_queue_family_properties(dev.physical) }
            .get(dev.queue_family as usize)
            .map_or(0, |q| q.timestamp_valid_bits);
        let counters = super::counters::Counters::new(d, SLOTS, dev.limits.timestamp_period, bits, dev.precise_queries);
        // The pass timings of SWRC_GPUPROF are taken in one command buffer.
        let rec = if super::record::threaded() && gpuprof.is_none() {
            match super::record::Recorder::new(&dev, SLOTS) {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("[vk] one GPU thread ({e})");
                    None
                }
            }
        } else {
            None
        };
        Ok(Backend {
            gpuprof,
            occlusion: None,
            counters,
            pass_draws: 0,
            write_tracking: false,
            res,
            dev,
            pool,
            cbs: std::array::from_fn(|i| cbs[i]),
            fences,
            in_flight: [false; SLOTS],
            sent: [0; SLOTS],
            slot: 0,
            recording: false,
            tag: 0,
            tags: [0; SLOTS],
            completed_tag: 0,
            timeline,
            timeline_value: 0,
            images: Default::default(),
            images_gen: 0,
            fsr: None,
            fxaa: None,
            masked_clear: None,
            readbacks: Vec::new(),
            pending_reads: Vec::new(),
            dyn_cache: Default::default(),
            descriptor_scratch: Default::default(),
            chunk_draws: 0,
            frame_draws: 0,
            last_frame_draws: 0,
            chunk_frame: (0, 0),
            mirrors: Default::default(),
            mirror_blocks: Vec::new(),
            resident: Default::default(),
            side: Default::default(),
            poll_cache: PollCache::default(),
            gpu_written: Vec::new(),
            ranges: Default::default(),
            pending: Vec::new(),
            mem_view: None,
            transient: std::array::from_fn(|_| Vec::new()),
            shadow: None,
            shadow_map: Vec::new(),
            staging_pool: Default::default(),
            staging_pooled: 0,
            arena: Default::default(),
            arena_used: 0,
            arena_free: Vec::new(),
            pending_fps: Vec::new(),
            prompt_icons: Vec::new(),
            prompt_gen: crate::prompts::generation(),
            retired: std::array::from_fn(|_| Vec::new()),
            parked: Vec::new(),
            starved: false,
            making_room: false,
            colors: Vec::new(),
            depth: None,
            depth_surface: None,
            subs: Vec::new(),
            layers: 1,
            self_copies: Default::default(),
            depth_twins: Default::default(),
            loop_next: Vec::new(),
            updates: Vec::new(),
            scaled: false,
            used_scratch: Vec::new(),
            vbs_scratch: Vec::new(),
            views_scratch: Default::default(),
            loops: Vec::new(),
            pass_drawn: false,
            next_indirect: None,
            next_multi: None,
            empty_extent: None,
            empty_pass: false,
            unsynced: Default::default(),
            sampled: Default::default(),
            rendering: false,
            pass_extent: None,
            stats: Stats::default(),
            rec,
            watch: TexWatch::new(),
            geo: Default::default(),
            geo_on,
            rec_descriptors: None,
            segs: Vec::new(),
            seg: None,
            extra: Default::default(),
            pre: [vk::CommandBuffer::null(); SLOTS],
            pre_open: false,
            rec_tail: false,
            deferred: Default::default(),
            landing: Default::default(),
            storage_written: Vec::new(),
            uniform_scratch: Vec::new(),
            pass_log: Default::default(),
            segs_used: 0,
        })
    }

    fn d(&self) -> &ash::Device {
        &self.dev.device
    }

    /// The command buffer, recording.
    pub fn cmd(&mut self) -> vk::CommandBuffer {
        self.sync_updates();
        if self.rec.is_some() {
            return self.cmd_between_passes();
        }
        let cb = self.cbs[self.slot];
        if !self.recording {
            unsafe {
                self.d()
                    .reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())
                    .expect("vkResetCommandBuffer");
                self.d()
                    .begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))
                    .expect("vkBeginCommandBuffer");
            }
            self.recording = true;
            self.dyn_cache = Default::default();
            if let Some(p) = self.gpuprof.as_mut() {
                p.begin(&self.dev.device, cb, self.slot);
            }
            if let Some(o) = self.occlusion.as_mut() {
                o.begin(&self.dev.device, cb, self.slot);
            }
            if let Some(c) = self.counters.as_mut() {
                c.begin(cb, self.slot);
            }
        }
        cb
    }

    /// With two GPU threads: the command buffer for commands outside a
    /// render pass, opened if none is. A pass closes it (`close_segment`),
    /// so what is recorded after the pass lands in a new one, after it.
    fn cmd_between_passes(&mut self) -> vk::CommandBuffer {
        if let Some(cb) = self.seg {
            return cb;
        }
        self.rec_tail = false;
        if self.rendering {
            // Nothing records here while a pass is open (its commands go
            // to the other thread); a command recorded now would run after
            // the pass instead of inside it.
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[vk] a command was recorded outside its render pass (two GPU threads)"));
        }
        let s = self.slot;
        let cb = if self.segs_used == 0 {
            self.cbs[s]
        } else {
            if self.extra[s].len() < self.segs_used {
                let cb = unsafe {
                    self.d()
                        .allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1))
                }
                .expect("vkAllocateCommandBuffers");
                self.extra[s].push(cb[0]);
            }
            self.extra[s][self.segs_used - 1]
        };
        self.segs_used += 1;
        unsafe {
            self.d()
                .reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())
                .expect("vkResetCommandBuffer");
            self.d()
                .begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))
                .expect("vkBeginCommandBuffer");
        }
        self.recording = true;
        self.dyn_cache = Default::default();
        self.seg = Some(cb);
        self.segs.push(Some(cb));
        // (A submission that would start with a pass opens one first.)
        if let Some(c) = self.counters.as_mut().filter(|c| c.needs_begin) {
            c.begin(cb, s);
        }
        cb
    }

    /// Ends the command buffer being recorded here (a pass or the
    /// submission follows).
    fn close_segment(&mut self) {
        if let Some(cb) = self.seg.take() {
            unsafe { self.d().end_command_buffer(cb).expect("vkEndCommandBuffer") };
        }
    }

    /// The command buffer that runs first in this submission, opened if it
    /// isn't (`super::pre_uploads`): what is recorded there may not depend
    /// on anything else in the submission (a new image's layout, texels
    /// from staging filled now). It ends with a barrier before the rest.
    fn cmd_pre(&mut self) -> vk::CommandBuffer {
        let s = self.slot;
        if self.pre[s] == vk::CommandBuffer::null() {
            let cb = unsafe { self.d().allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(self.pool).command_buffer_count(1)) }
                .expect("vkAllocateCommandBuffers");
            self.pre[s] = cb[0];
        }
        let cb = self.pre[s];
        if !self.pre_open {
            unsafe {
                self.d()
                    .reset_command_buffer(cb, vk::CommandBufferResetFlags::empty())
                    .expect("vkResetCommandBuffer");
                self.d()
                    .begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))
                    .expect("vkBeginCommandBuffer");
            }
            self.pre_open = true;
            // (Submitted with this submission, whatever else it has.)
            self.recording = true;
        }
        cb
    }

    /// Ends `cmd_pre`'s command buffer, if open, with its barrier.
    fn close_pre(&mut self) -> Option<vk::CommandBuffer> {
        if !std::mem::take(&mut self.pre_open) {
            return None;
        }
        let cb = self.pre[self.slot];
        let all = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
        unsafe {
            self.d().cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&all));
            self.d().end_command_buffer(cb).expect("vkEndCommandBuffer");
        }
        Some(cb)
    }

    /// Whether a new image `key` can be set up in `cmd_pre`.
    fn pre_ok(&self, key: u64) -> bool {
        self.rec.is_some() && super::pre_uploads() && self.images.get(&key).is_some_and(|i| i.scale == 1.0 && !i.depth)
    }

    /// A full memory barrier.
    pub fn barrier(&mut self) {
        self.unsynced.clear();
        self.sampled.clear();
        self.updates.clear();
        self.storage_written.clear();
        self.stats.barriers += 1;
        if self.rec_tail
            && self.seg.is_none()
            && let Some(rec) = self.rec.as_mut()
        {
            rec.push(super::record::Cmd::Barrier);
            return;
        }
        let cb = self.cmd();
        super::record::full_barrier(self.d(), cb);
    }

    /// The barrier after buffer updates (`update_buffer`), if one is due.
    fn sync_updates(&mut self) {
        if !self.updates.is_empty() {
            self.barrier();
        }
    }

    /// Sends what was recorded to the GPU without waiting for it: recording
    /// continues in the other slot, once that slot's previous submission has
    /// completed.
    pub fn submit(&mut self) {
        self.sync_updates();
        self.end_rendering();
        if !self.recording {
            return;
        }
        self.side_flush();
        self.flush_resident();
        self.copy_watched();
        self.end_rendering();
        // (Updates kept back until now, written by `end_rendering`.)
        self.sync_updates();
        // Texture data the workers are still unpacking for this submission.
        crate::stats::span("submit: unpack wait", unpack_pool::wait);
        for (addr, image, fps) in std::mem::take(&mut self.pending_fps) {
            if let Some(img) = self.images.get_mut(&addr)
                && img.image == image
            {
                let (fp, chunks) = std::mem::take(&mut *fps.lock().unwrap());
                img.fingerprint = fp;
                img.chunk_fps = chunks;
            }
        }
        let s = self.slot;
        if self.counters.is_some() {
            let cb = self.cmd();
            let value = self.timeline.as_ref().map_or(0, |_| self.timeline_value + 1);
            // (In line before the completion thread can see the submission.)
            self.counters.as_mut().unwrap().end(cb, s, value);
        }
        self.recording = false;
        self.chunk_draws = 0;
        if let Some(p) = self.gpuprof.as_mut() {
            p.mark(&self.dev.device, self.cbs[s], s, "end".into());
        }
        let t_submit = crate::env_flag!("SWRC_SLOWFRAMES").then(std::time::Instant::now);
        let timeline = self.timeline.clone().map(|t| {
            self.timeline_value += 1;
            (t, self.timeline_value, self.tag)
        });
        if let (Some(p), Some((_, v, _))) = (self.gpuprof.as_mut(), timeline.as_ref()) {
            p.values[s] = *v;
        }
        let (queue, fence) = (self.dev.queue, self.fences[s]);
        // (The recording thread ends a pass's command buffer, tail and all,
        // when it hands it over below.)
        self.rec_tail = false;
        let pre = self.close_pre();
        if self.rec.is_some() && super::record::submits_here() {
            self.close_segment();
            self.segs_used = 0;
            let mut segs = std::mem::take(&mut self.segs);
            if let Some(cb) = pre {
                segs.insert(0, Some(cb));
            }
            self.sent[s] = self.rec.as_mut().unwrap().submit(super::record::Submission { segs, queue, fence, timeline });
        } else {
            // Two GPU threads: the passes' command buffers, once the other
            // thread has recorded them all, between the ones recorded here.
            let mut list: Vec<vk::CommandBuffer> = Vec::new();
            if self.rec.is_some() {
                self.close_segment();
                let mut passes = self.rec.as_mut().unwrap().sync().into_iter();
                list.extend(self.segs.drain(..).filter_map(|seg| seg.or_else(|| passes.next())));
                self.segs_used = 0;
            } else {
                unsafe { self.dev.device.end_command_buffer(self.cbs[s]) }.expect("vkEndCommandBuffer");
                list.push(self.cbs[s]);
            }
            if let Some(cb) = pre {
                list.insert(0, cb);
            }
            if let Some(t) = t_submit {
                crate::stats::span_add("submit: vkEndCommandBuffer", t.elapsed().as_nanos() as u64);
            }
            let timeline = timeline.as_ref().map(|(t, value, tag)| (&**t, *value, *tag));
            super::record::submit(&self.dev.device, &list, queue, fence, timeline);
        }
        if let Some(t) = t_submit {
            crate::stats::span_add("submit: end + vkQueueSubmit (total)", t.elapsed().as_nanos() as u64);
        }
        if let Some(o) = self.occlusion.as_mut() {
            o.submitted(s, self.timeline.as_ref().map(|_| self.timeline_value));
            o.poll(&self.dev.device, self.timeline.as_ref().map(|t| t.semaphore));
        }
        self.in_flight[s] = true;
        if self.landing.kept() != 0 {
            self.let_go_landed();
        }
        self.tags[s] = self.tag;
        self.stats.submits += 1;
        // The next slot: wait for its (oldest) submission, then record there.
        let next = (s + 1) % SLOTS;
        crate::stats::span("submit: select slot", || self.res.select_slot(s, next));
        self.slot = next;
        crate::stats::span("submit: finish slot", || self.finish(self.slot));
        if self.stats.submits.is_multiple_of(if self.making_room { 16 } else { 64 }) || self.starved {
            self.make_room();
        }
        if self.stats.submits.is_multiple_of(8) {
            super::room::stop_in_time();
        }
    }

    /// Images are kept by the address of their texture, and a game that
    /// streams its levels leaves those of areas long gone behind: after a
    /// long session Bayonetta 3 had the whole graphics memory full of them,
    /// ran at half speed, and a render target that then couldn't be made
    /// left the picture black. Near the limit, the images unused for the
    /// longest go: textures the CPU wrote (loaded again from guest memory
    /// when used again), and rendered ones whose memory something newer has
    /// taken over. SWRC_NO_MAKE_ROOM=1: off; SWRC_VRAM_MB=N: as if the limit
    /// were N MB.
    fn make_room(&mut self) {
        let starved = std::mem::take(&mut self.starved);
        if crate::env_flag!("SWRC_NO_MAKE_ROOM") {
            return;
        }
        static LIMIT: std::sync::LazyLock<Option<u64>> =
            std::sync::LazyLock::new(|| crate::envs::var("SWRC_VRAM_MB").and_then(|v| v.parse::<u64>().ok()).map(|m| m << 20));
        let vram = self.dev.vram();
        super::room::test_used(vram.map_or(0, |v| v.0));
        let starved = starved | super::room::refused();
        // The kernel's limit where it has one (super::room: a Steam Deck),
        // else the driver's.
        let (usage, start, goal) = match (super::room::levels(), vram) {
            (Some(l), _) => l,
            (None, Some((u, b))) => {
                let b = LIMIT.unwrap_or(b);
                (u, b / 100 * 85, b / 100 * 75)
            }
            (None, None) if starved => (0, u64::MAX, u64::MAX),
            (None, None) => return,
        };
        let taken = usage.saturating_sub(super::target::heap_unused());
        // From `start` on until `goal` is reached, a part at a time: freeing
        // a gigabyte in one go would be a hitch of its own.
        self.making_room = if self.making_room { taken > goal } else { taken >= start };
        if !self.making_room && !starved {
            return;
        }
        let mut want = if starved { taken.saturating_sub(goal).max(256 << 20) } else { taken.saturating_sub(goal).min(128 << 20) };
        // Spare images first (`target::retire`).
        let spared = super::target::spare_bytes();
        if spared > 0 {
            super::target::drop_spares(&self.dev.device);
            want = want.saturating_sub(spared);
        }
        // Staging buffers kept for the next uploads first: made again in no
        // time.
        if super::room::levels().is_some() {
            for st in self.arena_free.drain(..) {
                want = want.saturating_sub(ARENA_BLOCK);
                unsafe {
                    self.dev.device.destroy_buffer(st.buffer, None);
                    self.dev.device.free_memory(st.memory, None);
                }
            }
            for st in self.staging_pool.drain().flat_map(|(_, v)| v) {
                want = want.saturating_sub(st.class);
                unsafe {
                    self.dev.device.destroy_buffer(st.buffer, None);
                    self.dev.device.free_memory(st.memory, None);
                }
            }
            self.staging_pooled = 0;
        }
        // (Submissions: several a frame, so some seconds.)
        let now = self.stats.submits;
        let old = |i: &Image| now.saturating_sub(i.used) > if starved { 60 } else { 600 };
        let bound: Vec<u64> = self.colors.iter().copied().flatten().chain(self.depth).collect();
        let span = |i: &Image| (i.surface.addr, i.surface.addr + i.surface.total_size(i.bpp));
        // The spans of the images in use, to find rendered ones overwritten.
        let mut live: Vec<(u64, u64, u64)> = self.images.values().map(|i| (span(i).0, span(i).1, i.used)).collect();
        live.sort_unstable();
        let longest = live.iter().map(|(s, e, _)| e - s).max().unwrap_or(0);
        let overwritten = |i: &Image| {
            let (s, e) = span(i);
            let from = live.partition_point(|l| l.0 + longest <= s);
            live[from..].iter().take_while(|l| l.0 < e).any(|l| l.1 > s && l.2 > i.used)
        };
        let mut gone: Vec<(u64, u64, u64)> = self
            .images
            .iter()
            .filter(|(k, i)| old(i) && !bound.contains(k) && (!(i.rendered || i.dirty || i.depth) || overwritten(i)))
            .map(|(k, i)| (i.used, *k, i.bytes))
            .collect();
        gone.sort_unstable();
        let (mut n, mut freed) = (0u32, 0u64);
        let slot = self.slot;
        while freed < want
            && let Some(i) = self.parked.iter().position(&old)
        {
            let img = self.parked.remove(i);
            (n, freed) = (n + 1, freed + img.bytes);
            self.retired[slot].push(img);
        }
        want = want.saturating_sub(freed);
        let mut from_images = 0;
        for (_, k, bytes) in gone {
            if from_images >= want {
                break;
            }
            if let Some(img) = self.images.remove(&k) {
                self.images_gen += 1;
                self.retired[slot].push(img);
                from_images += bytes;
                n += 1;
            }
        }
        freed += from_images;
        super::target::heap_trim(&self.dev.device, 2);
        static TOLD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if (n != 0 || starved) && (TOLD.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 5 || crate::env_flag!("SWRC_MEMLOG")) {
            eprintln!(
                "[vk] graphics memory {} MB in use, {} MB wanted{}: {n} images unused for long let go ({} MB)",
                taken >> 20,
                goal >> 20,
                if starved { " and one couldn't be made" } else { "" },
                freed >> 20
            );
        }
    }

    /// Waits for slot `s`'s submission and frees what it used.
    fn finish(&mut self, s: usize) {
        if !self.in_flight[s] {
            return;
        }
        if let Some(r) = self.rec.as_ref().filter(|r| !r.submitted(self.sent[s])) {
            r.wait_submitted();
        }
        let d = &self.dev.device;
        unsafe {
            let t = std::time::Instant::now();
            d.wait_for_fences(&[self.fences[s]], true, u64::MAX).unwrap_or_else(|e| super::fault::lost("vkWaitForFences", e));
            self.stats.wait_us += t.elapsed().as_micros() as u64;
            d.reset_fences(&[self.fences[s]]).expect("vkResetFences");
        }
        if let Some(p) = self.gpuprof.as_mut() {
            p.collect(d, s);
        }
        if let Some(o) = self.occlusion.as_mut() {
            o.collect(d, s);
        }
        if let Some(c) = &self.counters {
            c.finish(s);
        }
        crate::nvn::land_linear_targets();
        self.in_flight[s] = false;
        self.completed_tag = self.completed_tag.max(self.tags[s]);
        for st in std::mem::take(&mut self.arena[s]) {
            if self.arena_free.len() < ARENA_KEEP {
                self.arena_free.push(st);
            } else {
                unsafe {
                    d.destroy_buffer(st.buffer, None);
                    d.free_memory(st.memory, None);
                }
            }
        }
        for st in std::mem::take(&mut self.transient[s]) {
            if st.class != 0 && self.staging_pooled + st.class <= STAGING_POOL_MAX {
                self.staging_pooled += st.class;
                self.staging_pool.entry(st.class).or_default().push(st);
                continue;
            }
            unsafe {
                d.destroy_buffer(st.buffer, None);
                d.free_memory(st.memory, None);
            }
        }
        // (Kept for images of their shape to come; not while memory is
        // wanted.)
        let spare = !self.making_room;
        for img in self.retired[s].drain(..) {
            if spare {
                img.retire(d);
            } else {
                img.destroy(d);
            }
        }
        self.res.reset_slot(d, s, self.slot);
    }

    /// The compute shadow buffer, at least `size` bytes; a smaller one
    /// goes once the submissions using it are done.
    pub(super) fn shadow_buffer(&mut self, size: u64) -> Result<vk::Buffer, String> {
        if let Some((b, _, have)) = self.shadow
            && have >= size
        {
            return Ok(b);
        }
        if let Some((buffer, memory, _)) = self.shadow.take() {
            let s = self.slot;
            self.transient[s].push(Staging { buffer, memory, ptr: std::ptr::null_mut(), class: 0 });
        }
        let size = size.next_power_of_two().max(4 << 20);
        super::room::check(size)?;
        let d = &self.dev.device;
        let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None) }.map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let made = self
            .dev
            .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or_else(|| "no GPU memory type".to_string())
            .and_then(|mt| {
                unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }
                    .map_err(|e| format!("vkAllocateMemory: {e}"))
            })
            .and_then(|memory| match unsafe { d.bind_buffer_memory(buffer, memory, 0) } {
                Ok(()) => Ok(memory),
                Err(e) => {
                    unsafe { d.free_memory(memory, None) };
                    Err(format!("vkBindBufferMemory: {e}"))
                }
            });
        match made {
            Ok(memory) => {
                self.shadow = Some((buffer, memory, size));
                Ok(buffer)
            }
            Err(e) => {
                unsafe { d.destroy_buffer(buffer, None) };
                Err(e)
            }
        }
    }

    /// Submits what was recorded and waits until the GPU is idle (results
    /// read back by the CPU).
    pub fn wait_idle(&mut self) {
        self.submit();
        for s in 0..SLOTS {
            self.finish(s);
        }
    }

    /// `wait_idle` without the wait: submits what was recorded and frees the
    /// submissions that have completed, in order. True when none is left.
    pub fn finish_done(&mut self) -> bool {
        self.submit();
        for i in 1..=SLOTS {
            let s = (self.slot + i) % SLOTS;
            if !self.in_flight[s] {
                continue;
            }
            if self.rec.as_ref().is_some_and(|r| !r.submitted(self.sent[s])) {
                return false;
            }
            if !unsafe { self.d().get_fence_status(self.fences[s]) }.unwrap_or(true) {
                return false;
            }
            self.finish(s);
        }
        true
    }

    /// An upload staging buffer of at least `size` bytes, reused when one
    /// of its size class is free.
    /// Staging for an upload of `size` bytes: in a shared block of this
    /// submission's (small ones) or a buffer of its own.
    fn upload_space(&mut self, size: u64) -> Result<Space, String> {
        if size > ARENA_MOST || crate::env_flag!("SWRC_NO_STAGING_ARENA") {
            let st = self.upload_staging(size)?;
            return Ok(Space { buffer: st.buffer, ptr: st.ptr, offset: 0, own: Some(st) });
        }
        let s = self.slot;
        // (Copy offsets: a multiple of every texel block size.)
        let at = self.arena_used.next_multiple_of(256);
        if self.arena[s].is_empty() || at + size > ARENA_BLOCK {
            let block = match self.arena_free.pop() {
                Some(b) => b,
                None => self.staging(ARENA_BLOCK, false)?,
            };
            self.arena[s].push(block);
            self.arena_used = size;
            let b = self.arena[s].last().unwrap();
            return Ok(Space { buffer: b.buffer, ptr: b.ptr, offset: 0, own: None });
        }
        self.arena_used = at + size;
        let b = self.arena[s].last().unwrap();
        Ok(Space { buffer: b.buffer, ptr: unsafe { b.ptr.add(at as usize) }, offset: at, own: None })
    }

    fn upload_staging(&mut self, size: u64) -> Result<Staging, String> {
        let class = size.next_power_of_two().max(64 << 10);
        if let Some(st) = self.staging_pool.get_mut(&class).and_then(Vec::pop) {
            self.staging_pooled -= class;
            return Ok(st);
        }
        let mut st = self.staging(class, false)?;
        st.class = class;
        Ok(st)
    }

    fn staging(&self, size: u64, read_back: bool) -> Result<Staging, String> {
        super::room::check(size)?;
        let d = self.d();
        let buffer = unsafe {
            d.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size.max(4))
                    .usage(vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST),
                None,
            )
        }
        .map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let visible = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        let mt = read_back
            .then(|| self.dev.memory_type(req.memory_type_bits, visible | vk::MemoryPropertyFlags::HOST_CACHED))
            .flatten()
            .or_else(|| self.dev.memory_type(req.memory_type_bits, visible))
            .ok_or("no host-visible memory")?;
        let memory = unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }
            .map_err(|e| format!("vkAllocateMemory: {e}"))?;
        unsafe { d.bind_buffer_memory(buffer, memory, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
        let ptr = unsafe { d.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }.map_err(|e| format!("vkMapMemory: {e}"))? as *mut u8;
        Ok(Staging { buffer, memory, ptr, class: 0 })
    }

    /// The image for `s`, created (and loaded from guest memory) on first use.
    /// A surface at the same address with another shape replaces the old one.
    pub fn image(&mut self, mem: &GuestMemory, s: Surface) -> Result<u64, String> {
        // (Looked up twice only to time the slow case: once without.)
        if !crate::env_flag!("SWRC_SLOWFRAMES") || self.images.get(&s.addr).is_some_and(|i| i.surface == s) {
            return self.image_inner(mem, s);
        }
        crate::stats::span("image create/reload", || self.image_inner(mem, s))
    }

    fn image_inner(&mut self, mem: &GuestMemory, s: Surface) -> Result<u64, String> {
        let mut carry: Option<(vk::Image, (u32, u32), f32)> = None;
        let submit = self.stats.submits;
        let tracked = self.write_tracking;
        if let Some(img) = self.images.get_mut(&s.addr) {
            img.used = submit;
            if img.surface == s || (img.cube_compatible && img.surface.same_texels(&s)) || img.surface.same_layer(&s) {
                // A texture the CPU writes (not the GPU): reload it when its
                // memory changed. With page write tracking that is known
                // exactly (poll_writes); otherwise contents are compared once
                // per submission.
                let mut changed = false;
                if tracked {
                    changed = img.stale && !img.rendered && !img.depth;
                    img.stale = false;
                }
                // Unchanged for long: checked less and less often (each
                // check reads the whole texture; a Steam Deck spent a fifth of
                // its GPU worker on them). A texture ever seen changing is
                // checked every submission.
                let interval = match img.stable {
                    _ if img.dynamic => 1,
                    0..8 => 1,
                    8..64 => 16,
                    _ => 64,
                };
                if !tracked && !img.rendered && !img.depth && img.checked != submit && submit.wrapping_sub(img.checked) >= interval {
                    img.checked = submit;
                    let size = s.total_size(img.bpp) as usize;
                    if mem.is_mapped(s.addr, size as u64) {
                        // Mapped guest memory, read in place.
                        let bytes = unsafe { std::slice::from_raw_parts(mem.host_base().add(s.addr as usize), size) };
                        self.stats.tex_checks += 1;
                        self.stats.tex_checks_dynamic += img.dynamic as u64;
                        let full = super::target::full_compare_bytes();
                        // The slices hashed: one (whole, or the next slice in
                        // turn) or, reinitialised, every one.
                        let slices = img.chunk_fps.len().max(1);
                        if img.watch.len() != slices {
                            img.watch = vec![Watched::default(); slices];
                        }
                        // A large texture that changes (a font atlas gaining
                        // glyphs): every slice each check, each hashed only
                        // when written (else a new glyph in a slice not in
                        // turn was missing from the draw that first used it;
                        // letters went missing on Linux).
                        let every = !img.chunk_fps.is_empty() && !img.verify && img.dynamic;
                        let (first, n) = if img.chunk_fps.is_empty() || img.verify {
                            (0, slices)
                        } else if every {
                            (0, 0)
                        } else {
                            (img.chunk_next % slices, 1)
                        };
                        if every {
                            for i in 0..slices {
                                let at = (i * full).min(size);
                                let len = full.min(size - at);
                                if self.watch.unwritten(mem, s.addr + at as u64, len as u64, Some(img.watch[i]), submit) {
                                    img.watch[i] = self.watch.now(submit);
                                    self.stats.tex_unwritten += 1;
                                    continue;
                                }
                                self.stats.tex_check_bytes += len as u64;
                                img.watch[i] = self.watch.now(submit);
                                if super::target::chunk_fingerprint(bytes, i) != img.chunk_fps[i] {
                                    changed = true;
                                    break;
                                }
                            }
                        } else {
                            let at = (first * full).min(size);
                            let len = if n == slices { size - at } else { full.min(size - at) };
                            let skip = !img.verify && self.watch.unwritten(mem, s.addr + at as u64, len as u64, Some(img.watch[first]), submit);
                            if skip {
                                // Unchanged up to now, as if hashed now.
                                img.watch[first] = self.watch.now(submit);
                                self.stats.tex_unwritten += 1;
                                if !img.chunk_fps.is_empty() {
                                    img.chunk_next = first + 1;
                                }
                            } else {
                                if img.verify {
                                    // (The scan above was skipped.)
                                    let _ = self.watch.unwritten(mem, s.addr, size as u64, None, submit);
                                }
                                self.stats.tex_check_bytes += len as u64;
                                let w = self.watch.now(submit);
                                img.watch[first..first + n].fill(w);
                                if img.chunk_fps.is_empty() {
                                    let fp = super::target::fingerprint(bytes);
                                    changed = fp != img.fingerprint;
                                } else if img.verify {
                                    // Reinitialised: every slice at once.
                                    changed = super::target::chunk_fingerprints(bytes) != img.chunk_fps;
                                } else {
                                    // Large: one slice per check, in turn.
                                    let i = first;
                                    img.chunk_next = i + 1;
                                    changed = super::target::chunk_fingerprint(bytes, i) != img.chunk_fps[i];
                                }
                            }
                        }
                        self.stats.tex_changes += changed as u64;
                        img.stable = if changed { 0 } else { img.stable.saturating_add(1) };
                        // A new texture in reinitialised memory is not one
                        // that keeps changing.
                        img.dynamic |= changed && !img.verify;
                        img.verify = false;
                    }
                }
                // SWRC_TEXMISS=1 (debug): every CPU texture hashed in full once
                // per submission; a change the checks above missed is logged.
                if crate::env_flag!("SWRC_TEXMISS") && !img.rendered && !img.depth {
                    static SEEN: std::sync::Mutex<Option<std::collections::HashMap<u64, (u64, u64)>>> = std::sync::Mutex::new(None);
                    let size = s.total_size(img.bpp) as usize;
                    if mem.is_mapped(s.addr, size as u64) {
                        let mut g = SEEN.lock().unwrap();
                        let m = g.get_or_insert_with(Default::default);
                        let e = m.entry(s.addr).or_insert((u64::MAX, 0));
                        if e.0 != submit {
                            let bytes = unsafe { std::slice::from_raw_parts(mem.host_base().add(s.addr as usize), size) };
                            // Every byte (fingerprint samples a large texture).
                            let fp = super::target::chunk_fingerprints(bytes).iter().fold(0u64, |h, c| h.rotate_left(7) ^ c);
                            if !changed && e.0 != u64::MAX && fp != e.1 {
                                eprintln!(
                                    "[vk] texmiss 0x{:x} {}x{} {:?} ({size} bytes): changed unseen (tracked {tracked}, stable {}, dynamic {}, slices {}, checked {} at submit {submit})",
                                    s.addr, s.width, s.height, img.format, img.stable, img.dynamic, img.chunk_fps.len(), img.checked
                                );
                            }
                            if changed && size >= 1 << 20 {
                                eprintln!("[vk] texreload 0x{:x} {}x{} at submit {submit}", s.addr, s.width, s.height);
                            }
                            *e = (submit, fp);
                        }
                    }
                }
                // SWRC_RELOAD_ADDR=hex[,hex]: those CPU textures re-uploaded each submission (debug).
                static RELOAD_ADDRS: std::sync::LazyLock<Vec<u64>> = std::sync::LazyLock::new(|| {
                    crate::envs::var("SWRC_RELOAD_ADDR")
                        .map(|v| v.split(',').filter_map(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).collect())
                        .unwrap_or_default()
                });
                if !changed && !img.rendered && !img.depth && RELOAD_ADDRS.contains(&s.addr) {
                    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
                    if LAST.swap(submit, std::sync::atomic::Ordering::Relaxed) != submit {
                        changed = true;
                    }
                }
                // SWRC_RELOAD_ALL=1: every CPU texture re-uploaded each submission (comparing).
                if !img.rendered && !img.depth && img.checked != submit && crate::env_flag!("SWRC_RELOAD_ALL") {
                    img.checked = submit;
                    changed = true;
                }
                if changed {
                    self.upload(mem, s.addr)?;
                    self.stats.reloads += 1;
                }
                return Ok(s.addr);
            }
            if crate::env_flag!("SWRC_SAMPLE") {
                eprintln!("[vk] surface 0x{:x} redefined (dirty {}): {:?} -> {:?}", s.addr, img.dirty, img.surface, s);
            }
            if img.rendered && img.surface.aliases(&s) && super::format_aliases() {
                return self.reformat(s);
            }
            // (First, while a pass's targets can still be found.)
            self.end_rendering();
            self.images_gen += 1;
            let old = self.images.remove(&s.addr).unwrap();
            self.pass_extent = None;
            // Dynamic resolution (super::view_carry): the target's newer
            // texels, copied into the smaller texture made or unparked below.
            if super::view_carry()
                && old.dirty
                && old.rendered
                && !old.depth
                && old.surface.kind == Kind::Tex2D
                && s.kind == Kind::Tex2D
                && old.surface.format == s.format
                && old.surface.layer_count() == 1
                && s.layer_count() == 1
                && s.width <= old.surface.width
                && s.height <= old.surface.height
            {
                carry = Some((old.image, old.dims(0), old.scale));
            }
            // Rendered targets are parked (their contents were the GPU's
            // anyway); CPU-written textures are retired as before.
            if (old.rendered || old.depth) && !crate::env_flag!("SWRC_NO_PARK") {
                self.parked.push(old);
                // SWRC_PARKED=N: how many parked targets are kept (comparing).
                static MAX_PARKED: std::sync::LazyLock<usize> =
                    std::sync::LazyLock::new(|| crate::envs::var("SWRC_PARKED").and_then(|v| v.parse().ok()).unwrap_or(64));
                if self.parked.len() > *MAX_PARKED {
                    let gone = self.parked.remove(0);
                    self.retired[self.slot].push(gone);
                }
            } else {
                self.retired[self.slot].push(old);
            }
            if let Some(i) = self.parked.iter().position(|p| p.surface == s) {
                let mut img = self.parked.remove(i);
                img.used = submit;
                self.images_gen += 1;
                self.images.insert(s.addr, img);
                self.pass_extent = None;
                self.stats.unparked += 1;
                if let Some(c) = carry {
                    self.carry_corner(c, s.addr);
                }
                self.clear_fresh_depth(s.addr);
                return Ok(s.addr);
            }
        }
        if crate::env_flag!("SWRC_SAMPLE") {
            eprintln!("[vk] surface 0x{:x} created: {:?} (parked {})", s.addr, s, self.parked.len());
        }
        let mut img = match Image::new(&self.dev, s) {
            Ok(i) => i,
            Err(e) => {
                // (Out of device memory: room is made at the next submission,
                // and the next draw to use it finds some.) Not for a format
                // with no Vulkan one, which no room helps: Mario Tennis Aces
                // asks for one (NVN 0x97) every frame of a match, and each
                // time textures unused for some frames were let go, to be
                // loaded again at the next menu or scene (hitches on a Deck).
                if super::target::vk_format(s.format).is_some() {
                    self.starved = true;
                }
                return Err(e);
            }
        };
        img.used = submit;
        // A layout transition may not be recorded inside a render pass
        // instance (the image is often first seen by a draw mid-pass). Out
        // of UNDEFINED, RADV initialises the image's compression metadata
        // (DCC, HTILE) in that transition; NVIDIA tolerated it in the pass.
        // A new texture loaded from guest memory: both before everything
        // else in the submission, the pass going on (`cmd_pre`).
        let pre = carry.is_none() && img.scale == 1.0 && !img.depth && self.rec.is_some() && super::pre_uploads();
        let cb = if pre {
            self.cmd_pre()
        } else {
            self.end_pass();
            self.cmd()
        };
        img.transition(&self.dev.device, cb, vk::ImageLayout::GENERAL);
        self.images_gen += 1;
        self.images.insert(s.addr, img);
        self.pass_extent = None;
        self.clear_fresh_depth(s.addr);
        if let Some(c) = carry
            && self.images[&s.addr].scale == c.2
        {
            self.carry_corner(c, s.addr);
        } else if !self.images[&s.addr].depth
            && let Err(e) = if pre { self.upload_pre(mem, s.addr) } else { self.upload(mem, s.addr) }
        {
            // (No room for its staging buffer: not kept without its texels,
            // but made again at its next use.)
            if super::room::levels().is_some()
                && let Some(img) = self.images.remove(&s.addr)
            {
                self.images_gen += 1;
                self.retired[self.slot].push(img);
                self.starved = true;
            }
            return Err(e);
        }
        Ok(s.addr)
    }

    /// A small depth target that just became the image at `key` (made, or
    /// unparked over another shape's memory) cleared to the far plane
    /// (`super::fresh_depth_clears`, per game).
    fn clear_fresh_depth(&mut self, key: u64) {
        if !super::fresh_depth_clears() {
            return;
        }
        let Some(img) = self.images.get(&key) else { return };
        if !img.depth || u64::from(img.surface.width) * u64::from(img.surface.height) > 256 * 256 {
            return;
        }
        let (image, aspect) = (img.image, img.aspect());
        self.end_pass();
        let cb = self.cmd();
        if let Some(img) = self.images.get_mut(&key) {
            img.transition(&self.dev.device, cb, vk::ImageLayout::GENERAL);
            img.writes += 1;
        }
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(aspect)
            .level_count(vk::REMAINING_MIP_LEVELS)
            .layer_count(vk::REMAINING_ARRAY_LAYERS);
        let after = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .image(image)
            .subresource_range(range)];
        unsafe {
            let d = &self.dev.device;
            d.cmd_clear_depth_stencil_image(cb, image, vk::ImageLayout::GENERAL, &vk::ClearDepthStencilValue { depth: 1.0, stencil: 0 }, &[range]);
            d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&after));
        }
        self.stats.depth_clears += 1;
        if crate::env_flag!("SWRC_DEPTHCLEAR_LOG") {
            let s = &self.images[&key].surface;
            eprintln!("[depthclear] frame {} 0x{key:x} {}x{} fmt 0x{:x}", crate::nvn::presents(), s.width, s.height, s.format);
        }
    }

    /// Copies the top-left corner of `src` (an image, its size and scale:
    /// a rendered target just set aside) into image `key`, which is made
    /// the GPU's (see `view_carry`).
    fn carry_corner(&mut self, src: (vk::Image, (u32, u32), f32), key: u64) {
        let Some(dst) = self.images.get(&key) else { return };
        let (dw, dh) = dst.dims(0);
        if dst.scale != src.2 || dst.depth {
            return;
        }
        let (aspect, image) = (dst.aspect(), dst.image);
        let sub = vk::ImageSubresourceLayers::default().aspect_mask(aspect).mip_level(0).layer_count(1);
        let region = vk::ImageCopy::default().src_subresource(sub).dst_subresource(sub).extent(vk::Extent3D {
            width: dw.min(src.1.0),
            height: dh.min(src.1.1),
            depth: 1,
        });
        self.end_pass();
        self.barrier();
        let cb = self.cmd();
        unsafe { self.d().cmd_copy_image(cb, src.0, vk::ImageLayout::GENERAL, image, vk::ImageLayout::GENERAL, &[region]) };
        self.barrier();
        if let Some(i) = self.images.get_mut(&key) {
            if !i.rendered {
                self.images_gen += 1;
            }
            i.rendered = true;
            i.writes += 1;
        }
    }

    /// A view of image `key` as `want` (the shader's sampler type) with the
    /// NVN component swizzle `swizzle` (3 bits per component), if possible.
    /// A storage view of image `key` (None: it was not made for storage).
    pub fn storage_view(&mut self, key: u64, want: vk::ImageViewType, level: u64) -> Option<vk::ImageView> {
        let dev = &self.dev.device;
        let img = self.images.get_mut(&key)?;
        img.storage_view(dev, want, level)
    }

    /// Images a draw or dispatch writes as storage images: the GPU's from
    /// now on (like render targets), and synchronised before their next use.
    pub fn storage_written(&mut self, keys: &[u64]) {
        for k in keys {
            if let Some(img) = self.images.get_mut(k) {
                img.dirty = true;
                if !img.rendered {
                    self.images_gen += 1;
                }
                img.rendered = true;
                img.writes += 1;
            }
        }
        self.unsynced.extend(keys.iter().copied());
    }

    pub fn sample_view(&mut self, key: u64, want: vk::ImageViewType, swizzle: u64) -> Option<vk::ImageView> {
        let dev = &self.dev.device;
        let img = self.images.get_mut(&key)?;
        img.view_as(dev, want, swizzle)
    }

    /// Whether `key` is one of the bound colour targets.
    pub fn renders_to(&self, key: u64) -> bool {
        self.colors.contains(&Some(key))
    }

    /// Whether the draw being resolved, into colour target `key`, may sample
    /// it in place with pipeline `p`'s feedback loop variant (left in
    /// `variant`). Not while that variant is being made: a copy then.
    pub(crate) fn loop_ready(&mut self, key: u64, p: &super::pipeline::Pipeline, variant: &mut Option<vk::Pipeline>) -> bool {
        if !self.dev.feedback_loop {
            return false;
        }
        if variant.is_none() {
            *variant = self.res.pipelines.loop_variant(&self.dev, p);
        }
        if variant.is_none() {
            return false;
        }
        let Some(img) = self.images.get(&key) else { return false };
        if !img.looped && !img.loop_refused {
            // Made again with the usage, once.
            let (addr, scale) = (img.surface.addr, img.scale);
            super::want_loop(addr);
            self.end_pass();
            self.remake(key, scale);
            if let Some(img) = self.images.get_mut(&key) {
                img.loop_refused = !img.looped;
            }
        }
        self.images.get(&key).is_some_and(|i| i.looped)
    }

    /// The next draw samples its own targets `keys` in place: a pass with
    /// them in the feedback loop layout, and a barrier in it when something
    /// was drawn before. (Empty: an ordinary draw, which can be in either
    /// kind of pass.)
    pub(crate) fn enter_loop(&mut self, keys: &[u64]) {
        self.loop_next.clear();
        if keys.is_empty() {
            return;
        }
        self.stats.loops += 1;
        self.loop_next.extend_from_slice(keys);
        if !self.rendering {
            return;
        }
        if !keys.iter().all(|k| self.loops.contains(k)) {
            self.end_pass();
        } else if self.pass_drawn {
            self.pass_drawn = false;
            match self.rec.as_mut() {
                Some(rec) => rec.push(super::record::Cmd::LoopBarrier),
                None => super::draw::loop_barrier(&self.dev.device, self.cbs[self.slot]),
            }
        }
    }

    /// Copies colour target `key` as it is now, for a draw into it that also
    /// samples it (`self_copy_view`).
    pub fn self_copy(&mut self, key: u64) -> Result<(), String> {
        let img = self.images.get(&key).ok_or("no such image")?;
        let (surface, scale) = (img.surface, img.scale);
        self.end_pass();
        if !self.self_copies.get(&key).is_some_and(|c| c.surface == surface && c.scale == scale) {
            let mut new = Image::new_scaled(&self.dev, surface, scale)?;
            let cb = self.cmd();
            new.transition(&self.dev.device, cb, vk::ImageLayout::GENERAL);
            if let Some(old) = self.self_copies.insert(key, new) {
                self.retired[self.slot].push(old);
            }
        }
        self.barrier();
        self.stats.self_copies += 1;
        let cb = self.cmd();
        super::target::copy_all(&self.dev.device, cb, &self.images[&key], &self.self_copies[&key]);
        self.barrier();
        Ok(())
    }

    /// A view as `want` (`sample_view`) of image `key` for a shadow
    /// sampler: of a depth copy of it, where `key` is a colour image whose
    /// format Vulkan can't compare against (`super::depth_twins`). None:
    /// sample the image itself. The copy is made again when `key` was
    /// written since (its `writes`), through a buffer (core Vulkan copies
    /// no colour image into a depth one).
    pub fn compare_view(&mut self, key: u64, want: vk::ImageViewType, swizzle: u64) -> Option<vk::ImageView> {
        if !super::depth_twins() {
            return None;
        }
        let img = self.images.get(&key)?;
        let (twin_format, bpp) = match img.format {
            vk::Format::R16_UNORM => (0x32u32, 2u64),
            vk::Format::R32_SFLOAT => (0x34u32, 4u64),
            _ => return None,
        };
        // (Not while it is a bound target: a copy ends the pass.)
        if img.depth || img.kind == super::target::Kind::Tex3D || self.renders_to(key) || self.depth == Some(key) {
            return None;
        }
        if compares(&self.dev, img.format) || !twins_here(&self.dev) {
            return None;
        }
        let (surface, scale, src, writes, levels) = (img.surface, img.scale, img.image, img.writes, img.levels);
        if !self.depth_twins.get(&key).is_some_and(|t| t.1 == src && t.0.surface.width == surface.width && t.0.levels == levels) {
            let mut s = surface;
            s.format = twin_format;
            let mut new = match Image::new_scaled(&self.dev, s, scale) {
                Ok(n) if n.levels == levels && n.dims(0) == self.images[&key].dims(0) => n,
                Ok(n) => {
                    n.destroy(&self.dev.device);
                    return None;
                }
                Err(e) => {
                    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                    if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                        eprintln!("[vk] no depth copy of 0x{:x} for a shadow sampler: {e}", surface.addr);
                    }
                    return None;
                }
            };
            self.end_pass();
            let cb = self.cmd();
            new.transition(&self.dev.device, cb, vk::ImageLayout::GENERAL);
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
                eprintln!(
                    "[vk] shadow sampler on {:?} 0x{:x} {}x{}x{}: sampled from a depth copy",
                    self.images[&key].format,
                    surface.addr,
                    surface.width,
                    surface.height,
                    surface.layer_count()
                );
            }
            if let Some(old) = self.depth_twins.insert(key, (new, src, u64::MAX)) {
                self.retired[self.slot].push(old.0);
            }
        }
        if self.depth_twins[&key].2 != writes {
            let img = &self.images[&key];
            let layers = img.surface.layer_count();
            let mut colour = Vec::new();
            let mut depth = Vec::new();
            let mut size = 0u64;
            for l in 0..levels {
                let (w, h) = img.dims(l);
                let region = |aspect| {
                    vk::BufferImageCopy::default()
                        .buffer_offset(size)
                        .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(aspect).mip_level(l).layer_count(layers))
                        .image_extent(vk::Extent3D { width: w, height: h, depth: 1 })
                };
                colour.push(region(vk::ImageAspectFlags::COLOR));
                depth.push(region(vk::ImageAspectFlags::DEPTH));
                size += w as u64 * h as u64 * layers as u64 * bpp;
            }
            let src_image = img.image;
            let st = self.staging(size, false).ok()?;
            self.end_pass();
            self.barrier();
            let cb = self.cmd();
            let dst_image = self.depth_twins[&key].0.image;
            unsafe { self.d().cmd_copy_image_to_buffer(cb, src_image, vk::ImageLayout::GENERAL, st.buffer, &colour) };
            self.barrier();
            let cb = self.cmd();
            unsafe { self.d().cmd_copy_buffer_to_image(cb, st.buffer, dst_image, vk::ImageLayout::GENERAL, &depth) };
            self.barrier();
            self.transient[self.slot].push(st);
            self.stats.copies += 1;
            if let Some(t) = self.depth_twins.get_mut(&key) {
                t.2 = writes;
            }
        }
        let dev = &self.dev.device;
        self.depth_twins.get_mut(&key)?.0.view_as(dev, want, swizzle)
    }

    /// Whether shadow samplers stay off colour formats here: depth twins on
    /// for this game (`super::depth_twins`) and made on this GPU.
    pub(crate) fn twins_active(&self) -> bool {
        super::depth_twins() && twins_here(&self.dev)
    }

    /// Whether image `key` may be sampled with depth comparison as it is.
    pub(crate) fn key_compares(&self, key: u64) -> bool {
        self.images.get(&key).is_some_and(|i| compares(&self.dev, i.format))
    }

    /// For the log: image `key`'s format, guest address and size.
    pub(crate) fn image_brief(&self, key: u64) -> Option<(vk::Format, u64, u32, u32)> {
        self.images.get(&key).map(|i| (i.format, i.surface.addr, i.surface.width, i.surface.height))
    }

    /// `sample_view` of the copy `self_copy` made.
    pub fn self_copy_view(&mut self, key: u64, want: vk::ImageViewType, swizzle: u64) -> Option<vk::ImageView> {
        self.self_copies.get_mut(&key)?.view_as(&self.dev.device, want, swizzle)
    }

    /// Marks the CPU-written images whose guest pages were written since the
    /// last poll (the memory pools the GPU reads are watched). Call before
    /// executing each queue submission.
    pub fn poll_writes(&mut self, mem: &GuestMemory) {
        let t = std::time::Instant::now();
        self.poll_writes_inner(mem);
        self.stats.poll_us += t.elapsed().as_micros() as u64;
    }

    fn poll_writes_inner(&mut self, mem: &GuestMemory) {
        self.mem_view = Some(mem.view());
        // Textures (re)initialised over cached CPU-written images: checked
        // in full at their next use (see texture_initialized).
        let (reinit, all) = take_reinitialised();
        let recheck = |img: &mut Image| {
            if !img.rendered && !img.depth {
                img.stable = 0;
                img.checked = u64::MAX;
                img.verify = true;
            }
        };
        if all {
            self.images.values_mut().for_each(recheck);
        } else {
            for addr in reinit {
                if let Some(img) = self.images.get_mut(&addr) {
                    recheck(img);
                }
            }
        }
        // Prompt style or button mapping changed: redraw the icons.
        let generation = crate::prompts::generation();
        if generation != self.prompt_gen {
            self.prompt_gen = generation;
            for addr in self.prompt_icons.clone() {
                if self.images.contains_key(&addr) {
                    let _ = self.upload(mem, addr);
                }
            }
        }
        // Only the memory of CPU-written textures and of mirrored geometry is
        // polled (whole pools can be hundreds of megabytes): their page
        // spans, merged when close.
        let page = crate::memory::PAGE;
        // Close spans are polled together (each poll is a system call). On
        // Linux only touching ones: memory between textures is protected
        // too while polled, and the game's writes there cost a fault each.
        // GPU-side writes: no gaps (pages between textures that the GPU
        // writes aren't touched), and the copies' pages too.
        let side = self.side.on == Some(true);
        let gap = if cfg!(windows) && !side { 0x10_0000 } else { 0 };
        self.poll_cache.refresh(&self.images, self.images_gen, gap);
        let mut spans: Vec<(u64, u64)> = self.poll_cache.spans.clone();
        if side {
            self.side_spans(&mut spans);
        }
        for m in self.mirrors.values().flatten() {
            let mut p = 0;
            while p < m.valid.len() {
                if !m.valid[p] {
                    p += 1;
                    continue;
                }
                let s = p;
                while p < m.valid.len() && m.valid[p] {
                    p += 1;
                }
                spans.push((m.base + s as u64 * page, m.base + p as u64 * page));
            }
        }
        let merged = merge_spans(spans, gap);
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for (base, end) in merged {
            let size = end - base;
            let Some(pages) = mem.written_pages(base, size) else {
                self.write_tracking = false;
                return;
            };
            for p in pages {
                match ranges.last_mut() {
                    Some((_, end)) if *end == p => *end = p + crate::memory::PAGE,
                    _ => ranges.push((p, p + crate::memory::PAGE)),
                }
            }
        }
        self.write_tracking = true;
        if ranges.is_empty() {
            return;
        }
        ranges.sort();
        self.side_written(&ranges);
        // Mirrored geometry the CPU changed is copied again (or, when it
        // keeps changing, read from guest memory).
        for m in self.mirrors.values_mut().flatten() {
            let (mb, me) = (m.base, m.base + m.size);
            let i = ranges.partition_point(|(_, e)| *e <= mb);
            let mut changed = false;
            for (s, e) in ranges[i..].iter().take_while(|(s, _)| *s < me) {
                let (ps, pe) = (((*s).max(mb) - mb) / page, (((*e).min(me)) - mb).div_ceil(page));
                if pe as usize > m.valid.len() {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        eprintln!(
                            "[vk] mirror 0x{mb:x}+{:x}: pages {} but range to page {pe} (write 0x{s:x}..0x{e:x})",
                            m.size,
                            m.valid.len()
                        )
                    });
                }
                for p in ps as usize..(pe as usize).min(m.valid.len()) {
                    if m.valid[p] {
                        m.valid[p] = false;
                        m.changes[p] = m.changes[p].saturating_add(1);
                        if m.changes[p] >= MIRROR_CHANGES {
                            m.direct[p] = true;
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                m.version += 1;
            }
        }
        // The images any written range overlaps.
        let c = &self.poll_cache;
        for &(s, e) in &ranges {
            let mut j = c.images.partition_point(|(start, _, _)| *start < e);
            while j > 0 && c.reach[j - 1] > s {
                j -= 1;
                let (_, end, key) = c.images[j];
                if end > s
                    && let Some(img) = self.images.get_mut(&key)
                {
                    img.stale = true;
                }
            }
        }
    }

    /// Images that have been rendered or copied to.
    pub fn rendered(&self) -> Vec<u64> {
        self.images.iter().filter(|(_, i)| i.rendered && !i.depth).map(|(k, _)| *k).collect()
    }

    /// Debugging: writes every rendered depth image (each layer of level 0,
    /// up to 8) to `dir` as greyscale, stretched between its min and max.
    pub fn dump_depth(&mut self, dir: &std::path::Path) -> usize {
        // Bound and parked (a depth image whose address another texture
        // took over later in the frame: Animal Crossing's scene depth).
        let mut list: Vec<(Surface, vk::Format, vk::Image)> = self
            .images
            .values()
            .filter(|i| i.rendered && i.depth)
            .map(|i| (i.surface, i.format, i.image))
            .collect();
        list.extend(self.parked.iter().filter(|i| i.rendered && i.depth).map(|i| (i.surface, i.format, i.image)));
        let only = super::dump::dump_only();
        list.retain(|(s, _, _)| only.is_empty() || only.contains(&s.addr));
        let mut n = 0;
        for (s, format, image) in list {
            let bpp: u64 = if format == vk::Format::D16_UNORM { 2 } else { 4 };
            for layer in 0..s.layer_count().min(8) {
                let size = s.width as u64 * s.height as u64 * bpp;
                let Ok(st) = self.staging(size, true) else { continue };
                self.end_rendering();
                self.barrier();
                let cb = self.cmd();
                let (base, z) = if s.kind == Kind::Tex3D { (0, layer as i32) } else { (layer, 0) };
                let region = [vk::BufferImageCopy::default()
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::DEPTH)
                            .base_array_layer(base)
                            .layer_count(1),
                    )
                    .image_offset(vk::Offset3D { x: 0, y: 0, z })
                    .image_extent(vk::Extent3D {
                        width: s.width,
                        height: s.height,
                        depth: 1,
                    })];
                unsafe { self.d().cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, st.buffer, &region) };
                self.wait_idle();
                let raw = unsafe { std::slice::from_raw_parts(st.ptr, size as usize) };
                let vals: Vec<f32> = raw
                    .chunks_exact(bpp as usize)
                    .map(|b| match format {
                        vk::Format::D16_UNORM => u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.0,
                        vk::Format::D32_SFLOAT | vk::Format::D32_SFLOAT_S8_UINT => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                        _ => (u32::from_le_bytes([b[0], b[1], b[2], b[3]]) & 0xFF_FFFF) as f32 / 16777215.0,
                    })
                    .collect();
                unsafe {
                    self.d().destroy_buffer(st.buffer, None);
                    self.d().free_memory(st.memory, None);
                }
                // The values themselves too (reading exact depths).
                let raw_name = format!("depth_{:x}_{}x{}_l{layer}.f32", s.addr, s.width, s.height);
                let _ = std::fs::write(dir.join(raw_name), vals.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
                let (lo, hi) = vals.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
                let span = (hi - lo).max(1e-9);
                let rgba: Vec<u8> = vals
                    .iter()
                    .flat_map(|&v| {
                        let g = ((v - lo) / span * 255.0) as u8;
                        [g, g, g, 255]
                    })
                    .collect();
                let rgba = if crate::nvn::origin_upper_left() {
                    rgba
                } else {
                    rgba.chunks_exact(s.width as usize * 4).rev().flatten().copied().collect()
                };
                let f = crate::display::Frame {
                    width: s.width,
                    height: s.height,
                    rgba,
                };
                let name = format!("depth_{:x}_{}x{}_f{:x}_l{layer}_{lo:.4}-{hi:.4}.bmp", s.addr, s.width, s.height, s.format);
                if f.write_bmp(&dir.join(name)).is_ok() {
                    n += 1;
                }
                // The stencil too (one byte a pixel; the picture shows the low
                // three bits as colours), with the raw bytes.
                if matches!(format, vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT) {
                    let size = s.width as u64 * s.height as u64;
                    let Ok(st) = self.staging(size, true) else { continue };
                    let cb = self.cmd();
                    let region = [vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(vk::ImageAspectFlags::STENCIL)
                                .base_array_layer(base)
                                .layer_count(1),
                        )
                        .image_offset(vk::Offset3D { x: 0, y: 0, z })
                        .image_extent(vk::Extent3D {
                            width: s.width,
                            height: s.height,
                            depth: 1,
                        })];
                    unsafe { self.d().cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, st.buffer, &region) };
                    self.wait_idle();
                    let raw = unsafe { std::slice::from_raw_parts(st.ptr, size as usize) }.to_vec();
                    unsafe {
                        self.d().destroy_buffer(st.buffer, None);
                        self.d().free_memory(st.memory, None);
                    }
                    let _ = std::fs::write(dir.join(format!("stencil_{:x}_{}x{}_l{layer}.u8", s.addr, s.width, s.height)), &raw);
                    let rgba: Vec<u8> = raw
                        .iter()
                        .flat_map(|&v| [if v & 1 != 0 { 255 } else { 0 }, if v & 2 != 0 { 255 } else { 0 }, if v & 4 != 0 { 255 } else { 0 }, 255])
                        .collect();
                    let rgba = if crate::nvn::origin_upper_left() {
                        rgba
                    } else {
                        rgba.chunks_exact(s.width as usize * 4).rev().flatten().copied().collect()
                    };
                    let f = crate::display::Frame {
                        width: s.width,
                        height: s.height,
                        rgba,
                    };
                    let _ = f.write_bmp(&dir.join(format!("stencil_{:x}_{}x{}_l{layer}.bmp", s.addr, s.width, s.height)));
                }
            }
        }
        n
    }

    pub fn get(&self, addr: u64) -> Option<&Image> {
        self.images.get(&addr)
    }

    /// Reloads an image from guest memory.
    pub fn upload(&mut self, mem: &GuestMemory, addr: u64) -> Result<(), String> {
        let t = std::time::Instant::now();
        let r = self.upload_inner(mem, addr, None, false);
        self.stats.upload_us += t.elapsed().as_micros() as u64;
        r
    }

    /// As `upload`, for an image made in this submission: recorded in
    /// `cmd_pre` (see `pre_ok`), the pass going on.
    fn upload_pre(&mut self, mem: &GuestMemory, addr: u64) -> Result<(), String> {
        let t = std::time::Instant::now();
        let pre = self.pre_ok(addr);
        let r = self.upload_inner(mem, addr, None, pre);
        self.stats.upload_us += t.elapsed().as_micros() as u64;
        r
    }

    /// As `upload`, when the caller already has level 0 as tightly packed
    /// rows (a movie frame it just packed into guest memory): a texture of
    /// one level and layer takes the rows as they are instead of unpacking
    /// the guest bytes again (Link's Awakening's intro on the Deck spent a
    /// core on that each frame). Otherwise as `upload`.
    pub fn upload_rows(&mut self, mem: &GuestMemory, addr: u64, rows: &[u8]) -> Result<(), String> {
        let t = std::time::Instant::now();
        let r = self.upload_inner(mem, addr, Some(rows), false);
        self.stats.upload_us += t.elapsed().as_micros() as u64;
        r
    }

    /// For a title prompt icon (crate::prompts): its replacement, laid out
    /// as the title stores it. None for any other texture, or when the
    /// title's own icon stays.
    fn prompt_icon(&mut self, addr: u64, s: &super::target::Surface, bpp: u32, guest: &[u8]) -> Option<Vec<u8>> {
        let img = self.images.get(&addr)?;
        // (0x79, 0x87: ASTC 4x4, plain and sRGB.)
        let astc = matches!(s.format, 0x79 | 0x87);
        if !(astc || img.format == vk::Format::BC5_UNORM_BLOCK) || s.width != s.height || !matches!(s.width, 28 | 42 | 60) || img.levels != 1 {
            return None;
        }
        let l0 = s.level(0, 0);
        let size = l0.guest_size(bpp) as usize;
        let icon = crate::prompts::icon_of(guest.get(..size)?)?;
        if !self.prompt_icons.contains(&addr) {
            self.prompt_icons.push(addr);
        }
        let glyph = crate::prompts::glyph_for(icon)?;
        let (red, green) = crate::prompts::draw(glyph, s.width as usize);
        let packed = if astc {
            crate::prompts::astc(&red, &green, s.width as usize)
        } else {
            crate::prompts::bc5(&red, &green, s.width as usize)
        };
        let mut out = guest.to_vec();
        l0.pack(bpp, &packed, &mut out);
        Some(out)
    }

    fn upload_inner(&mut self, mem: &GuestMemory, addr: u64, direct: Option<&[u8]>, pre: bool) -> Result<(), String> {
        if !pre {
            self.end_rendering();
        }
        let (s, bpp) = {
            let img = self.images.get(&addr).ok_or("no such image")?;
            (img.surface, img.bpp)
        };
        let mut total = s.total_size(bpp) as usize;
        // A 3D texture's own layout can be longer (block depth padding).
        if s.kind == super::target::Kind::Tex3D {
            total = total.max(crate::nvn::layout::size_of_3d(s.addr).unwrap_or(0) as usize);
        }
        // Mapped guest memory is read in place (no copy of the texture).
        let copied;
        let guest: &[u8] = if mem.is_mapped(s.addr, total as u64) {
            unsafe { std::slice::from_raw_parts(mem.host_base().add(s.addr as usize), total) }
        } else {
            copied = mem.read_vec(s.addr, total).map_err(|e| format!("reading texture at 0x{:x}: 0x{e:x}", s.addr))?;
            &copied
        };
        // The fingerprint finds CPU changes when pages are not write-tracked.
        // A texture read in place, of 64 KB or more: hashed by the unpack
        // workers with its texels (`pending_fps`; a Steam Deck's GPU thread
        // spent ~70 ms of a scene load's frame hashing ~650 new textures).
        let defer_fp = !self.write_tracking
            && direct.is_none()
            && guest.len() >= 64 << 10
            && s.kind != super::target::Kind::Tex3D
            && mem.is_mapped(s.addr, total as u64)
            && !crate::env_flag!("SWRC_NO_FP_WORKERS");
        let fp = if self.write_tracking || defer_fp { 0 } else { super::target::fingerprint(guest) };
        let chunks = if !self.write_tracking && !defer_fp && guest.len() > super::target::full_compare_bytes() {
            super::target::chunk_fingerprints(guest)
        } else {
            Vec::new()
        };
        let submit = self.stats.submits;
        if let Some(img) = self.images.get_mut(&addr) {
            img.fingerprint = fp;
            img.chunk_fps = chunks;
            img.watch.clear();
            img.checked = submit;
            img.verify = false;
        }
        // A button-prompt icon: drawn for the player's controller instead.
        let swapped;
        let mut guest_owned: Option<()> = None;
        let guest: &[u8] = match self.prompt_icon(addr, &s, bpp, guest) {
            Some(bytes) => {
                swapped = bytes;
                guest_owned = Some(());
                &swapped
            }
            None => guest,
        };
        // A 3D texture with GOBs stacked in Z: put in slice order.
        let sliced;
        let guest: &[u8] = match (s.kind == super::target::Kind::Tex3D)
            .then(|| crate::nvn::layout::slices_of_3d(s.addr, guest))
            .flatten()
        {
            Some(bytes) => {
                sliced = bytes;
                // A copy of our own: the unpack jobs below outlive this
                // function, so they must not borrow it (Pokemon Violet's
                // first 3D textures: the jobs read freed memory).
                guest_owned = Some(());
                &sliced
            }
            None => guest,
        };
        // Every level of every layer, unpacked straight into one staging
        // buffer: (level surface, offset, rows) first, then the bytes.
        let levels = self.images[&addr].levels;
        let aspect = self.images[&addr].aspect();
        // ASTC the GPU lacks: unpacked blocks are decoded to RGBA8.
        let astc = self.images[&addr].astc;
        let bc7 = self.images[&addr].bc7;
        let decoded = |w: u32, h: u32| if bc7 { super::bc7::size(w, h) } else { w as usize * h as usize * 4 };
        let mut jobs = Vec::new();
        let mut regions = Vec::new();
        let mut size = 0usize;
        for layer in 0..s.layer_count() {
            for level in 0..levels {
                // A 3D texture's level `level` has depth >> level slices.
                if s.kind == super::target::Kind::Tex3D && layer >= (s.layer_count() >> level).max(1) {
                    continue;
                }
                let ls = s.level(layer, level);
                let start = (ls.addr - s.addr) as usize;
                if start >= guest.len() {
                    continue;
                }
                let (bw, bh) = ls.blocks();
                let bytes = if astc {
                    decoded(ls.width, ls.height)
                } else {
                    bw as usize * bh as usize * bpp as usize
                };
                jobs.push((ls, start, size, bh));
                let (base, z) = self.images[&addr].slice(layer);
                regions.push(
                    vk::BufferImageCopy::default()
                        .buffer_offset(size as u64)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(aspect)
                                .mip_level(level)
                                .base_array_layer(base)
                                .layer_count(1),
                        )
                        .image_offset(vk::Offset3D { x: 0, y: 0, z })
                        .image_extent(vk::Extent3D {
                            width: ls.width,
                            height: ls.height,
                            depth: 1,
                        }),
                );
                size += bytes;
            }
        }
        let st = self.upload_space(size as u64)?;
        for r in &mut regions {
            r.buffer_offset += st.offset;
        }
        let staging = unsafe { std::slice::from_raw_parts_mut(st.ptr, size) };
        // The caller's rows are level 0 already laid out for the copy.
        if let Some(rows) = direct
            && jobs.len() == 1
            && !astc
            && guest_owned.is_none()
            && rows.len() == size
        {
            staging.copy_from_slice(rows);
            let target = self.guest_sized(addr, false)?;
            let cb = if pre { self.cmd_pre() } else { self.cmd() };
            unsafe { self.d().cmd_copy_buffer_to_image(cb, st.buffer, target, vk::ImageLayout::GENERAL, &regions) };
            self.transient[self.slot].extend(st.own);
            if !pre {
                self.barrier();
            }
            self.from_guest_sized(addr);
            self.stats.uploads += 1;
            return Ok(());
        }
        // Bands of rows across threads for big textures (level loads were
        // a hundred milliseconds when an area streamed in).
        let mut bands: Vec<(super::target::Surface, usize, u32, u32, &mut [u8])> = Vec::new();
        let mut decodes: Vec<(super::target::Surface, usize, &mut [u8], u32, u32)> = Vec::new();
        let mut rest = staging;
        let mut done = 0usize;
        for (ls, start, offset, bh) in jobs {
            if astc {
                let n = decoded(ls.width, ls.height);
                let (_, tail) = std::mem::take(&mut rest).split_at_mut(offset - done);
                let (part, tail) = tail.split_at_mut(n);
                rest = tail;
                done = offset + n;
                // As BC7: in bands of rows that begin a block of both kinds,
                // so that a big texture doesn't hold up a frame on one thread.
                if bc7 {
                    let block_h = super::target::block_dims(s.format).1;
                    let band = super::bc7::band_rows(block_h);
                    let mut part = part;
                    let mut y = 0;
                    while y < ls.height {
                        let h = band.min(ls.height - y);
                        let (out, tail) = std::mem::take(&mut part).split_at_mut(super::bc7::size(ls.width, h));
                        part = tail;
                        decodes.push((ls, start, out, y / block_h, h));
                        y += h;
                    }
                    continue;
                }
                // RGBA8 too: a big texture on one thread held up the
                // submission (Skyward Sword HD's file select).
                let block_h = super::target::block_dims(s.format).1;
                let band = 128u32.next_multiple_of(block_h);
                let mut part = part;
                let mut y = 0;
                while y < ls.height {
                    let h = if crate::env_flag!("SWRC_NO_ASTC_BANDS") { ls.height } else { band.min(ls.height - y) };
                    let (out, tail) = std::mem::take(&mut part).split_at_mut(ls.width as usize * h as usize * 4);
                    part = tail;
                    decodes.push((ls, start, out, y / block_h, h));
                    y += h;
                }
                continue;
            }
            let row = ls.blocks().0 as usize * bpp as usize;
            let (_, tail) = std::mem::take(&mut rest).split_at_mut(offset - done);
            rest = tail;
            done = offset;
            let band_rows = ((256 * 1024) / row.max(1)).max(1) as u32;
            let mut y = 0;
            while y < bh {
                let y1 = (y + band_rows).min(bh);
                let n = (y1 - y) as usize * row;
                let (part, tail) = std::mem::take(&mut rest).split_at_mut(n);
                rest = tail;
                done += n;
                bands.push((ls, start, y, y1, part));
                y = y1;
            }
        }
        // Unpacked by the worker pool while recording goes on; `submit`
        // waits for them (an area load uploads hundreds of textures in one
        // frame, ~70 ms unpacked here one after another). The guest bytes
        // stay valid (mapped guest memory, or a copy shared with the jobs)
        // and so does the staging buffer (freed after the submission).
        let source = if guest_owned.is_some() || !mem.is_mapped(s.addr, total as u64) {
            UnpackSource::Owned(std::sync::Arc::new(guest.to_vec()))
        } else {
            UnpackSource::Mapped(guest.as_ptr() as usize, guest.len())
        };
        // (Deferred fingerprint: the unpack jobs start once it is taken, so
        // that texels never predate it and a CPU write between the two is
        // seen at the next check.)
        let defer_fp = defer_fp && guest_owned.is_none();
        let mut later: Vec<unpack_pool::Job> = Vec::new();
        for (ls, start, y0, y1, out) in bands {
            let src = source.clone();
            let out = (out.as_mut_ptr() as usize, out.len());
            let job: unpack_pool::Job = Box::new(move || {
                let guest = src.bytes();
                let out = unsafe { std::slice::from_raw_parts_mut(out.0 as *mut u8, out.1) };
                crate::stats::span("unpack (workers): rows", || ls.unpack_rows(bpp, &guest[start..], y0, y1, out));
            });
            if defer_fp {
                later.push(job);
            } else {
                unpack_pool::spawn(job);
            }
        }
        let (bw, bh) = super::target::block_dims(s.format);
        let srgb = s.format >= 0x79 + 14;
        for (ls, start, out, first, h) in decodes {
            let src = source.clone();
            let out = (out.as_mut_ptr() as usize, out.len());
            let job: unpack_pool::Job = Box::new(move || crate::stats::span("unpack (workers): astc", || {
                let guest = src.bytes();
                let out = unsafe { std::slice::from_raw_parts_mut(out.0 as *mut u8, out.1) };
                let cols = ls.blocks().0;
                let rows = h.div_ceil(bh);
                let mut blocks = vec![0u8; cols as usize * rows as usize * bpp as usize];
                ls.unpack_rows(bpp, &guest[start..], first, first + rows, &mut blocks);
                if bc7 {
                    let mut rgba = vec![0u8; ls.width as usize * h as usize * 4];
                    super::astc::decode_image(&blocks, ls.width, h, bw, bh, srgb, &mut rgba);
                    super::bc7::encode_image(&rgba, ls.width, h, out);
                } else {
                    super::astc::decode_image(&blocks, ls.width, h, bw, bh, srgb, out);
                }
            }));
            if defer_fp {
                later.push(job);
            } else {
                unpack_pool::spawn(job);
            }
        }
        if defer_fp {
            let out = std::sync::Arc::new(std::sync::Mutex::new((0u64, Vec::new())));
            self.pending_fps.push((addr, self.images[&addr].image, out.clone()));
            let src = source.clone();
            unpack_pool::spawn(Box::new(move || {
                let guest = src.bytes();
                let (fp, chunks) = crate::stats::span("unpack (workers): fingerprint", || {
                    (super::target::fingerprint(guest), if guest.len() > super::target::full_compare_bytes() { super::target::chunk_fingerprints(guest) } else { Vec::new() })
                });
                *out.lock().unwrap() = (fp, chunks);
                for job in later {
                    unpack_pool::spawn(job);
                }
            }));
        }
        // A scaled image is loaded at the guest size and blitted up.
        let target = self.guest_sized(addr, false)?;
        let cb = if pre { self.cmd_pre() } else { self.cmd() };
        unsafe { self.d().cmd_copy_buffer_to_image(cb, st.buffer, target, vk::ImageLayout::GENERAL, &regions) };
        self.transient[self.slot].extend(st.own);
        if !pre {
            self.barrier();
        }
        self.from_guest_sized(addr);
        self.stats.uploads += 1;
        Ok(())
    }

    /// Copies a region of image `key` (or, `to_image`, into it) from/to
    /// guest memory at `addr` on the GPU, rows `row_stride` bytes apart (0:
    /// packed). False when that memory is not imported (copy on the CPU).
    #[allow(clippy::too_many_arguments)]
    pub fn copy_guest(
        &mut self,
        mem: &GuestMemory,
        key: u64,
        r: Region,
        level: u32,
        addr: u64,
        row_stride: u64,
        image_stride: u64,
        to_image: bool,
    ) -> Result<bool, String> {
        let Some(img) = self.images.get(&key) else { return Ok(false) };
        let level = level.min(img.levels.saturating_sub(1));
        // A decoded ASTC image no longer has the guest's block layout; nor
        // has 16-bit depth kept as float (target::set_depth16_float).
        if img.astc || (img.surface.format == 0x32 && img.format == vk::Format::D32_SFLOAT) {
            return Ok(false);
        }
        if img.depth && depth_converts(img.surface.format, img.format) {
            // (Out of the image: `read_region`.)
            return if to_image { self.write_depth(mem, key, r, level, addr, row_stride) } else { Ok(false) };
        }
        let (bw, bh) = super::target::block_dims(img.surface.format);
        let bpp = img.bpp as u64;
        let (w, h) = (r.w.max(0) as u32, r.h.max(0) as u32);
        let row_blocks = if row_stride != 0 { row_stride / bpp } else { w.div_ceil(bw) as u64 };
        // Every slice (3D) or layer the region holds, packed one after
        // another: sized for one, a 3D colour table copied in one go
        // (Luigi's Mansion 3, 32 slices) read past the imported range.
        // (SetCopyImageStride: slices that far apart, in whole rows.)
        let rows = h.div_ceil(bh).max(1) as u64;
        let slices = r.d.max(1) as u64;
        let row_bytes = row_blocks * bpp;
        let slice_rows = if image_stride != 0 && slices > 1 {
            if !image_stride.is_multiple_of(row_bytes) || image_stride / row_bytes < rows {
                return Ok(false);
            }
            image_stride / row_bytes
        } else {
            rows
        };
        let size = row_bytes * (slice_rows * (slices - 1) + rows - 1) + w.div_ceil(bw) as u64 * bpp;
        if w == 0 || h == 0 {
            return Ok(true);
        }
        let (kind, aspect) = (img.kind, img.aspect());
        // A mip chain holding the guest's bytes as they are, one layer: see
        // `copy_source`.
        let chain = img.levels > 1
            && img.surface.layer_count() == 1
            && r.d <= 1
            && !img.depth
            && super::target::vk_format(img.surface.format).is_some_and(|(v, _)| v == img.format);
        // (Into guest memory: its pool imported where memory is copied, as
        // for buffer copies.)
        let target = if to_image { self.copy_source(mem, addr, size, chain) } else { self.written_in_place(mem, addr, size) };
        let Some((buf, off)) = target else {
            return Ok(false);
        };
        let copy = vk::BufferImageCopy::default()
            .buffer_offset(off)
            .buffer_row_length(if row_stride != 0 { (row_blocks * bw as u64) as u32 } else { 0 })
            .buffer_image_height(if slice_rows != rows { (slice_rows * bh as u64) as u32 } else { 0 })
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
                    .mip_level(level)
                    .base_array_layer(if kind == Kind::Tex3D { 0 } else { r.z.max(0) as u32 })
                    .layer_count(if kind == Kind::Tex3D { 1 } else { r.d.max(1) as u32 }),
            )
            .image_offset(vk::Offset3D {
                x: r.x,
                y: r.y,
                z: if kind == Kind::Tex3D { r.z.max(0) } else { 0 },
            })
            .image_extent(vk::Extent3D {
                width: w,
                height: h,
                depth: if kind == Kind::Tex3D { r.d.max(1) as u32 } else { 1 },
            });
        if !to_image {
            self.gpu_writes(addr, size);
        }
        self.end_rendering();
        self.barrier();
        let image = self.guest_sized(key, !to_image)?;
        let cb = self.cmd();
        unsafe {
            if to_image {
                self.d().cmd_copy_buffer_to_image(cb, buf, image, vk::ImageLayout::GENERAL, &[copy]);
            } else {
                self.d().cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, buf, &[copy]);
            }
        }
        self.barrier();
        if to_image {
            self.from_guest_sized(key);
        }
        if to_image && let Some(i) = self.images.get_mut(&key) {
            i.dirty = true;
            if !i.rendered {
                self.images_gen += 1;
            }
            i.rendered = true;
            i.writes += 1;
        }
        Ok(true)
    }

    /// The copy of level `level` of a region of depth image `key` (one slice
    /// or layer), for the aspect given, from or to packed rows.
    fn depth_copy(&self, key: u64, r: Region, level: u32, aspect: vk::ImageAspectFlags) -> vk::BufferImageCopy {
        let volume = self.images.get(&key).is_some_and(|i| i.kind == Kind::Tex3D);
        let z = r.z.max(0);
        vk::BufferImageCopy::default()
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(aspect)
                    .mip_level(level)
                    .base_array_layer(if volume { 0 } else { z as u32 })
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D { x: r.x, y: r.y, z: if volume { z } else { 0 } })
            .image_extent(vk::Extent3D { width: r.w as u32, height: r.h as u32, depth: 1 })
    }

    /// `copy_guest` into a depth image whose texels are converted.
    fn write_depth(&mut self, mem: &GuestMemory, key: u64, r: Region, level: u32, addr: u64, row_stride: u64) -> Result<bool, String> {
        let Some(img) = self.images.get(&key) else { return Ok(false) };
        let (guest, host, bpp, both) = (img.surface.format, img.format, img.bpp as u64, img.aspect().contains(vk::ImageAspectFlags::STENCIL));
        if r.d > 1 {
            return Ok(false);
        }
        if r.w <= 0 || r.h <= 0 {
            return Ok(true);
        }
        let (w, h) = (r.w as u64, r.h as u64);
        let stride = if row_stride != 0 { row_stride } else { w * bpp };
        if self.guest_write_pending(addr, stride * (h - 1) + w * bpp) {
            self.wait_idle();
        }
        let (depths, stencils) = (self.staging(w * h * 4, false)?, self.staging(w * h, false)?);
        for y in 0..h {
            let row = mem.read_vec(addr + y * stride, (w * bpp) as usize).map_err(|e| format!("0x{e:x}"))?;
            for (x, t) in row.chunks_exact(bpp as usize).enumerate() {
                let (d, s) = host_depth(guest, host, t);
                let at = y as usize * w as usize + x;
                unsafe {
                    depths.ptr.add(4 * at).copy_from_nonoverlapping(d.as_ptr(), 4);
                    stencils.ptr.add(at).write(s);
                }
            }
        }
        self.end_rendering();
        self.barrier();
        // (Read: the rest of a scaled image stays.)
        let image = self.guest_sized(key, true)?;
        let cb = self.cmd();
        for (st, aspect) in [(&depths, vk::ImageAspectFlags::DEPTH), (&stencils, vk::ImageAspectFlags::STENCIL)] {
            if aspect == vk::ImageAspectFlags::DEPTH || both {
                let copy = self.depth_copy(key, r, level, aspect);
                unsafe { self.d().cmd_copy_buffer_to_image(cb, st.buffer, image, vk::ImageLayout::GENERAL, &[copy]) };
            }
        }
        self.transient[self.slot].extend([depths, stencils]);
        self.barrier();
        self.from_guest_sized(key);
        if let Some(i) = self.images.get_mut(&key) {
            i.dirty = true;
            if !i.rendered {
                self.images_gen += 1;
            }
            i.rendered = true;
            i.writes += 1;
        }
        Ok(true)
    }

    /// Copies a region of image `key` toward guest memory at `addr` (rows
    /// `row_stride` bytes apart, 0: packed) through a buffer of the region's
    /// size; the bytes reach guest memory at `flush_reads`. For guest memory
    /// the GPU can't write in place: reading the whole image back and
    /// converting it for a texel or two took Pokémon Sword/Shield's depth
    /// probes ~14 ms each on a Steam Deck (24 a frame). False when the GPU's
    /// bytes are not the guest's (decoded ASTC, several layers): copied on
    /// the CPU. Depth stored another way than the guest's is converted when
    /// it is there.
    pub fn read_region(&mut self, key: u64, r: Region, level: u32, addr: u64, row_stride: u64) -> Result<bool, String> {
        let Some(img) = self.images.get(&key) else { return Ok(false) };
        let level = level.min(img.levels.saturating_sub(1));
        let f = img.surface.format;
        let same_bytes = super::target::vk_format(f).is_some_and(|(v, _)| v == img.format);
        let converted = img.depth && depth_converts(f, img.format);
        // (Tears of the Kingdom's 16-bit depth kept as a 32-bit float: not
        // the guest's bytes.)
        if img.astc || !(same_bytes || converted) || (f == 0x32 && img.format == vk::Format::D32_SFLOAT) || r.d > 1 {
            return Ok(false);
        }
        let (bw, bh) = super::target::block_dims(f);
        let bpp = img.bpp as u64;
        let (w, h) = (r.w.max(0) as u32, r.h.max(0) as u32);
        if w == 0 || h == 0 {
            return Ok(true);
        }
        let rows = h.div_ceil(bh) as u64;
        let row_bytes = w.div_ceil(bw) as u64 * bpp;
        if row_stride != 0 && (!row_stride.is_multiple_of(bpp) || row_stride < row_bytes) {
            return Ok(false);
        }
        let stride = if row_stride != 0 { row_stride } else { row_bytes };
        if converted {
            let (host, both) = (img.format, img.aspect().contains(vk::ImageAspectFlags::STENCIL));
            let texels = w as u64 * h as u64;
            let st = self.staging(texels * 4, true)?;
            let stencil = if both { Some(self.staging(texels, true)?) } else { None };
            self.end_rendering();
            self.barrier();
            let image = self.guest_sized(key, true)?;
            let cb = self.cmd();
            for (st, aspect) in [(Some(&st), vk::ImageAspectFlags::DEPTH), (stencil.as_ref(), vk::ImageAspectFlags::STENCIL)] {
                let Some(st) = st else { continue };
                let copy = self.depth_copy(key, r, level, aspect);
                unsafe { self.d().cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, st.buffer, &[copy]) };
            }
            self.pending_reads.push(PendingRead {
                st,
                depth: Some(DepthRead { stencil, guest: f, host, width: w as usize }),
                addr,
                rows,
                row_bytes,
                stride,
            });
            return Ok(true);
        }
        let size = stride * (rows - 1) + row_bytes;
        let copy = vk::BufferImageCopy::default()
            .buffer_row_length(if row_stride != 0 { (row_stride / bpp) as u32 * bw } else { 0 })
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(img.aspect())
                    .mip_level(level)
                    .base_array_layer(if img.kind == Kind::Tex3D { 0 } else { r.z.max(0) as u32 })
                    .layer_count(1),
            )
            .image_offset(vk::Offset3D {
                x: r.x,
                y: r.y,
                z: if img.kind == Kind::Tex3D { r.z.max(0) } else { 0 },
            })
            .image_extent(vk::Extent3D { width: w, height: h, depth: 1 });
        let st = self.staging(size, true)?;
        self.end_rendering();
        self.barrier();
        let image = self.guest_sized(key, true)?;
        let cb = self.cmd();
        unsafe { self.d().cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, st.buffer, &[copy]) };
        self.pending_reads.push(PendingRead {
            st,
            depth: None,
            addr,
            rows,
            row_bytes,
            stride,
        });
        Ok(true)
    }

    /// Whether `read_region` copies wait for `flush_reads`.
    pub fn reads_pending(&self) -> bool {
        !self.pending_reads.is_empty()
    }

    /// Waits for the GPU and writes the regions `read_region` copied into
    /// guest memory.
    pub fn flush_reads(&mut self, mem: &mut GuestMemory) -> Result<(), String> {
        if self.pending_reads.is_empty() {
            return Ok(());
        }
        self.wait_idle();
        let mut first_err = None;
        for p in std::mem::take(&mut self.pending_reads) {
            let mut joined = Vec::new();
            for y in 0..p.rows {
                let bytes = if let Some(d) = &p.depth {
                    joined.clear();
                    for at in y as usize * d.width..(y as usize + 1) * d.width {
                        let (z, s) = unsafe { (p.st.ptr.add(4 * at).cast::<[u8; 4]>().read(), d.stencil.as_ref().map_or(0, |s| s.ptr.add(at).read())) };
                        guest_depth(d.guest, d.host, z, s, &mut joined);
                    }
                    &joined[..]
                } else {
                    unsafe { std::slice::from_raw_parts(p.st.ptr.add((y * p.stride) as usize), p.row_bytes as usize) }
                };
                if let Err(e) = mem.write(p.addr + y * p.stride, bytes) {
                    first_err.get_or_insert(format!("buffer at 0x{:x}: 0x{e:x}", p.addr + y * p.stride));
                    break;
                }
            }
            for st in std::iter::once(p.st).chain(p.depth.and_then(|d| d.stencil)) {
                unsafe {
                    self.d().destroy_buffer(st.buffer, None);
                    self.d().free_memory(st.memory, None);
                }
            }
            self.stats.downloads += 1;
        }
        first_err.map_or(Ok(()), Err)
    }

    /// Writes a rendered image back to guest memory (when it changed).
    pub fn download(&mut self, mem: &mut GuestMemory, addr: u64) -> Result<(), String> {
        let Some(img) = self.images.get(&addr) else { return Ok(()) };
        if !img.dirty || img.depth || img.astc {
            return Ok(());
        }
        let (s, bpp) = (img.surface, img.bpp);
        let guest = self.read_back(mem, addr)?.ok_or("no image")?;
        mem.write(s.addr, &guest).map_err(|e| format!("writing texture at 0x{:x}: 0x{e:x}", s.addr))?;
        let _ = bpp;
        self.images.get_mut(&addr).unwrap().dirty = false;
        self.stats.downloads += 1;
        Ok(())
    }

    /// The watched images drawn to since their last copy (WATCHED), copied
    /// toward host memory with this submission.
    fn copy_watched(&mut self) {
        let todo: Vec<u64> = {
            let w = WATCHED.lock().unwrap();
            if w.is_empty() {
                return;
            }
            w.iter()
                .copied()
                .filter(|a| self.images.get(a).is_some_and(|i| i.dirty && !i.depth && !i.astc && i.scale == 1.0))
                .collect()
        };
        if todo.is_empty() || self.timeline.is_none() {
            return;
        }
        if let Some(t) = &self.timeline {
            let _ = LATE_TIMELINE.set(t.clone());
        }
        self.barrier();
        for addr in todo {
            let (s, bpp) = {
                let i = &self.images[&addr];
                (i.surface, i.bpp)
            };
            let size = s.packed_size(bpp);
            let reuse = {
                let mut g = LATE.lock().unwrap();
                // A reader that stopped reading: its old copies go. Counted
                // per image: Breath of the Wild reads some twenty linear
                // targets back, and dropping the oldest copies of all of
                // them lost its 1x1 water colour reads after a load (the
                // copy of one never landed: white water everywhere).
                let (copies, free) = &mut *g;
                let mine = || copies.iter().enumerate().filter(|(_, c)| c.addr == addr);
                if mine().count() >= LATE_PER_IMAGE
                    && let Some(i) = mine().min_by_key(|(_, c)| c.value).map(|(i, _)| i)
                {
                    let c = copies.swap_remove(i);
                    free.push((c.size, c.staging));
                }
                free.iter().position(|(n, _)| *n == size).map(|i| free.swap_remove(i).1)
            };
            let staging = match reuse {
                Some(st) => st,
                None => match self.staging(size, true) {
                    Ok(st) => st,
                    Err(_) => continue,
                },
            };
            let cb = self.cmd();
            let img = &self.images[&addr];
            let region = [buffer_image_copy(img, s.width, s.height)];
            unsafe { self.d().cmd_copy_image_to_buffer(cb, img.image, vk::ImageLayout::GENERAL, staging.buffer, &region) };
            // Drawn to again after this: dirty again, copied again.
            self.images.get_mut(&addr).unwrap().dirty = false;
            self.stats.downloads += 1;
            LATE.lock().unwrap().0.push(LateCopy {
                addr,
                surface: s,
                bpp,
                size,
                staging,
                value: self.timeline_value + 1,
                frame: crate::input::presented(),
            });
        }
    }

    /// The image at `addr` as its bytes would be in guest memory (its
    /// layout), read from the GPU into host memory: guest memory is not
    /// touched (dumps; the memory may hold other data by now).
    pub fn read_back(&mut self, mem: &GuestMemory, addr: u64) -> Result<Option<Vec<u8>>, String> {
        let Some(img) = self.images.get(&addr) else { return Ok(None) };
        if img.depth || img.astc {
            return Ok(None);
        }
        let (s, bpp) = (img.surface, img.bpp);
        let size = s.packed_size(bpp);
        let st = self.staging(size, true)?;
        self.end_rendering();
        self.barrier();
        let source = self.guest_sized(addr, true)?;
        let cb = self.cmd();
        let img = &self.images[&addr];
        let region = [buffer_image_copy(img, s.width, s.height)];
        unsafe { self.d().cmd_copy_image_to_buffer(cb, source, vk::ImageLayout::GENERAL, st.buffer, &region) };
        self.wait_idle();
        let rows = unsafe { std::slice::from_raw_parts(st.ptr, size as usize) };
        let mut guest = mem.read_vec(s.addr, s.guest_size(bpp) as usize).map_err(|e| format!("0x{e:x}"))?;
        s.pack(bpp, rows, &mut guest);
        unsafe {
            self.d().destroy_buffer(st.buffer, None);
            self.d().free_memory(st.memory, None);
        }
        Ok(Some(guest))
    }

    /// Guest range [addr, addr + size) where the GPU can read it without a
    /// copy made for this submission: a pool it shares, or a kept copy.
    pub(super) fn kept(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        if size == 0 || !self.geo_on {
            return None;
        }
        self.res.shared_pool(&self.dev, addr, size).or_else(|| self.kept_geometry(mem, addr, size))
    }

    /// The buffer and offset to read vertex or index data at guest range
    /// [addr, addr + size) from: the pool's GPU copy when it is current,
    /// otherwise guest memory (and the copy is brought up to date before
    /// the next render pass).
    pub fn geometry(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> Result<(vk::Buffer, u64), String> {
        // (Written by the GPU into its copy: read there.)
        if let Some(r) = self.side_buffer(mem, addr, size, false, false) {
            return Ok(r);
        }
        // Copies of geometry are only safe when the game's writes to it are
        // seen (page write tracking): without it (Linux) they went stale and
        // a Steam Deck drew streaks instead of 3D; it's read in place.
        // Copied (no import): a copy made earlier in this slot is reused, as
        // for uniforms (a mesh drawn in several passes was copied each time).
        if size == 0 || crate::env_flag!("SWRC_NO_MIRROR") || !crate::memory::tracks_writes() {
            if let Some(r) = self.kept(mem, addr, size) {
                return Ok(r);
            }
            return self.res.guest_uniform(&self.dev, mem, addr, size);
        }
        let Some((base, psize)) = self.res.pool_at(addr, addr + size) else {
            return self.res.guest(&self.dev, mem, addr, size);
        };
        // A pool freed and made again at the same address with another size
        // (a scene load): its old mirror is the wrong size (Animal Crossing
        // indexed past it on the island). Made again, once the GPU is done
        // with the old one.
        if let Some(Some(old)) = self.mirrors.get(&base)
            && old.size != psize
        {
            self.wait_idle();
            if let Some(Some(old)) = self.mirrors.remove(&base) {
                unsafe { self.d().destroy_buffer(old.buffer, None) };
                match old.sub {
                    Some((b, off, n)) => self.mirror_blocks[b].ranges.free(off, n),
                    None => unsafe { self.d().free_memory(old.memory, None) },
                }
            }
            self.ranges.retain(|(a, _), _| *a < base || *a >= base + psize);
        }
        if !self.mirrors.contains_key(&base) {
            let m = crate::stats::span("mirror create", || self.make_mirror(mem, base, psize));
            self.mirrors.insert(base, m);
        }
        let Some(Some(m)) = self.mirrors.get(&base) else {
            return self.res.guest(&self.dev, mem, addr, size);
        };
        if self.ranges.get(&(addr, size)) == Some(&m.version) {
            return Ok((m.buffer, addr - base));
        }
        let page = crate::memory::PAGE;
        let (p0, p1) = (((addr - base) / page) as usize, ((addr + size - base).div_ceil(page)) as usize);
        if m.direct[p0..p1].iter().any(|d| *d) {
            return self.res.guest(&self.dev, mem, addr, size);
        }
        let invalid: Vec<usize> = (p0..p1).filter(|p| !m.valid[*p]).collect();
        if invalid.is_empty() {
            let (buffer, version) = (m.buffer, m.version);
            self.ranges.insert((addr, size), version);
            return Ok((buffer, addr - base));
        }
        // Runs of pages to copy.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for p in invalid {
            match runs.last_mut() {
                Some((s, n)) if *s + *n == p => *n += 1,
                _ => runs.push((p, 1)),
            }
        }
        for (s, n) in runs {
            self.pending.push((base, s, n));
        }
        if self.rendering {
            return self.res.guest(&self.dev, mem, addr, size);
        }
        crate::stats::span("mirror copy", || self.copy_pending(mem))?;
        let m = self.mirrors[&base].as_ref().unwrap();
        Ok((m.buffer, addr - base))
    }

    /// The GPU copy of storage buffer [addr, addr + size) to bind, if it is
    /// current (set_resident_storage); None: bind guest memory this time.
    pub(super) fn resident_storage(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        if size == 0 || !self.dev.import_all || !resident_storage_on() || !crate::memory::tracks_writes() {
            return None;
        }
        // In an imported pool, or nothing to copy from.
        self.res.guest_in_place(&self.dev, mem, addr, size)?;
        // Within a larger one (bound with other sizes): that one, so that
        // every draw sees the others' writes.
        if !self.resident.contains_key(&(addr, size))
            && let Some(r) = self.resident_reader(addr, size)
        {
            return Some(r);
        }
        if !self.resident.contains_key(&(addr, size)) {
            let d = &self.dev.device;
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC | vk::BufferUsageFlags::TRANSFER_DST;
            let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None) }.ok()?;
            let req = unsafe { d.get_buffer_memory_requirements(buffer) };
            let mt = self.dev.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
            let memory = unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }.ok()?;
            unsafe { d.bind_buffer_memory(buffer, memory, 0) }.ok()?;
            if self.resident.is_empty() {
                eprintln!("[vk] storage buffers are kept in GPU memory (SWRC_NO_RESIDENT_STORAGE=1: off)");
            }
            self.resident.insert(
                (addr, size),
                Resident {
                    buffer,
                    _memory: memory,
                    writes: 0,
                    stale: true,
                    used: false,
                },
            );
        }
        let r = self.resident.get_mut(&(addr, size)).unwrap();
        if !r.stale && !crate::memory::unwritten_since(addr, size, r.writes) {
            r.stale = true;
        }
        if r.stale {
            // Copied in at the end of this submission (no copies inside a
            // render pass); guest memory meanwhile.
            return None;
        }
        r.used = true;
        Some((r.buffer, 0))
    }

    /// A storage buffer the shader only reads: the GPU copy of a buffer
    /// that holds it (`resident_storage`), when there is an up-to-date one,
    /// for what other draws of this submission wrote there (else read in
    /// guest memory, until the copy back at the end of the submission).
    pub(super) fn resident_reader(&mut self, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        if self.resident.is_empty() || size == 0 {
            return None;
        }
        let (&(base, _), r) = self.resident.iter_mut().find(|((b, n), r)| *b <= addr && addr + size <= b + n && !r.stale)?;
        if !crate::memory::unwritten_since(base, size + (addr - base), r.writes) {
            return None;
        }
        r.used = true;
        Some((r.buffer, addr - base))
    }

    /// At the end of a submission: GPU copies of storage buffers used in it
    /// go back to guest memory, stale ones are brought up to date.
    fn flush_resident(&mut self) {
        if self.resident.is_empty() {
            return;
        }
        let todo: Vec<((u64, u64), bool)> = self.resident.iter().filter(|(_, r)| r.used || r.stale).map(|(k, r)| (*k, r.stale)).collect();
        if todo.is_empty() {
            return;
        }
        let Some(mem) = self.mem_view.take() else { return };
        self.barrier();
        let writes = crate::memory::write_count();
        for ((addr, size), stale) in todo {
            let Ok((guest, off)) = self.res.guest_written(&self.dev, &mem, addr, size) else { continue };
            let r = self.resident.get_mut(&(addr, size)).unwrap();
            let buffer = r.buffer;
            if stale {
                r.stale = false;
                r.writes = writes;
            }
            r.used = false;
            let cb = self.cmd();
            unsafe {
                if stale {
                    self.d().cmd_copy_buffer(cb, guest, buffer, &[vk::BufferCopy { src_offset: off, dst_offset: 0, size }]);
                } else {
                    self.d().cmd_copy_buffer(cb, buffer, guest, &[vk::BufferCopy { src_offset: 0, dst_offset: off, size }]);
                }
            }
        }
        self.barrier();
        self.mem_view = Some(mem);
    }

    fn make_mirror(&mut self, mem: &GuestMemory, base: u64, size: u64) -> Option<Mirror> {
        // Only pools the GPU can read in place (imported) are mirrored.
        let (src, _) = self.res.guest(&self.dev, mem, base, size).ok()?;
        self.res.guest_in_place(&self.dev, mem, base, size).filter(|(b, _)| *b == src)?;
        let d = &self.dev.device;
        let usage = vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::INDEX_BUFFER | vk::BufferUsageFlags::TRANSFER_DST;
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None) }.ok()?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let Some(mt) = self.dev.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL) else {
            unsafe { d.destroy_buffer(buffer, None) };
            return None;
        };
        // In a shared block (an allocation each was ~0.4 ms: a hundred
        // in one frame at Skyward Sword HD's file select).
        if req.size <= MIRROR_SUB_MOST
            && !crate::env_flag!("SWRC_NO_MIRROR_BLOCKS")
            && let Some((b, off)) = self.mirror_space(req.size, req.alignment, mt)
        {
            let d = &self.dev.device;
            let memory = self.mirror_blocks[b].memory;
            if unsafe { d.bind_buffer_memory(buffer, memory, off) }.is_err() {
                unsafe { d.destroy_buffer(buffer, None) };
                self.mirror_blocks[b].ranges.free(off, req.size);
                return None;
            }
            return Some(self.new_mirror(base, size, buffer, memory, Some((b, off, req.size))));
        }
        let d = &self.dev.device;
        if super::room::check(req.size).is_err() {
            unsafe { d.destroy_buffer(buffer, None) };
            return None;
        }
        let memory = match unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) } {
            Ok(m) => m,
            Err(_) => {
                unsafe { d.destroy_buffer(buffer, None) };
                return None;
            }
        };
        if unsafe { d.bind_buffer_memory(buffer, memory, 0) }.is_err() {
            unsafe {
                d.destroy_buffer(buffer, None);
                d.free_memory(memory, None);
            }
            return None;
        }
        Some(self.new_mirror(base, size, buffer, memory, None))
    }

    /// Room for `size` bytes at a multiple of `align` in a shared mirror
    /// block of memory type `mt` (a new block when none has it): (block,
    /// offset).
    fn mirror_space(&mut self, size: u64, align: u64, mt: u32) -> Option<(usize, u64)> {
        for (i, b) in self.mirror_blocks.iter_mut().enumerate() {
            if b.type_index == mt
                && let Some(off) = b.ranges.alloc(size, align)
            {
                return Some((i, off));
            }
        }
        super::room::check(MIRROR_BLOCK).ok()?;
        let d = &self.dev.device;
        let memory = unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(MIRROR_BLOCK).memory_type_index(mt), None) }.ok()?;
        let mut ranges = super::suballoc::Ranges::new(MIRROR_BLOCK);
        let off = ranges.alloc(size, align)?;
        self.mirror_blocks.push(MirrorBlock { memory, type_index: mt, ranges });
        Some((self.mirror_blocks.len() - 1, off))
    }

    fn new_mirror(&mut self, base: u64, size: u64, buffer: vk::Buffer, memory: vk::DeviceMemory, sub: Option<(usize, u64, u64)>) -> Mirror {
        let pages = size.div_ceil(crate::memory::PAGE) as usize;
        let mut m = Mirror {
            base,
            size,
            buffer,
            memory,
            sub,
            valid: vec![false; pages],
            changes: vec![0; pages],
            direct: vec![false; pages],
            version: 1,
        };
        // Pages the GPU wrote before.
        for (a, n) in std::mem::take(&mut self.gpu_written) {
            if !Self::mark_direct(&mut m, a, n) {
                self.gpu_written.push((a, n));
            }
        }
        m
    }

    /// Marks the pages of [addr, addr + size) in `m` as read from guest
    /// memory; false when the range is not in `m`.
    fn mark_direct(m: &mut Mirror, addr: u64, size: u64) -> bool {
        if addr >= m.base + m.size || addr + size <= m.base {
            return false;
        }
        let page = crate::memory::PAGE;
        let s = (addr.max(m.base) - m.base) / page;
        let e = ((addr + size).min(m.base + m.size) - m.base).div_ceil(page);
        m.direct[s as usize..e as usize].fill(true);
        m.version += 1;
        true
    }

    /// nvnCommandBufferUpdateUniformBuffer: `data` written at guest `addr`
    /// in GPU order (draws before it read the old contents, draws after the
    /// new), as vkCmdUpdateBuffer into the imported guest memory. Returns
    /// false when the range isn't imported (the caller writes it itself).
    pub fn update_buffer(&mut self, mem: &GuestMemory, addr: u64, data: &[u8]) -> bool {
        let done = self.update_on_gpu(mem, addr, data);
        // The caller writes it now, on the CPU.
        if !done {
            self.settle_for_cpu(addr, data.len() as u64);
        }
        done
    }

    /// Ends the pass, with a barrier: what was drawn so far is done before
    /// the next draw.
    #[track_caller]
    pub(super) fn end_pass_in_order(&mut self) {
        self.end_pass();
        self.barrier();
    }

    /// Before the CPU reads or writes guest range [addr, addr + size) in
    /// command order: updates of it, kept back or on their way to the GPU,
    /// are older, so they must have landed (one landing after the CPU's
    /// write would undo it).
    pub fn settle_for_cpu(&mut self, addr: u64, size: u64) {
        self.take_landed(addr, size);
        if self.deferred.meets(addr, size) || self.landing.meets(addr, size) {
            self.wait_idle();
            self.let_go_landed();
            // Every submission has completed now. (The semaphore's counter
            // may lag its fence a moment on some drivers, WSL's for one,
            // which left a flush "on its way" after the wait.)
            self.landing.done(self.timeline_value);
        }
    }

    #[track_caller]
    fn update_on_gpu(&mut self, mem: &GuestMemory, addr: u64, data: &[u8]) -> bool {
        let n = data.len() & !3;
        if n == 0 || n > 0x1_0000 || !addr.is_multiple_of(4) {
            return false;
        }
        // Where draws read copies of their uniform buffers, taken as they
        // are recorded (super::draw::copy_uniforms on a PC), the update is
        // a write to guest memory now (false: the caller makes it): later
        // draws' copies have it, earlier draws keep theirs. Made on the GPU
        // into memory the copies had been taken from, it never reached them,
        // and draws used constants from some earlier time (Tears of the
        // Kingdom: a HUD shadow quad drawn with a lighting pass's full-screen
        // matrix and colour, a blurred purple blob over the middle of the
        // picture; on its loading screens a blurred band).
        if self.dev.import_all && super::draw::copy_uniforms() && mem.is_mapped(addr, n as u64) {
            return false;
        }
        // (A GPU-side copy holds it: the CPU writes guest memory, the write
        // watch brings the copy up to date.)
        if self.side_cpu_write(mem, addr, n as u64) {
            return false;
        }
        let Some((buf, off)) = self.res.guest_in_place(&self.dev, mem, addr, n as u64) else {
            return false;
        };
        if super::updates::pass_log() {
            self.pass_log.updates += 1;
            self.pass_log.update_bytes += n as u64;
        }
        if super::updates::kept_updates() {
            if self.deferred.noted() + n > super::updates::MAX_NOTED {
                self.flush_updates();
            }
            self.watch.gpu_wrote(addr, n as u64, self.stats.submits);
            self.deferred.add(addr, &data[..n], buf, off);
            return true;
        }
        // Updates in a row share the barriers around them (the one after
        // them is `cmd`'s, before whatever comes next). One that writes the
        // same bytes again starts over.
        let end = addr + n as u64;
        if self.updates.is_empty() || self.updates.iter().any(|&(a, b)| a < end && addr < b) {
            self.end_rendering();
            self.barrier();
        }
        self.watch.gpu_wrote(addr, n as u64, self.stats.submits);
        let mut open = std::mem::take(&mut self.updates);
        if self.rec_tail
            && self.seg.is_none()
            && let Some(rec) = self.rec.as_mut()
        {
            let b0 = rec.batch.bytes.len() as u32;
            rec.batch.bytes.extend_from_slice(&data[..n]);
            rec.push(super::record::Cmd::Update {
                buffer: buf,
                offset: off,
                data: (b0, b0 + n as u32),
            });
        } else {
            let cb = self.cmd();
            unsafe { self.d().cmd_update_buffer(cb, buf, off, &data[..n]) };
        }
        open.push((addr, end));
        self.updates = open;
        true
    }

    /// Writes the updates kept back (updates.rs) to guest memory, after
    /// everything recorded so far and before whatever comes next (`cmd` or
    /// the next pass adds the barrier after them).
    #[track_caller]
    pub(super) fn flush_updates(&mut self) {
        if self.deferred.is_empty() {
            return;
        }
        let kept = std::mem::take(&mut self.deferred);
        self.end_pass();
        self.barrier();
        let pieces = kept.pieces();
        if super::updates::pass_log() {
            self.pass_log.flushes += 1;
            self.pass_log.pieces += pieces.len() as u64;
        }
        let mut all: Vec<u8> = Vec::with_capacity(kept.noted());
        let mut copies: Vec<(vk::Buffer, vk::BufferCopy)> = Vec::with_capacity(pieces.len());
        for (buffer, offset, data) in &pieces {
            let region = vk::BufferCopy::default().src_offset(all.len() as u64).dst_offset(*offset).size(data.len() as u64);
            all.extend_from_slice(data);
            copies.push((*buffer, region));
        }
        let from = self.res.transient(&self.dev, &all);
        let cb = self.cmd();
        match from {
            Ok((from, base)) => {
                for run in copies.chunk_by(|a, b| a.0 == b.0) {
                    let regions: Vec<vk::BufferCopy> = run.iter().map(|(_, r)| vk::BufferCopy { src_offset: base + r.src_offset, ..*r }).collect();
                    unsafe { self.d().cmd_copy_buffer(cb, from, run[0].0, &regions) };
                }
            }
            // (No upload memory left: the bytes go in the command buffer.)
            Err(_) => {
                for (buffer, offset, data) in &pieces {
                    for (i, part) in data.chunks(0x1_0000).enumerate() {
                        unsafe { self.d().cmd_update_buffer(cb, *buffer, offset + i as u64 * 0x1_0000, part) };
                    }
                }
            }
        }
        self.updates = kept.guest_ranges().collect();
        // (In the submission being recorded, the next one made.)
        self.deferred = self.landing.keep(self.timeline_value + 1, kept);
        if self.timeline.is_none() {
            self.landing.done(u64::MAX);
        }
    }

    /// Whether the parts of uniform buffer [addr, addr + size) no kept
    /// update covers can be known to the CPU now: no GPU write to them on
    /// its way but updates flushed before (`updates::Landing`).
    pub(super) fn rest_known(&self, addr: u64, size: u64) -> bool {
        let now = self.stats.submits;
        let known = |a, n| match self.timeline {
            Some(_) => !self.landing.other_pending(a, n, now),
            None => !self.watch.gpu_write_pending(a, n, now),
        };
        self.deferred.gaps(addr, size, known)
    }

    /// Before the CPU reads guest range [addr, addr + size): lets go of the
    /// updates that have landed. (In this order: what is still kept after
    /// this goes over what is read.)
    pub(super) fn take_landed(&mut self, addr: u64, size: u64) {
        if self.landing.meets(addr, size) {
            self.let_go_landed();
        }
    }

    fn let_go_landed(&mut self) {
        if let Some(t) = &self.timeline
            && let Ok(v) = unsafe { t.device.get_semaphore_counter_value(t.semaphore) }
        {
            self.landing.done(v);
        }
    }

    /// A GPU command that writes guest range [addr, addr + size) is recorded
    /// next, outside a pass: after what came before that range's earlier
    /// users and `read` (a range it reads), sharing barriers as
    /// `update_buffer` does.
    fn begin_buffer_write(&mut self, addr: u64, size: u64, read: Option<(u64, u64)>) -> Vec<(u64, u64)> {
        self.flush_updates();
        // (What is read next to an update by the CPU must know of it.)
        if super::updates::kept_updates() {
            self.landing.other(addr, size, self.stats.submits);
        }
        let meets = |&(a, b): &(u64, u64)| a < addr + size && addr < b || read.is_some_and(|(r, n)| a < r + n && r < b);
        if self.updates.is_empty() || self.updates.iter().any(meets) {
            self.end_rendering();
            self.barrier();
        }
        std::mem::take(&mut self.updates)
    }

    /// The imported buffer over [addr, addr + size), for a GPU copy or fill
    /// into it. Where guest memory is copied to the GPU (a Steam Deck) and
    /// the pools the GPU writes are imported (`super::set_import_written`),
    /// the target's pool is imported for it: copied by the CPU instead, at
    /// record time, Final Fantasy Resonance read back a count its compute
    /// shaders had not written yet (-1) and crashed in game code
    /// (guest 0x9653350); SWRC_NO_HOST_IMPORT=1 shows it on a PC. Per game
    /// (`super::set_writes_imported`).
    fn written_in_place(&mut self, mem: &GuestMemory, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        self.side_prepare(addr, size);
        if let Some(r) = self.side_buffer(mem, addr, size, true, false) {
            return Some(r);
        }
        if let Some(r) = self.res.guest_in_place(&self.dev, mem, addr, size) {
            return Some(r);
        }
        if !super::writes_imported() || self.dev.host_memory.is_none() || self.dev.import_all {
            return None;
        }
        let r = self.res.guest_written(&self.dev, mem, addr, size).ok()?;
        self.gpu_writes(addr, size);
        Some(r)
    }

    /// The buffer a GPU copy into an image reads [addr, addr + size) from:
    /// imported guest memory in place, else (per game, where guest memory
    /// is copied: `super::set_writes_imported`; `chain`: a one-layer mip
    /// chain stored as the guest stores it) a copy of it made now. On the
    /// CPU instead, the texels go to guest memory and the whole image is
    /// loaded again from there, losing what only the GPU had put in its
    /// other levels: Final Fantasy Resonance (which fills its streamed
    /// textures' mips one by one) showed red, green and blue garbage on
    /// distant ground, stairs and the horizon, different every run, on a
    /// Steam Deck and with SWRC_NO_HOST_IMPORT=1. (Cube maps, layered
    /// copies and single-level images stay on the CPU path: through here
    /// the hero's colours came out wrong, blue and green.)
    /// SWRC_NO_GPU_UPLOADS=1: off.
    fn copy_source(&mut self, mem: &GuestMemory, addr: u64, size: u64, chain: bool) -> Option<(vk::Buffer, u64)> {
        self.side_prepare(addr, size);
        if let Some(r) = self.side_buffer(mem, addr, size, false, false) {
            return Some(r);
        }
        if let Some(r) = self.res.guest_in_place(&self.dev, mem, addr, size) {
            return Some(r);
        }
        if !chain || !super::writes_imported() || self.dev.import_all || crate::env_flag!("SWRC_NO_GPU_UPLOADS") {
            return None;
        }
        self.res.guest(&self.dev, mem, addr, size).ok()
    }

    /// nvnCommandBufferCopyBufferToBuffer in GPU order (`super::gpu_copies`).
    /// False when the target isn't imported guest memory, or the ranges
    /// meet: the caller copies.
    pub fn copy_buffer(&mut self, mem: &GuestMemory, src: u64, dst: u64, size: u64) -> bool {
        if size == 0 || (src < dst + size && dst < src + size) {
            return false;
        }
        let Some((to, to_off)) = self.written_in_place(mem, dst, size) else { return false };
        self.side_prepare(src, size);
        let from = match self.side_buffer(mem, src, size, false, false) {
            Some(r) => Ok(r),
            None => self.res.guest(&self.dev, mem, src, size),
        };
        let Ok((from, from_off)) = from else { return false };
        let mut open = self.begin_buffer_write(dst, size, Some((src, size)));
        let region = vk::BufferCopy::default().src_offset(from_off).dst_offset(to_off).size(size);
        let cb = self.cmd();
        unsafe { self.d().cmd_copy_buffer(cb, from, to, &[region]) };
        open.push((dst, dst + size));
        self.updates = open;
        true
    }

    /// nvnCommandBufferClearBuffer in GPU order, as `copy_buffer`.
    pub fn fill_buffer(&mut self, mem: &GuestMemory, addr: u64, size: u64, value: u32) -> bool {
        if size == 0 || !size.is_multiple_of(4) || !addr.is_multiple_of(4) {
            return false;
        }
        let Some((buf, off)) = self.written_in_place(mem, addr, size) else { return false };
        let mut open = self.begin_buffer_write(addr, size, None);
        let cb = self.cmd();
        unsafe { self.d().cmd_fill_buffer(cb, buf, off, size, value) };
        open.push((addr, addr + size));
        self.updates = open;
        true
    }

    /// The GPU writes guest range [addr, addr + size) (storage buffers,
    /// copies): geometry there is read from guest memory from now on.
    pub fn gpu_writes(&mut self, addr: u64, size: u64) {
        self.watch.gpu_wrote(addr, size, self.stats.submits);
        if super::updates::kept_updates() {
            self.landing.other(addr, size, self.stats.submits);
        }
        let mut found = false;
        for m in self.mirrors.values_mut().flatten() {
            found |= Self::mark_direct(m, addr, size);
        }
        if !found && self.gpu_written.len() < 4096 {
            self.gpu_written.push((addr, size));
        }
    }

    /// Whether the GPU may still be writing any byte in this guest range.
    pub fn guest_write_pending(&self, addr: u64, size: u64) -> bool {
        self.watch.gpu_write_pending(addr, size, self.stats.submits)
    }

    /// Records the pending page copies into the pools' GPU copies (outside
    /// a render pass).
    fn copy_pending(&mut self, mem: &GuestMemory) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort();
        pending.dedup();
        let page = crate::memory::PAGE;
        if pending.iter().any(|&(base, s, n)| self.deferred.meets(base + s as u64 * page, n as u64 * page)) {
            self.flush_updates();
        }
        let cb = self.cmd();
        for (base, s, n) in pending {
            let Some(Some(m)) = self.mirrors.get(&base) else { continue };
            let (dst, size) = (m.buffer, m.size);
            let Ok((src, off)) = self.res.guest(&self.dev, mem, base, size) else {
                continue;
            };
            let start = s as u64 * page;
            let len = (n as u64 * page).min(size - start);
            unsafe {
                self.dev.device.cmd_copy_buffer(
                    cb,
                    src,
                    dst,
                    &[vk::BufferCopy {
                        src_offset: off + start,
                        dst_offset: start,
                        size: len,
                    }],
                )
            };
            let m = self.mirrors.get_mut(&base).unwrap().as_mut().unwrap();
            m.valid[s..s + n].fill(true);
        }
        self.barrier();
        Ok(())
    }

    /// Starts reading an image's pixels back (as `read_rows`) without
    /// waiting: the copy goes with the next submission (tagged at least
    /// `tag`); the rows can be taken
    /// with `take_staged` once `completed_tag` reaches it. With `crop`
    /// (x, y, w, h as fractions, as `nvn::cmd::crop_frame` takes them; y
    /// counted in the image's rows) only that part is copied: a handheld
    /// Mario Tennis Aces frame is the middle 1280x720 of a 1920x1080 window
    /// texture, and reading all of it back cost the GPU queue thread 10% of
    /// its time on a PC.
    pub fn read_rows_async(&mut self, addr: u64, tag: u64, crop: Option<[f32; 4]>) -> Result<Option<Readback>, String> {
        let Some(img) = self.images.get(&addr) else { return Ok(None) };
        if img.depth || !img.rendered {
            return Ok(None);
        }
        // At the size it is rendered at (a scaled frame is shown sharper).
        let (w, h) = img.dims(0);
        let (x, y, cw, ch) = crop.map_or((0, 0, w, h), |c| crop_rect(w, h, c));
        let s = Surface {
            width: cw,
            height: ch,
            ..img.surface
        };
        let bpp = img.bpp;
        let size = s.packed_size(bpp);
        self.reclaim_readbacks();
        let st = match self.readbacks.iter().position(|(n, _)| *n == size) {
            Some(i) => self.readbacks.swap_remove(i).1,
            None => self.staging(size, true)?,
        };
        self.end_rendering();
        self.barrier();
        let cb = self.cmd();
        let img = &self.images[&addr];
        let region = [buffer_image_copy(img, cw, ch).image_offset(vk::Offset3D { x: x as i32, y: y as i32, z: 0 })];
        unsafe { self.d().cmd_copy_image_to_buffer(cb, img.image, vk::ImageLayout::GENERAL, st.buffer, &region) };
        // Goes to the GPU with the next submission (no wait here).
        self.tag = self.tag.max(tag);
        self.stats.downloads += 1;
        Ok(Some(Readback {
            surface: s,
            size,
            staging: st,
            tag: self.tag,
        }))
    }

    /// Makes FXAA on first use. A failed creation is retained so the error is
    /// logged once and later frames can fall back without trying it again.
    fn ensure_fxaa(&mut self) -> bool {
        if self.fxaa.is_none() {
            let f = super::fxaa::Fxaa::new(&self.dev);
            if let Err(e) = &f {
                eprintln!("swrc: FXAA is not available: {e}");
            }
            self.fxaa = Some(f);
        }
        matches!(self.fxaa, Some(Ok(_)))
    }

    /// Reads image `addr` back after applying FXAA (RGBA8 rows); None when
    /// the image cannot be presented or FXAA is unavailable on this GPU.
    pub fn read_rows_fxaa(&mut self, addr: u64, tag: u64) -> Result<Option<Readback>, String> {
        let Some(img) = self.images.get(&addr) else { return Ok(None) };
        if img.depth || !img.rendered {
            return Ok(None);
        }
        let (w, h) = img.dims(0);
        let (src, surface) = (img.view, img.surface);
        let srgb = format!("{:?}", img.format).contains("SRGB");
        if !self.ensure_fxaa() {
            return Ok(None);
        }
        let size = w as u64 * h as u64 * 4;
        self.reclaim_readbacks();
        let st = match self.readbacks.iter().position(|(n, _)| *n == size) {
            Some(i) => self.readbacks.swap_remove(i).1,
            None => self.staging(size, true)?,
        };
        self.end_rendering();
        self.barrier();
        let cb = self.cmd();
        let Some(Ok(fxaa)) = self.fxaa.as_mut() else { unreachable!() };
        // (It may wait for the whole device.)
        self.rec.iter().for_each(|r| r.wait_submitted());
        let (out, _) = fxaa.run(&self.dev, cb, src, srgb, w, h)?;
        let region = [vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_extent(vk::Extent3D { width: w, height: h, depth: 1 })];
        unsafe { self.d().cmd_copy_image_to_buffer(cb, out, vk::ImageLayout::GENERAL, st.buffer, &region) };
        self.tag = self.tag.max(tag);
        self.stats.downloads += 1;
        Ok(Some(Readback {
            surface: Surface {
                width: w,
                height: h,
                ..surface
            },
            size,
            staging: st,
            tag: self.tag,
        }))
    }

    /// Reads image `addr` back upscaled to `w` x `h` with FSR 1 (RGBA8
    /// rows); None when it can't (not rendered, or no FSR on this GPU).
    pub fn read_rows_fsr(&mut self, addr: u64, w: u32, h: u32, tag: u64) -> Result<Option<Readback>, String> {
        let Some(img) = self.images.get(&addr) else { return Ok(None) };
        if img.depth || !img.rendered {
            return Ok(None);
        }
        let (src_w, src_h) = img.dims(0);
        let (src, surface) = (img.view, img.surface);
        let srgb = format!("{:?}", img.format).contains("SRGB");
        if self.fsr.is_none() {
            let f = super::fsr::Fsr::new(&self.dev);
            if let Err(e) = &f {
                eprintln!("swrc: FSR 1 is not available: {e}");
            }
            self.fsr = Some(f);
        }
        if !matches!(self.fsr, Some(Ok(_))) {
            return Ok(None);
        }
        let size = w as u64 * h as u64 * 4;
        self.reclaim_readbacks();
        let st = match self.readbacks.iter().position(|(n, _)| *n == size) {
            Some(i) => self.readbacks.swap_remove(i).1,
            None => self.staging(size, true)?,
        };
        self.end_rendering();
        self.barrier();
        let cb = self.cmd();
        let (src, srgb) = if crate::graphics::fxaa() && self.ensure_fxaa() {
            let Some(Ok(fxaa)) = self.fxaa.as_mut() else { unreachable!() };
            // (It may wait for the whole device.)
            self.rec.iter().for_each(|r| r.wait_submitted());
            let (_, view) = fxaa.run(&self.dev, cb, src, srgb, src_w, src_h)?;
            (view, false)
        } else {
            (src, srgb)
        };
        let Some(Ok(fsr)) = self.fsr.as_mut() else { unreachable!() };
        // (It may wait for the whole device.)
        self.rec.iter().for_each(|r| r.wait_submitted());
        let out = fsr.run(&self.dev, cb, src, srgb, w, h)?;
        let region = [vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_extent(vk::Extent3D { width: w, height: h, depth: 1 })];
        unsafe { self.d().cmd_copy_image_to_buffer(cb, out, vk::ImageLayout::GENERAL, st.buffer, &region) };
        self.tag = self.tag.max(tag);
        self.stats.downloads += 1;
        Ok(Some(Readback {
            surface: Surface {
                width: w,
                height: h,
                ..surface
            },
            size,
            staging: st,
            tag: self.tag,
        }))
    }

    /// The rows of a finished readback (its buffer is kept for reuse).
    /// Hands a frame's pixel buffer back for reuse.
    /// A buffer for a frame's pixels (empty; one the window handed back
    /// when there is one: a fresh 8 MB a frame page-faulted on write).
    pub fn row_buffer() -> Vec<u8> {
        let mut rows = ROW_BUFFERS.lock().unwrap().pop().unwrap_or_default();
        rows.clear();
        rows
    }

    pub fn recycle_rows(rows: Vec<u8>) {
        let mut pool = ROW_BUFFERS.lock().unwrap();
        if pool.len() < 3 {
            pool.push(rows);
        }
    }

    /// A finished readback's rows, left where the GPU wrote them: the
    /// present thread converts them from there in one pass and hands the
    /// buffer back (`give_back_rows`). Copying them out here first took the
    /// GPU queue thread 10% of its time on a PC (8 MB a frame), and the
    /// present thread then copied and converted them twice more.
    pub fn take_staged(&mut self, r: Readback) -> (Surface, StagedRows) {
        let device = self.d().handle();
        (r.surface, StagedRows { staging: r.staging, size: r.size, device })
    }

    /// Frame buffers the present thread is done with go back to the pool
    /// (those of an earlier device are left: their device is gone).
    fn reclaim_readbacks(&mut self) {
        let back = std::mem::take(&mut *RETURNED_ROWS.lock().unwrap());
        let device = self.d().handle();
        for r in back {
            if r.device != device {
                continue;
            }
            if let Some(old) = keep_buffer(&mut self.readbacks, r.size, r.staging) {
                unsafe {
                    self.d().destroy_buffer(old.buffer, None);
                    self.d().free_memory(old.memory, None);
                }
            }
        }
    }

    /// The pixels of an image as tightly packed rows (blocks), read straight
    /// from the GPU without touching guest memory (for presenting).
    pub fn read_rows(&mut self, addr: u64) -> Result<Option<(Surface, Vec<u8>)>, String> {
        let Some(img) = self.images.get(&addr) else { return Ok(None) };
        if img.depth || !img.rendered {
            return Ok(None);
        }
        let (w, h) = img.dims(0);
        let s = Surface {
            width: w,
            height: h,
            ..img.surface
        };
        let bpp = img.bpp;
        let size = s.packed_size(bpp);
        let st = self.staging(size, true)?;
        self.end_rendering();
        self.barrier();
        let cb = self.cmd();
        let img = &self.images[&addr];
        let region = [buffer_image_copy(img, w, h)];
        unsafe { self.d().cmd_copy_image_to_buffer(cb, img.image, vk::ImageLayout::GENERAL, st.buffer, &region) };
        self.wait_idle();
        let rows = unsafe { std::slice::from_raw_parts(st.ptr, size as usize) }.to_vec();
        unsafe {
            self.d().destroy_buffer(st.buffer, None);
            self.d().free_memory(st.memory, None);
        }
        self.stats.downloads += 1;
        Ok(Some((s, rows)))
    }

    /// Binds render targets (image keys from `image`).
    pub fn set_targets(&mut self, colors: Vec<Option<u64>>, depth: Option<u64>) {
        let subs = vec![(0, 0); colors.len() + 1];
        self.set_targets_at(colors, depth, subs);
    }

    /// Binds render targets, each at a (layer, level): `subs` has one per
    /// colour target, then the depth target's.
    pub fn set_targets_at(&mut self, colors: Vec<Option<u64>>, depth: Option<u64>, subs: Vec<(u32, u32)>) {
        self.set_targets_layered(colors, depth, subs, 1);
    }

    /// As `set_targets_at`, rendering `layers` layers of each target from
    /// its layer 0 (more than 1: layered targets bound whole, a draw's
    /// gl_Layer picking the layer it writes).
    pub fn set_targets_layered(&mut self, colors: Vec<Option<u64>>, depth: Option<u64>, subs: Vec<(u32, u32)>, layers: u32) {
        let layers = layers.max(1);
        let mut colors = colors;
        for c in &mut colors {
            if c.is_some_and(|k| self.images.get(&k).is_some_and(|i| i.sampled_only)) {
                *c = None;
            }
        }
        if colors != self.colors || depth != self.depth || subs != self.subs || layers != self.layers {
            if crate::env_flag!("SWRC_RTLOG") {
                let desc = |k: &Option<u64>| {
                    k.and_then(|k| {
                        self.images.get(&k).map(|i| {
                            format!(
                                "{k:x}:{}x{}x{}:f{:x}",
                                i.surface.width,
                                i.surface.height,
                                i.surface.layer_count(),
                                i.surface.format
                            )
                        })
                    })
                };
                eprintln!(
                    "[rt] f{} colors {:?} depth {:?} subs {:?}",
                    crate::nvn::presents(),
                    colors.iter().map(desc).collect::<Vec<_>>(),
                    desc(&depth),
                    subs
                );
            }
            self.end_pass();
            self.colors = colors;
            self.depth = depth;
            self.depth_surface = depth.and_then(|k| self.images.get(&k)).map(|i| i.surface);
            self.subs = subs;
            self.layers = layers;
            // One scale for the whole pass: the resolution scale when every
            // target may be scaled, else 1 (attachments of different sizes
            // would render into a corner of the larger).
            let bound: Vec<u64> = self.colors.iter().flatten().copied().chain(self.depth).collect();
            let all = bound.iter().all(|k| self.images.get(k).is_none_or(|i| i.scalable()));
            let want = if all { crate::graphics::resolution_scale() } else { 1.0 };
            for k in bound {
                self.promote_to(k, want);
            }
        }
    }

    /// Puts the bound depth target back when a texture of another size at
    /// its address took its place (images are kept by address). Mario Tennis
    /// Aces reads the scene's depth, at its dynamic resolution, in the pass
    /// that binds a full size depth buffer over the same memory: the pass was
    /// cut to the scene's size, older frames showing around it. The texture's
    /// image stays alive, parked, with its views.
    pub fn restore_depth(&mut self, mem: &GuestMemory) -> Result<(), String> {
        let (Some(k), Some(s)) = (self.depth, self.depth_surface) else { return Ok(()) };
        let size = |s: &Surface| (s.width, s.height);
        if self.images.get(&k).is_some_and(|i| size(&i.surface) != size(&s)) {
            self.image(mem, s)?;
        }
        Ok(())
    }

    /// The target at `s.addr` becomes `s`, the same texels in another format
    /// (`Surface::aliases`). The old image is parked for the way back.
    fn reformat(&mut self, s: Surface) -> Result<u64, String> {
        self.end_pass();
        let scale = self.images[&s.addr].scale;
        let mut new = match self.parked.iter().position(|p| p.surface == s && p.scale == scale) {
            Some(i) => self.parked.remove(i),
            None => Image::new_scaled(&self.dev, s, scale)?,
        };
        let d = self.dev.device.clone();
        self.barrier();
        let cb = self.cmd();
        new.transition(&d, cb, vk::ImageLayout::GENERAL);
        self.images_gen += 1;
        let old = self.images.remove(&s.addr).unwrap();
        self.pass_extent = None;
        if super::target::is_compressed(old.surface.format) != super::target::is_compressed(s.format) {
            static ONCE: std::sync::Once = std::sync::Once::new();
            if s.level_count() > 1 {
                ONCE.call_once(|| eprintln!("[vk] a compressed texture drawn into, {} mip levels: 0x{:x} {}x{}", s.level_count(), s.addr, s.width, s.height));
            }
            super::target::copy_blocks(&d, cb, &old, &new);
        } else {
            super::target::copy_all(&d, cb, &old, &new);
        }
        (new.dirty, new.rendered, new.used) = (old.dirty, true, old.used);
        self.images_gen += 1;
        self.images.insert(s.addr, new);
        self.pass_extent = None;
        self.parked.push(old);
        self.barrier();
        Ok(s.addr)
    }

    /// Remakes image `key` at `want` (1 when it may not be scaled).
    fn promote_to(&mut self, key: u64, want: f32) {
        let Some(img) = self.images.get(&key) else { return };
        let want = if img.scalable() { want } else { 1.0 };
        if (img.scale - want).abs() < 1e-3 {
            return;
        }
        self.remake(key, want);
    }

    /// Remakes image `key` with storage usage if it was made without
    /// (`set_storage_on_demand`), before its first use as a storage image.
    pub fn storage_ready(&mut self, key: u64) {
        let Some(img) = self.images.get(&key).filter(|i| !i.storage && !i.depth) else { return };
        let (addr, scale, format) = (img.surface.addr, img.scale, img.format);
        if !super::target::is_compressed(img.surface.format) && Image::storable(&self.dev, Image::storage_format(format)) && super::want_storage(addr) {
            self.end_pass();
            self.remake(key, scale);
        }
    }

    /// A new image for `key` at scale `want`, with the old one's contents.
    fn remake(&mut self, key: u64, want: f32) {
        let Some(img) = self.images.get(&key) else { return };
        let Ok(mut new) = Image::new_scaled(&self.dev, img.surface, want) else {
            return;
        };
        self.scaled |= want != 1.0;
        if crate::env_flag!("SWRC_RTLOG") {
            eprintln!("[rt] {key:x} {}x{} remade at {want}", img.surface.width, img.surface.height);
        }
        let d = self.dev.device.clone();
        self.barrier();
        let cb = self.cmd();
        new.transition(&d, cb, vk::ImageLayout::GENERAL);
        self.images_gen += 1;
        let old = self.images.remove(&key).unwrap();
        self.pass_extent = None;
        super::target::blit_all(&d, cb, &old, &new);
        (new.dirty, new.rendered, new.fingerprint, new.checked, new.stable, new.stale) =
            (old.dirty, old.rendered, old.fingerprint, old.checked, old.stable, old.stale);
        new.used = old.used;
        (new.chunk_fps, new.chunk_next, new.dynamic, new.verify) = (old.chunk_fps.clone(), old.chunk_next, old.dynamic, old.verify);
        self.images_gen += 1;
        self.images.insert(key, new);
        self.pass_extent = None;
        self.retired[self.slot].push(old);
        self.barrier();
    }

    /// The image to transfer guest-sized data with for `key`: itself, or
    /// for a scaled image its guest-sized shadow (brought up to date first
    /// when `read`).
    fn guest_sized(&mut self, key: u64, read: bool) -> Result<vk::Image, String> {
        let d = self.dev.device.clone();
        let img = self.images.get(&key).ok_or("no such image")?;
        if img.scale == 1.0 {
            return Ok(img.image);
        }
        if img.shadow.is_none() {
            let mut sh = Image::new(&self.dev, img.surface)?;
            let cb = self.cmd();
            sh.transition(&d, cb, vk::ImageLayout::GENERAL);
            self.images.get_mut(&key).unwrap().shadow = Some(Box::new(sh));
        }
        if read {
            self.barrier();
            let cb = self.cmd();
            let img = &self.images[&key];
            super::target::blit_all(&d, cb, img, img.shadow.as_ref().unwrap());
            self.barrier();
        }
        Ok(self.images[&key].shadow.as_ref().unwrap().image)
    }

    /// After writing a scaled image's shadow: blits it up into the image.
    #[allow(clippy::wrong_self_convention)]
    fn from_guest_sized(&mut self, key: u64) {
        // (Every upload ends here: its texels changed.)
        if let Some(i) = self.images.get_mut(&key) {
            i.writes += 1;
        }
        if !self.images.get(&key).is_some_and(|i| i.scale != 1.0 && i.shadow.is_some()) {
            return;
        }
        let d = self.dev.device.clone();
        let cb = self.cmd();
        let img = &self.images[&key];
        super::target::blit_all(&d, cb, img.shadow.as_ref().unwrap(), img);
        self.barrier();
    }

    /// `target_extent` in guest pixels (the targets may be rendered larger).
    pub fn guest_extent(&self) -> Option<vk::Extent2D> {
        let e = self.target_extent()?;
        let s = self.target_scale();
        Some(if s == 1.0 {
            e
        } else {
            vk::Extent2D {
                width: ((e.width as f32 / s).round() as u32).max(1),
                height: ((e.height as f32 / s).round() as u32).max(1),
            }
        })
    }

    /// What the renderer holds, for SWRC_MEMLOG.
    pub fn mem_report(&self) -> String {
        let retired: usize = self.retired.iter().map(|r| r.len()).sum();
        let transient: usize = self.transient.iter().map(|t| t.len()).sum();
        let now = self.stats.submits;
        let mut sizes = [[0u64; 2]; 3];
        for i in self.images.values() {
            let kind = if i.depth { 2 } else { (i.rendered || i.dirty) as usize };
            sizes[kind][(now.saturating_sub(i.used) > 600) as usize] += i.bytes;
        }
        let mb = |k: usize| format!("{}+{}", sizes[k][0] >> 20, sizes[k][1] >> 20);
        let (usage, budget) = self.dev.vram().unwrap_or_default();
        format!(
            "vram {} of {} MB; MB in use + long unused: textures {}, rendered {}, depth {}, parked {} MB; images {} (shadows {}), retired {retired}, staging in flight {transient}, pooled {} MB, readbacks {}, mirrors {}, {}; {}",
            usage >> 20,
            budget >> 20,
            mb(0),
            mb(1),
            mb(2),
            self.parked.iter().map(|i| i.bytes).sum::<u64>() >> 20,
            self.images.len(),
            self.images.values().filter(|i| i.shadow.is_some()).count(),
            self.staging_pooled >> 20,
            self.readbacks.len(),
            self.mirrors.len(),
            self.res.report(),
            super::target::heap_report()
        ) + &self.side_summary().map(|s| format!("; {s}")).unwrap_or_default()
    }

    /// The resolution scale of the bound targets (1 with none).
    pub fn target_scale(&self) -> f32 {
        self.colors
            .iter()
            .flatten()
            .copied()
            .chain(self.depth)
            .find_map(|k| self.images.get(&k))
            .map_or(1.0, |i| i.scale)
    }

    /// The (layer, level) bound for colour target `i` (or depth: `i` past the colours).
    fn sub(&self, i: usize) -> (u32, u32) {
        self.subs.get(i).copied().unwrap_or((0, 0))
    }

    /// The bound targets with their layers and levels (to restore later).
    /// Layers the bound targets render (see `set_targets_layered`).
    pub fn layers(&self) -> u32 {
        self.layers
    }

    pub fn bound(&self) -> Bound {
        (self.colors.clone(), self.depth, self.subs.clone())
    }

    pub fn targets(&self) -> (&[Option<u64>], Option<u64>) {
        (&self.colors, self.depth)
    }

    /// The size of the bound targets (the smallest of them).
    pub fn target_extent(&self) -> Option<vk::Extent2D> {
        if self.rendering
            && let Some(e) = self.pass_extent
        {
            // SWRC_CHECK_EXTENT=1: compared with the size worked out again.
            if crate::env_flag!("SWRC_CHECK_EXTENT") && self.extent_now() != Some(e) {
                eprintln!("[vk] pass extent {e:?} is now {:?}", self.extent_now());
            }
            return Some(e);
        }
        self.extent_now()
    }

    fn extent_now(&self) -> Option<vk::Extent2D> {
        let mut e: Option<vk::Extent2D> = None;
        let n = self.colors.len();
        let bound = self
            .colors
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.map(|c| (c, i)))
            .chain(self.depth.map(|d| (d, n)));
        for (a, i) in bound {
            if let Some(img) = self.images.get(&a) {
                let level = self.sub(i).1;
                let (w, h) = img.dims(level);
                e = Some(match e {
                    None => vk::Extent2D { width: w, height: h },
                    Some(e) => vk::Extent2D {
                        width: e.width.min(w),
                        height: e.height.min(h),
                    },
                });
            }
        }
        if self.colors.iter().all(|c| c.is_none()) && self.depth.is_none() {
            return self.empty_extent;
        }
        e
    }

    /// Starts rendering to the bound targets (if not already).
    pub fn begin_rendering(&mut self) -> Option<vk::Extent2D> {
        let extent = self.target_extent()?;
        if self.rendering {
            return Some(extent);
        }
        self.sync_updates();
        let targets: Vec<u64> = self.colors.iter().flatten().copied().chain(self.depth).collect();
        self.empty_pass = targets.is_empty();
        self.sync_images(&targets);
        // Rendering into something sampled since the last barrier: wait
        // for those reads (SWRC_NO_WAR_SYNC=1: off, comparing).
        if !self.sampled.is_empty() && targets.iter().any(|k| self.sampled.contains(k)) && !crate::env_flag!("SWRC_NO_WAR_SYNC") {
            self.barrier();
        }
        if !self.pending.is_empty()
            && let Some(mem) = self.mem_view.take()
        {
            let _ = self.copy_pending(&mem);
            self.mem_view = Some(mem);
        }
        // Targets the first draw samples: in the feedback loop layout until
        // the pass ends (RADV decompresses them on the way in).
        self.pass_drawn = false;
        for k in std::mem::take(&mut self.loop_next) {
            let cb = self.cmd();
            let d = self.dev.device.clone();
            if let Some(img) = self.images.get_mut(&k).filter(|i| i.looped) {
                img.transition(&d, cb, vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT);
                self.loops.push(k);
            }
        }
        let attachment = |view: vk::ImageView| {
            vk::RenderingAttachmentInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::GENERAL)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(vk::AttachmentStoreOp::STORE)
        };
        // Views of the bound layer and level of each target.
        let n = self.colors.len();
        let mut views: Vec<Option<vk::ImageView>> = Vec::with_capacity(n + 1);
        for i in 0..=n {
            let key = if i < n { self.colors[i] } else { self.depth };
            let (layer, level) = self.sub(i);
            let d = self.dev.device.clone();
            let layers = self.layers;
            views.push(key.and_then(|k| self.images.get_mut(&k)).map(|img| {
                if layers > 1 {
                    img.layered_view(&d, level, layers)
                } else {
                    img.attachment_view(&d, layer, level)
                }
            }));
        }
        let in_loop = |i: usize| self.colors[i].is_some_and(|k| self.loops.contains(&k));
        let loops = (0..n).filter(|i| in_loop(*i)).fold(0u32, |m, i| m | 1 << i);
        let colors: Vec<vk::RenderingAttachmentInfo> = views[..n]
            .iter()
            .enumerate()
            .map(|(i, v)| match v {
                Some(v) if in_loop(i) => attachment(*v).image_layout(vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT),
                Some(v) => attachment(*v),
                None => vk::RenderingAttachmentInfo::default().image_view(vk::ImageView::null()),
            })
            .collect();
        let depth_img = self.depth.and_then(|a| self.images.get(&a));
        let depth = views[n].map(attachment);
        let stencil = depth_img
            .filter(|img| img.aspect().contains(vk::ImageAspectFlags::STENCIL))
            .and(views[n])
            .map(attachment);
        let mut info = vk::RenderingInfo::default()
            .render_area(vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent,
            })
            .layer_count(self.layers)
            .color_attachments(&colors);
        if let Some(d) = depth.as_ref() {
            info = info.depth_attachment(d);
        }
        if let Some(s) = stencil.as_ref() {
            info = info.stencil_attachment(s);
        }
        if self.rec.is_some() {
            // Two GPU threads: the pass is recorded by the other, in a
            // command buffer that follows the one recorded here so far.
            // The occlusion queries' pool is reset here, before the
            // submission's first pass (a reset may not be in a pass).
            if self.occlusion.as_ref().is_some_and(|o| o.needs_reset) {
                let cb = self.cmd_between_passes();
                let slot = self.slot;
                let d = self.dev.device.clone();
                if let Some(o) = self.occlusion.as_mut() {
                    o.begin(&d, cb, slot);
                }
            }
            if self.counters.as_ref().is_some_and(|c| c.needs_begin) {
                self.cmd_between_passes();
            }
            self.close_segment();
            self.rec_tail = false;
            self.segs.push(None);
            self.recording = true;
            let slot = self.slot;
            let rec = self.rec.as_mut().unwrap();
            let v0 = rec.batch.views.len() as u32;
            rec.batch.views.extend(views[..n].iter().map(|v| v.unwrap_or(vk::ImageView::null())));
            let has_stencil = stencil.is_some();
            rec.push(super::record::Cmd::Begin {
                slot,
                extent,
                layers: self.layers,
                views: (v0, v0 + n as u32),
                depth: views[n].unwrap_or(vk::ImageView::null()),
                stencil: if has_stencil {
                    views[n].unwrap_or(vk::ImageView::null())
                } else {
                    vk::ImageView::null()
                },
                loops,
            });
            self.stats.passes += 1;
            self.rendering = true;
            self.pass_extent = Some(extent);
            for a in self.colors.clone().into_iter().flatten().chain(self.depth) {
                if let Some(img) = self.images.get_mut(&a) {
                    img.dirty = true;
                    if !img.rendered {
                        self.images_gen += 1;
                    }
                    img.rendered = true;
                    img.writes += 1;
                }
            }
            return Some(extent);
        }
        let cb = self.cmd();
        if self.gpuprof.is_some() {
            let label = self.pass_label(extent);
            self.pass_draws = self.chunk_draws;
            if let Some(p) = self.gpuprof.as_mut() {
                p.mark(&self.dev.device, cb, self.slot, label);
            }
        }
        unsafe { self.d().cmd_begin_rendering(cb, &info) };
        self.stats.passes += 1;
        self.rendering = true;
        self.pass_extent = Some(extent);
        for a in self.colors.clone().into_iter().flatten().chain(self.depth) {
            if let Some(img) = self.images.get_mut(&a) {
                img.dirty = true;
                if !img.rendered {
                    self.images_gen += 1;
                }
                img.rendered = true;
                img.writes += 1;
            }
        }
        Some(extent)
    }

    /// SWRC_GPUPROF: a pass's label, by its size and attachment formats.
    fn pass_label(&self, extent: vk::Extent2D) -> String {
        let fmt = |k: Option<u64>| k.and_then(|k| self.images.get(&k)).map(|i| format!("{:?}", i.format).to_lowercase());
        let colors: Vec<String> = self.colors.iter().filter_map(|c| fmt(*c)).collect();
        let depth = fmt(self.depth).map(|d| format!(" +{d}")).unwrap_or_default();
        format!("pass {}x{} [{}]{depth}", extent.width, extent.height, colors.join(","))
    }

    /// Draw counts in buckets, so passes of one kind share a label.
    fn draw_bucket(draws: u32) -> &'static str {
        match draws {
            0 => "(clear only)",
            1..=3 => "(1-3 draws)",
            4..=50 => "(4-50 draws)",
            51..=500 => "(51-500 draws)",
            _ => "(500+ draws)",
        }
    }

    /// Turns on occlusion tests read back for render conditions (see
    /// occlusion.rs).
    pub fn enable_occlusion(&mut self) {
        if self.occlusion.is_none() {
            // Its first queries wait for a pool reset: the next submission's
            // first command buffer (one GPU thread) or the next pass (two).
            self.occlusion = super::occlusion::Occlusion::new(&self.dev.device, SLOTS);
        }
    }

    /// The samples-passed counter was reset: the next draw is tested.
    pub fn occlusion_reset(&mut self) {
        if let Some(o) = self.occlusion.as_mut() {
            o.reset();
        }
    }

    /// The samples-passed counter was reported to `addr`.
    pub fn occlusion_report(&mut self, addr: u64) {
        let slot = self.slot;
        if let Some(q) = self.occlusion.as_mut().and_then(|o| o.report(slot, addr)) {
            self.record_query(q);
        }
    }

    /// Records an occlusion query command in the open pass, on whichever
    /// thread records it.
    fn record_query(&mut self, q: super::occlusion::QueryCmd) {
        match self.rec.as_mut() {
            Some(rec) => rec.push(super::record::Cmd::Query(q)),
            None => q.record(&self.dev.device, self.cbs[self.slot]),
        }
    }

    /// Before a draw in a render pass (the armed test begins).
    pub fn occlusion_before_draw(&mut self) {
        let slot = self.slot;
        if self.rendering
            && let Some(q) = self.occlusion.as_mut().and_then(|o| o.before_draw(slot))
        {
            self.record_query(q);
        }
    }

    /// Records a counter's command, in the open pass or outside of one.
    fn record_counter(&mut self, q: super::counters::CounterCmd) {
        match self.rec.as_mut() {
            Some(rec) if self.rendering => rec.push(super::record::Cmd::Counter(q)),
            _ => {
                let cb = self.cmd();
                q.record(&self.dev.device, cb);
            }
        }
    }

    /// The title reports counter `kind` to `addr` (`again`: right after
    /// another report). False if the caller is to write it (counters.rs).
    pub fn counter_report(&mut self, kind: u32, addr: u64, again: bool) -> bool {
        if self.counters.is_none() {
            return false;
        }
        // (Starts the submission, if this is its first command.)
        if !self.rendering {
            self.cmd();
        }
        let slot = self.slot;
        for q in self.counters.as_mut().unwrap().report(slot, kind, addr, again).into_iter().flatten() {
            self.record_counter(q);
        }
        true
    }

    /// The title resets its sample counter.
    pub fn counter_reset(&mut self) {
        let slot = self.slot;
        if let Some(q) = self.counters.as_mut().and_then(|c| c.reset(slot)) {
            self.record_counter(q);
        }
    }

    /// Before a draw in a render pass (its samples may be counted).
    pub fn counter_before_draw(&mut self) {
        if self.counters.is_none() || !self.rendering {
            return;
        }
        let (slot, scale) = (self.slot, self.target_scale());
        if let Some(q) = self.counters.as_mut().and_then(|c| c.before_draw(slot, scale)) {
            self.record_counter(q);
        }
    }

    /// Whether the last test reported to `addr` passed no samples.
    pub fn occlusion_hidden(&mut self, addr: u64) -> bool {
        let sem = self.timeline.as_ref().map(|t| t.semaphore);
        self.occlusion.as_mut().is_some_and(|o| o.hidden(&self.dev.device, sem, addr))
    }

    /// (conditions tested, skipped, skipped yet visible) since the last call.
    pub fn occlusion_stats(&mut self) -> Option<(u64, u64, u64)> {
        let o = self.occlusion.as_mut()?;
        Some((std::mem::take(&mut o.tested), std::mem::take(&mut o.skipped), std::mem::take(&mut o.missed)))
    }

    /// Ends the render pass and makes everything rendered visible (for
    /// copies, readbacks and other transfers).
    #[track_caller]
    pub fn end_rendering(&mut self) {
        let empty = std::mem::take(&mut self.empty_pass) && self.rendering;
        self.end_pass();
        self.flush_updates();
        if !self.unsynced.is_empty() || empty {
            self.barrier();
        }
    }

    /// Ends the render pass without a barrier: its targets wait for one
    /// until something uses them (`sync_images`).
    #[track_caller]
    fn end_pass(&mut self) {
        if self.rendering {
            if super::updates::pass_log() {
                self.pass_log.end(std::panic::Location::caller());
            }
            let slot = self.slot;
            if let Some(q) = self.occlusion.as_mut().and_then(|o| o.end_pass(slot)) {
                self.record_query(q);
            }
            if let Some(q) = self.counters.as_mut().and_then(|c| c.end_pass(slot)) {
                self.record_counter(q);
            }
            match self.rec.as_mut() {
                Some(rec) => {
                    rec.push(super::record::Cmd::End);
                    self.rec_tail = self.seg.is_none() && super::record::tails();
                }
                None => unsafe { self.dev.device.cmd_end_rendering(self.cbs[self.slot]) },
            }
            self.rendering = false;
            self.pass_extent = None;
            if self.gpuprof.is_some() {
                let draws = self.chunk_draws.saturating_sub(self.pass_draws);
                let cb = self.cbs[self.slot];
                let slot = self.slot;
                let extent = self.target_extent().unwrap_or_default();
                let label = format!("{} {}", self.pass_label(extent), Self::draw_bucket(draws));
                if let Some(p) = self.gpuprof.as_mut() {
                    p.relabel_last_pass(slot, label);
                    p.mark(&self.dev.device, cb, slot, "between passes".into());
                }
            }
            let written: Vec<u64> = self.colors.iter().flatten().copied().chain(self.depth).collect();
            self.unsynced.extend(written);
            for k in std::mem::take(&mut self.loops) {
                let cb = self.cmd();
                let d = self.dev.device.clone();
                if let Some(img) = self.images.get_mut(&k) {
                    img.transition(&d, cb, vk::ImageLayout::GENERAL);
                }
            }
        }
    }

    /// A barrier if any of `keys` was rendered since the last one (ending
    /// the current pass first when it must).
    /// Records that `keys` are sampled (see `sampled`).
    pub fn note_sampled(&mut self, keys: &[u64]) {
        self.sampled.extend(keys.iter().copied());
    }

    #[track_caller]
    pub fn sync_images(&mut self, keys: &[u64]) {
        if keys.iter().any(|k| self.unsynced.contains(k)) {
            self.end_pass();
            self.barrier();
        }
    }

    /// Clears the channels in `mask` (bit 0 red .. bit 3 alpha) of colour
    /// target `index` within `rect`, leaving the others: drawn (Vulkan's
    /// clears clear every channel; see masked_clear.rs). Where the draw
    /// can't be made (a layered pass, no pipeline) every channel is cleared,
    /// as before.
    pub fn clear_masked(&mut self, index: usize, value: vk::ClearColorValue, mask: u32, rect: Rect) {
        let mask = mask & 0xF;
        if mask == 0 {
            return;
        }
        if mask == 0xF || self.layers > 1 || crate::env_flag!("SWRC_NO_MASKED_CLEAR") {
            return self.clear(Clear::Color { index, value }, rect);
        }
        let Some(target) = self.colors.get(index).copied().flatten() else { return };
        if !self.images.contains_key(&target) {
            return;
        }
        let Some(extent) = self.begin_rendering() else { return };
        let r = rect.scaled(self.target_scale());
        let Some(r) = r.clip(extent.width, extent.height) else { return };
        let fmt = |k: Option<u64>| k.and_then(|k| self.images.get(&k)).map_or(vk::Format::UNDEFINED, |i| i.format);
        let colors: Vec<vk::Format> = self.colors.iter().map(|c| fmt(*c)).collect();
        let depth = fmt(self.depth);
        let stencil = self
            .depth
            .and_then(|k| self.images.get(&k))
            .filter(|i| i.aspect().contains(vk::ImageAspectFlags::STENCIL))
            .map_or(vk::Format::UNDEFINED, |i| i.format);
        let depth = if self.depth.and_then(|k| self.images.get(&k)).is_some_and(|i| i.aspect().contains(vk::ImageAspectFlags::DEPTH)) {
            depth
        } else {
            vk::Format::UNDEFINED
        };
        let key = super::masked_clear::Key {
            colors,
            depth,
            stencil,
            index: index as u32,
            mask,
            looped: !self.loops.is_empty(),
        };
        if self.masked_clear.is_none() {
            let m = super::masked_clear::MaskedClear::new(&self.dev);
            if let Err(e) = &m {
                eprintln!("[vk] {e}");
            }
            self.masked_clear = Some(m);
        }
        let made = match self.masked_clear.as_mut() {
            Some(Ok(m)) => m.pipeline(&self.dev, &key).map(|p| (p, m.layout())),
            _ => Err(String::new()),
        };
        let (pipeline, layout) = match made {
            Ok(p) => p,
            Err(e) => {
                if !e.is_empty() {
                    eprintln!("[vk] {e}");
                }
                return self.clear(Clear::Color { index, value }, rect);
            }
        };
        // (The union's bits, whatever the format's type.)
        let bits = unsafe { value.uint32 };
        match self.rec.as_mut() {
            Some(rec) => rec.push(super::record::Cmd::MaskedClear {
                pipeline,
                layout,
                extent,
                rect: r,
                value: bits,
            }),
            None => {
                let cb = self.cbs[self.slot];
                super::masked_clear::record(self.d(), cb, pipeline, layout, extent, r, bits);
                // The pipeline and its static state replaced the draws':
                // the next draw sets everything again.
                self.dyn_cache = super::draw::DynCache::default();
            }
        }
        self.stats.clears += 1;
        self.pass_drawn = true;
    }

    /// Clears within `rect` (the scissor) of the bound targets.
    pub fn clear(&mut self, clear: Clear, rect: Rect) {
        let target = match clear {
            Clear::Color { index, .. } => self.colors.get(index).copied().flatten(),
            Clear::DepthStencil { .. } => self.depth,
        };
        let Some(target) = target else { return };
        let Some(extent) = self.begin_rendering() else { return };
        let rect = rect.scaled(self.target_scale());
        let Some(r) = rect.clip(extent.width, extent.height) else { return };
        let aspect = self.images[&target].aspect();
        let att = match clear {
            Clear::Color { index, value } => vk::ClearAttachment::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .color_attachment(index as u32)
                .clear_value(vk::ClearValue { color: value }),
            Clear::DepthStencil { depth, stencil } => {
                let mut mask = vk::ImageAspectFlags::empty();
                if depth.is_some() {
                    mask |= vk::ImageAspectFlags::DEPTH;
                }
                if stencil.is_some() && aspect.contains(vk::ImageAspectFlags::STENCIL) {
                    mask |= vk::ImageAspectFlags::STENCIL;
                }
                if mask.is_empty() {
                    return;
                }
                vk::ClearAttachment::default().aspect_mask(mask).clear_value(vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue {
                        depth: depth.unwrap_or(1.0),
                        stencil: stencil.unwrap_or(0),
                    },
                })
            }
        };
        let rects = [vk::ClearRect {
            rect: r,
            base_array_layer: 0,
            // A layered pass clears every layer, as NVN clears the whole binding.
            layer_count: self.layers,
        }];
        match self.rec.as_mut() {
            Some(rec) => rec.push(super::record::Cmd::Clear(att, rects[0])),
            None => unsafe { self.d().cmd_clear_attachments(self.cbs[self.slot], &[att], &rects) },
        }
        self.stats.clears += 1;
        self.pass_drawn = true;
    }

    /// Copies (or, for different sizes, formats or a mirror flag, blits) a
    /// region of one image into another. `flags` are NVN copy flags.
    /// Copies (or, between sizes or formats, blits) region `sr` of mip
    /// `sl` of `src` to region `dr` of mip `dl` of `dst`.
    #[allow(clippy::too_many_arguments)]
    pub fn copy(&mut self, src: u64, sr: Region, sl: u32, dst: u64, dr: Region, dl: u32, flags: u32) {
        let linear = flags & copy_flags::LINEAR_FILTER != 0;
        let (mirror_x, mirror_y) = (flags & copy_flags::MIRROR_X != 0, flags & copy_flags::MIRROR_Y != 0);
        self.end_rendering();
        if !(self.images.contains_key(&src) && self.images.contains_key(&dst)) {
            return;
        }
        // A copy of a scaled image is scaled too (depth copied for later
        // sampling, scene copies for effects): otherwise it keeps a quarter.
        let (ss, ds) = (self.images[&src].scale, self.images[&dst].scale);
        if ss != ds && ss != 1.0 {
            self.promote_to(dst, ss);
        }
        let cb = self.cmd();
        let (s, d) = (&self.images[&src], &self.images[&dst]);
        // Regions in guest pixels, on images at their scales.
        let (sr, dr) = (sr.scaled(s.scale), dr.scaled(d.scale));
        // The regions' layers (both copy the same number).
        let n = sr.d.max(1).min(dr.d.max(1)) as u32;
        let layers = |img: &Image, z: i32| (z.max(0) as u32).min(img.surface.layer_count().saturating_sub(1));
        let (sz, dz) = (layers(s, sr.z), layers(d, dr.z));
        let n = n.min(s.surface.layer_count() - sz).min(d.surface.layer_count() - dz).max(1);
        // A 3D image's slices are depth: copies take them one at a time.
        let three_d = s.kind == Kind::Tex3D || d.kind == Kind::Tex3D;
        let n = if three_d { 1 } else { n };
        let (sl, dl) = (sl.min(s.levels.saturating_sub(1)), dl.min(d.levels.saturating_sub(1)));
        let sub = |img: &Image, z: u32, level: u32| {
            vk::ImageSubresourceLayers::default()
                .aspect_mask(img.aspect())
                .mip_level(level)
                .base_array_layer(img.slice(z).0)
                .layer_count(n)
        };
        let zo = |img: &Image, z: u32| img.slice(z).1;
        let s_area = (sr.w.max(0) as u32, sr.h.max(0) as u32);
        let d_area = (dr.w.max(0) as u32, dr.h.max(0) as u32);
        let mirrored = (mirror_x || mirror_y) && !s.depth;
        // Textures kept as BC7 are copied in whole blocks or not at all (no
        // title that asks for them copies them so far).
        if s.bc7 || d.bc7 {
            let whole = |v: i32| v % 4 == 0;
            if s.format != d.format || s_area != d_area || mirrored || ![sr.x, sr.y, dr.x, dr.y, sr.w, sr.h].into_iter().all(whole) {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| eprintln!("[vk] a copy between an ASTC texture kept as BC7 and another texture is left out"));
                return;
            }
        }
        if (s_area == d_area && s.format == d.format || (s.depth && s_area == d_area)) && !mirrored {
            let w = s_area.0.min(d_area.0);
            let h = s_area.1.min(d_area.1);
            let region = [vk::ImageCopy::default()
                .src_subresource(sub(s, sz, sl))
                .src_offset(vk::Offset3D {
                    x: sr.x,
                    y: sr.y,
                    z: zo(s, sz),
                })
                .dst_subresource(sub(d, dz, dl))
                .dst_offset(vk::Offset3D {
                    x: dr.x,
                    y: dr.y,
                    z: zo(d, dz),
                })
                .extent(vk::Extent3D { width: w, height: h, depth: 1 })];
            unsafe {
                self.d()
                    .cmd_copy_image(cb, s.image, vk::ImageLayout::GENERAL, d.image, vk::ImageLayout::GENERAL, &region)
            };
        } else {
            let region = [vk::ImageBlit::default()
                .src_subresource(sub(s, sz, sl))
                .src_offsets([
                    vk::Offset3D {
                        x: sr.x,
                        y: sr.y,
                        z: zo(s, sz),
                    },
                    vk::Offset3D {
                        x: sr.x + sr.w,
                        y: sr.y + sr.h,
                        z: zo(s, sz) + 1,
                    },
                ])
                .dst_subresource(sub(d, dz, dl))
                // A mirror swaps the destination's edges on that axis.
                .dst_offsets({
                    let (x0, x1) = if mirror_x { (dr.x + dr.w, dr.x) } else { (dr.x, dr.x + dr.w) };
                    let (y0, y1) = if mirror_y { (dr.y + dr.h, dr.y) } else { (dr.y, dr.y + dr.h) };
                    [
                        vk::Offset3D { x: x0, y: y0, z: zo(d, dz) },
                        vk::Offset3D {
                            x: x1,
                            y: y1,
                            z: zo(d, dz) + 1,
                        },
                    ]
                })];
            let filter = if linear && !s.depth { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
            super::target::blit(self.d(), cb, s.image, d.image, &region, filter);
        }
        let d = self.images.get_mut(&dst).unwrap();
        d.dirty = true;
        if !d.rendered {
            self.images_gen += 1;
        }
        d.rendered = true;
        d.writes += 1;
        self.barrier();
        self.stats.copies += 1;
    }
}

/// NVN copy flags (NVNcopyFlags).
pub mod copy_flags {
    pub const LINEAR_FILTER: u32 = 1 << 0;
    pub const MIRROR_X: u32 = 1 << 2;
    pub const MIRROR_Y: u32 = 1 << 3;
}

fn buffer_image_copy(img: &Image, w: u32, h: u32) -> vk::BufferImageCopy {
    vk::BufferImageCopy::default()
        .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(img.aspect()).layer_count(1))
        .image_extent(vk::Extent3D { width: w, height: h, depth: 1 })
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.wait_idle();
        unsafe {
            let _ = self.dev.device.device_wait_idle();
        }
        self.geo.destroy(&self.dev.device);
        // Stops the recording thread (its command pool goes with it).
        self.rec = None;
        if let Some(mut p) = self.gpuprof.take() {
            p.destroy(&self.dev.device);
        }
        if let Some(mut o) = self.occlusion.take() {
            o.destroy(&self.dev.device);
        }
        if let Some(mut c) = self.counters.take() {
            c.destroy();
        }
        if let Some(Ok(f)) = self.fsr.take() {
            f.destroy(&self.dev.device);
        }
        if let Some(Ok(f)) = self.fxaa.take() {
            f.destroy(&self.dev.device);
        }
        if let Some(Ok(m)) = self.masked_clear.take() {
            m.destroy(&self.dev.device);
        }
        let d = &self.dev.device;
        unsafe {
            let _ = d.device_wait_idle();
            for p in self.pending_reads.drain(..) {
                d.destroy_buffer(p.st.buffer, None);
                d.free_memory(p.st.memory, None);
            }
            for img in self.images.values().chain(self.parked.iter()).chain(self.depth_twins.values().map(|t| &t.0)) {
                img.destroy(d);
            }
            super::target::drop_spares(d);
            self.res.destroy(d);
            for f in self.fences {
                d.destroy_fence(f, None);
            }
            for m in self.mirrors.values().flatten() {
                d.destroy_buffer(m.buffer, None);
                if m.sub.is_none() {
                    d.free_memory(m.memory, None);
                }
            }
            for b in self.mirror_blocks.drain(..) {
                d.free_memory(b.memory, None);
            }
            if let Some((b, m, _)) = self.shadow.take() {
                d.destroy_buffer(b, None);
                d.free_memory(m, None);
            }
            for st in self.staging_pool.values().flatten().chain(self.transient.iter().flatten()).chain(self.arena.iter().flatten()).chain(&self.arena_free) {
                d.destroy_buffer(st.buffer, None);
                d.free_memory(st.memory, None);
            }
            d.destroy_command_pool(self.pool, None);
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::memory::{perm, state};

    #[test]
    fn pending_gpu_writes_use_range_overlap_and_the_slot_horizon() {
        let mut watch = TexWatch::new();
        watch.gpu_wrote(0x1000, 0x100, 7);
        assert!(watch.gpu_write_pending(0x1080, 1, 7));
        assert!(!watch.gpu_write_pending(0x1100, 1, 7));
        assert!(!watch.gpu_write_pending(0x1080, 0, 7));
        assert!(watch.gpu_write_pending(0x1080, 1, 7 + SLOTS as u64));
        assert!(!watch.gpu_write_pending(0x1080, 1, 7 + SLOTS as u64 + 1));
    }

    #[test]
    fn gpu_writes_are_pruned_once_the_map_doubles() {
        let mut watch = TexWatch::new();
        for i in 0..5000u64 {
            watch.gpu_wrote(i * 0x100, 0x10, 1);
        }
        // All inside the horizon at 4096: kept, next prune at twice that.
        assert_eq!(watch.gpu.len(), 5000);
        assert_eq!(watch.gpu_prune_at, 8192);
        for i in 0..3193u64 {
            watch.gpu_wrote(0x1000_0000 + i * 0x100, 0x10, 1 + GPU_HORIZON);
        }
        // The old ones are gone, the recent ones (and this write) stay.
        assert_eq!(watch.gpu.len(), 3193);
        assert_eq!(watch.gpu_prune_at, 6384);
        assert!(watch.gpu_write_pending(0x1000_0000, 1, 1 + GPU_HORIZON));
    }

    #[test]
    fn a_long_gpu_write_far_below_is_still_found() {
        let mut watch = TexWatch::new();
        watch.gpu_wrote(0x10_0000, 0x10, 3);
        watch.gpu_wrote(0x1000, 0x100_0000, 3);
        watch.gpu_wrote(0x80_0000, 0x10, 3);
        assert!(watch.gpu_write_pending(0xF0_0000, 4, 3));
        assert!(!watch.gpu_write_pending(0x200_0000, 4, 3));
        assert!(!watch.gpu_write_pending(0x10, 4, 3));
    }

    #[test]
    fn page_checks_by_group_agree_with_each_page() {
        let mut watch = TexWatch::new();
        let page = crate::memory::PAGE;
        let mut x = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..200 {
            watch.count += 1;
            let addr = next() % (WATCH_SLOTS as u64 * page * 2);
            watch.mark(addr, next() % (page * 200));
        }
        for _ in 0..2000 {
            let (addr, len, count) = (next() % (WATCH_SLOTS as u64 * page * 2), next() % (page * 300), next() % 210);
            let each = TexWatch::pages(addr, len).all(|i| watch.cpu[i] <= count);
            assert_eq!(watch.clean_since(addr, len, count), each, "0x{addr:x}+0x{len:x} since {count}");
        }
    }

    /// Memory that can't be asked about at all marks nothing as written, also
    /// after something was decommitted: refused addresses everywhere, and all
    /// of it on Windows, where each texture check marked its pages in vain.
    #[test]
    fn a_scan_that_cannot_start_marks_nothing() {
        if crate::ran_alone("vk::backend::tests::a_scan_that_cannot_start_marks_nothing") {
            return;
        }
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x10_0000, state::HEAP, perm::RW).unwrap();
        mem.map(0x1040_0000, 0x1000, state::HEAP, perm::RW).unwrap();
        mem.unmap(0x1040_0000, 0x1000).unwrap();
        let mut w = TexWatch::new();
        let marked = |w: &TexWatch| w.cpu.iter().filter(|c| **c != 0).count();
        w.take_decommits();
        // (What was decommitted counts as written.)
        let before = marked(&w);
        assert!(before > 0 && w.count > 1);
        let refused = u64::MAX - 0x10_0000;
        let at: &[u64] = if cfg!(windows) { &[refused, 0x1000_0000] } else { &[refused] };
        for a in at {
            assert!(w.scan(&mem, *a, 0x8000).is_none());
            assert!(!w.unwritten(&mem, *a, 0x8000, None, 1));
        }
        assert_eq!(marked(&w), before);
    }

    /// Read-back buffers made while the window goes through five sizes, two
    /// frames in flight: none any more once a size has settled.
    #[test]
    fn a_resized_window_reuses_its_buffers_again() {
        let mut kept: Vec<(u64, u32)> = Vec::new();
        let (mut made, mut there) = (0, 0i32);
        for size in [1u64, 2, 3, 4, 5] {
            let mut flight = std::collections::VecDeque::new();
            let mut late = 0;
            for frame in 0..100 {
                let b = match kept.iter().position(|(n, _)| *n == size) {
                    Some(i) => kept.swap_remove(i).1,
                    None => {
                        made += 1;
                        there += 1;
                        late += (frame > 10) as u32;
                        made
                    }
                };
                flight.push_back(b);
                if flight.len() > 2 {
                    there -= keep_buffer(&mut kept, size, flight.pop_front().unwrap()).is_some() as i32;
                }
            }
            assert_eq!(late, 0, "size {size}");
            for b in flight {
                there -= keep_buffer(&mut kept, size, b).is_some() as i32;
            }
            assert!(kept.len() <= 4 && there as usize == kept.len());
        }
    }

    #[test]
    fn reinitialised_textures_are_handed_over_once() {
        take_reinitialised();
        texture_initialized(0);
        texture_initialized(0x1000);
        texture_initialized(0x2000);
        assert_eq!(take_reinitialised(), (vec![0x1000, 0x2000], false));
        assert_eq!(take_reinitialised(), (vec![], false));
        // Too many to list: every texture is checked again.
        for i in 0..=REINIT_MAX as u64 {
            texture_initialized(0x1000 * (i + 1));
        }
        assert!(take_reinitialised().1);
        assert_eq!(take_reinitialised(), (vec![], false));
    }

    #[test]
    fn clears_and_copies_on_the_gpu() {
        if crate::ran_alone("vk::backend::tests::clears_and_copies_on_the_gpu") {
            return;
        }
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x10_0000, state::HEAP, perm::RW).unwrap();
        let a = Surface {
            addr: 0x1000_0000,
            width: 64,
            height: 32,
            format: 0x25,
            tile_h: 1,
            stride: 0,
            ..Default::default()
        };
        let c = Surface {
            addr: 0x1008_0000,
            width: 32,
            height: 16,
            format: 0x25,
            tile_h: 0,
            stride: 128,
            ..Default::default()
        };
        let ka = b.image(&mem, a).unwrap();
        let kc = b.image(&mem, c).unwrap();
        b.set_targets(vec![Some(ka)], None);
        let red = vk::ClearColorValue { float32: [1.0, 0.0, 0.0, 1.0] };
        let blue = vk::ClearColorValue { float32: [0.0, 0.0, 1.0, 1.0] };
        b.clear(Clear::Color { index: 0, value: red }, Rect::full());
        b.clear(Clear::Color { index: 0, value: blue }, Rect { x: 8, y: 4, w: 8, h: 4 });
        // Scaled copy of the 64x32 target into the 32x16 linear one.
        b.copy(
            ka,
            Region {
                x: 0,
                y: 0,
                w: 64,
                h: 32,
                ..Default::default()
            },
            0,
            kc,
            Region {
                x: 0,
                y: 0,
                w: 32,
                h: 16,
                ..Default::default()
            },
            0,
            0,
        );
        b.download(&mut mem, ka).unwrap();
        b.download(&mut mem, kc).unwrap();
        let px = |s: &Surface, x: u32, y: u32| {
            let o = if s.stride != 0 {
                (y * s.stride + x * 4) as u64
            } else {
                crate::nvn::layout::block_linear_offset(x, y, s.width, 4, s.tile_h)
            };
            mem.read_vec(s.addr + o, 4).unwrap()
        };
        assert_eq!(px(&a, 0, 0), [255, 0, 0, 255]);
        assert_eq!(px(&a, 9, 5), [0, 0, 255, 255]);
        assert_eq!(px(&a, 16, 8), [255, 0, 0, 255]);
        assert_eq!(px(&c, 5, 3), [0, 0, 255, 255]);
        assert_eq!(px(&c, 20, 10), [255, 0, 0, 255]);
        eprintln!("{:?}", b.stats);
    }

    #[test]
    fn depth_texels_convert_both_ways() {
        use vk::Format as V;
        for (guest, host) in [(0x33, V::D32_SFLOAT), (0x35, V::D24_UNORM_S8_UINT), (0x35, V::D32_SFLOAT_S8_UINT)] {
            for d in [0u32, 1, 2, 0x7F_FFFF, 0x80_0000, 0xAB_CDEF, 0xFF_FFFE, 0xFF_FFFF] {
                let s = if guest == 0x35 { 0xA5 } else { 0 };
                let t = (d | s << 24).to_le_bytes();
                let (z, st) = host_depth(guest, host, &t);
                let mut back = Vec::new();
                guest_depth(guest, host, z, st, &mut back);
                assert_eq!(back, t, "{guest:x} {host:?} {d:x}");
            }
        }
        let t = [0, 0, 0x80, 0x3E, 7, 0, 0, 0];
        let (z, s) = host_depth(0x36, V::D32_SFLOAT_S8_UINT, &t);
        assert_eq!((f32::from_le_bytes(z), s), (0.25, 7));
        let mut back = Vec::new();
        guest_depth(0x36, V::D32_SFLOAT_S8_UINT, z, s, &mut back);
        assert_eq!(back, t);
        // As they are: 16-bit, float, and 24-bit where the GPU has it.
        assert!(!depth_converts(0x32, V::D16_UNORM) && !depth_converts(0x34, V::D32_SFLOAT) && !depth_converts(0x33, V::X8_D24_UNORM_PACK32));
    }

    /// Depth and stencil copied to a buffer and back, on the GPU.
    fn depth_copies() {
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
        for (i, format) in [0x32u32, 0x33, 0x34, 0x35, 0x36].into_iter().enumerate() {
            let bpp = super::super::target::vk_format(format).unwrap().1 as usize;
            let s = Surface { addr: 0x1000_0000 + i as u64 * 0x2_0000, width: 32, height: 16, format, tile_h: 1, stride: 0, ..Default::default() };
            let k = b.image(&mem, s).unwrap();
            b.set_targets(vec![], Some(k));
            b.clear(Clear::DepthStencil { depth: Some(0.25), stencil: Some(0x12) }, Rect::full());
            b.clear(Clear::DepthStencil { depth: Some(1.0), stencil: Some(0xFE) }, Rect { x: 8, y: 4, w: 8, h: 4 });
            let texel = |d: f64, st: u32| match format {
                0x32 => ((d * 65535.0).round() as u16).to_le_bytes().to_vec(),
                0x33 => ((d * 16777215.0).round() as u32).to_le_bytes().to_vec(),
                0x34 => (d as f32).to_le_bytes().to_vec(),
                0x35 => ((d * 16777215.0).round() as u32 | st << 24).to_le_bytes().to_vec(),
                _ => [(d as f32).to_le_bytes(), st.to_le_bytes()].concat(),
            };
            // (The top byte of 24-bit depth alone says nothing.)
            let same = |a: &[u8], b: &[u8]| if format == 0x33 { a[..3] == b[..3] } else { a == b };
            let copy = |b: &mut Backend, mem: &mut GuestMemory, r: Region, at: u64, stride: u64, to_image: bool| {
                if !b.copy_guest(mem, k, r, 0, at, stride, 0, to_image).unwrap() {
                    assert!(!to_image && b.read_region(k, r, 0, at, stride).unwrap(), "format {format:x}");
                }
                b.flush_reads(mem).unwrap();
                b.wait_idle();
            };
            // A region across the edge, rows further apart than they are long.
            let (at, stride) = (0x1010_0000u64, 256u64);
            let r = Region { x: 6, y: 3, w: 12, h: 6, d: 1, ..Default::default() };
            copy(&mut b, &mut mem, r, at, stride, false);
            let px = |mem: &GuestMemory, at: u64, x: u64, y: u64| mem.read_vec(at + y * stride + x * bpp as u64, bpp).unwrap();
            assert!(same(&px(&mem, at, 0, 0), &texel(0.25, 0x12)), "format {format:x}: {:x?}", px(&mem, at, 0, 0));
            assert!(same(&px(&mem, at, 2, 1), &texel(1.0, 0xFE)), "format {format:x}: {:x?}", px(&mem, at, 2, 1));
            assert!(same(&px(&mem, at, 11, 5), &texel(0.25, 0x12)), "format {format:x}");
            // Other texels into the image, and out again.
            for y in 0..4 {
                for x in 0..5 {
                    mem.write(at + y * stride + x * bpp as u64, &texel(0.5 + x as f64 / 16.0, (16 * y + x) as u32)).unwrap();
                }
            }
            if !depth_converts(format, b.images[&k].format) {
                // (Stored as the guest's: in place, and there is no pool here.)
                continue;
            }
            copy(&mut b, &mut mem, Region { x: 7, y: 5, w: 5, h: 4, d: 1, ..Default::default() }, at, stride, true);
            let out = at + 0x8000;
            copy(&mut b, &mut mem, Region { x: 7, y: 5, w: 6, h: 4, d: 1, ..Default::default() }, out, stride, false);
            for y in 0..4 {
                for x in 0..5 {
                    let want = texel(0.5 + x as f64 / 16.0, (16 * y + x) as u32);
                    assert!(same(&px(&mem, out, x, y), &want), "format {format:x} at {x},{y}: {:x?} {want:x?}", px(&mem, out, x, y));
                }
            }
            assert!(same(&px(&mem, out, 5, 0), &texel(1.0, 0xFE)), "format {format:x}: the texel beside is as it was");
        }
    }

    #[test]
    fn depth_copies_to_buffers_and_back() {
        if !crate::ran_alone("vk::backend::tests::depth_copies_to_buffers_and_back") {
            depth_copies();
        }
    }

    /// The same on a GPU without 24-bit depth (AMD).
    #[test]
    fn depth_copies_without_24_bit_depth() {
        if !crate::ran_alone("vk::backend::tests::depth_copies_without_24_bit_depth") {
            unsafe { std::env::set_var("SWRC_DEPTH32", "1") };
            depth_copies();
        }
    }

    #[test]
    fn masked_clears_preserve_unmasked_channels() {
        if crate::ran_alone("vk::backend::tests::masked_clears_preserve_unmasked_channels") {
            return;
        }
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x10_0000, state::HEAP, perm::RW).unwrap();
        let surface = Surface {
            addr: 0x1000_0000,
            width: 4,
            height: 4,
            format: 0x25,
            tile_h: 0,
            stride: 16,
            ..Default::default()
        };
        let key = b.image(&mem, surface).unwrap();
        b.set_targets(vec![Some(key)], None);
        let red = vk::ClearColorValue { float32: [1.0, 0.0, 0.0, 1.0] };
        let blue = vk::ClearColorValue { float32: [0.0, 0.0, 1.0, 0.0] };
        b.clear(Clear::Color { index: 0, value: red }, Rect::full());
        b.clear_masked(0, blue, 0x4, Rect::full());
        b.download(&mut mem, key).unwrap();
        assert_eq!(mem.read_vec(surface.addr, 4).unwrap(), [255, 0, 255, 255]);
    }
}

/// Puts a read-back buffer of `size` bytes with those kept for reuse, four at
/// most: with four there, in place of the longest kept one of another size.
/// Returns the one that goes. (Buffers of sizes the window had before stayed
/// for good, and with four of them each frame made and freed its own.)
fn keep_buffer<T>(kept: &mut Vec<(u64, T)>, size: u64, buffer: T) -> Option<T> {
    let gone = if kept.len() < 4 {
        None
    } else {
        match kept.iter().position(|(n, _)| *n != size) {
            Some(i) => Some(kept.remove(i).1),
            None => return Some(buffer),
        }
    };
    kept.push((size, buffer));
    gone
}

/// A frame readback's mapped buffer, handed to the present thread
/// (`Backend::take_staged`).
pub struct StagedRows {
    staging: Staging,
    size: u64,
    device: vk::Device,
}

// Its memory stays mapped until the buffer is back with the backend.
unsafe impl Send for StagedRows {}

impl StagedRows {
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.staging.ptr, self.size as usize) }
    }
}

/// Hands a frame buffer from `take_staged` back for the next readback.
pub fn give_back_rows(r: StagedRows) {
    RETURNED_ROWS.lock().unwrap().push(r);
}

static RETURNED_ROWS: std::sync::Mutex<Vec<StagedRows>> = std::sync::Mutex::new(Vec::new());

/// The part of a `w` x `h` image that crop fractions (x, y, w, h) name, in
/// pixels: as `nvn::cmd::crop_frame` rounds them.
pub fn crop_rect(w: u32, h: u32, [fx, fy, fw, fh]: [f32; 4]) -> (u32, u32, u32, u32) {
    let (fwid, fhei) = (w as f32, h as f32);
    let cw = ((fw * fwid).round() as u32).clamp(1, w);
    let ch = ((fh * fhei).round() as u32).clamp(1, h);
    let cx = ((fx * fwid).round() as u32).min(w - cw);
    let cy = ((fy * fhei).round() as u32).min(h - ch);
    (cx, cy, cw, ch)
}

/// Frame read-back buffers, reused (see `Backend::recycle_rows`).
static ROW_BUFFERS: std::sync::Mutex<Vec<Vec<u8>>> = std::sync::Mutex::new(Vec::new());

/// Where an upload's guest bytes are: mapped guest memory (address, length)
/// or a copy.
#[derive(Clone)]
enum UnpackSource {
    Mapped(usize, usize),
    Owned(std::sync::Arc<Vec<u8>>),
}

impl UnpackSource {
    fn bytes(&self) -> &[u8] {
        match self {
            UnpackSource::Mapped(p, n) => unsafe { std::slice::from_raw_parts(*p as *const u8, *n) },
            UnpackSource::Owned(v) => v,
        }
    }
}

/// Threads that unpack texture uploads (block-linear to rows) off the GPU
/// queue thread.
mod unpack_pool {
    use std::sync::{Condvar, Mutex, OnceLock};

    pub type Job = Box<dyn FnOnce() + Send>;

    static OUTSTANDING: Mutex<usize> = Mutex::new(0);
    static DONE: Condvar = Condvar::new();

    fn sender() -> &'static Mutex<std::sync::mpsc::Sender<Job>> {
        static TX: OnceLock<Mutex<std::sync::mpsc::Sender<Job>>> = OnceLock::new();
        TX.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<Job>();
            let rx = std::sync::Arc::new(Mutex::new(rx));
            // Leave cores for the title's threads and the GPU queue thread.
            // SWRC_UNPACK_WORKERS=n: n threads; SWRC_UNPACK_LOW=1: below
            // the game's threads in priority.
            let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
            let wide = crate::vk::wide_unpack();
            let n = if wide { cores.saturating_sub(1).clamp(2, 16) } else { cores.saturating_sub(4).clamp(2, 8) };
            let n = crate::envs::var("SWRC_UNPACK_WORKERS").and_then(|v| v.parse::<usize>().ok()).unwrap_or(n).clamp(1, 32);
            let low = wide || crate::env_flag!("SWRC_UNPACK_LOW");
            if wide {
                eprintln!("[vk] texture unpacking: {n} threads below normal priority (SWRC_NO_WIDE_UNPACK=1: {})", cores.saturating_sub(4).clamp(2, 8));
            }
            for i in 0..n {
                let rx = rx.clone();
                let _ = std::thread::Builder::new().name(format!("swrc-unpack-{i}")).spawn(move || {
                    if low {
                        #[cfg(windows)]
                        unsafe {
                            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
                            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                        }
                        #[cfg(target_os = "linux")]
                        unsafe {
                            libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 5);
                        }
                    }
                    loop {
                        let job = rx.lock().unwrap().recv();
                        let Ok(job) = job else { return };
                        job();
                        let mut o = OUTSTANDING.lock().unwrap();
                        *o -= 1;
                        if *o == 0 {
                            DONE.notify_all();
                        }
                    }
                });
            }
            Mutex::new(tx)
        })
    }

    pub fn spawn(job: Job) {
        *OUTSTANDING.lock().unwrap() += 1;
        if sender().lock().unwrap().send(job).is_err() {
            *OUTSTANDING.lock().unwrap() -= 1;
        }
    }

    /// Waits until every unpack job has finished.
    pub fn wait() {
        let mut o = OUTSTANDING.lock().unwrap();
        while *o > 0 {
            o = DONE.wait(o).unwrap();
        }
    }
}
