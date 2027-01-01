//! Draws on the Vulkan device.
//!
//! Guest buffers (vertex, index, uniform, storage) are read in place: each
//! NVN memory pool is imported as a Vulkan buffer over the guest's own memory
//! (VK_EXT_external_memory_host), so a GPU address is a guest address and
//! nothing is copied. Without the extension the ranges a draw uses are copied
//! into transient memory instead.

use super::Device;
use super::backend::{Backend, pools, pools_generation};
use super::pipeline::{Kind, Pipeline};
use super::target::Surface;
use crate::memory::GuestMemory;
use ash::vk;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// A host-visible chunk transient data is carved from.
struct Chunk {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    ptr: *mut u8,
    size: u64,
    used: u64,
}

const CHUNK: u64 = 16 << 20;
/// The most one frame's copies may take.
const MAX_CHUNKS: u64 = 1 << 30;

/// Storage buffers bound with fewer bytes than this reach that far all the
/// same. The console doesn't check a shader's reads against the bound size;
/// Vulkan gives 0 past it. Mario Golf binds 16 bytes of a 32-byte block and
/// reads the size of its map from the rest (quirks.rs). 0: off.
static STORAGE_PAST_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_storage_past_size(bytes: u64) {
    STORAGE_PAST_SIZE.store(bytes, std::sync::atomic::Ordering::Relaxed);
}

/// The same for uniform buffers: Groove Coaster binds 0x15c bytes of its
/// score's block and its vertex shader reads the score's digits up to 0x174;
/// Vulkan's zeros past 0x160 drew 232,197 as "0,000,197" (quirks.rs). 0: off.
static UNIFORM_PAST_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

static COPY_UNIFORMS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, where guest memory is imported (a PC): uniform buffers are
/// copied for the GPU as where it is not, instead of read in place from
/// system memory. Tears of the Kingdom's lighting pass reads its blocks at
/// computed offsets in a loop: 65 ms a frame in place.
/// SWRC_NO_COPY_UNIFORMS=1: off; SWRC_COPY_UNIFORMS=1: on for any title.
pub fn set_copy_uniforms(on: bool) {
    COPY_UNIFORMS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn copy_uniforms() -> bool {
    (COPY_UNIFORMS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_COPY_UNIFORMS")) && !crate::env_flag!("SWRC_NO_COPY_UNIFORMS")
}

pub fn set_uniform_past_size(bytes: u64) {
    UNIFORM_PAST_SIZE.store(bytes, std::sync::atomic::Ordering::Relaxed);
}

static CHUNK_LATER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CHUNK_LATER_AFTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A title's size for a frame's later submitted pieces, in draws, in frames
/// of `busy` draws or more (this one so far or the one before; 0: the
/// default, 1000). SWRC_CHUNK_LATER=N overrides it.
pub fn set_chunk_later(draws: u32, busy: u32) {
    CHUNK_LATER.store(draws, std::sync::atomic::Ordering::Relaxed);
    CHUNK_LATER_AFTER.store(busy, std::sync::atomic::Ordering::Relaxed);
}

static CHUNK_PREIMPORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, where guest memory is imported (a PC): the 1 GiB chunk around
/// a new pool is imported by a background thread as soon as the GPU thread
/// sees the pool, instead of in the frame that first draws from it. Mario
/// Tennis Aces registers its match heap's pools ~150 frames before the GPU
/// reads one, and that frame took 196 ms (176 ms importing 1 GiB).
/// SWRC_NO_CHUNK_PREIMPORT=1: off; SWRC_CHUNK_PREIMPORT=1: on for any title.
pub fn set_chunk_preimport(on: bool) {
    CHUNK_PREIMPORT.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn chunk_preimport() -> bool {
    (CHUNK_PREIMPORT.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_CHUNK_PREIMPORT"))
        && !crate::env_flag!("SWRC_NO_CHUNK_PREIMPORT")
}

/// Pools registered since the GPU thread last looked for chunks to import
/// ahead (chunk mode; the flag saves the lock on every buffer binding).
static NEW_POOLS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static NEW_POOLS_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Chunks imported ahead, by base (separate from the pools' `PREP`: a pool
/// unregistered at a chunk's base must not take the chunk with it).
static CHUNK_PREP: Mutex<Option<HashMap<u64, Prep>>> = Mutex::new(None);
/// Chunks smaller than this are left to the frame (cheap, and many).
const CHUNK_PREIMPORT_MIN: u64 = 256 << 20;

/// Pools imported ahead of first use by a background thread: importing a
/// large pool takes tens of milliseconds, which used to land in the middle
/// of a frame the first time the GPU read from it.
enum Prep {
    /// Waiting for the importer.
    Queued,
    /// The importer is working on it.
    Working,
    Done(Option<Imported>),
}

struct Importer {
    device: ash::Device,
    host: ash::ext::external_memory_host::Device,
    align: u64,
    memory: vk::PhysicalDeviceMemoryProperties,
    /// Host address of guest address 0.
    base: usize,
    tx: std::sync::mpsc::Sender<(u64, u64, std::time::Instant, bool)>,
}

/// Pools are imported in the background only once they have existed this
/// long (SWRC_PREIMPORT_MS, default 500): the game creates and drops
/// thousands of short-lived pools, and importing those cost more than it saved.
/// SWRC_ANISO_NEAREST=1: samplers asking for anisotropy keep it on nearest
/// filtering too (before 0.4.9; see `Draws::sampler`).
fn aniso_nearest() -> bool {
    crate::env_flag!("SWRC_ANISO_NEAREST")
}

fn preimport_delay() -> std::time::Duration {
    static V: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_PREIMPORT_MS").and_then(|v| v.parse().ok()).unwrap_or(500));
    std::time::Duration::from_millis(*V)
}

static IMPORTER: OnceLock<Importer> = OnceLock::new();
static PREP: Mutex<Option<HashMap<u64, Prep>>> = Mutex::new(None);
static PREP_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Starts importing pools in the background (SWRC_PREIMPORT=1; off by
/// default). Measured 30 Nov: it removes the 70-100 ms first-use hitches
/// while walking, but importing pins guest memory and stalls the title's
/// threads while it runs, so loading (or everything, when rate-limited)
/// got slower. Kept for experiments.
pub fn start_importer(dev: &Device, host_base: *mut u8) {
    let Some(host) = &dev.host_memory else { return };
    let chunks = chunk_preimport();
    if !dev.import_all || !(crate::env_flag!("SWRC_PREIMPORT") || chunks) || IMPORTER.get().is_some() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<(u64, u64, std::time::Instant, bool)>();
    let imp = Importer {
        device: dev.device.clone(),
        host: host.clone(),
        align: dev.host_pointer_align,
        memory: dev.memory,
        base: host_base as usize,
        tx,
    };
    if IMPORTER.set(imp).is_err() {
        return;
    }
    // Pools registered before the importer started.
    let known: Vec<(u64, u64)> = pools().lock().unwrap().iter().map(|(b, s)| (*b, *s)).collect();
    for (b, s) in known {
        pre_import(b, s);
    }
    std::thread::Builder::new()
        .name("pool-import".into())
        .spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
                SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST);
            }
            let imp = IMPORTER.get().unwrap();
            for (base, size, at, chunk) in rx {
                if chunk {
                    import_chunk_ahead(imp, base, size);
                    continue;
                }
                // Let short-lived pools come and go first.
                let due = at + preimport_delay();
                let now = std::time::Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                }
                {
                    let mut g = PREP.lock().unwrap();
                    match g.as_mut().and_then(|m| m.get_mut(&base)) {
                        Some(p @ Prep::Queued) => *p = Prep::Working,
                        _ => continue, // taken by the GPU thread or unregistered
                    }
                }
                let started = std::time::Instant::now();
                let r = crate::stats::span("pool import (background)", || import_with(imp, base, size))
                    .map_err(|e| eprintln!("[vk] importing guest memory 0x{base:x}+0x{size:x}: {e}; copying instead"))
                    .ok();
                let mut g = PREP.lock().unwrap();
                match g.as_mut().and_then(|m| m.get_mut(&base)) {
                    Some(p @ Prep::Working) => *p = Prep::Done(r),
                    // Unregistered meanwhile: drop it.
                    _ => {
                        if let Some(i) = r {
                            unsafe {
                                imp.device.destroy_buffer(i.buffer, None);
                                imp.device.free_memory(i.memory, None);
                            }
                        }
                    }
                }
                PREP_CV.notify_all();
                // Importing pins memory, which stalls the title's threads
                // while it is busy (loading); rest at least as long.
                std::thread::sleep(started.elapsed().max(std::time::Duration::from_millis(4)));
            }
        })
        .ok();
}

/// Queues a newly registered pool for import (after preimport_delay).
pub fn pre_import(base: u64, size: u64) {
    let Some(imp) = IMPORTER.get() else { return };
    if chunk_preimport() {
        // (The chunk around it is found on the GPU thread, which knows what
        // is mapped and imported: `Resources::chunks_ahead`.)
        NEW_POOLS.lock().unwrap().push((base, size));
        NEW_POOLS_PENDING.store(true, std::sync::atomic::Ordering::Release);
        return;
    }
    PREP.lock().unwrap().get_or_insert_with(HashMap::new).insert(base, Prep::Queued);
    let _ = imp.tx.send((base, size, std::time::Instant::now(), false));
}

/// The importer thread's work for a chunk queued by `Resources::chunks_ahead`.
fn import_chunk_ahead(imp: &Importer, base: u64, size: u64) {
    {
        let mut g = CHUNK_PREP.lock().unwrap();
        match g.as_mut().and_then(|m| m.get_mut(&base)) {
            Some(p @ Prep::Queued) => *p = Prep::Working,
            _ => return, // taken by the GPU thread meanwhile
        }
    }
    let t = std::time::Instant::now();
    let r = crate::stats::span("pool import (background)", || import_with(imp, base, size))
        .map_err(|e| eprintln!("[vk] importing guest memory 0x{base:x}+0x{size:x} ahead: {e}"))
        .ok();
    if crate::env_flag!("SWRC_IMPORTLOG") {
        eprintln!(
            "[import] chunk 0x{base:x} size 0x{size:x} imported ahead in {:.2} ms ({})",
            t.elapsed().as_secs_f64() * 1000.0,
            if r.is_some() { "ok" } else { "failed" }
        );
    }
    if let Some(m) = CHUNK_PREP.lock().unwrap().as_mut() {
        m.insert(base, Prep::Done(r));
    }
    PREP_CV.notify_all();
}

/// The chunk [base, base + size) imported ahead: Some(import) when done
/// (waiting while it is in progress); None when the caller imports it.
fn take_chunk(base: u64, size: u64) -> Option<Imported> {
    let mut g = CHUNK_PREP.lock().unwrap();
    loop {
        let m = g.as_mut()?;
        match m.get(&base)? {
            Prep::Working => {
                let t = std::time::Instant::now();
                g = PREP_CV.wait(g).unwrap();
                if crate::env_flag!("SWRC_SLOWFRAMES") {
                    eprintln!("[vk] waited {:.1} ms for the import of chunk 0x{base:x}", t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            Prep::Queued => {
                m.remove(&base);
                return None;
            }
            Prep::Done(_) => {
                let Some(Prep::Done(r)) = m.remove(&base) else { unreachable!() };
                let i = r?;
                if i.size == size {
                    return Some(i);
                }
                // (What is mapped there changed since: imported again.)
                drop(g);
                let imp = IMPORTER.get()?;
                crate::memory::unpin(base, i.size);
                unsafe {
                    imp.device.destroy_buffer(i.buffer, None);
                    imp.device.free_memory(i.memory, None);
                }
                return None;
            }
        }
    }
}

/// Forgets an unregistered pool's background import.
pub fn forget_import(base: u64) {
    let Some(imp) = IMPORTER.get() else { return };
    let taken = PREP.lock().unwrap().as_mut().and_then(|m| m.remove(&base));
    if let Some(Prep::Done(Some(i))) = taken {
        crate::memory::unpin(base, i.size);
        unsafe {
            imp.device.destroy_buffer(i.buffer, None);
            imp.device.free_memory(i.memory, None);
        }
    }
}

/// The background import of `base`: Some(result) when done (waiting while it
/// is in progress); None when the caller should import it itself.
fn take_import(base: u64) -> Option<Option<Imported>> {
    let mut g = PREP.lock().unwrap();
    loop {
        let m = g.as_mut()?;
        match m.get(&base)? {
            Prep::Working => {
                let t = std::time::Instant::now();
                g = PREP_CV.wait(g).unwrap();
                crate::stats::span("pool import wait", || ());
                if crate::env_flag!("SWRC_SLOWFRAMES") {
                    eprintln!("[vk] waited {:.1} ms for the import of pool 0x{base:x}", t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            Prep::Queued => {
                // Not started: the caller imports it now.
                m.remove(&base);
                return None;
            }
            Prep::Done(_) => {
                let Some(Prep::Done(r)) = m.remove(&base) else { unreachable!() };
                return Some(r);
            }
        }
    }
}

fn import_with(imp: &Importer, base: u64, size: u64) -> Result<Imported, String> {
    import_raw(
        &imp.device,
        &imp.host,
        imp.align,
        &imp.memory,
        (imp.base + base as usize) as *mut std::ffi::c_void,
        size,
        base,
    )
    .inspect(|_| crate::memory::pin(base, size))
}

fn memory_type(memory: &vk::PhysicalDeviceMemoryProperties, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
    (0..memory.memory_type_count).find(|&i| bits & (1 << i) != 0 && memory.memory_types[i as usize].property_flags.contains(flags))
}

/// Imports host memory at `ptr` (guest `base`, `size` bytes) as a buffer.
fn import_raw(
    d: &ash::Device,
    host: &ash::ext::external_memory_host::Device,
    align: u64,
    memory: &vk::PhysicalDeviceMemoryProperties,
    ptr: *mut std::ffi::c_void,
    size: u64,
    base: u64,
) -> Result<Imported, String> {
    if !base.is_multiple_of(align) || !size.is_multiple_of(align) {
        return Err(format!("not aligned to 0x{align:x}"));
    }
    let ty = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
    let mut props = vk::MemoryHostPointerPropertiesEXT::default();
    unsafe { (host.fp().get_memory_host_pointer_properties_ext)(host.device(), ty, ptr, &mut props) }
        .result()
        .map_err(|e| format!("vkGetMemoryHostPointerProperties: {e}"))?;
    let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(ty);
    let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(Resources::USAGE).push_next(&mut ext), None) }
        .map_err(|e| format!("vkCreateBuffer: {e}"))?;
    let req = unsafe { d.get_buffer_memory_requirements(buffer) };
    let bits = req.memory_type_bits & props.memory_type_bits;
    let mt = memory_type(memory, bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)
        .or_else(|| memory_type(memory, bits, vk::MemoryPropertyFlags::empty()))
        .ok_or("no memory type for imported memory")?;
    let mut import = vk::ImportMemoryHostPointerInfoEXT::default().handle_type(ty).host_pointer(ptr);
    let mem = unsafe {
        d.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(size)
                .memory_type_index(mt)
                .push_next(&mut import),
            None,
        )
    }
    .map_err(|e| {
        unsafe { d.destroy_buffer(buffer, None) };
        format!("vkAllocateMemory (import): {e}")
    })?;
    unsafe { d.bind_buffer_memory(buffer, mem, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
    Ok(Imported { buffer, memory: mem, size, exported: false })
}

/// A guest memory pool imported as a buffer.
struct Imported {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    size: u64,
    /// GPU memory now at the pool's addresses (`Resources::export`).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    exported: bool,
}

type SamplerKey = ([u8; 32], bool, u32);

/// Transient memory and descriptor pools of one submission slot.
#[derive(Default)]
struct SlotRes {
    chunks: Vec<Chunk>,
    current: usize,
    descriptor_pools: Vec<vk::DescriptorPool>,
    pool_index: usize,
    blocks: Vec<Block>,
    blocks_used: usize,
    texel_views: Vec<vk::BufferView>,
}

/// A whole uniform block's room in GPU memory, kept by its slot: all zero
/// from `used` on.
struct Block {
    buffer: vk::Buffer,
    off: u64,
    ptr: *mut u8,
    used: usize,
}

/// The size of a block bound whole.
const BLOCK: usize = 0x1_0000;
/// How many are made at a time, and per slot at most.
const BLOCKS: usize = 16;
const MAX_BLOCKS: usize = 256;

/// Entries of `Resources::import_free`.
const IMPORT_FREE: usize = 4096;

/// The bytes of `b` up to its last that isn't zero.
fn used_bytes(b: &[u8]) -> usize {
    let (chunks, rest) = b.as_chunks::<64>();
    if rest.iter().any(|x| *x != 0) {
        return b.len();
    }
    let zero = |c: &[u8; 64]| c.as_chunks::<8>().0.iter().fold(0, |a, w| a | u64::from_ne_bytes(*w)) == 0;
    chunks.iter().rposition(|c| !zero(c)).map_or(0, |i| (i + 1) * 64)
}

const RECENT_COPIES: usize = 256;

fn no_copies() -> [(u64, u64, vk::Buffer, u64, u64); RECENT_COPIES] {
    [(0, 0, vk::Buffer::null(), 0, 0); RECENT_COPIES]
}

pub struct Resources {
    chunks: Vec<Chunk>,
    /// The active slot's texel buffer views (destroyed when its submission
    /// has completed).
    texel_views: Vec<vk::BufferView>,
    /// The active slot's whole uniform blocks (`block_copy`), and every
    /// slot's memory for them.
    blocks: Vec<Block>,
    blocks_used: usize,
    block_memory: Vec<(vk::Buffer, vk::DeviceMemory)>,
    current: usize,
    /// Every submission slot's chunks and pools; the active slot's entry is
    /// an empty placeholder while its contents are in the fields above.
    slots: Vec<SlotRes>,
    /// Imported guest memory, by start address: whole aligned chunks around
    /// the pools (see `chunk_for`), None where an import failed.
    imported: std::collections::BTreeMap<u64, Option<Imported>>,
    /// Generation, base and size of the last pools containing a guest
    /// buffer (a draw's uniform buffers and meshes are often in different
    /// pools: one entry missed, and the lookup locked the pool list).
    last_pool: [(u64, u64, u64); 4],
    /// The entry of `last_pool` replaced next.
    last_pool_next: usize,
    /// Base, size and buffer of the last imported range used.
    last_imported: Option<(u64, u64, vk::Buffer)>,
    /// `imported` as a sorted list for `imported_at` (made again after a
    /// change): (base, end, buffer, the largest end up to here). A range in
    /// no import (most of a draw's buffers, where memory is copied) was a
    /// walk over every import below it, a twentieth of the queue thread on
    /// a Steam Deck.
    import_list: Option<Vec<(u64, u64, vk::Buffer, u64)>>,
    /// 64 KiB granules no import touches (granule + 1, by granule modulo
    /// the size; cleared with `import_list`): where most look-ups end.
    import_free: Box<[u64]>,
    /// (descriptor, depth compare, anisotropy) -> sampler.
    samplers: crate::fasthash::FastMap<SamplerKey, vk::Sampler>,
    /// The last few sampler lookups (a draw's textures usually have
    /// samplers of their own: one entry missed most of the time).
    last_sampler: [Option<(SamplerKey, vk::Sampler)>; 4],
    last_sampler_next: usize,
    descriptor_pools: Vec<vk::DescriptorPool>,
    pool_index: usize,
    dummy_buffer: Option<(vk::Buffer, vk::DeviceMemory)>,
    /// Where unbound storage buffers go: shaders may write them, so not
    /// `dummy_buffer`, which unbound uniform buffers read as zeros.
    dummy_storage: Option<(vk::Buffer, vk::DeviceMemory)>,
    /// By view type, and whether a depth image (for shadow samplers).
    dummy_images: HashMap<(vk::ImageViewType, bool), (vk::Image, vk::DeviceMemory, vk::ImageView)>,
    dummy_sampler: vk::Sampler,
    /// Shared byte blocks uploaded in the active slot, by address (each kept
    /// alive here, so an address is not reused by another block meanwhile).
    shared: crate::fasthash::FastMap<usize, (std::sync::Arc<[u8]>, vk::Buffer, u64)>,
    /// Guest buffers copied in the active slot, by (address, size), with
    /// the write count read before copying: draws binding the same
    /// constants or geometry share one copy (and so the same descriptors)
    /// while no write touched its pages (`memory::unwritten_since`; dropping
    /// every copy on any write re-copied ~15 MB a frame on a Steam Deck, as
    /// the title's threads write guest memory through services thousands of
    /// times a frame).
    copies: crate::fasthash::FastMap<(u64, u64), (vk::Buffer, u64, u64)>,
    /// The last of them used, by address: draws in a row bind mostly the
    /// same buffers, and the map is too large for the CPU's nearer caches.
    /// (Address, size, buffer, offset, write count; size 0: none.)
    recent_copies: Box<[(u64, u64, vk::Buffer, u64, u64); RECENT_COPIES]>,
    /// `guest` imports the pool even when not every pool is (`guest_written`).
    force_import: bool,
    /// Imports replaced by a larger one at the same address (kept: the GPU
    /// may still be using them; freed with the rest).
    outgrown: Vec<Imported>,
    /// Exported ones (real memory, unlike imports) and how many more slots
    /// have to be free again before the GPU is done with each.
    #[cfg(target_os = "linux")]
    retired: Vec<(Imported, usize)>,
    pub pipelines: super::pipeline::Cache,
    pub draws: u64,
}

// The handles are plain values; all use happens under the backend's lock.
unsafe impl Send for Resources {}

impl Resources {
    /// Counts for SWRC_MEMLOG.
    pub fn report(&self) -> String {
        let chunk_bytes: u64 = self.chunks.iter().chain(self.slots.iter().flat_map(|s| s.chunks.iter())).map(|c| c.size).sum();
        let pools = self.descriptor_pools.len() + self.slots.iter().map(|s| s.descriptor_pools.len()).sum::<usize>();
        format!(
            "transient {} MB in {} chunks, descriptor pools {pools}, imports {}, samplers {}",
            chunk_bytes >> 20,
            self.chunks.len() + self.slots.iter().map(|s| s.chunks.len()).sum::<usize>(),
            self.imported.len(),
            self.samplers.len()
        )
    }
}

/// What a descriptor binds.
#[derive(Clone, Debug)]
pub enum Res {
    /// A guest buffer range.
    Guest { addr: u64, size: u64 },
    /// Bytes for this draw only (program constants, the support buffer).
    /// Shared bytes: the same allocation is uploaded once per slot.
    Bytes(std::sync::Arc<[u8]>),
    /// A texture and its sampler descriptor (pool format). `swizzle`: the
    /// swizzle, levels and layers (nvn::draw::texture).
    Texture { surface: Surface, sampler: [u8; 32], swizzle: u64 },
    /// An image a shader reads and writes (a storage image), at a mip level
    /// and of some layers (as `swizzle`, without one).
    Image { surface: Surface, level: u64 },
    /// Nothing bound: zeros / a transparent black texture.
    Null,
}

/// Dynamic state set in the command buffer being recorded (None: unknown).
#[derive(Default)]
pub struct DynCache {
    pipeline: Option<vk::Pipeline>,
    viewport: Option<[u32; 6]>,
    scissor: Option<(i32, i32, u32, u32)>,
    cull: Option<u32>,
    front: Option<i32>,
    topology: Option<i32>,
    depth_test: Option<bool>,
    depth_write: Option<bool>,
    depth_op: Option<i32>,
    depth_bounds_test: Option<bool>,
    depth_bounds: Option<(u32, u32)>,
    stencil_test: Option<bool>,
    stencil_ops: [Option<(i32, i32, i32, i32)>; 2],
    stencil_values: [Option<(u32, u32, u32)>; 2],
    depth_bias_enable: Option<bool>,
    depth_bias: Option<(u32, u32, u32)>,
    blend_constants: Option<[u32; 4]>,
    primitive_restart: Option<bool>,
    rasterizer_discard: Option<bool>,
    vertex: [Option<(vk::Buffer, u64, u64, u64)>; 32],
    index: Option<(vk::Buffer, u64, i32)>,
    /// The last push descriptor set: its layout and contents.
    push: Option<(vk::PipelineLayout, Vec<vk::DescriptorBufferInfo>, Vec<vk::DescriptorImageInfo>)>,
}

/// A viewport Vulkan accepts, or None when the draw should draw nothing: a
/// NaN or infinite value, or a zero width or height.
/// Sizes are clamped to `max_dims` (maxViewportDimensions), the corners to
/// `bounds` (viewportBoundsRange) and depths to 0..1; height may be negative
/// (flipped). Out-of-range viewports are invalid Vulkan, and an Intel driver
/// crashed on them.
pub fn safe_viewport(v: vk::Viewport, max_dims: [u32; 2], bounds: [f32; 2]) -> Option<vk::Viewport> {
    let all = [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth];
    if all.iter().any(|f| !f.is_finite()) || v.width == 0.0 || v.height == 0.0 {
        return None;
    }
    // Vulkan has no negative width: the same area, unmirrored.
    let v = if v.width < 0.0 { vk::Viewport { x: v.x + v.width, width: -v.width, ..v } } else { v };
    let (lo, hi) = (bounds[0], bounds[1]);
    if !(lo.is_finite() && hi.is_finite() && lo < hi) {
        return Some(v);
    }
    let x = v.x.clamp(lo, hi - 1.0);
    let width = v.width.min(max_dims[0].max(1) as f32).min(hi - x);
    let y = v.y.clamp(lo, hi);
    let mut height = v.height.abs().min(max_dims[1].max(1) as f32);
    // y + height must stay inside the bounds too (a flipped viewport ends above y).
    height = if v.height > 0.0 { height.min(hi - y) } else { height.min(y - lo) };
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(vk::Viewport {
        x,
        y,
        width,
        height: height.copysign(v.height),
        min_depth: v.min_depth.clamp(0.0, 1.0),
        max_depth: v.max_depth.clamp(0.0, 1.0),
    })
}

/// Dynamic state of a draw.
#[derive(Clone, Copy, Debug)]
pub struct Dynamic {
    pub viewport: vk::Viewport,
    pub scissor: vk::Rect2D,
    pub cull: vk::CullModeFlags,
    pub front: vk::FrontFace,
    pub topology: vk::PrimitiveTopology,
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_op: vk::CompareOp,
    pub depth_bounds: Option<(f32, f32)>,
    pub stencil_test: bool,
    /// fail, pass, depth fail, compare, for front and back.
    pub stencil_ops: [(vk::StencilOp, vk::StencilOp, vk::StencilOp, vk::CompareOp); 2],
    /// reference, compare mask, write mask, for front and back.
    pub stencil_values: [(u32, u32, u32); 2],
    pub depth_bias: Option<(f32, f32, f32)>,
    pub blend_constants: [f32; 4],
    pub primitive_restart: bool,
    pub rasterizer_discard: bool,
}

pub enum Index {
    /// (address, vk::IndexType) of guest indices.
    Guest(u64, vk::IndexType),
    /// Generated 32-bit indices.
    Generated(Vec<u32>),
}

pub struct Draw {
    pub pipeline: Arc<Pipeline>,
    /// Pipeline bindings flattened in order (arrays: one entry per element).
    pub resources: Vec<Res>,
    /// (stream, address, size, stride)
    pub vertex: Vec<(u32, u64, u64, u32)>,
    pub index: Option<Index>,
    pub count: u32,
    pub first: u32,
    pub base_vertex: i32,
    pub instances: u32,
    pub base_instance: u32,
    pub dynamic: Dynamic,
}

fn index_size(t: vk::IndexType) -> u64 {
    match t {
        vk::IndexType::UINT8_EXT => 1,
        vk::IndexType::UINT16 => 2,
        _ => 4,
    }
}

impl Resources {
    pub fn new(dev: &Device) -> Result<Resources, String> {
        let sampler = unsafe { dev.device.create_sampler(&vk::SamplerCreateInfo::default(), None) }.map_err(|e| format!("vkCreateSampler: {e}"))?;
        Ok(Resources {
            chunks: Vec::new(),
            current: 0,
            slots: (0..super::backend::SLOTS).map(|_| SlotRes::default()).collect(),
            imported: std::collections::BTreeMap::new(),
            last_pool: [(u64::MAX, 0, 0); 4],
            last_pool_next: 0,
            last_imported: None,
            import_list: None,
            import_free: vec![0; IMPORT_FREE].into_boxed_slice(),
            samplers: Default::default(),
            last_sampler: [None; 4],
            last_sampler_next: 0,
            descriptor_pools: Vec::new(),
            texel_views: Vec::new(),
            pool_index: 0,
            dummy_buffer: None,
            dummy_storage: None,
            dummy_images: HashMap::new(),
            dummy_sampler: sampler,
            shared: Default::default(),
            copies: Default::default(),
            blocks: Vec::new(),
            blocks_used: 0,
            block_memory: Vec::new(),
            recent_copies: Box::new(no_copies()),
            force_import: false,
            outgrown: Vec::new(),
            #[cfg(target_os = "linux")]
            retired: Vec::new(),
            pipelines: super::pipeline::Cache::new(),
            draws: 0,
        })
    }

    /// Exchanges the active fields with slot `i`'s stored ones.
    fn swap_with(&mut self, i: usize) {
        self.shared.clear();
        self.copies.clear();
        *self.recent_copies = no_copies();
        let o = &mut self.slots[i];
        std::mem::swap(&mut self.chunks, &mut o.chunks);
        std::mem::swap(&mut self.current, &mut o.current);
        std::mem::swap(&mut self.descriptor_pools, &mut o.descriptor_pools);
        std::mem::swap(&mut self.pool_index, &mut o.pool_index);
        std::mem::swap(&mut self.blocks, &mut o.blocks);
        std::mem::swap(&mut self.blocks_used, &mut o.blocks_used);
        std::mem::swap(&mut self.texel_views, &mut o.texel_views);
    }

    /// Stores the active slot `from`'s memory and pools and makes slot
    /// `to`'s the active ones.
    pub fn select_slot(&mut self, from: usize, to: usize) {
        if from != to {
            self.swap_with(from);
            self.swap_with(to);
        }
    }

    /// After slot `s`'s submission completed (`active` is recording): its
    /// memory and descriptors are free.
    pub fn reset_slot(&mut self, d: &ash::Device, s: usize, active: usize) {
        if s == active {
            self.reset(d);
        } else {
            self.swap_with(s);
            self.reset(d);
            self.swap_with(s);
        }
    }

    /// After the active slot's submission completed: transient memory and
    /// descriptors are free.
    pub fn reset(&mut self, d: &ash::Device) {
        self.pipelines.tick(d);
        self.shared.clear();
        self.copies.clear();
        *self.recent_copies = no_copies();
        #[cfg(target_os = "linux")]
        if !self.retired.is_empty() {
            for (_, left) in &mut self.retired {
                *left -= 1;
            }
            for (i, _) in self.retired.extract_if(.., |(_, left)| *left == 0) {
                unsafe {
                    d.destroy_buffer(i.buffer, None);
                    d.free_memory(i.memory, None);
                }
            }
        }
        for c in &mut self.chunks {
            c.used = 0;
        }
        for v in self.texel_views.drain(..) {
            unsafe { d.destroy_buffer_view(v, None) };
        }
        self.current = 0;
        for p in &self.descriptor_pools {
            unsafe {
                let _ = d.reset_descriptor_pool(*p, vk::DescriptorPoolResetFlags::empty());
            }
        }
        self.pool_index = 0;
        self.blocks_used = 0;
    }

    /// A copy of the 64 KB at `addr`, writing only the part in use: titles
    /// bind a whole block for shaders that read it at computed offsets and
    /// fill a few hundred bytes (Breath of the Wild updates one between
    /// draws, 224 whole copies a frame). The rest of the range reads as the
    /// zeros it holds. None: copy it as any other.
    fn block_copy(&mut self, dev: &Device, mem: &GuestMemory, addr: u64) -> Option<(vk::Buffer, u64)> {
        if !mem.is_mapped(addr, BLOCK as u64) || crate::env_flag!("SWRC_WHOLE_UNIFORMS") {
            return None;
        }
        if self.blocks_used == self.blocks.len() {
            if self.blocks.len() >= MAX_BLOCKS {
                return None;
            }
            let (buffer, memory, ptr) = Self::host_buffer(dev, (BLOCKS * BLOCK) as u64, Self::USAGE).ok()?;
            self.block_memory.push((buffer, memory));
            // (Its contents aren't known: zeroed by the first use.)
            self.blocks.extend((0..BLOCKS).map(|i| Block {
                buffer,
                off: (i * BLOCK) as u64,
                ptr: unsafe { ptr.add(i * BLOCK) },
                used: BLOCK,
            }));
        }
        let b = &mut self.blocks[self.blocks_used];
        self.blocks_used += 1;
        let from = unsafe { std::slice::from_raw_parts(mem.host_base().add(addr as usize), BLOCK) };
        let n = used_bytes(from);
        unsafe {
            std::ptr::copy_nonoverlapping(from.as_ptr(), b.ptr, n);
            if b.used > n {
                std::ptr::write_bytes(b.ptr.add(n), 0, b.used - n);
            }
        }
        b.used = n;
        Some((b.buffer, b.off))
    }

    pub(super) fn host_buffer(dev: &Device, size: u64, usage: vk::BufferUsageFlags) -> Result<(vk::Buffer, vk::DeviceMemory, *mut u8), String> {
        super::room::check_needed(size)?;
        let d = &dev.device;
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(usage), None) }.map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let mt = dev
            .memory_type(
                req.memory_type_bits,
                vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            )
            .ok_or("no host-visible memory")?;
        let memory = unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }
            .map_err(|e| format!("vkAllocateMemory: {e}"))?;
        unsafe { d.bind_buffer_memory(buffer, memory, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
        let ptr = unsafe { d.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }.map_err(|e| format!("vkMapMemory: {e}"))? as *mut u8;
        Ok((buffer, memory, ptr))
    }

    pub(super) const USAGE: vk::BufferUsageFlags = vk::BufferUsageFlags::from_raw(
        vk::BufferUsageFlags::VERTEX_BUFFER.as_raw()
            | vk::BufferUsageFlags::INDEX_BUFFER.as_raw()
            | vk::BufferUsageFlags::UNIFORM_BUFFER.as_raw()
            | vk::BufferUsageFlags::STORAGE_BUFFER.as_raw()
            | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER.as_raw()
            | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER.as_raw()
            | vk::BufferUsageFlags::INDIRECT_BUFFER.as_raw()
            | vk::BufferUsageFlags::TRANSFER_SRC.as_raw()
            | vk::BufferUsageFlags::TRANSFER_DST.as_raw(),
    );

    /// Copies `data` into transient memory (aligned for any use).
    /// `bytes` in transient memory, uploaded once per slot for one allocation
    /// (a program's c1, a cached c2 or support buffer bound by many draws).
    pub fn shared_upload(&mut self, dev: &Device, bytes: &std::sync::Arc<[u8]>) -> Result<(vk::Buffer, u64), String> {
        let key = bytes.as_ptr() as usize;
        if let Some((b, buf, off)) = self.shared.get(&key)
            && b.len() == bytes.len()
        {
            return Ok((*buf, *off));
        }
        let (buf, off) = self.transient(dev, bytes)?;
        if self.shared.len() > 4096 {
            self.shared.clear();
        }
        self.shared.insert(key, (bytes.clone(), buf, off));
        Ok((buf, off))
    }

    pub fn transient(&mut self, dev: &Device, data: &[u8]) -> Result<(vk::Buffer, u64), String> {
        let align = dev
            .limits
            .min_uniform_buffer_offset_alignment
            .max(dev.limits.min_storage_buffer_offset_alignment)
            .max(16);
        let size = (data.len() as u64).max(16);
        loop {
            if let Some(c) = self.chunks.get_mut(self.current) {
                let at = c.used.next_multiple_of(align);
                if at + size <= c.size {
                    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), c.ptr.add(at as usize), data.len()) };
                    c.used = at + size;
                    return Ok((c.buffer, at));
                }
                if self.current + 1 < self.chunks.len() {
                    self.current += 1;
                    continue;
                }
            }
            let csize = CHUNK.max(size.next_power_of_two());
            // Without a limit a title whose buffers are copied for every
            // draw fills the memory, and a Steam Deck's driver then hangs
            // until a restart (Civilization VII's menu).
            let held: u64 = self.chunks.iter().map(|c| c.size).sum();
            if held + csize > MAX_CHUNKS {
                return Err(format!("{} MB of copied buffers in one frame: no more", held >> 20));
            }
            let (buffer, memory, ptr) = Self::host_buffer(dev, csize, Self::USAGE)?;
            self.chunks.push(Chunk {
                buffer,
                memory,
                ptr,
                size: csize,
                used: 0,
            });
            self.current = self.chunks.len() - 1;
        }
    }

    /// The imported buffer over guest range [addr, addr + size), if the
    /// range is in an imported memory pool (writes land in guest memory).
    pub fn guest_in_place(&mut self, dev: &Device, mem: &GuestMemory, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        let (buf, off) = self.guest(dev, mem, addr, size).ok()?;
        self.last_imported.is_some_and(|(_, _, b)| b == buf).then_some((buf, off))
    }

    /// `guest` for a range the GPU writes (a storage buffer): its pool is
    /// imported even where the others are copied, so the writes land in
    /// guest memory and later reads (copied or not) see them.
    pub fn guest_written(&mut self, dev: &Device, mem: &GuestMemory, addr: u64, size: u64) -> Result<(vk::Buffer, u64), String> {
        self.force_import = true;
        let r = self.guest(dev, mem, addr, size);
        self.force_import = false;
        r
    }

    /// The guest range to import for pool [base, base + size): the largest
    /// aligned chunk (1 GiB down to 1 MiB, SWRC_IMPORT_CHUNK_MB caps it)
    /// around the pool that is fully mapped and not already imported, else
    /// the pool itself. Measured 1 Dec (Slumbering Weald load): 64 MiB chunks
    /// left two imports (64 ms) in the first frame of an area; with 1 GiB
    /// the title's heap is imported in two goes while it loads (~170 ms
    /// each, no frame shown then) and that frame went 135 -> 69 ms. Up to
    /// ~2 GB stays pinned.
    fn chunk_for(dev: &Device, mem: &GuestMemory, base: u64, size: u64) -> (u64, u64) {
        let align = dev.host_pointer_align.max(1);
        // GPU-side writes (super::gpu_side_writes): each pool by itself,
        // aligned outwards, as Pluckomp imports them; nothing around it (the
        // game's heap) is pinned.
        if super::gpu_side_writes() && crate::envs::var("SWRC_IMPORT_CHUNK_MB").is_none() {
            let (start, end) = (base / align * align, (base + size).div_ceil(align) * align);
            if mem.is_mapped(start, end - start) {
                return (start, end - start);
            }
            return (base, size);
        }
        let max_mb = crate::envs::var("SWRC_IMPORT_CHUNK_MB").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1024);
        let mut c = max_mb << 20;
        while c >= 1 << 20 {
            let start = base / c * c;
            let end = (base + size).div_ceil(c) * c;
            if start.is_multiple_of(align) && mem.is_mapped(start, end - start) {
                return (start, end - start);
            }
            c /= 2;
        }
        (base, size)
    }

    /// `guest` for a uniform buffer: a copy already made in this slot is
    /// reused while guest memory is unwritten (imported memory needs none).
    pub fn guest_uniform(&mut self, dev: &Device, mem: &GuestMemory, addr: u64, size: u64) -> Result<(vk::Buffer, u64), String> {
        let copied = dev.import_all && copy_uniforms() && mem.is_mapped(addr, size);
        if dev.import_all && !copied {
            return self.guest(dev, mem, addr, size);
        }
        // In a pool imported because the GPU writes it: read in place.
        if dev.host_memory.is_some()
            && !copied
            && let Some(r) = self.imported_at(addr, addr + size)
        {
            return Ok(r);
        }
        use std::sync::atomic::Ordering::Relaxed;
        // Counted only for the draw-phase report (shared atomics per uniform
        // buffer were a measurable cost on a Steam Deck).
        let count = crate::env_flag!("SWRC_OPPROF");
        let slot = ((addr >> 8) ^ (addr >> 16)) as usize % RECENT_COPIES;
        let (a, s, b, o, n) = self.recent_copies[slot];
        if (a, s) == (addr, size) && size != 0 {
            let now = crate::memory::write_count();
            if now == n || crate::memory::unwritten_since(addr, size, n) {
                self.recent_copies[slot].4 = now;
                if count {
                    COPY_STATS[0].fetch_add(1, Relaxed);
                }
                return Ok((b, o));
            }
        }
        if let Some(&(b, o, n)) = self.copies.get(&(addr, size)) {
            if crate::memory::unwritten_since(addr, size, n) {
                if count {
                    COPY_STATS[0].fetch_add(1, Relaxed);
                }
                self.recent_copies[slot] = (addr, size, b, o, n);
                return Ok((b, o));
            }
            if count {
                COPY_STATS[2].fetch_add(1, Relaxed);
            }
        }
        if count {
            COPY_STATS[1].fetch_add(1, Relaxed);
            COPY_STATS[3].fetch_add(size, Relaxed);
        }
        let n = crate::memory::write_count();
        let r = match (size == BLOCK as u64).then(|| self.block_copy(dev, mem, addr)).flatten() {
            Some(r) => r,
            None if copied => {
                let from = unsafe { std::slice::from_raw_parts(mem.host_base().add(addr as usize), size as usize) };
                self.transient(dev, from)?
            }
            None => self.guest(dev, mem, addr, size)?,
        };
        self.copies.insert((addr, size), (r.0, r.1, n));
        self.recent_copies[slot] = (addr, size, r.0, r.1, n);
        Ok(r)
    }

    /// Guest range [addr, addr + size) in a pool the GPU shares (imported
    /// because it writes it), where others are copied.
    pub fn shared_pool(&mut self, dev: &Device, addr: u64, size: u64) -> Option<(vk::Buffer, u64)> {
        dev.host_memory.as_ref()?;
        self.imported_at(addr, addr + size)
    }

    /// The registered pool containing `[addr, end)`. Pool registration can
    /// happen on another thread, so the cached hit carries its generation.
    pub(super) fn pool_at(&mut self, addr: u64, end: u64) -> Option<(u64, u64)> {
        let generation = pools_generation();
        for &(g, base, size) in &self.last_pool {
            if g == generation && addr >= base && end <= base + size {
                return Some((base, size));
            }
        }
        let hit = pools().lock().unwrap().range(..=addr).next_back().map(|(b, s)| (*b, *s));
        if let Some((base, size)) = hit
            && end <= base + size
        {
            self.last_pool[self.last_pool_next] = (generation, base, size);
            self.last_pool_next = (self.last_pool_next + 1) % self.last_pool.len();
            return Some((base, size));
        }
        None
    }

    /// An imported range containing `[addr, end)`. Imports are only added,
    /// and are destroyed with `Resources`, so this cache needs no generation.
    fn imported_at(&mut self, addr: u64, end: u64) -> Option<(vk::Buffer, u64)> {
        if let Some((base, size, buffer)) = self.last_imported
            && addr >= base
            && end <= base + size
        {
            return Some((buffer, addr - base));
        }
        // Imports can overlap (a chunk around a later pool can start below
        // an earlier, smaller one), so the nearest import below `addr` is
        // not always the one holding it: Smash's skinning output, in a pool
        // past a 2 MiB chunk's end but inside an 8 MiB chunk starting below
        // it, was bound as a copy and the compute shader's writes were lost
        // (stage models drawn from stale vertices as giant slabs).
        // Chunks are at most 1 GiB; a pool imported by itself can be larger.
        let granule = addr >> 16;
        let one_granule = (end.max(addr + 1) - 1) >> 16 == granule;
        let slot = granule as usize % IMPORT_FREE;
        if self.import_list.is_none() {
            self.import_free.fill(0);
        } else if one_granule && self.import_free[slot] == granule + 1 {
            return None;
        }
        // (The same walk, nearest first, over a list that says when no
        // import further down reaches `end`.)
        let list = self.import_list.get_or_insert_with(|| {
            let mut reach = 0;
            self.imported
                .iter()
                .filter_map(|(&base, i)| i.as_ref().map(|i| (base, i)))
                .map(|(base, i)| {
                    reach = reach.max(base + i.size);
                    (base, base + i.size, i.buffer, reach)
                })
                .collect()
        });
        let mut n = list.partition_point(|e| e.0 <= addr);
        while n > 0 {
            n -= 1;
            let (base, top, buffer, reach) = list[n];
            if reach < end || addr - base > 1 << 36 {
                break;
            }
            if end <= top {
                self.last_imported = Some((base, top - base, buffer));
                return Some((buffer, addr - base));
            }
        }
        // Remembered when no import starts in its granule or reaches into it.
        if one_granule {
            let (start, stop) = (granule << 16, (granule + 1) << 16);
            let below = list.partition_point(|e| e.0 < stop);
            if below == 0 || list[below - 1].3 <= start {
                self.import_free[slot] = granule + 1;
            }
        }
        None
    }

    /// Chunk mode (`chunk_preimport`): the chunks around pools registered
    /// since the last look, queued for the importer thread where no import
    /// covers them yet.
    fn chunks_ahead(&mut self, dev: &Device, mem: &GuestMemory) {
        NEW_POOLS_PENDING.store(false, std::sync::atomic::Ordering::Release);
        let new = std::mem::take(&mut *NEW_POOLS.lock().unwrap());
        let Some(imp) = IMPORTER.get() else { return };
        for (base, size) in new {
            // (Still registered: short-lived pools are gone by now.)
            if self.pool_at(base, base + size) != Some((base, size)) {
                continue;
            }
            let (cbase, csize) = Self::chunk_for(dev, mem, base, size);
            if cbase == base || csize < CHUNK_PREIMPORT_MIN || self.imported.contains_key(&cbase) || self.imported_at(cbase, cbase + csize).is_some() {
                continue;
            }
            let mut g = CHUNK_PREP.lock().unwrap();
            let m = g.get_or_insert_with(HashMap::new);
            if m.contains_key(&cbase) {
                continue;
            }
            m.insert(cbase, Prep::Queued);
            drop(g);
            if crate::env_flag!("SWRC_IMPORTLOG") {
                eprintln!("[import] chunk 0x{cbase:x} size 0x{csize:x} queued ahead for pool 0x{base:x}+0x{size:x}");
            }
            let _ = imp.tx.send((cbase, csize, std::time::Instant::now(), true));
        }
    }

    /// The buffer holding guest range [addr, addr + size).
    pub fn guest(&mut self, dev: &Device, mem: &GuestMemory, addr: u64, size: u64) -> Result<(vk::Buffer, u64), String> {
        let end = addr + size;
        // Copying (only pools the GPU writes are imported): a range in such
        // a pool is read in place, any other is copied.
        if !dev.import_all && !self.force_import && dev.host_memory.is_some() {
            if let Some(r) = self.imported_at(addr, end) {
                return Ok(r);
            }
        } else if let Some(host) = &dev.host_memory
            && let Some((base, psize)) = self.pool_at(addr, end)
        {
            if NEW_POOLS_PENDING.load(std::sync::atomic::Ordering::Acquire) {
                self.chunks_ahead(dev, mem);
            }
            // An import already covering the range (chunks hold many pools).
            if let Some(r) = self.imported_at(addr, end) {
                return Ok(r);
            }
            // Only the pools the GPU writes: each by itself (AMD on Linux
            // revalidates imported memory on every submission, so the less
            // the better).
            let (mut cbase, mut csize) = if dev.import_all {
                Self::chunk_for(dev, mem, base, psize)
            } else {
                (base, psize)
            };
            // Moved memory that the new range only partly covers would be
            // given up for it (`retire`), and the next pool there moved
            // again, larger: Shining Pearl's world load on a Deck moved the
            // same few hundred MB back and forth 25 times a frame, each a
            // new allocation while the last waited to be freed, from 4 to
            // 7.6 GB of graphics memory (the kernel's limit is 8). The range
            // grows to cover what is moved around it instead.
            #[cfg(target_os = "linux")]
            if dev.export.is_some() {
                (cbase, csize) = self.hull_of_moved(dev, mem, cbase, csize);
                // (Moved memory starting where the hull does: replaced too.)
                if let Some(Some(old)) = self.imported.get(&cbase)
                    && old.exported
                    && old.size < csize
                {
                    self.retire(cbase, csize);
                }
            }
            // A pool freed and made again, larger, at the same address
            // (Smash between matches): its old import doesn't reach the new
            // end, and the storage buffer there was a copy again. It is
            // imported again. Importing every pool too: where no larger
            // chunk around a pool is mapped, the chunk is the pool itself
            // (Pikmin 4 made a 4 MB pool again at 5.5 MB, and the old import
            // left the new one copied in full for every draw: about a
            // quarter of the GPU thread's time).
            if (!dev.import_all || !crate::env_flag!("SWRC_NO_REIMPORT_GROWN"))
                && let Some(Some(old)) = self.imported.get(&cbase)
                && old.size < csize
                && !self.retire(cbase, csize)
                && let Some(Some(old)) = self.imported.remove(&cbase)
            {
                self.outgrown.push(old);
                self.last_imported = None;
                self.import_list = None;
            }
            #[cfg(target_os = "linux")]
            if dev.export.is_some() && !self.imported.contains_key(&cbase) {
                self.retire(cbase, csize);
            }
            if !self.imported.contains_key(&cbase) {
                let ahead = if cbase != base { take_chunk(cbase, csize) } else { None };
                let r = match ahead.map(|i| Some(Some(i))).unwrap_or_else(|| take_import(base)) {
                    Some(r) if cbase == base || r.as_ref().is_some_and(|i| i.size == csize) => r,
                    _ => crate::stats::span("pool import (in frame)", || {
                        let t = std::time::Instant::now();
                        // Each import costs a fixed ~25 ms in the driver
                        // whatever its size, so a chunk around the pool is
                        // imported once for all pools inside it.
                        let r = Self::import(dev, host, mem, cbase, csize)
                            .or_else(|_| Self::import(dev, host, mem, base, psize).map(|i| (i, base)).map(|(i, _)| i))
                            .map_err(|e| eprintln!("[vk] importing guest memory 0x{base:x}+0x{psize:x}: {e}; copying instead"))
                            .ok();
                        if crate::env_flag!("SWRC_IMPORTLOG") {
                            eprintln!(
                                "[import] chunk 0x{cbase:x} size 0x{csize:x} ({:.2} MB) for pool 0x{base:x}+0x{psize:x} in {:.2} ms",
                                csize as f64 / 1048576.0,
                                t.elapsed().as_secs_f64() * 1000.0
                            );
                        }
                        r
                    }),
                };
                // A failed chunk import fell back to the pool itself.
                let key = match &r {
                    Some(i) if i.size == csize => cbase,
                    Some(_) => base,
                    None => cbase,
                };
                self.imported.insert(key, r);
                self.import_list = None;
            } else if cbase != base
                && !crate::env_flag!("SWRC_NO_SELF_IMPORT")
                && !self.imported.contains_key(&base)
                && self.imported_at(addr, end).is_none()
            {
                // The chunk's start is taken by an import that doesn't
                // reach this pool (made earlier, when less around it was
                // mapped, or failed): the pool is imported by itself.
                let r = Self::import(dev, host, mem, base, psize)
                    .map_err(|e| eprintln!("[vk] importing guest memory 0x{base:x}+0x{psize:x}: {e}; copying instead"))
                    .ok();
                if crate::env_flag!("SWRC_IMPORTLOG") {
                    eprintln!("[import] pool 0x{base:x}+0x{psize:x} by itself (chunk 0x{cbase:x} taken)");
                }
                self.imported.insert(base, r);
                self.import_list = None;
            }
            if let Some(r) = self.imported_at(addr, end) {
                return Ok(r);
            }
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
                eprintln!(
                    "[vk] guest buffer 0x{addr:x}+0x{size:x} in pool 0x{base:x}+0x{psize:x} is copied: no import covers it (chunk 0x{cbase:x}+0x{csize:x})"
                );
            }
        } else if dev.host_memory.is_some() && size >= 256 {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
                eprintln!("[vk] guest buffer 0x{addr:x}+0x{size:x} is in no registered pool: copied");
            }
        }
        // Mapped memory is copied straight into the upload chunk.
        if mem.is_mapped(addr, size) {
            let src = unsafe { std::slice::from_raw_parts(mem.host_base().add(addr as usize), size as usize) };
            return self.transient(dev, src);
        }
        let bytes = mem
            .read_vec(addr, size as usize)
            .map_err(|e| format!("guest buffer 0x{addr:x}+0x{size:x}: 0x{e:x}"))?;
        self.transient(dev, &bytes)
    }

    /// [base, base + size) widened to every moved range it overlaps but
    /// doesn't hold (when the whole is mapped and aligned), so that no moved
    /// memory is moved again in pieces.
    #[cfg(target_os = "linux")]
    fn hull_of_moved(&self, dev: &Device, mem: &GuestMemory, base: u64, size: u64) -> (u64, u64) {
        let (mut start, mut end) = (base, base + size);
        for _ in 0..8 {
            let (mut s, mut e) = (start, end);
            for (b, i) in self.imported.range(..end) {
                if let Some(i) = i
                    && i.exported
                    && b + i.size > start
                {
                    s = s.min(*b);
                    e = e.max(b + i.size);
                }
            }
            if (s, e) == (start, end) {
                break;
            }
            // (At most what chunk_for takes: a move holds the old memory
            // and the new at once until the GPU is done with the old.)
            if e - s > 1 << 30 || !s.is_multiple_of(dev.host_pointer_align.max(1)) || !mem.is_mapped(s, e - s) {
                return (base, size);
            }
            (start, end) = (s, e);
        }
        (start, end - start)
    }

    /// Before [base, base + size) is moved into new GPU memory (`export`):
    /// what was exported in it is out of date from then on, and freed once
    /// the GPU is done with it. (Its contents are complete: the title waits
    /// for the GPU before it gives a pool's memory to another.) False where
    /// nothing is exported.
    fn retire(&mut self, base: u64, size: u64) -> bool {
        #[cfg(target_os = "linux")]
        {
            let old: Vec<u64> = self
                .imported
                .range(..base + size)
                .filter(|(b, i)| i.as_ref().is_some_and(|i| i.exported && **b + i.size > base))
                .map(|(b, _)| *b)
                .collect();
            for b in &old {
                if let Some(Some(i)) = self.imported.remove(b) {
                    self.retired.push((i, super::backend::SLOTS * 2));
                }
            }
            if !old.is_empty() {
                self.last_imported = None;
                self.import_list = None;
            }
            !old.is_empty()
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (base, size);
            false
        }
    }

    /// Guest range [base, base + size) moved into GPU memory, exported as a
    /// dma-buf and mapped at the same addresses (as Savage Wind Recomp, MIT,
    /// does with its whole heap): memory like any other to the driver, and
    /// cached, so the title reads and writes it at its usual speed.
    #[cfg(target_os = "linux")]
    fn export(dev: &Device, fds: &ash::khr::external_memory_fd::Device, mem: &GuestMemory, base: u64, size: u64) -> Result<Imported, String> {
        use std::os::fd::{AsFd, FromRawFd, OwnedFd};
        super::room::check(size)?;
        let ty = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
        let d = &dev.device;
        let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(ty);
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(Self::USAGE).push_next(&mut ext), None) }
            .map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        use vk::MemoryPropertyFlags as P;
        let want = P::HOST_VISIBLE | P::HOST_COHERENT | P::HOST_CACHED;
        let mt = (0..dev.memory.memory_type_count).find(|&i| {
            let f = dev.memory.memory_types[i as usize].property_flags;
            req.memory_type_bits & (1 << i) != 0 && f.contains(want) && !f.intersects(P::DEVICE_COHERENT_AMD)
        });
        let mut memory = vk::DeviceMemory::null();
        let mut make = || {
            let mt = mt.ok_or("no cached memory type")?;
            let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(ty);
            let info = vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt).push_next(&mut export);
            memory = unsafe { d.allocate_memory(&info, None) }.map_err(|e| format!("vkAllocateMemory: {e}"))?;
            unsafe { d.bind_buffer_memory(buffer, memory, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
            let info = vk::MemoryGetFdInfoKHR::default().memory(memory).handle_type(ty);
            let fd = unsafe { fds.get_memory_fd(&info) }.map_err(|e| format!("vkGetMemoryFd: {e}"))?;
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            crate::memory::moved::replace(mem, base, size, fd.as_fd())
        };
        match make() {
            Ok(()) => Ok(Imported { buffer, memory, size, exported: true }),
            Err(e) => {
                unsafe {
                    d.destroy_buffer(buffer, None);
                    d.free_memory(memory, None);
                }
                Err(e)
            }
        }
    }

    fn import(dev: &Device, host: &ash::ext::external_memory_host::Device, mem: &GuestMemory, base: u64, size: u64) -> Result<Imported, String> {
        #[cfg(target_os = "linux")]
        if let Some(fds) = &dev.export {
            let t = std::time::Instant::now();
            match Self::export(dev, fds, mem, base, size) {
                Ok(i) => {
                    if crate::env_flag!("SWRC_IMPORTLOG") {
                        eprintln!("[import] 0x{base:x}+0x{size:x} moved into GPU memory in {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
                    }
                    return Ok(i);
                }
                // Near the kernel's limit (room.rs): not imported either,
                // which takes as much of it (and then failed where moved
                // memory was near: Shining Pearl on a Deck), but copied.
                Err(e) if e.starts_with("graphics memory") => return Err(e),
                Err(e) => eprintln!("[vk] moving 0x{base:x}+0x{size:x} into GPU memory: {e}; importing it"),
            }
        }
        let align = dev.host_pointer_align;
        if !base.is_multiple_of(align) || !size.is_multiple_of(align) {
            return Err(format!("not aligned to 0x{align:x}"));
        }
        let ptr = unsafe { mem.host_base().add(base as usize) } as *mut std::ffi::c_void;
        let ty = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
        let mut props = vk::MemoryHostPointerPropertiesEXT::default();
        unsafe { (host.fp().get_memory_host_pointer_properties_ext)(host.device(), ty, ptr, &mut props) }
            .result()
            .map_err(|e| format!("vkGetMemoryHostPointerProperties: {e}"))?;
        let d = &dev.device;
        let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(ty);
        let buffer = unsafe { d.create_buffer(&vk::BufferCreateInfo::default().size(size).usage(Self::USAGE).push_next(&mut ext), None) }
            .map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { d.get_buffer_memory_requirements(buffer) };
        let bits = req.memory_type_bits & props.memory_type_bits;
        let mt = dev
            .memory_type(bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)
            .or_else(|| dev.memory_type(bits, vk::MemoryPropertyFlags::empty()))
            .ok_or("no memory type for imported memory")?;
        let mut import = vk::ImportMemoryHostPointerInfoEXT::default().handle_type(ty).host_pointer(ptr);
        let memory = unsafe {
            d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(size)
                    .memory_type_index(mt)
                    .push_next(&mut import),
                None,
            )
        }
        .map_err(|e| {
            unsafe { d.destroy_buffer(buffer, None) };
            format!("vkAllocateMemory (import): {e}")
        })?;
        unsafe { d.bind_buffer_memory(buffer, memory, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
        crate::memory::pin(base, size);
        Ok(Imported { buffer, memory, size, exported: false })
    }

    fn dummy_buffer(&mut self, dev: &Device) -> Result<vk::Buffer, String> {
        if self.dummy_buffer.is_none() {
            let (b, m, ptr) = Self::host_buffer(dev, 0x10000, Self::USAGE)?;
            unsafe { std::ptr::write_bytes(ptr, 0, 0x10000) };
            self.dummy_buffer = Some((b, m));
        }
        Ok(self.dummy_buffer.unwrap().0)
    }

    /// The sink for unbound storage buffers (see `dummy_storage`). Pokemon
    /// Violet's shaders write through unbound ones; sharing the zero buffer,
    /// its full-screen passes then read a vertex id offset (driver constant
    /// c0[0x640], unbound) of garbage and drew half the screen in streaks.
    fn dummy_storage(&mut self, dev: &Device) -> Result<vk::Buffer, String> {
        if self.dummy_storage.is_none() {
            let (b, m, ptr) = Self::host_buffer(dev, 0x10000, Self::USAGE)?;
            unsafe { std::ptr::write_bytes(ptr, 0, 0x10000) };
            self.dummy_storage = Some((b, m));
        }
        Ok(self.dummy_storage.unwrap().0)
    }

    /// A texel buffer view of `range` bytes of `buffer` at `offset`, kept
    /// until the active slot's submission has completed.
    fn texel_view(&mut self, dev: &Device, buffer: vk::Buffer, offset: u64, range: u64, format: vk::Format) -> Result<vk::BufferView, String> {
        let v = unsafe {
            dev.device
                .create_buffer_view(&vk::BufferViewCreateInfo::default().buffer(buffer).format(format).offset(offset).range(range), None)
        }
        .map_err(|e| format!("vkCreateBufferView: {e}"))?;
        self.texel_views.push(v);
        Ok(v)
    }

    /// A 1x1 (x6 for cubes) transparent black image of the given view type.
    /// `depth`: a D32 one at depth 0, for a shadow sampler (Vulkan compares
    /// against depth formats only; `Backend::twins_active`).
    pub fn dummy_image(&mut self, dev: &Device, cb: vk::CommandBuffer, ty: vk::ImageViewType, depth: bool) -> Result<vk::ImageView, String> {
        if let Some((_, _, v)) = self.dummy_images.get(&(ty, depth)) {
            return Ok(*v);
        }
        let (format, aspect, usage) = if depth {
            (vk::Format::D32_SFLOAT, vk::ImageAspectFlags::DEPTH, vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST)
        } else {
            (
                vk::Format::R8G8B8A8_UNORM,
                vk::ImageAspectFlags::COLOR,
                vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_DST,
            )
        };
        let d = &dev.device;
        let (image_type, layers, flags) = match ty {
            vk::ImageViewType::TYPE_3D => (vk::ImageType::TYPE_3D, 1, vk::ImageCreateFlags::empty()),
            vk::ImageViewType::CUBE | vk::ImageViewType::CUBE_ARRAY => (vk::ImageType::TYPE_2D, 6, vk::ImageCreateFlags::CUBE_COMPATIBLE),
            vk::ImageViewType::TYPE_1D | vk::ImageViewType::TYPE_1D_ARRAY => (vk::ImageType::TYPE_1D, 1, vk::ImageCreateFlags::empty()),
            _ => (vk::ImageType::TYPE_2D, 1, vk::ImageCreateFlags::empty()),
        };
        let info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(image_type)
            .format(format)
            .extent(vk::Extent3D { width: 1, height: 1, depth: 1 })
            .mip_levels(1)
            .array_layers(layers)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(usage);
        let image = unsafe { d.create_image(&info, None) }.map_err(|e| format!("vkCreateImage: {e}"))?;
        let req = unsafe { d.get_image_memory_requirements(image) };
        let mt = dev
            .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .ok_or("no device memory")?;
        let memory = unsafe { d.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }
            .map_err(|e| format!("vkAllocateMemory: {e}"))?;
        unsafe { d.bind_image_memory(image, memory, 0) }.map_err(|e| format!("vkBindImageMemory: {e}"))?;
        let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(layers);
        let view = unsafe {
            d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(ty)
                    .format(info.format)
                    .subresource_range(range),
                None,
            )
        }
        .map_err(|e| format!("vkCreateImageView: {e}"))?;
        // To GENERAL, cleared to zero.
        let barrier = [vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::GENERAL)
            .image(image)
            .subresource_range(range)];
        unsafe {
            d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&barrier));
            if depth {
                d.cmd_clear_depth_stencil_image(cb, image, vk::ImageLayout::GENERAL, &vk::ClearDepthStencilValue { depth: 0.0, stencil: 0 }, &[range]);
            } else {
                d.cmd_clear_color_image(cb, image, vk::ImageLayout::GENERAL, &vk::ClearColorValue { float32: [0.0; 4] }, &[range]);
            }
        }
        self.dummy_images.insert((ty, depth), (image, memory, view));
        Ok(view)
    }

    /// A sampler from a pool descriptor (min, mag, wrap s/t/r, lod min/max/bias).
    /// `mipped`: the texture has more than one mip level. In games whose
    /// single-level textures are lookup tables (vk::plain_flat_textures:
    /// Pokémon BD/SP), forced anisotropic filtering is for those only.
    pub fn sampler(&mut self, dev: &Device, desc: &[u8; 32], compare: bool, mipped: bool) -> Result<vk::Sampler, String> {
        let aniso = if mipped || !super::plain_flat_textures() { crate::graphics::anisotropy() } else { 1 };
        let key = (*desc, compare, aniso);
        if let Some((_, sampler)) = self.last_sampler.iter().flatten().find(|(last, _)| *last == key) {
            return Ok(*sampler);
        }
        if let Some(&s) = self.samplers.get(&key) {
            self.remember_sampler(key, s);
            return Ok(s);
        }
        let w = |i: usize| u32::from_le_bytes(desc[4 * i..4 * i + 4].try_into().unwrap());
        let f = |i: usize| f32::from_bits(w(i));
        // The min filter, with the sampler's own maximum anisotropy and its
        // border colour above it (nvn::objects, RegisterSampler).
        let (min, mag) = (w(0) & 0xFF, w(1) & 0xFF);
        let own_aniso = ((w(0) >> 8) & 0xFF).clamp(1, 16);
        let filter = |linear: bool| if linear { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
        // NVN min filters: nearest, linear, then {nearest, linear} x mipmap {nearest, linear}.
        let (min_filter, mip) = match min {
            1 => (vk::Filter::LINEAR, None),
            2 => (vk::Filter::NEAREST, Some(vk::SamplerMipmapMode::NEAREST)),
            3 => (vk::Filter::LINEAR, Some(vk::SamplerMipmapMode::NEAREST)),
            4 => (vk::Filter::NEAREST, Some(vk::SamplerMipmapMode::LINEAR)),
            5 => (vk::Filter::LINEAR, Some(vk::SamplerMipmapMode::LINEAR)),
            _ => (vk::Filter::NEAREST, None),
        };
        let wrap = |m: u32| match m {
            1 => vk::SamplerAddressMode::REPEAT,
            2 | 3 => vk::SamplerAddressMode::MIRROR_CLAMP_TO_EDGE,
            4 | 5 => vk::SamplerAddressMode::CLAMP_TO_BORDER,
            6 => vk::SamplerAddressMode::MIRRORED_REPEAT,
            _ => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        };
        let (lod_min, lod_max) = (f(5), f(6));
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(filter(mag == 1))
            .min_filter(min_filter)
            .mipmap_mode(mip.unwrap_or(vk::SamplerMipmapMode::NEAREST))
            .address_mode_u(wrap(w(2)))
            .address_mode_v(wrap(w(3)))
            .address_mode_w(wrap(w(4) & 0xFFFF))
            .min_lod(if mip.is_some() { lod_min } else { 0.0 })
            .max_lod(if mip.is_some() { lod_max.max(lod_min) } else { 0.25 })
            .mip_lod_bias(f(7).clamp(-15.0, 15.0))
            // Forced anisotropic filtering (F1 > Graphics) on linear,
            // mipmapped textures; the Switch version renders without.
            // (a sampler that asks for more itself keeps what it asks for).
            // Never on nearest filtering: AMD's GPUs (a Steam Deck) filter
            // such a sampler anyway when it asks for anisotropy, NVIDIA's
            // and the Switch's don't (SWRC_ANISO_NEAREST=1: as before).
            .anisotropy_enable(
                dev.anisotropy
                    && (own_aniso > 1 && (matches!(min, 1 | 3 | 5) || aniso_nearest()) || aniso > 1 && matches!(min, 3 | 5) && mag == 1),
            )
            .max_anisotropy((if matches!(min, 3 | 5) && mag == 1 { own_aniso.max(aniso) } else { own_aniso } as f32).min(dev.limits.max_sampler_anisotropy))
            .compare_enable(compare)
            // NVN compare functions are NEVER = 1 ... ALWAYS = 8 (Vulkan's
            // order, one higher); none given: less or equal.
            .compare_op(match (w(4) >> 16) & 0xFF {
                f @ 1..=8 => vk::CompareOp::from_raw(f as i32 - 1),
                _ => vk::CompareOp::LESS_OR_EQUAL,
            })
            .border_color(match (w(0) >> 16) & 3 {
                1 => vk::BorderColor::FLOAT_OPAQUE_BLACK,
                2 => vk::BorderColor::FLOAT_OPAQUE_WHITE,
                3 if dev.custom_border => vk::BorderColor::FLOAT_CUSTOM_EXT,
                3 => vk::BorderColor::FLOAT_OPAQUE_WHITE,
                _ => vk::BorderColor::FLOAT_TRANSPARENT_BLACK,
            });
        // A min or max reduction sampler (nvn::objects, RegisterSampler).
        let mut reduction = vk::SamplerReductionModeCreateInfo::default().reduction_mode(match (w(0) >> 20) & 3 {
            1 => vk::SamplerReductionMode::MIN,
            2 => vk::SamplerReductionMode::MAX,
            _ => vk::SamplerReductionMode::WEIGHTED_AVERAGE,
        });
        let info = if dev.minmax && super::minmax_samplers() && (w(0) >> 20) & 3 != 0 && !compare { info.push_next(&mut reduction) } else { info };
        // A custom colour (nvn::objects, RegisterSampler).
        let u = |v: u32| (v & 0xFF) as f32 / 255.0;
        let mut custom = vk::SamplerCustomBorderColorCreateInfoEXT::default().custom_border_color(vk::ClearColorValue {
            float32: [u(w(1) >> 8), u(w(1) >> 16), u(w(1) >> 24), u(w(0) >> 24)],
        });
        let info = if (w(0) >> 16) & 3 == 3 && dev.custom_border { info.push_next(&mut custom) } else { info };
        let s = unsafe { dev.device.create_sampler(&info, None) }.map_err(|e| format!("vkCreateSampler: {e}"))?;
        self.samplers.insert(key, s);
        self.remember_sampler(key, s);
        Ok(s)
    }

    fn remember_sampler(&mut self, key: SamplerKey, s: vk::Sampler) {
        self.last_sampler[self.last_sampler_next] = Some((key, s));
        self.last_sampler_next = (self.last_sampler_next + 1) % self.last_sampler.len();
    }

    fn descriptor_set(&mut self, dev: &Device, layout: vk::DescriptorSetLayout) -> Result<vk::DescriptorSet, String> {
        let layouts = [layout];
        loop {
            if let Some(p) = self.descriptor_pools.get(self.pool_index) {
                match unsafe {
                    dev.device
                        .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(*p).set_layouts(&layouts))
                } {
                    Ok(s) => return Ok(s[0]),
                    Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {
                        self.pool_index += 1;
                        continue;
                    }
                    Err(e) => return Err(format!("vkAllocateDescriptorSets: {e}")),
                }
            }
            let sizes = [
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_BUFFER,
                    descriptor_count: 8192,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_BUFFER,
                    descriptor_count: 2048,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                    descriptor_count: 8192,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_IMAGE,
                    descriptor_count: 1024,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
                    descriptor_count: 512,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::STORAGE_TEXEL_BUFFER,
                    descriptor_count: 512,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLED_IMAGE,
                    descriptor_count: 256,
                },
                vk::DescriptorPoolSize {
                    ty: vk::DescriptorType::SAMPLER,
                    descriptor_count: 256,
                },
            ];
            let p = unsafe {
                dev.device
                    .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(2048).pool_sizes(&sizes), None)
            }
            .map_err(|e| format!("vkCreateDescriptorPool: {e}"))?;
            self.descriptor_pools.push(p);
            self.pool_index = self.descriptor_pools.len() - 1;
        }
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        self.destroy_active(d);
        for i in 0..self.slots.len() {
            self.swap_with(i);
            self.destroy_active(d);
            self.swap_with(i);
        }
        self.destroy_shared(d);
    }

    fn destroy_active(&mut self, d: &ash::Device) {
        unsafe {
            for v in self.texel_views.drain(..) {
                d.destroy_buffer_view(v, None);
            }
            for c in self.chunks.drain(..) {
                d.destroy_buffer(c.buffer, None);
                d.free_memory(c.memory, None);
            }
            for p in self.descriptor_pools.drain(..) {
                d.destroy_descriptor_pool(p, None);
            }
        }
    }

    fn destroy_shared(&mut self, d: &ash::Device) {
        self.pipelines.destroy(d);
        unsafe {
            for c in self.chunks.drain(..) {
                d.destroy_buffer(c.buffer, None);
                d.free_memory(c.memory, None);
            }
            #[cfg(target_os = "linux")]
            self.outgrown.extend(self.retired.drain(..).map(|(i, _)| i));
            self.import_list = None;
            self.last_imported = None;
            for i in std::mem::take(&mut self.imported).into_values().flatten().chain(self.outgrown.drain(..)) {
                d.destroy_buffer(i.buffer, None);
                d.free_memory(i.memory, None);
            }
            for s in self.samplers.drain().map(|(_, s)| s) {
                d.destroy_sampler(s, None);
            }
            d.destroy_sampler(self.dummy_sampler, None);
            for p in self.descriptor_pools.drain(..) {
                d.destroy_descriptor_pool(p, None);
            }
            for (b, m) in [self.dummy_buffer.take(), self.dummy_storage.take()].into_iter().flatten().chain(self.block_memory.drain(..)) {
                d.destroy_buffer(b, None);
                d.free_memory(m, None);
            }
            for (i, m, v) in self.dummy_images.drain().map(|(_, x)| x) {
                d.destroy_image_view(v, None);
                d.destroy_image(i, None);
                d.free_memory(m, None);
            }
        }
    }
}

/// (binding, array element) -> image view and sampler.
/// A draw's texture views and samplers by (binding, element): a few, so a
/// list (a hash map per draw showed up in profiles).
#[derive(Default)]
pub(crate) struct Views {
    /// In order of the key: searched by halves, as a table of textures can
    /// hold thousands (Tomodachi Life's ground).
    list: Vec<((usize, usize), (vk::ImageView, vk::Sampler))>,
    /// The bindings that sample a target of this draw in place, and the
    /// pipeline made for that.
    in_loop: Vec<(usize, usize)>,
    pipeline: Option<vk::Pipeline>,
}

impl Views {
    fn insert(&mut self, k: (usize, usize), v: (vk::ImageView, vk::Sampler)) {
        // (Bindings are gone through in order: most entries go at the end.)
        if self.list.last().is_none_or(|(x, _)| *x < k) {
            return self.list.push((k, v));
        }
        match self.list.binary_search_by_key(&k, |(x, _)| *x) {
            Ok(i) => self.list[i].1 = v,
            Err(i) => self.list.insert(i, (k, v)),
        }
    }
    fn get(&self, k: &(usize, usize)) -> Option<&(vk::ImageView, vk::Sampler)> {
        self.list.binary_search_by_key(k, |(x, _)| *x).ok().map(|i| &self.list[i].1)
    }
}

/// Copies of guest memory made for draws: reused, made, made again because
/// their pages were written, bytes copied.
pub static COPY_STATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `Backend::descriptors`' lists: buffer and image infos, and each
/// binding's (buffer?, start, count) in them.
#[derive(Default)]
pub(crate) struct DescriptorScratch {
    buffers: Vec<vk::DescriptorBufferInfo>,
    images: Vec<vk::DescriptorImageInfo>,
    spans: Vec<(bool, usize, usize)>,
    /// The pointers in these entries are refreshed before every Vulkan call;
    /// keeping the allocation avoids one short-lived Vec per draw.
    writes: Vec<vk::WriteDescriptorSet<'static>>,
}

fn descriptor_infos_eq(a: &[vk::DescriptorBufferInfo], b: &[vk::DescriptorBufferInfo]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.buffer == y.buffer && x.offset == y.offset && x.range == y.range)
}

fn image_infos_eq(a: &[vk::DescriptorImageInfo], b: &[vk::DescriptorImageInfo]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.sampler == y.sampler && x.image_view == y.image_view && x.image_layout == y.image_layout)
}

/// Binds a draw's descriptors in `cb`: pushed (skipped when `k` says the
/// same layout and contents are still pushed), or written to `set` and
/// bound. `spans` are the writes: (binding, type, buffer or image, start
/// and count in `buffer_infos` or `image_infos`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_descriptors(
    dv: &ash::Device,
    push_dev: Option<&ash::khr::push_descriptor::Device>,
    cb: vk::CommandBuffer,
    point: vk::PipelineBindPoint,
    pipeline: vk::Pipeline,
    k: &mut DynCache,
    layout: vk::PipelineLayout,
    push: bool,
    set: vk::DescriptorSet,
    frag_set: vk::DescriptorSet,
    buffer_infos: &[vk::DescriptorBufferInfo],
    image_infos: &[vk::DescriptorImageInfo],
    spans: impl Iterator<Item = (u32, vk::DescriptorType, bool, usize, usize)>,
    writes: &mut Vec<vk::WriteDescriptorSet<'static>>,
) {
    // The pipeline is bound before its descriptors are pushed or bound.
    // (Vulkan allows either order, but AMD's Windows driver lost the GPU
    // with a page fault on a buffer descriptor of 0xdeadbeef filler when
    // a push followed a draw with a linked pipeline's descriptor sets and
    // came before the new pipeline: Breath of the Wild on an RX 9070 XT,
    // the first draw after each linked one.)
    if pipeline != vk::Pipeline::null() {
        if point != vk::PipelineBindPoint::GRAPHICS {
            unsafe { dv.cmd_bind_pipeline(cb, point, pipeline) };
        } else if k.pipeline != Some(pipeline) {
            k.pipeline = Some(pipeline);
            unsafe { dv.cmd_bind_pipeline(cb, point, pipeline) };
        }
    }
    // The same layout and contents as the last push in this command
    // buffer: still bound.
    if push
        && push_dev.is_some()
        && let Some((l, b, i)) = &k.push
        && *l == layout
        && descriptor_infos_eq(b, buffer_infos)
        && image_infos_eq(i, image_infos)
    {
        if super::trail::on() {
            super::trail::same_descriptors();
        }
        return;
    }
    // Texel buffer views (carried in `buffer_infos`), as the array Vulkan
    // reads: room for all made first, so the pointers stay valid.
    let mut texel: Vec<vk::BufferView> = Vec::new();
    let texel_types = [vk::DescriptorType::UNIFORM_TEXEL_BUFFER, vk::DescriptorType::STORAGE_TEXEL_BUFFER];
    let spans: Vec<_> = spans.collect();
    if super::trail::on() {
        super::trail::descriptors(buffer_infos, image_infos, &spans);
    }
    texel.reserve(spans.iter().filter(|s| texel_types.contains(&s.1)).map(|s| s.4).sum());
    for (binding, ty, buffer, start, n) in spans {
        // `WriteDescriptorSet` only carries raw pointers. They remain valid
        // through the Vulkan call below; the info lists are not changed.
        // A linked pipeline's fragment bindings are in a set of their own.
        let dst = if frag_set != vk::DescriptorSet::null() && binding >= super::pipeline::FRAGMENT_BASE {
            frag_set
        } else {
            set
        };
        let mut w: vk::WriteDescriptorSet<'static> = vk::WriteDescriptorSet::default().dst_set(dst).dst_binding(binding).descriptor_type(ty);
        w.descriptor_count = n as u32;
        if texel_types.contains(&ty) {
            let at = texel.len();
            texel.extend(buffer_infos[start..start + n].iter().map(|i| <vk::BufferView as vk::Handle>::from_raw(vk::Handle::as_raw(i.buffer))));
            w.p_texel_buffer_view = texel[at..].as_ptr();
        } else if buffer {
            w.p_buffer_info = buffer_infos[start..start + n].as_ptr();
        } else {
            w.p_image_info = image_infos[start..start + n].as_ptr();
        }
        writes.push(w);
    }
    unsafe {
        match (push_dev, push) {
            (Some(pd), true) => {
                pd.cmd_push_descriptor_set(cb, point, layout, 0, writes);
                if point == vk::PipelineBindPoint::GRAPHICS {
                    // Kept in place (no allocation once the lists have grown).
                    let e = k.push.get_or_insert_with(|| (layout, Vec::new(), Vec::new()));
                    e.0 = layout;
                    e.1.clear();
                    e.1.extend_from_slice(buffer_infos);
                    e.2.clear();
                    e.2.extend_from_slice(image_infos);
                }
            }
            _ => {
                k.push = None;
                dv.update_descriptor_sets(writes, &[]);
                if frag_set != vk::DescriptorSet::null() {
                    dv.cmd_bind_descriptor_sets(cb, point, layout, 0, &[set, frag_set], &[]);
                } else {
                    dv.cmd_bind_descriptor_sets(cb, point, layout, 0, &[set], &[]);
                }
            }
        }
    }
}

/// A draw's descriptors as left in the recording list by `descriptors`.
pub(crate) struct RecDescriptors {
    layout: vk::PipelineLayout,
    push: bool,
    set: vk::DescriptorSet,
    frag_set: vk::DescriptorSet,
    spans: (u32, u32),
    buffers: (u32, u32),
    images: (u32, u32),
}

/// Inside a render pass with targets in the feedback loop layout: what the
/// draws so far wrote is seen, pixel by pixel, by the next draw's samples.
pub(crate) fn loop_barrier(dv: &ash::Device, cb: vk::CommandBuffer) {
    let b = [vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)];
    let flags = vk::DependencyFlags::BY_REGION | vk::DependencyFlags::FEEDBACK_LOOP_EXT;
    unsafe { dv.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().dependency_flags(flags).memory_barriers(&b)) };
}

/// Where a draw's arguments are on the GPU, and for several draws where
/// their number is, the most there can be and how far apart they are.
#[derive(Clone, Copy)]
pub struct Indirect {
    pub args: vk::Buffer,
    pub at: u64,
    pub multi: Option<(vk::Buffer, u64, u32, u32)>,
}

/// Records a resolved draw into `cb`: the dynamic state that differs from
/// what `k` says the command buffer has, the buffer bindings and the draw.
/// `first` is the first index (indexed) or the first vertex.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_state_and_draw(
    dv: &ash::Device,
    cb: vk::CommandBuffer,
    k: &mut DynCache,
    pipeline: vk::Pipeline,
    y: &Dynamic,
    scissor: vk::Rect2D,
    vbs: &[super::record::Vb],
    index: Option<(vk::Buffer, u64, vk::IndexType)>,
    count: u32,
    instances: u32,
    first: u32,
    base_vertex: i32,
    base_instance: u32,
    indirect: Option<Indirect>,
) {
    // State the previous draws in this command buffer left as wanted is
    // not set again (vkCmdSet* calls dominate recording otherwise).
    macro_rules! set {
        ($field:ident, $v:expr, $call:expr) => {{
            let v = $v;
            if k.$field != Some(v) {
                k.$field = Some(v);
                unsafe { $call };
            }
        }};
    }
    let vp = [
        y.viewport.x,
        y.viewport.y,
        y.viewport.width,
        y.viewport.height,
        y.viewport.min_depth,
        y.viewport.max_depth,
    ]
    .map(f32::to_bits);
    let sc = (scissor.offset.x, scissor.offset.y, scissor.extent.width, scissor.extent.height);
    set!(pipeline, pipeline, dv.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline));
    set!(viewport, vp, dv.cmd_set_viewport_with_count(cb, &[y.viewport]));
    set!(scissor, sc, dv.cmd_set_scissor_with_count(cb, &[scissor]));
    set!(cull, y.cull.as_raw(), dv.cmd_set_cull_mode(cb, y.cull));
    set!(front, y.front.as_raw(), dv.cmd_set_front_face(cb, y.front));
    set!(topology, y.topology.as_raw(), dv.cmd_set_primitive_topology(cb, y.topology));
    set!(depth_test, y.depth_test, dv.cmd_set_depth_test_enable(cb, y.depth_test));
    set!(depth_write, y.depth_write, dv.cmd_set_depth_write_enable(cb, y.depth_write));
    set!(depth_op, y.depth_op.as_raw(), dv.cmd_set_depth_compare_op(cb, y.depth_op));
    set!(
        depth_bounds_test,
        y.depth_bounds.is_some(),
        dv.cmd_set_depth_bounds_test_enable(cb, y.depth_bounds.is_some())
    );
    let (lo, hi) = y.depth_bounds.unwrap_or((0.0, 1.0));
    set!(depth_bounds, (lo.to_bits(), hi.to_bits()), dv.cmd_set_depth_bounds(cb, lo, hi));
    set!(stencil_test, y.stencil_test, dv.cmd_set_stencil_test_enable(cb, y.stencil_test));
    for (i, face) in [vk::StencilFaceFlags::FRONT, vk::StencilFaceFlags::BACK].into_iter().enumerate() {
        let (fail, pass, zfail, op) = y.stencil_ops[i];
        let ops = (fail.as_raw(), pass.as_raw(), zfail.as_raw(), op.as_raw());
        if k.stencil_ops[i] != Some(ops) {
            k.stencil_ops[i] = Some(ops);
            unsafe { dv.cmd_set_stencil_op(cb, face, fail, pass, zfail, op) };
        }
        let vals = y.stencil_values[i];
        if k.stencil_values[i] != Some(vals) {
            k.stencil_values[i] = Some(vals);
            let (r, cm, wm) = vals;
            unsafe {
                dv.cmd_set_stencil_reference(cb, face, r);
                dv.cmd_set_stencil_compare_mask(cb, face, cm);
                dv.cmd_set_stencil_write_mask(cb, face, wm);
            }
        }
    }
    set!(
        depth_bias_enable,
        y.depth_bias.is_some(),
        dv.cmd_set_depth_bias_enable(cb, y.depth_bias.is_some())
    );
    let (units, slope, clamp) = y.depth_bias.unwrap_or_default();
    set!(
        depth_bias,
        (units.to_bits(), clamp.to_bits(), slope.to_bits()),
        dv.cmd_set_depth_bias(cb, units, clamp, slope)
    );
    set!(
        blend_constants,
        y.blend_constants.map(f32::to_bits),
        dv.cmd_set_blend_constants(cb, &y.blend_constants)
    );
    set!(
        primitive_restart,
        y.primitive_restart,
        dv.cmd_set_primitive_restart_enable(cb, y.primitive_restart)
    );
    set!(
        rasterizer_discard,
        y.rasterizer_discard,
        dv.cmd_set_rasterizer_discard_enable(cb, y.rasterizer_discard)
    );
    unsafe {
        for (stream, buf, off, size, stride) in vbs {
            let key = (*buf, *off, *size, *stride);
            let slot = &mut k.vertex[(*stream as usize).min(31)];
            if *slot != Some(key) {
                *slot = Some(key);
                dv.cmd_bind_vertex_buffers2(
                    cb,
                    *stream,
                    &[*buf],
                    &[*off],
                    Some(&[if *size > 0 { *size } else { vk::WHOLE_SIZE }]),
                    Some(&[*stride]),
                );
            }
        }
        let trail = super::trail::on().then(|| {
            super::trail::begin(dv, cb, pipeline, || {
                format!(
                    "draw {count}x{instances} first {first} base {base_vertex} indexed {:?} indirect {} vbs {:?}",
                    index.map(|(b, o, t)| (vk::Handle::as_raw(b), o, t.as_raw())),
                    indirect.is_some(),
                    vbs.iter().map(|(s, b, o, n, st)| (*s, vk::Handle::as_raw(*b), *o, *n, *st)).collect::<Vec<_>>()
                )
            })
        });
        match index {
            Some((b, o, t)) => {
                if k.index != Some((b, o, t.as_raw())) {
                    k.index = Some((b, o, t.as_raw()));
                    dv.cmd_bind_index_buffer(cb, b, o, t);
                }
                match indirect {
                    Some(Indirect { args, at, multi: Some((counts, count_at, max, stride)) }) => dv.cmd_draw_indexed_indirect_count(cb, args, at, counts, count_at, max, stride),
                    Some(Indirect { args, at, multi: None }) => dv.cmd_draw_indexed_indirect(cb, args, at, 1, 20),
                    None => dv.cmd_draw_indexed(cb, count, instances.max(1), first, base_vertex, base_instance),
                }
            }
            None => dv.cmd_draw(cb, count, instances.max(1), first, base_instance),
        }
        if let Some(n) = trail {
            super::trail::end(cb, n);
        }
    }
}

/// The view type a shader's texture binding expects (Ryujinx SamplerType).
fn view_type(ty: u32) -> vk::ImageViewType {
    let array = ty & 0x100 != 0;
    match (ty & 0xFF, array) {
        (1, false) => vk::ImageViewType::TYPE_1D,
        (1, true) => vk::ImageViewType::TYPE_1D_ARRAY,
        (4, _) => vk::ImageViewType::TYPE_3D,
        (5, false) => vk::ImageViewType::CUBE,
        (5, true) => vk::ImageViewType::CUBE_ARRAY,
        (_, true) => vk::ImageViewType::TYPE_2D_ARRAY,
        _ => vk::ImageViewType::TYPE_2D,
    }
}

impl Backend {
    /// Records a draw into the bound render targets.
    pub fn draw(&mut self, mem: &GuestMemory, d: &Draw) -> Result<(), String> {
        // Recording time, from one draw in eight (a clock read per draw
        // showed up in profiles).
        if self.res.draws == 0 {
            crate::sampler::register_current();
        }
        let timed = self.res.draws.is_multiple_of(8);
        let t = timed.then(std::time::Instant::now);
        let r = self.draw_inner(mem, d);
        if let Some(t) = t {
            self.stats.draw_us += 8 * t.elapsed().as_micros() as u64;
        }
        // Submit long command buffers in pieces, so the GPU starts on the
        // first draws while the rest record (SWRC_CHUNK draws, 0: off).
        // After a frame's first piece, Linux (the Deck) submits less often
        // (SWRC_CHUNK_LATER, default 1000 there): each submission costs the
        // queue thread its fixed work and re-copies guest buffers that
        // aren't imported, while the first piece still starts the GPU early
        // (see the worklog, 5 December).
        static CHUNK: std::sync::OnceLock<(u32, u32, u32)> = std::sync::OnceLock::new();
        let (first, later, default) = *CHUNK.get_or_init(|| {
            let var = |k: &str| crate::envs::var(k).and_then(|v| v.parse::<u32>().ok());
            let first = var("SWRC_CHUNK").unwrap_or(300);
            // Windows too since 0.4.17: Animal Crossing (60 fps mod, ~5,000
            // draws a frame) had 5-8% less work on that thread, which is the
            // slower one on weaker PCs (frames 1-2% faster here).
            // SWRC_CHUNK_LATER overrides it.
            let default = if var("SWRC_CHUNK").is_none() { 1000 } else { first };
            // (u32::MAX: neither variable set, so a title's quirk if it has
            // one, read per draw below, else the default.)
            let set = var("SWRC_CHUNK_LATER").or(var("SWRC_CHUNK").map(|_| default));
            (first, set.unwrap_or(u32::MAX), default)
        });
        self.chunk_draws += 1;
        let frame = crate::nvn::presents();
        if self.chunk_frame.0 != frame {
            self.chunk_frame = (frame, 0);
            self.last_frame_draws = std::mem::take(&mut self.frame_draws);
        }
        self.frame_draws += 1;
        let later = match (later, CHUNK_LATER.load(std::sync::atomic::Ordering::Relaxed)) {
            (u32::MAX, 0) => default,
            // (The frame before too: such frames come in runs.)
            (u32::MAX, quirk) if self.frame_draws.max(self.last_frame_draws) >= CHUNK_LATER_AFTER.load(std::sync::atomic::Ordering::Relaxed) => quirk,
            (u32::MAX, _) => default,
            (env, _) => env,
        };
        let chunk = if self.chunk_frame.1 == 0 { first } else { later };
        if chunk != 0 && self.chunk_draws >= chunk {
            self.chunk_frame.1 += 1;
            self.submit();
        }
        r
    }

    /// Image views and samplers for a pipeline's texture bindings (loading
    /// a texture ends the render pass, so this runs before rendering).
    fn texture_views(&mut self, mem: &GuestMemory, p: &Pipeline, resources: &[Res], draw: bool) -> Result<Views, String> {
        let mut views = std::mem::take(&mut self.views_scratch);
        views.list.clear();
        views.in_loop.clear();
        views.pipeline = None;
        let mut used = std::mem::take(&mut self.used_scratch);
        used.clear();
        // Storage images: written by this draw or dispatch.
        let mut stored: Vec<u64> = Vec::new();
        // Targets of this draw it samples too: copied once each.
        let mut copied: Vec<u64> = Vec::new();
        // Targets it samples in place (a feedback loop).
        let mut looped: Vec<u64> = Vec::new();
        let mut offset = 0;
        for (i, b) in p.bindings.iter().enumerate() {
            let n = b.count as usize;
            let rs = resources.get(offset..offset + n).unwrap_or_default();
            offset += n;
            if let Kind::Image { ty, buffer: false, .. } = b.kind {
                if !super::storage_images() {
                    return Err(format!("{:?} bindings are not supported yet", b.kind));
                }
                for (j, r) in rs.iter().enumerate() {
                    let Res::Image { surface, level } = r else {
                        return Err(format!("image binding {i}.{j}: no image bound"));
                    };
                    let k = self.image(mem, *surface)?;
                    self.storage_ready(k);
                    let view = self
                        .storage_view(k, view_type(ty), *level)
                        .ok_or_else(|| format!("image binding {i}.{j}: NVN format 0x{:x} at 0x{:x} can't be a storage image", surface.format, surface.addr))?;
                    if crate::env_flag!("SWRC_TEXLOG") {
                        let (a, w, h, f) = (surface.addr, surface.width, surface.height, surface.format);
                        eprintln!("[vk] binding {i}.{j}: storage image 0x{a:x} {w}x{h} format 0x{f:x} as {:?}", view_type(ty));
                    }
                    stored.push(k);
                    views.insert((i, j), (view, vk::Sampler::null()));
                }
                continue;
            }
            let Kind::Texture { ty, buffer: false, .. } = b.kind else { continue };
            // The dummy of this binding, once it is known (a table is mostly
            // empty).
            let mut dummy = None;
            for (j, r) in rs.iter().enumerate() {
                if let (Res::Null, Some(v)) = (r, dummy) {
                    views.insert((i, j), v);
                    continue;
                }
                let want = view_type(ty);
                // Ryujinx SamplerType: Shadow = 1 << 10.
                let shadow = ty & 0x400 != 0;
                let v = match r {
                    Res::Texture { surface, sampler, swizzle } => match self.image(mem, *surface) {
                        Ok(k) => {
                            if super::dump::DUMP_TEXTURES.load(std::sync::atomic::Ordering::Relaxed) {
                                self.dump_texture(mem, k);
                            }
                            let own = draw && super::self_reads() && self.renders_to(k);
                            // In place (only a fragment shader's reads can be
                            // ordered after the draws before, inside a pass).
                            let in_loop = own && b.stage == super::shader::Stage::Fragment && self.loop_ready(k, p, &mut views.pipeline);
                            if in_loop {
                                views.in_loop.push((i, j));
                                if !looped.contains(&k) {
                                    looped.push(k);
                                }
                            } else if !own {
                                used.push(k);
                            } else if !copied.contains(&k) {
                                self.self_copy(k)?;
                                copied.push(k);
                            }
                            // The view the shader's sampler type needs, with the texture's swizzle.
                            // A shadow sampler on a colour format Vulkan can't
                            // compare against: a depth copy (super::depth_twins).
                            let twin = if shadow && !own { self.compare_view(k, want, *swizzle) } else { None };
                            // Any other colour format on a shadow sampler, where
                            // twins are on (AMD on Windows lost the GPU on such
                            // reads): a depth dummy instead (as a missing texture).
                            let off_colour = shadow && twin.is_none() && self.twins_active() && !self.key_compares(k);
                            if off_colour {
                                static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                                if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
                                    if let Some((f, a, w, h)) = self.image_brief(k) {
                                        eprintln!("[vk] shadow sampler on {f:?} 0x{a:x} {w}x{h}: no depth copy of it, read as a depth dummy");
                                    }
                                }
                            }
                            let view = if off_colour {
                                None
                            } else if twin.is_some() {
                                twin
                            } else if own && !in_loop {
                                self.self_copy_view(k, want, *swizzle)
                            } else {
                                self.sample_view(k, want, *swizzle)
                            };
                            let s = self.res.sampler(&self.dev, sampler, shadow, surface.levels > 1)?;
                            view.map(|v| (v, s))
                        }
                        Err(_) => None,
                    },
                    _ => None,
                };
                let v = match v {
                    Some(v) => v,
                    None => {
                        if crate::env_flag!("SWRC_TEXLOG") {
                            eprintln!("[vk] binding {i}.{j}: no view for {r:?} as {want:?}; a dummy texture");
                        }
                        // Made (transitioned and cleared) outside any render
                        // pass, and the clear finished before it is sampled.
                        // (A depth one for a shadow sampler where twins are on.)
                        let depth = shadow
                            && self.twins_active()
                            && matches!(want, vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_2D_ARRAY | vk::ImageViewType::CUBE | vk::ImageViewType::CUBE_ARRAY);
                        let fresh = !self.res.dummy_images.contains_key(&(want, depth));
                        if fresh {
                            self.end_rendering();
                        }
                        // (Made already: nothing is recorded, and with two
                        // GPU threads no command buffer is opened mid-pass.)
                        let cb = if fresh || self.rec.is_none() { self.cmd() } else { vk::CommandBuffer::null() };
                        let view = self.res.dummy_image(&self.dev, cb, want, depth)?;
                        if fresh {
                            self.barrier();
                        }
                        let s = if shadow {
                            self.res.sampler(&self.dev, &[0; 32], true, false)?
                        } else {
                            self.res.dummy_sampler
                        };
                        dummy = Some((view, s));
                        (view, s)
                    }
                };
                views.insert((i, j), v);
            }
        }
        // Sampling what an earlier pass rendered: make it visible.
        used.extend_from_slice(&stored);
        self.sync_images(&used);
        self.enter_loop(&looped);
        self.note_sampled(&used);
        self.used_scratch = used;
        // What a storage image gets written here is the GPU's (not reloaded
        // from guest memory, read back when asked) and is made visible
        // before its next use.
        if !stored.is_empty() {
            self.storage_written(&stored);
        }
        Ok(views)
    }

    /// Binds `resources` for `p` at `point`: pushed into the command buffer
    /// (push descriptors), or written to a new descriptor set and bound.
    fn descriptors(&mut self, mem: &GuestMemory, p: &Pipeline, resources: &[Res], views: &Views, point: vk::PipelineBindPoint) -> Result<(), String> {
        // Flat lists, kept between draws (allocating them was a few percent
        // of recording on a Steam Deck).
        let mut s = std::mem::take(&mut self.descriptor_scratch);
        s.buffers.clear();
        s.images.clear();
        s.spans.clear();
        s.writes.clear();
        let r = self.descriptors_with(mem, p, resources, views, point, &mut s);
        self.descriptor_scratch = s;
        r
    }

    fn descriptors_with(
        &mut self,
        mem: &GuestMemory,
        p: &Pipeline,
        resources: &[Res],
        views: &Views,
        point: vk::PipelineBindPoint,
        s: &mut DescriptorScratch,
    ) -> Result<(), String> {
        let DescriptorScratch {
            buffers: buffer_infos,
            images: image_infos,
            spans,
            writes,
        } = s;
        let mut offset = 0;
        for (i, b) in p.bindings.iter().enumerate() {
            let n = b.count as usize;
            let rs = resources.get(offset..offset + n).unwrap_or_default();
            offset += n;
            match b.descriptor_type() {
                ty @ (vk::DescriptorType::UNIFORM_BUFFER | vk::DescriptorType::STORAGE_BUFFER) => {
                    let limit = if ty == vk::DescriptorType::STORAGE_BUFFER {
                        self.dev.limits.max_storage_buffer_range
                    } else {
                        self.dev.limits.max_uniform_buffer_range
                    } as u64;
                    let start = buffer_infos.len();
                    for j in 0..n {
                        let (buf, off, range) = match rs.get(j) {
                            Some(Res::Guest { addr, size }) if *size > 0 => {
                                let mut size = (*size).min(limit);
                                // A copy holds only what the shader can read.
                                if ty == vk::DescriptorType::UNIFORM_BUFFER && (!self.dev.import_all || copy_uniforms()) && !crate::env_flag!("SWRC_WHOLE_UNIFORMS") {
                                    size = size.min(b.reach as u64);
                                }
                                // (See UNIFORM_PAST_SIZE.)
                                let past = UNIFORM_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed).min(b.reach as u64).min(limit);
                                if ty == vk::DescriptorType::UNIFORM_BUFFER && size < past && mem.is_mapped(*addr, past) {
                                    size = past;
                                }
                                if ty == vk::DescriptorType::STORAGE_BUFFER {
                                    self.gpu_writes(*addr, size);
                                    if b.written && super::updates::kept_updates() {
                                        let past = STORAGE_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed);
                                        self.storage_written.push((*addr, *addr + size.max(past)));
                                    }
                                    // In GPU memory for this dispatch (shadow_in).
                                    if let Some(&(_, buffer, offset, range)) = self.shadow_map.iter().find(|e| e.0 == *addr) {
                                        buffer_infos.push(vk::DescriptorBufferInfo { buffer, offset, range });
                                        continue;
                                    }
                                } else if let Some(r) = self.updated_uniform(mem, *addr, size, b.reach)? {
                                    buffer_infos.push(r);
                                    continue;
                                }
                                // (See STORAGE_PAST_SIZE.)
                                let past = STORAGE_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed);
                                let size = if ty == vk::DescriptorType::STORAGE_BUFFER && size < past && self.res.pool_at(*addr, *addr + past).is_some() {
                                    past
                                } else {
                                    size
                                };
                                let (buf, off) = crate::stats::span("uniform/storage buffers", || {
                                    if ty == vk::DescriptorType::UNIFORM_BUFFER {
                                        // Big blocks (read at computed
                                        // offsets) are kept as meshes are.
                                        if size >= 4096
                                            && let Some(r) = self.kept(mem, *addr, size)
                                        {
                                            return Ok(r);
                                        }
                                        if let Some(r) = self.side_buffer(mem, *addr, size, false, false) {
                                            return Ok(r);
                                        }
                                        self.res.guest_uniform(&self.dev, mem, *addr, size)
                                    } else if let Some(r) = self.side_buffer(mem, *addr, size, b.written, b.written) {
                                        Ok(r)
                                    } else if let Some(r) = if b.written { self.resident_storage(mem, *addr, size) } else { self.resident_reader(*addr, size) } {
                                        Ok(r)
                                    } else {
                                        self.res.guest_written(&self.dev, mem, *addr, size)
                                    }
                                })?;
                                // A storage buffer outside imported memory is
                                // a copy: the shader's writes to it are lost.
                                if ty == vk::DescriptorType::STORAGE_BUFFER
                                    && self.res.guest_in_place(&self.dev, mem, *addr, size).is_none()
                                {
                                    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                                    if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
                                        eprintln!("[vk] storage buffer 0x{addr:x}+0x{size:x} is a copy (not imported): writes to it are lost");
                                    }
                                }
                                (buf, off, size)
                            }
                            Some(Res::Bytes(bytes)) => {
                                let (buf, off) = self.res.shared_upload(&self.dev, bytes)?;
                                (buf, off, (bytes.len() as u64).max(16))
                            }
                            _ if ty == vk::DescriptorType::STORAGE_BUFFER => (self.res.dummy_storage(&self.dev)?, 0, 0x10000),
                            _ => (self.res.dummy_buffer(&self.dev)?, 0, 0x10000),
                        };
                        buffer_infos.push(vk::DescriptorBufferInfo {
                            buffer: buf,
                            offset: off,
                            range,
                        });
                    }
                    spans.push((true, start, n));
                }
                // (Images and samplers apart: a pool array, see
                // `pipeline::POOL_HANDLE`.)
                ty @ (vk::DescriptorType::COMBINED_IMAGE_SAMPLER | vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::SAMPLER) => {
                    let start = image_infos.len();
                    for j in 0..n {
                        let (view, sampler) = views.get(&(i, j)).copied().unwrap_or((vk::ImageView::null(), self.res.dummy_sampler));
                        if view == vk::ImageView::null() {
                            return Err("texture binding without a view".into());
                        }
                        let (view, sampler) = match ty {
                            vk::DescriptorType::SAMPLED_IMAGE => (view, vk::Sampler::null()),
                            vk::DescriptorType::SAMPLER => (vk::ImageView::null(), sampler),
                            _ => (view, sampler),
                        };
                        image_infos.push(vk::DescriptorImageInfo {
                            sampler,
                            image_view: view,
                            image_layout: if views.in_loop.contains(&(i, j)) {
                                vk::ImageLayout::ATTACHMENT_FEEDBACK_LOOP_OPTIMAL_EXT
                            } else {
                                vk::ImageLayout::GENERAL
                            },
                        });
                    }
                    spans.push((false, start, n));
                }
                vk::DescriptorType::STORAGE_IMAGE => {
                    let start = image_infos.len();
                    for j in 0..n {
                        let Some((view, _)) = views.get(&(i, j)) else {
                            return Err("image binding without a view".into());
                        };
                        image_infos.push(vk::DescriptorImageInfo {
                            sampler: vk::Sampler::null(),
                            image_view: *view,
                            image_layout: vk::ImageLayout::GENERAL,
                        });
                    }
                    spans.push((false, start, n));
                }
                // Texel buffers (storage or sampled): views of the guest
                // memory, imported so the writes land there (per game:
                // super::texel_buffers). The views ride in `buffer_infos`
                // (record_descriptors turns them back).
                ty @ (vk::DescriptorType::UNIFORM_TEXEL_BUFFER | vk::DescriptorType::STORAGE_TEXEL_BUFFER) if super::texel_buffers() => {
                    let storage = ty == vk::DescriptorType::STORAGE_TEXEL_BUFFER;
                    let start = buffer_infos.len();
                    for j in 0..n {
                        let surface = match rs.get(j) {
                            Some(Res::Texture { surface, .. } | Res::Image { surface, .. }) => Some(*surface),
                            _ => None,
                        };
                        let max_elems = self.dev.limits.max_texel_buffer_elements as u64;
                        let found = surface.and_then(|s| {
                            let (format, bpp) = super::target::vk_format(s.format)?;
                            let elems = (s.width as u64).min(max_elems);
                            (s.addr != 0 && elems > 0).then_some((s.addr, format, elems * bpp as u64, bpp as u64))
                        });
                        let view = match found {
                            Some((addr, format, size, bpp)) => {
                                let align = texel_offset_align(&self.dev, storage, bpp);
                                if storage {
                                    self.gpu_writes(addr, size);
                                }
                                let (buf, off) = match self.side_buffer(mem, addr, size, storage, storage) {
                                    Some(r) => r,
                                    None => self.res.guest_written(&self.dev, mem, addr, size)?,
                                };
                                if crate::env_flag!("SWRC_TEXELLOG") {
                                    eprintln!("[vk] texel buffer {ty:?} 0x{addr:x}+0x{size:x} {format:?} (offset 0x{off:x}) {:?}", surface);
                                }
                                if !off.is_multiple_of(align) {
                                    return Err(format!("texel buffer 0x{addr:x} at offset 0x{off:x}: not aligned to {align}"));
                                }
                                self.res.texel_view(&self.dev, buf, off, size, format)?
                            }
                            None => {
                                let buf = if storage { self.res.dummy_storage(&self.dev)? } else { self.res.dummy_buffer(&self.dev)? };
                                self.res.texel_view(&self.dev, buf, 0, 0x10000, vk::Format::R32_UINT)?
                            }
                        };
                        buffer_infos.push(vk::DescriptorBufferInfo {
                            buffer: <vk::Buffer as vk::Handle>::from_raw(vk::Handle::as_raw(view)),
                            offset: 0,
                            range: 0,
                        });
                    }
                    spans.push((true, start, n));
                }
                // Texel buffers (storage or sampled) are not bound yet.
                _ => return Err(format!("{:?} bindings are not supported yet", b.kind)),
            }
        }
        let set = if p.push {
            vk::DescriptorSet::null()
        } else {
            self.res.descriptor_set(&self.dev, p.set_layout)?
        };
        let frag_set = if p.frag_set_layout != vk::DescriptorSetLayout::null() {
            self.res.descriptor_set(&self.dev, p.frag_set_layout)?
        } else {
            vk::DescriptorSet::null()
        };
        // Two GPU threads: the pass's descriptors are recorded by the other.
        if point == vk::PipelineBindPoint::GRAPHICS
            && let Some(rec) = self.rec.as_mut()
        {
            let bt = &mut rec.batch;
            let (b0, i0, s0) = (bt.buffers.len() as u32, bt.images.len() as u32, bt.spans.len() as u32);
            bt.buffers.extend_from_slice(buffer_infos);
            bt.images.extend_from_slice(image_infos);
            bt.spans
                .extend(p.bindings.iter().zip(spans.iter()).map(|(b, &(buffer, start, n))| super::record::Span {
                    binding: b.binding,
                    ty: b.descriptor_type(),
                    buffer,
                    start: start as u32 + if buffer { b0 } else { i0 },
                    n: n as u32,
                }));
            self.rec_descriptors = Some(RecDescriptors {
                layout: p.layout,
                push: p.push,
                set,
                frag_set,
                spans: (s0, bt.spans.len() as u32),
                buffers: (b0, bt.buffers.len() as u32),
                images: (i0, bt.images.len() as u32),
            });
            return Ok(());
        }
        let cb = self.cmd();
        let pipeline = if point == vk::PipelineBindPoint::GRAPHICS {
            views.pipeline.filter(|_| !views.in_loop.is_empty()).unwrap_or(p.pipeline)
        } else {
            p.pipeline
        };
        record_descriptors(
            &self.dev.device,
            self.dev.push.as_ref(),
            cb,
            point,
            pipeline,
            &mut self.dyn_cache,
            p.layout,
            p.push,
            set,
            frag_set,
            buffer_infos,
            image_infos,
            p.bindings
                .iter()
                .zip(spans.iter())
                .map(|(b, &(buffer, start, n))| (b.binding, b.descriptor_type(), buffer, start, n)),
            writes,
        );
        Ok(())
    }

    /// Runs a compute pipeline over `groups` workgroups. Storage buffers are
    /// guest memory, so the results land where the title reads them.
    pub fn dispatch(&mut self, mem: &GuestMemory, p: &Pipeline, resources: &[Res], groups: [u32; 3], indirect: Option<u64>) -> Result<(), String> {
        let t = std::time::Instant::now();
        crate::stats::span("dispatch: end rendering", || self.end_rendering());
        let shadows = if super::compute_shadow() {
            crate::stats::span("dispatch: shadow copies", || self.shadow_in(mem, p, resources))?
        } else {
            Vec::new()
        };
        let counts = indirect.and_then(|a| self.side_buffer(mem, a, 12, false, false).or_else(|| self.res.guest_in_place(&self.dev, mem, a, 12)));
        let bound = crate::stats::span("dispatch: texture views", || self.texture_views(mem, p, resources, false))
            .and_then(|views| crate::stats::span("dispatch: descriptors", || self.descriptors(mem, p, resources, &views, vk::PipelineBindPoint::COMPUTE)));
        if let Err(e) = bound {
            // (Copied in for nothing: no later binding may point there.)
            self.shadow_map.clear();
            return Err(e);
        }
        let cb = crate::stats::span("dispatch: command buffer", || self.cmd());
        if let Some(gp) = self.gpuprof.as_mut() {
            use ash::vk::Handle;
            let what = match counts {
                Some(_) => "indirect".to_string(),
                None => format!("{}x{}x{}", groups[0], groups[1], groups[2]),
            };
            gp.mark(&self.dev.device, cb, self.slot, format!("dispatch {what} pipeline {:x}", p.pipeline.as_raw()));
        }
        unsafe {
            let dv = &self.dev.device;
            // (Bound with its descriptors too, before them; again here in
            // case the command buffer changed in between.)
            dv.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, p.pipeline);
            let trail = super::trail::on().then(|| super::trail::begin(dv, cb, p.pipeline, || format!("dispatch {groups:?} indirect {counts:?}")));
            match counts {
                Some((buf, off)) => dv.cmd_dispatch_indirect(cb, buf, off),
                None => dv.cmd_dispatch(cb, groups[0], groups[1], groups[2]),
            }
            if let Some(n) = trail {
                super::trail::end(cb, n);
            }
        }
        crate::stats::span("dispatch: barrier", || self.barrier());
        if !std::mem::take(&mut self.shadow_map).is_empty() {
            self.shadow_out(&shadows);
        }
        if self.gpuprof.is_some() {
            let cb = self.cmd();
            let gp = self.gpuprof.as_mut().unwrap();
            gp.mark(&self.dev.device, cb, self.slot, "between passes".into());
        }
        self.stats.draw_us += t.elapsed().as_micros() as u64;
        Ok(())
    }

    /// `super::compute_shadow`: copies the dispatch's storage buffers that
    /// are in imported pools into GPU memory, and points their bindings
    /// there (`shadow_map`). Returns (pool buffer, pool offset, shadow
    /// offset, size) of those it writes, for `shadow_out`. None copied
    /// when a written one overlaps another (the copies wouldn't alias).
    fn shadow_in(&mut self, mem: &GuestMemory, p: &Pipeline, resources: &[Res]) -> Result<Vec<(vk::Buffer, u64, u64, u64)>, String> {
        let limit = self.dev.limits.max_storage_buffer_range as u64;
        self.shadow_map.clear();
        // Only where all guest memory is imported (a PC): there the GPU
        // reads these buffers from the computer's memory. Where guest
        // memory is copied and the written pools alone are imported (a
        // Steam Deck) it is left as it was: SWRC_COMPUTE_SHADOW_ALL=1 to
        // try it there.
        if !self.dev.import_all && !crate::env_flag!("SWRC_COMPUTE_SHADOW_ALL") {
            return Ok(Vec::new());
        }
        let mut list: Vec<(u64, u64, vk::Buffer, u64, bool)> = Vec::new();
        let mut offset = 0;
        for b in &p.bindings {
            let n = b.count as usize;
            if b.descriptor_type() == vk::DescriptorType::STORAGE_BUFFER {
                for r in resources.iter().skip(offset).take(n) {
                    let Res::Guest { addr, size } = r else { continue };
                    if *size == 0 {
                        continue;
                    }
                    let size = (*size).min(limit);
                    let at = self.res.guest_written(&self.dev, mem, *addr, size)?;
                    if self.res.guest_in_place(&self.dev, mem, *addr, size) != Some(at) {
                        return Ok(Vec::new());
                    }
                    list.push((*addr, size, at.0, at.1, b.written));
                }
            }
            offset += n;
        }
        for (i, a) in list.iter().enumerate() {
            for c in &list[i + 1..] {
                if a.0 < c.0 + c.1 && c.0 < a.0 + a.1 && (a.4 || c.4) {
                    return Ok(Vec::new());
                }
            }
        }
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let align = self.dev.limits.min_storage_buffer_offset_alignment.max(256);
        let total: u64 = list.iter().map(|l| l.1.next_multiple_of(align)).sum();
        let shadow = self.shadow_buffer(total)?;
        // After everything before (the pools' last writers, earlier
        // submissions included); the copies before the dispatch.
        self.barrier();
        let cb = self.cmd();
        let (mut at, mut out) = (0u64, Vec::new());
        for &(addr, size, buf, off, written) in &list {
            unsafe {
                self.dev.device.cmd_copy_buffer(cb, buf, shadow, &[vk::BufferCopy { src_offset: off, dst_offset: at, size }]);
            }
            self.shadow_map.push((addr, shadow, at, size));
            if written {
                out.push((buf, off, at, size));
            }
            at += size.next_multiple_of(align);
        }
        self.barrier();
        Ok(out)
    }

    /// After the dispatch and its barrier: what it wrote, back into the
    /// pools.
    fn shadow_out(&mut self, out: &[(vk::Buffer, u64, u64, u64)]) {
        let Some((shadow, _, _)) = self.shadow else { return };
        if out.is_empty() {
            return;
        }
        let cb = self.cmd();
        for &(buf, off, at, size) in out {
            unsafe {
                self.dev.device.cmd_copy_buffer(cb, shadow, buf, &[vk::BufferCopy { src_offset: at, dst_offset: off, size }]);
            }
        }
        self.barrier();
    }

    /// Before a draw, with updates kept back: a pass goes on over updates
    /// that used to end it, each with a barrier, and so ordered draws around
    /// a storage buffer (the title's own barrier command does nothing here).
    /// The pass ends when the draw reads what an earlier one wrote as a
    /// storage buffer, and when it writes one, which draws before it may be
    /// reading.
    fn order_storage(&mut self, mem: &GuestMemory, d: &Draw) {
        if !super::updates::kept_updates() {
            return;
        }
        let bound = || {
            let mut offset = 0;
            d.pipeline.bindings.iter().flat_map(move |b| {
                let n = b.count as usize;
                let rs = d.resources.get(offset..offset + n).unwrap_or_default();
                offset += n;
                rs.iter().map(move |r| (b, r))
            })
        };
        let past = STORAGE_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed);
        let written = &self.storage_written;
        let meets = |a: u64, n: u64| written.iter().any(|&(s, e)| s < a + n && a < e);
        let mut writer = false;
        let mut end = false;
        for (b, r) in bound() {
            match (b.descriptor_type(), r) {
                (vk::DescriptorType::STORAGE_BUFFER, Res::Guest { addr, size }) if *size != 0 => {
                    writer |= b.written;
                    end |= b.written || meets(*addr, (*size).max(past));
                }
                (vk::DescriptorType::UNIFORM_BUFFER, Res::Guest { addr, size }) if !written.is_empty() => {
                    end |= meets(*addr, self.uniform_size(mem, *addr, *size, b.reach));
                }
                (
                    vk::DescriptorType::UNIFORM_TEXEL_BUFFER | vk::DescriptorType::STORAGE_TEXEL_BUFFER,
                    Res::Texture { surface, .. } | Res::Image { surface, .. },
                ) => end |= meets(surface.addr, surface.width as u64 * 16),
                _ => {}
            }
        }
        if !written.is_empty() {
            let (geometry, index) = self.geometry_read(d);
            end |= geometry.chain(index).any(|(a, n)| meets(a, n));
        }
        if super::updates::pass_log() {
            self.pass_log.writers += writer as u64;
            self.pass_log.ordered += end as u64;
        }
        if end {
            self.end_pass_in_order();
        }
    }

    /// Guest ranges (address, size) a draw reads as vertices, and as indices
    /// and indirect arguments.
    fn geometry_read<'a>(&self, d: &'a Draw) -> (impl Iterator<Item = (u64, u64)> + use<'a>, impl Iterator<Item = (u64, u64)> + use<>) {
        let index = match &d.index {
            // (With indirect arguments it is bound from its start.)
            Some(Index::Guest(addr, t)) => {
                let skipped = self.next_indirect.map_or(0, |(_, first)| first as u64 * index_size(*t));
                Some((addr.saturating_sub(skipped), d.count as u64 * index_size(*t) + skipped))
            }
            _ => None,
        };
        let args = self.next_indirect.map(|(a, _)| (a, 20));
        (d.vertex.iter().map(|(_, addr, size, _)| (*addr, *size)), index.into_iter().chain(args))
    }

    /// Before a draw: writes the updates kept back to guest memory when the
    /// draw reads or writes one of their ranges there (updates.rs). Uniform
    /// buffers are bound as copies instead, unless the rest of one may still
    /// be written by the GPU.
    fn settle_updates(&mut self, mem: &GuestMemory, d: &Draw) {
        if self.deferred.is_empty() {
            return;
        }
        let log = super::updates::pass_log();
        let (vertex, index) = self.geometry_read(d);
        if vertex.chain(index).any(|(a, n)| self.deferred.meets(a, n)) {
            self.pass_log.geometry += log as u64;
            return self.flush_updates();
        }
        let mut offset = 0;
        for b in &d.pipeline.bindings {
            let n = b.count as usize;
            let rs = d.resources.get(offset..offset + n).unwrap_or_default();
            offset += n;
            for r in rs {
                match (b.descriptor_type(), r) {
                    (vk::DescriptorType::UNIFORM_BUFFER, Res::Guest { addr, size }) => {
                        let size = self.uniform_size(mem, *addr, *size, b.reach);
                        // (Also where a copy was made before: a draw may
                        // have written the rest of the buffer since.)
                        if self.deferred.meets(*addr, size) && !self.rest_known(*addr, size) {
                            self.pass_log.unsure += log as u64;
                            return self.flush_updates();
                        }
                    }
                    (vk::DescriptorType::STORAGE_BUFFER, Res::Guest { addr, size }) => {
                        let past = STORAGE_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed);
                        if self.deferred.meets(*addr, (*size).max(past)) {
                            self.pass_log.storage += log as u64;
                            return self.flush_updates();
                        }
                    }
                    (
                        vk::DescriptorType::UNIFORM_TEXEL_BUFFER | vk::DescriptorType::STORAGE_TEXEL_BUFFER,
                        Res::Texture { surface, .. } | Res::Image { surface, .. },
                    ) => {
                        if self.deferred.meets(surface.addr, surface.width as u64 * 16) {
                            self.pass_log.storage += log as u64;
                            return self.flush_updates();
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The bytes of a uniform buffer of `size` bytes at `addr` a copy of it
    /// holds: what the shader can read (`reach`; see UNIFORM_PAST_SIZE).
    fn uniform_size(&self, mem: &GuestMemory, addr: u64, size: u64, reach: u32) -> u64 {
        let limit = self.dev.limits.max_uniform_buffer_range as u64;
        let past = UNIFORM_PAST_SIZE.load(std::sync::atomic::Ordering::Relaxed).min(reach as u64).min(limit);
        let mut size = size.min(limit);
        if size != 0 && size < past && mem.is_mapped(addr, past) {
            size = past;
        }
        if crate::env_flag!("SWRC_WHOLE_UNIFORMS") { size } else { size.min(reach as u64) }
    }

    /// Uniform buffer [addr, addr + size) as the updates kept back leave it
    /// (updates.rs): a copy, or None when none of them meets it (guest
    /// memory holds it).
    fn updated_uniform(&mut self, mem: &GuestMemory, addr: u64, size: u64, reach: u32) -> Result<Option<vk::DescriptorBufferInfo>, String> {
        if self.deferred.is_empty() {
            return Ok(None);
        }
        let size = self.uniform_size(mem, addr, size, reach);
        if !self.deferred.meets(addr, size) {
            return Ok(None);
        }
        let log = super::updates::pass_log() as u64;
        let info = |(buffer, offset)| vk::DescriptorBufferInfo { buffer, offset, range: size };
        if let Some(r) = self.deferred.copy(addr, size) {
            self.pass_log.again += log;
            return Ok(Some(info(r)));
        }
        let whole = self.deferred.gaps(addr, size, |_, _| false);
        let mut bytes = std::mem::take(&mut self.uniform_scratch);
        bytes.clear();
        let mut writes = None;
        if whole {
            bytes.resize(size as usize, 0);
        } else {
            self.take_landed(addr, size);
            writes = Some(crate::memory::write_count());
            if mem.is_mapped(addr, size) {
                bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(mem.host_base().add(addr as usize), size as usize) });
            } else {
                bytes = mem
                    .read_vec(addr, size as usize)
                    .map_err(|e| format!("uniform buffer 0x{addr:x}+0x{size:x}: 0x{e:x}"))?;
            }
            self.landing.over(addr, &mut bytes);
        }
        self.deferred.over(addr, &mut bytes);
        let r = self.res.transient(&self.dev, &bytes);
        self.uniform_scratch = bytes;
        let r = r?;
        self.deferred.remember_copy(addr, size, r, writes);
        self.pass_log.whole += log & whole as u64;
        self.pass_log.partial += log & !whole as u64;
        Ok(Some(info(r)))
    }

    fn draw_inner(&mut self, mem: &GuestMemory, d: &Draw) -> Result<(), String> {
        let p = d.pipeline.clone();
        self.order_storage(mem, d);
        self.settle_updates(mem, d);
        let views = crate::stats::span("texture views", || self.texture_views(mem, &p, &d.resources, true))?;
        self.restore_depth(mem)?;
        // Geometry, from the pools' GPU copies where current.
        let mut vbs = std::mem::take(&mut self.vbs_scratch);
        vbs.clear();
        for (stream, addr, size, stride) in &d.vertex {
            let (buf, off) = if *size > 0 {
                crate::stats::span("vertex buffers", || self.geometry(mem, *addr, *size))?
            } else {
                (self.res.dummy_buffer(&self.dev)?, 0)
            };
            vbs.push((*stream, buf, off, *size, *stride as u64));
        }
        // The arguments a compute shader wrote: read in the memory it wrote
        // them to. They add the first index themselves, so the index buffer
        // is bound at its start.
        let multi = self.next_multi.take();
        let args = self.next_indirect.take().filter(|_| matches!(d.index, Some(Index::Guest(..))));
        let index = match &d.index {
            Some(Index::Guest(addr, t)) => {
                let skipped = args.map_or(0, |(_, first)| first as u64 * index_size(*t));
                let (addr, bytes, t) = (&(*addr - skipped), d.count as u64 * index_size(*t) + skipped, *t);
                if t == vk::IndexType::UINT8_EXT && !self.dev.index_u8 {
                    let src = mem.read_vec(*addr, bytes as usize).map_err(|e| format!("indices: 0x{e:x}"))?;
                    let wide: Vec<u8> = src.iter().flat_map(|b| (*b as u16).to_le_bytes()).collect();
                    let (b, o) = self.res.transient(&self.dev, &wide)?;
                    Some((b, o, vk::IndexType::UINT16))
                } else {
                    let (b, o) = crate::stats::span("index buffer", || self.geometry(mem, *addr, bytes))?;
                    Some((b, o, t))
                }
            }
            Some(Index::Generated(list)) => {
                let bytes: Vec<u8> = list.iter().flat_map(|i| i.to_le_bytes()).collect();
                let (b, o) = self.res.transient(&self.dev, &bytes)?;
                Some((b, o, vk::IndexType::UINT32))
            }
            None => None,
        };
        let indirect = match args {
            Some((a, _)) => {
                let size = multi.map_or(20, |(_, max, stride)| (max.saturating_sub(1) as u64) * stride as u64 + 20);
                let (args, at) = match self.side_buffer(mem, a, size, false, false) {
                    Some(r) => r,
                    None => self.res.guest_written(&self.dev, mem, a, size)?,
                };
                let multi = match multi {
                    Some((n, max, stride)) => {
                        let (b, o) = match self.side_buffer(mem, n, 4, false, false) {
                            Some(r) => r,
                            None => self.res.guest_written(&self.dev, mem, n, 4)?,
                        };
                        Some((b, o, max, stride))
                    }
                    None => None,
                };
                Some(Indirect { args, at, multi })
            }
            None => None,
        };
        let Some(extent) = crate::stats::span("begin rendering", || self.begin_rendering()) else {
            return Ok(());
        };
        let pipeline = views.pipeline.filter(|_| !views.in_loop.is_empty()).unwrap_or(p.pipeline);
        crate::stats::span("descriptors", || {
            self.descriptors(mem, &p, &d.resources, &views, vk::PipelineBindPoint::GRAPHICS)
        })?;
        let t_state = crate::env_flag!("SWRC_SLOWFRAMES").then(std::time::Instant::now);
        // Occlusion tests (Odyssey): a query begins before the draw, in the
        // pass (on the recording thread with two GPU threads).
        self.occlusion_before_draw();
        self.counter_before_draw();
        let y = &d.dynamic;
        let scissor = vk::Rect2D {
            offset: y.scissor.offset,
            extent: vk::Extent2D {
                width: y.scissor.extent.width.min(extent.width.saturating_sub(y.scissor.offset.x.max(0) as u32)),
                height: y.scissor.extent.height.min(extent.height.saturating_sub(y.scissor.offset.y.max(0) as u32)),
            },
        };
        // The first index (generated indices start at 0) or the first vertex.
        let first = if matches!(d.index, Some(Index::Generated(_))) { 0 } else { d.first };
        if let Some(rec) = self.rec.as_mut() {
            // Two GPU threads: the other records this draw.
            let Some(ds) = self.rec_descriptors.take() else {
                return Err("draw without descriptors".into());
            };
            let v0 = rec.batch.vbs.len() as u32;
            rec.batch.vbs.extend_from_slice(&vbs);
            rec.push(super::record::Cmd::Draw(super::record::RecDraw {
                pipeline,
                layout: ds.layout,
                push: ds.push,
                set: ds.set,
                frag_set: ds.frag_set,
                spans: ds.spans,
                buffers: ds.buffers,
                images: ds.images,
                vbs: (v0, v0 + vbs.len() as u32),
                index,
                count: d.count,
                instances: d.instances,
                first,
                base_vertex: d.base_vertex,
                base_instance: d.base_instance,
                indirect,
                dynamic: *y,
                scissor,
            }));
        } else {
            let cb = self.cmd();
            record_state_and_draw(
                &self.dev.device,
                cb,
                &mut self.dyn_cache,
                pipeline,
                y,
                scissor,
                &vbs,
                index,
                d.count,
                d.instances,
                first,
                d.base_vertex,
                d.base_instance,
                indirect,
            );
        }
        self.res.draws += 1;
        self.pass_drawn = true;
        self.vbs_scratch = vbs;
        self.views_scratch = views;
        if let Some(t) = t_state {
            crate::stats::span_add("state + draw calls", t.elapsed().as_nanos() as u64);
        }
        Ok(())
    }
}

/// The offset alignment a texel buffer view of `bpp`-byte texels needs.
/// Vulkan 1.3 relaxes minTexelBufferOffsetAlignment (16 on NVIDIA) to one
/// texel where the device says so: Unreal Engine binds buffers at 8-byte
/// offsets, and Final Fantasy Resonance's draws and dispatches there were
/// skipped ("not aligned to 16"). (Texel buffers are per game: quirks.rs.)
fn texel_offset_align(dev: &super::Device, storage: bool, bpp: u64) -> u64 {
    static PROPS: std::sync::OnceLock<(u64, bool, u64, bool)> = std::sync::OnceLock::new();
    let &(sb, ss, ub, us) = PROPS.get_or_init(|| {
        let mut t = vk::PhysicalDeviceTexelBufferAlignmentProperties::default();
        let mut p = vk::PhysicalDeviceProperties2::default().push_next(&mut t);
        unsafe { dev.instance.get_physical_device_properties2(dev.physical, &mut p) };
        (
            t.storage_texel_buffer_offset_alignment_bytes,
            t.storage_texel_buffer_offset_single_texel_alignment == vk::TRUE,
            t.uniform_texel_buffer_offset_alignment_bytes,
            t.uniform_texel_buffer_offset_single_texel_alignment == vk::TRUE,
        )
    });
    let (bytes, single) = if storage { (sb, ss) } else { (ub, us) };
    let bytes = if bytes == 0 { dev.limits.min_texel_buffer_offset_alignment } else { bytes };
    // (A 3-component format's texel is aligned to one component.)
    let texel = if bpp == 12 || bpp == 6 || bpp == 3 { bpp / 3 } else { bpp };
    (if single { bytes.min(texel.max(1)) } else { bytes }).max(1)
}

#[cfg(test)]
mod viewport_tests {
    use super::safe_viewport;
    use ash::vk;

    const DIMS: [u32; 2] = [16384, 16384];
    const BOUNDS: [f32; 2] = [-32768.0, 32767.0];

    fn vp(x: f32, y: f32, width: f32, height: f32) -> vk::Viewport {
        vk::Viewport { x, y, width, height, min_depth: 0.0, max_depth: 1.0 }
    }

    #[test]
    fn ordinary_viewports_are_unchanged() {
        for v in [vp(0.0, 0.0, 1280.0, 720.0), vp(0.0, 720.0, 1280.0, -720.0), vp(-10.0, 5.0, 64.0, 32.0)] {
            let s = safe_viewport(v, DIMS, BOUNDS).unwrap();
            assert_eq!([s.x, s.y, s.width, s.height], [v.x, v.y, v.width, v.height]);
        }
    }

    #[test]
    fn bad_viewports_draw_nothing() {
        for v in [vp(f32::NAN, 0.0, 10.0, 10.0), vp(0.0, 0.0, f32::INFINITY, 10.0), vp(0.0, 0.0, 0.0, 10.0), vp(0.0, 0.0, 10.0, 0.0)] {
            assert!(safe_viewport(v, DIMS, BOUNDS).is_none(), "{v:?}");
        }
        let mut v = vp(0.0, 0.0, 10.0, 10.0);
        v.max_depth = f32::NAN;
        assert!(safe_viewport(v, DIMS, BOUNDS).is_none());
    }

    #[test]
    fn huge_viewports_are_clamped() {
        let s = safe_viewport(vp(0.0, 0.0, 1e9, -1e9), DIMS, BOUNDS).unwrap();
        assert_eq!((s.width, s.height), (16384.0, -16384.0));
        let s = safe_viewport(vp(32000.0, 100.0, 4000.0, 100.0), DIMS, BOUNDS).unwrap();
        assert!(s.x + s.width <= BOUNDS[1]);
        // Flipped: y + height must not fall below the bounds.
        let s = safe_viewport(vp(0.0, -32000.0, 10.0, -4000.0), DIMS, BOUNDS).unwrap();
        assert!(s.y + s.height >= BOUNDS[0] && s.height < 0.0);
        let mut v = vp(0.0, 0.0, 10.0, 10.0);
        (v.min_depth, v.max_depth) = (-1.0, 2.0);
        let s = safe_viewport(v, DIMS, BOUNDS).unwrap();
        assert_eq!((s.min_depth, s.max_depth), (0.0, 1.0));
    }

    #[test]
    fn negative_width_covers_the_same_area() {
        let s = safe_viewport(vp(100.0, 0.0, -40.0, 10.0), DIMS, BOUNDS).unwrap();
        assert_eq!((s.x, s.width), (60.0, 40.0));
    }
}

#[cfg(test)]
mod kept_update_tests {
    use super::*;
    use crate::memory::{perm, state};
    use crate::vk::backend::{Clear, Rect};
    use crate::vk::target::Surface;

    const POOL: u64 = 0x1010_0000;

    /// The bytes behind a copy bound for a uniform buffer.
    fn bound(b: &Backend, i: &vk::DescriptorBufferInfo) -> Vec<u8> {
        let c = b.res.chunks.iter().find(|c| c.buffer == i.buffer).expect("a copy in upload memory");
        unsafe { std::slice::from_raw_parts(c.ptr.add(i.offset as usize), i.range as usize) }.to_vec()
    }

    /// Updates, uniform binds, GPU copies and fills, passes and submissions
    /// in random order, over a few hundred bytes so that they keep meeting:
    /// each bind sees the bytes written before it, updates alone never end
    /// the pass, and after a submission guest memory holds them all.
    #[test]
    fn updates_between_draws_keep_their_order() {
        if crate::ran_alone("vk::draw::kept_update_tests::updates_between_draws_keep_their_order") {
            return;
        }
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
        crate::vk::backend::register_pool(POOL, 0x10_0000);
        if b.res.guest_in_place(&b.dev, &mem, POOL, 0x100).is_none() {
            return crate::not_run::not_run(crate::not_run::Missing::Gpu, "guest memory is not imported on this GPU");
        }
        super::super::updates::set_kept_updates(true);
        let target = Surface {
            addr: 0x1000_0000,
            width: 64,
            height: 32,
            format: 0x25,
            tile_h: 0,
            stride: 256,
            ..Default::default()
        };
        let key = b.image(&mem, target).unwrap();
        b.set_targets(vec![Some(key)], None);
        let clear = |b: &mut Backend| {
            let value = vk::ClearColorValue { float32: [1.0, 0.0, 0.0, 1.0] };
            b.clear(Clear::Color { index: 0, value }, Rect::full());
        };
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        let size = 0x400u64;
        let mut truth = vec![0u8; size as usize];
        let (mut binds, mut kept) = (0, 0);
        for i in 0..4000u32 {
            let a = next(size / 4) * 4;
            let n = ((next(48) + 1) * 4).min(size - a);
            let (s, e) = (a as usize, (a + n) as usize);
            match next(40) {
                0 => {
                    b.wait_idle();
                    assert!(b.deferred.is_empty());
                    assert_eq!(mem.read_vec(POOL, size as usize).unwrap(), truth, "after submission at step {i}");
                }
                1 => b.submit(),
                2 => {
                    let v = next(1 << 32) as u32;
                    assert!(b.fill_buffer(&mem, POOL + a, n, v));
                    truth[s..e].as_chunks_mut::<4>().0.iter_mut().for_each(|w| *w = v.to_le_bytes());
                }
                3 => {
                    let from = next(size / 4) * 4;
                    let n = n.min(size - from);
                    if from + n <= a || a + n <= from {
                        assert!(b.copy_buffer(&mem, POOL + from, POOL + a, n));
                        truth.copy_within(from as usize..(from + n) as usize, s);
                    }
                }
                4..8 => clear(&mut b),
                8..24 => {
                    let data: Vec<u8> = (0..n).map(|k| (i as u8).wrapping_mul(31).wrapping_add(k as u8)).collect();
                    truth[s..e].copy_from_slice(&data);
                    let open = b.stats.passes;
                    clear(&mut b);
                    assert!(b.update_buffer(&mem, POOL + a, &data));
                    clear(&mut b);
                    // (One pass at most for all three.)
                    kept += (b.stats.passes <= open + 1) as u32;
                }
                _ => {
                    // As a draw does: settled, then bound.
                    if b.deferred.meets(POOL + a, n) && !b.rest_known(POOL + a, n) {
                        b.flush_updates();
                    }
                    if let Some(info) = b.updated_uniform(&mem, POOL + a, n, 0x1_0000).unwrap() {
                        assert_eq!(bound(&b, &info), &truth[s..e], "bound at step {i}");
                        binds += 1;
                    } else {
                        // Read in place: nothing may be waiting for it.
                        assert!(!b.deferred.meets(POOL + a, n));
                    }
                }
            }
        }
        b.wait_idle();
        assert_eq!(mem.read_vec(POOL, size as usize).unwrap(), truth);
        // An update the CPU makes itself (an odd address) comes after the
        // kept one, and after one already with the GPU, for the same bytes.
        for sent in [false, true] {
            assert!(b.update_buffer(&mem, POOL, &[7; 64]));
            if sent {
                b.submit();
            }
            assert!(!b.update_buffer(&mem, POOL + 1, &[9; 8]));
            assert!(!b.deferred.meets(POOL, 64) && !b.landing.meets(POOL, 64), "sent {sent}");
            mem.write(POOL + 1, &[9; 8]).unwrap();
            b.wait_idle();
            let mut want = [7u8; 64];
            want[1..9].fill(9);
            assert_eq!(mem.read_vec(POOL, 64).unwrap(), want, "sent {sent}");
        }
        // What was flushed is let go of without anyone reading next to it.
        for i in 0..200u32 {
            assert!(b.update_buffer(&mem, POOL, &i.to_le_bytes()));
            b.submit();
        }
        assert!(b.landing.kept() <= crate::vk::backend::SLOTS + 1, "{} flushes kept", b.landing.kept());
        assert!(binds > 100, "{binds} copies bound");
        assert!(kept > 1000, "{kept} updates kept their pass");
        // `mem` goes first (declared after `b`): the GPU must be done writing
        // to it. (A software GPU, as WSL's, still copying wrote to freed
        // memory under load.)
        b.wait_idle();
    }

    const SHADER: &str = r#"
struct U { color: vec4<f32>, more: vec4<f32> }
@group(0) @binding(0) var<uniform> u: U;
@vertex fn vs__(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs__() -> @location(0) vec4<f32> { return u.color + u.more; }
"#;

    /// Real draws in one pass, each into a cell of its own, with updates of
    /// what they read between them; the pixels are read back. Above all: a
    /// draw that read a buffer in guest memory keeps the old bytes when the
    /// next command updates that buffer, and the draw after it has the new
    /// ones. The same script on the old path (which ends the pass at every
    /// update) must give the same picture.
    #[test]
    fn draws_see_the_bytes_of_their_place_in_the_stream() {
        if crate::ran_alone("vk::draw::kept_update_tests::draws_see_the_bytes_of_their_place_in_the_stream") {
            return;
        }
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
        crate::vk::backend::register_pool(POOL, 0x10_0000);
        if b.res.guest_in_place(&b.dev, &mem, POOL, 0x100).is_none() {
            return crate::not_run::not_run(crate::not_run::Missing::Gpu, "guest memory is not imported on this GPU");
        }
        let pipeline = crate::vk::pipeline::test_pipeline(&b.dev, SHADER);
        let (w, cell) = (128u32, 8u32);
        let target = Surface {
            addr: 0x1000_0000,
            width: w,
            height: w,
            format: 0x25,
            tile_h: 0,
            stride: w * 4,
            ..Default::default()
        };
        let cells = (w / cell).pow(2);
        // `more` stays as the CPU wrote it (zeros), so a buffer whose colour
        // alone was updated is partly guest memory.
        let bytes = |c: [u8; 4]| -> Vec<u8> { c.iter().flat_map(|v| (*v as f32 / 255.0).to_le_bytes()).collect() };
        let slot = |i: u64| POOL + 0x1000 + i * 0x100;
        let index = POOL;
        for kept in [false, true] {
            super::super::updates::set_kept_updates(kept);
            let key = b.image(&mem, target).unwrap();
            b.set_targets(vec![Some(key)], None);
            let mut truth: Vec<[u8; 4]> = (0..4u8).map(|i| [10 + i, 20, 30, 40]).collect();
            for (i, c) in truth.iter().enumerate() {
                mem.write(slot(i as u64), &[bytes(*c), vec![0; 16]].concat()).unwrap();
            }
            mem.write(index, &[0; 12]).unwrap();
            // Read in guest memory, not in the copy of its page kept for
            // geometry (which doesn't see these updates, on either path).
            b.gpu_writes(index, 12);
            let mut drawable = false;
            let black = vk::ClearColorValue { float32: [0.0; 4] };
            b.clear(Clear::Color { index: 0, value: black }, Rect::full());
            let mut expected = vec![[0u8; 4]; cells as usize];
            let mut x = 0x2545_F491_4F6C_DD1Du64;
            let mut next = move |n: u64| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x % n
            };
            let draw = |b: &mut Backend, mem: &GuestMemory, at: u32, s: u64, indexed: bool| {
                let offset = vk::Offset2D { x: (at % (w / cell) * cell) as i32, y: (at / (w / cell) * cell) as i32 };
                let ops = (vk::StencilOp::KEEP, vk::StencilOp::KEEP, vk::StencilOp::KEEP, vk::CompareOp::ALWAYS);
                let dynamic = Dynamic {
                    viewport: vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: w as f32, min_depth: 0.0, max_depth: 1.0 },
                    scissor: vk::Rect2D { offset, extent: vk::Extent2D { width: cell, height: cell } },
                    cull: vk::CullModeFlags::NONE,
                    front: vk::FrontFace::CLOCKWISE,
                    topology: vk::PrimitiveTopology::TRIANGLE_LIST,
                    depth_test: false,
                    depth_write: false,
                    depth_op: vk::CompareOp::ALWAYS,
                    depth_bounds: None,
                    stencil_test: false,
                    stencil_ops: [ops; 2],
                    stencil_values: [(0, 0, 0); 2],
                    depth_bias: None,
                    blend_constants: [0.0; 4],
                    primitive_restart: false,
                    rasterizer_discard: false,
                };
                let d = Draw {
                    pipeline: pipeline.clone(),
                    resources: vec![Res::Guest { addr: slot(s), size: 0x100 }],
                    vertex: Vec::new(),
                    index: indexed.then_some(Index::Guest(index, vk::IndexType::UINT32)),
                    count: 3,
                    first: 0,
                    base_vertex: 0,
                    instances: 1,
                    base_instance: 0,
                    dynamic,
                };
                b.draw(mem, &d).unwrap();
            };
            // By hand first: read in place, updated, read again, updated in
            // part, read again; another buffer untouched throughout.
            let passes = b.stats.passes;
            draw(&mut b, &mem, 0, 0, false);
            expected[0] = truth[0];
            assert!(b.deferred.is_empty(), "the first draw reads guest memory itself");
            truth[0] = [200, 100, 50, 25];
            assert!(b.update_buffer(&mem, slot(0), &bytes(truth[0])));
            draw(&mut b, &mem, 1, 0, false);
            expected[1] = truth[0];
            truth[0][1] = 7;
            assert!(b.update_buffer(&mem, slot(0) + 4, &bytes(truth[0])[4..8]));
            draw(&mut b, &mem, 2, 0, false);
            expected[2] = truth[0];
            draw(&mut b, &mem, 3, 1, false);
            expected[3] = truth[1];
            assert_eq!(b.stats.passes, passes + if kept { 0 } else { 2 }, "passes, kept {kept}");
            // The CPU writes a buffer once the GPU is done with its last
            // update (seen as the title sees it, by the timeline alone),
            // then part of it is updated.
            b.submit();
            let t = b.timeline.clone().expect("a timeline");
            while unsafe { t.device.get_semaphore_counter_value(t.semaphore) }.unwrap() < b.timeline_value {
                std::thread::yield_now();
            }
            truth[0] = [1, 2, 3, 4];
            mem.write(slot(0), &bytes(truth[0])).unwrap();
            truth[0][3] = 99;
            assert!(b.update_buffer(&mem, slot(0) + 12, &bytes(truth[0])[12..]));
            draw(&mut b, &mem, 4, 0, false);
            expected[4] = truth[0];
            // Then at random, with the index buffer among what is updated,
            // GPU fills of the uniforms and submissions now and then.
            for at in 5..cells {
                for _ in 0..next(3) {
                    let s = next(4) as usize;
                    let v = next(1 << 32) as u32;
                    match next(12) {
                        0 => {
                            drawable = !drawable;
                            let list: [u32; 3] = if drawable { [0, 1, 2] } else { [0; 3] };
                            let list: Vec<u8> = list.iter().flat_map(|i| i.to_le_bytes()).collect();
                            assert!(b.update_buffer(&mem, index, &list));
                        }
                        1 => {
                            // (1.0 in every channel.)
                            assert!(b.fill_buffer(&mem, slot(s as u64), 16, 0x3F80_0000));
                            truth[s] = [255; 4];
                        }
                        2 => b.submit(),
                        3..6 => {
                            let c = (v % 4) as usize;
                            truth[s][c] = (v >> 8) as u8;
                            assert!(b.update_buffer(&mem, slot(s as u64) + 4 * c as u64, &bytes(truth[s])[4 * c..4 * c + 4]));
                        }
                        _ => {
                            truth[s] = v.to_le_bytes();
                            assert!(b.update_buffer(&mem, slot(s as u64), &bytes(truth[s])));
                        }
                    }
                }
                let (s, indexed) = (next(4), next(4) == 0);
                draw(&mut b, &mem, at, s, indexed);
                expected[at as usize] = if indexed && !drawable { [0; 4] } else { truth[s as usize] };
            }
            b.wait_idle();
            for (i, c) in truth.iter().enumerate() {
                assert_eq!(mem.read_vec(slot(i as u64), 16).unwrap(), bytes(*c), "buffer {i} in guest memory, kept {kept}");
            }
            let made = b.stats.passes - passes;
            let mut out = GuestMemory::new().unwrap();
            out.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
            b.download(&mut out, key).unwrap();
            for at in 0..cells {
                let (px, py) = (at % (w / cell) * cell + cell / 2, at / (w / cell) * cell + cell / 2);
                let got = out.read_vec(target.addr + (py * target.stride + px * 4) as u64, 4).unwrap();
                assert_eq!(got, expected[at as usize], "draw {at}, kept {kept}");
            }
            eprintln!("kept {kept}: {cells} draws, {made} more passes");
        }
    }

    const WRITER: &str = r#"
struct S { more: vec4<f32> }
@group(0) @binding(0) var<storage, read_write> s: S;
@vertex fn vs__(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32((i << 1u) & 2u) * 2.0 - 1.0, f32(i & 2u) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs__() -> @location(0) vec4<f32> { s.more = vec4<f32>(0.2); return vec4<f32>(0.0); }
"#;

    /// REVIEW: draw 1 reads a uniform buffer, draw 2 writes part of it as a
    /// storage buffer, an unrelated buffer is updated, draw 3 reads it.
    /// `noted`: the other part of the buffer was updated just before draw 1.
    fn storage_write_then_read(noted: bool) {
        let mut b = match Backend::new() {
            Ok(b) => b,
            Err(e) => return crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        };
        let mut mem = GuestMemory::new().unwrap();
        mem.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
        crate::vk::backend::register_pool(POOL, 0x10_0000);
        if b.res.guest_in_place(&b.dev, &mem, POOL, 0x100).is_none() {
            return crate::not_run::not_run(crate::not_run::Missing::Gpu, "guest memory is not imported on this GPU");
        }
        let reader = crate::vk::pipeline::test_pipeline(&b.dev, SHADER);
        let writer = crate::vk::pipeline::test_pipeline_of(&b.dev, WRITER, true);
        let (w, cell) = (128u32, 8u32);
        let target = Surface { addr: 0x1000_0000, width: w, height: w, format: 0x25, tile_h: 0, stride: w * 4, ..Default::default() };
        let v = |x: f32| -> Vec<u8> { [x; 4].iter().flat_map(|v| v.to_le_bytes()).collect() };
        let (buffer, unrelated) = (POOL + 0x1000, POOL + 0x8000);
        let mut results = Vec::new();
        for kept in [false, true] {
            super::super::updates::set_kept_updates(kept);
            let key = b.image(&mem, target).unwrap();
            b.set_targets(vec![Some(key)], None);
            mem.write(buffer, &[v(0.4), v(0.0), vec![0; 0xE0]].concat()).unwrap();
            b.clear(Clear::Color { index: 0, value: vk::ClearColorValue { float32: [0.0; 4] } }, Rect::full());
            let draw = |b: &mut Backend, at: u32, p: &std::sync::Arc<crate::vk::pipeline::Pipeline>, addr: u64, size: u64| {
                let ops = (vk::StencilOp::KEEP, vk::StencilOp::KEEP, vk::StencilOp::KEEP, vk::CompareOp::ALWAYS);
                let dynamic = Dynamic {
                    viewport: vk::Viewport { x: 0.0, y: 0.0, width: w as f32, height: w as f32, min_depth: 0.0, max_depth: 1.0 },
                    scissor: vk::Rect2D { offset: vk::Offset2D { x: (at * cell) as i32, y: 0 }, extent: vk::Extent2D { width: cell, height: cell } },
                    cull: vk::CullModeFlags::NONE,
                    front: vk::FrontFace::CLOCKWISE,
                    topology: vk::PrimitiveTopology::TRIANGLE_LIST,
                    depth_test: false,
                    depth_write: false,
                    depth_op: vk::CompareOp::ALWAYS,
                    depth_bounds: None,
                    stencil_test: false,
                    stencil_ops: [ops; 2],
                    stencil_values: [(0, 0, 0); 2],
                    depth_bias: None,
                    blend_constants: [0.0; 4],
                    primitive_restart: false,
                    rasterizer_discard: false,
                };
                let d = Draw {
                    pipeline: p.clone(),
                    resources: vec![Res::Guest { addr, size }],
                    vertex: Vec::new(),
                    index: None,
                    count: 3,
                    first: 0,
                    base_vertex: 0,
                    instances: 1,
                    base_instance: 0,
                    dynamic,
                };
                b.draw(&mem, &d).unwrap();
            };
            if noted {
                assert!(b.update_buffer(&mem, buffer, &v(0.6)));
            }
            draw(&mut b, 0, &reader, buffer, 0x100);
            draw(&mut b, 1, &writer, buffer + 0x10, 0x10);
            let before = b.stats.barriers;
            assert!(b.update_buffer(&mem, unrelated, &v(1.0)));
            draw(&mut b, 2, &reader, buffer, 0x100);
            let barriers = b.stats.barriers - before;
            b.wait_idle();
            let mut out = GuestMemory::new().unwrap();
            out.map(0x1000_0000, 0x20_0000, state::HEAP, perm::RW).unwrap();
            b.download(&mut out, key).unwrap();
            let px = |at: u32| out.read_vec(target.addr + ((cell / 2) * target.stride + (at * cell + cell / 2) * 4) as u64, 4).unwrap()[0];
            eprintln!("REVIEW noted {noted} kept {kept}: draw 1 {}, draw 3 {} (guest memory after: {:?}), barriers between writer and reader {barriers}", px(0), px(2), &mem.read_vec(buffer + 0x10, 4).unwrap());
            results.push((px(2), barriers));
        }
        assert_eq!(results[1].0, results[0].0, "draw 3's colour, kept against old");
        assert!(results[1].1 > 0, "no barrier between a storage write and its reader");
    }

    #[test]
    fn review_stale_copy_after_storage_write() {
        if crate::ran_alone("vk::draw::kept_update_tests::review_stale_copy_after_storage_write") {
            return;
        }
        storage_write_then_read(true);
    }

    #[test]
    fn review_no_barrier_after_storage_write() {
        if crate::ran_alone("vk::draw::kept_update_tests::review_no_barrier_after_storage_write") {
            return;
        }
        storage_write_then_read(false);
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    /// Entries are found whatever order they came in, and replaced in place.
    #[test]
    fn views_are_found_in_any_order() {
        let mut v = Views { list: Vec::new(), in_loop: Vec::new(), pipeline: None };
        let view = |n: u64| (<vk::ImageView as vk::Handle>::from_raw(n), vk::Sampler::null());
        for (k, n) in [((1, 0), 1), ((1, 1), 2), ((4, 0), 3), ((2, 5), 4), ((0, 9), 5), ((1, 1), 6)] {
            v.insert(k, view(n));
        }
        let got = |k| v.get(&k).map(|x| vk::Handle::as_raw(x.0));
        assert_eq!([(0, 9), (1, 0), (1, 1), (2, 5), (4, 0)].map(got), [Some(5), Some(1), Some(6), Some(4), Some(3)]);
        assert_eq!(got((2, 4)), None);
        assert_eq!(v.list.len(), 5);
    }
}
