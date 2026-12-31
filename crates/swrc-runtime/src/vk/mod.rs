//! The Vulkan back end for NVN.
//!
//! NVN command buffers are replayed on Vulkan: render targets and textures
//! become Vulkan images, NVN programs become SPIR-V through `swrc_xlate`
//! (Ryujinx's shader translator), and draws become Vulkan draws. Vulkan is
//! loaded at run time from the GPU driver (vulkan-1.dll / libvulkan), so no
//! SDK is needed to build or run.

pub mod astc;
pub mod backend;
pub mod bc7;
pub mod draw;
pub mod dump;
pub mod fsr;
pub mod fxaa;
pub mod geometry;
pub mod masked_clear;
pub mod gpuprof;
pub mod subtrace;
pub mod counters;
pub mod fault;
pub mod occlusion;
pub mod pipeline;
pub mod record;
pub mod room;
pub mod shader;
pub mod suballoc;
pub mod target;
pub mod trail;
pub mod updates;

use ash::vk;
use std::ffi::{CStr, c_char};

/// Whether the GPU reads copies of guest memory (AMD on Linux).
static COPIES_GUEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn copies_guest() -> bool {
    COPIES_GUEST.load(std::sync::atomic::Ordering::Relaxed)
}

static WARP32: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WARP32_STAGES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Per game: compute and fragment shaders run in groups of 32 invocations,
/// a Maxwell warp, where the GPU would pick another size (AMD: 64). The
/// translated shaders' shuffles and ballots assume 32 lanes; in groups of
/// 64, Civilization VII's water mask came out wrong in squares on a Steam
/// Deck. Set before the device is made. SWRC_NO_WARP32=1: off.
pub fn set_warp32(on: bool) {
    WARP32.store(on && !crate::env_flag!("SWRC_NO_WARP32"), std::sync::atomic::Ordering::Relaxed);
}

/// The stages whose pipelines ask for subgroups of 32 (`set_warp32`).
pub fn warp32_stages() -> vk::ShaderStageFlags {
    vk::ShaderStageFlags::from_raw(WARP32_STAGES.load(std::sync::atomic::Ordering::Relaxed))
}

static WIDE_UNPACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: texture unpacking (ASTC decodes) on every logical processor
/// but one, below the game's threads in priority, instead of on
/// processors - 4 (2 to 8) at normal priority: Skyward Sword HD's file
/// select decodes ~800 ASTC levels at once. Read when the workers start.
/// SWRC_NO_WIDE_UNPACK=1: off; SWRC_UNPACK_WORKERS=n / SWRC_UNPACK_LOW=1 for
/// any title.
pub fn set_wide_unpack(on: bool) {
    WIDE_UNPACK.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn wide_unpack() -> bool {
    WIDE_UNPACK.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_WIDE_UNPACK")
}

static ASTC_BC7: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: ASTC textures on a GPU without ASTC are kept as BC7 (`bc7`), a
/// quarter of the memory of RGBA8, for a few milliseconds more a texture on
/// the threads that decode them. SWRC_ASTC_BC7=1 for any title,
/// SWRC_NO_ASTC_BC7=1 off.
pub fn set_astc_bc7(on: bool) {
    ASTC_BC7.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn astc_bc7() -> bool {
    (ASTC_BC7.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_ASTC_BC7")) && !crate::env_flag!("SWRC_NO_ASTC_BC7")
}

static HOST_IMPORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: guest memory imported in place even on AMD's Linux drivers
/// (a Steam Deck), as SWRC_HOST_IMPORT=1 does (quirks.rs: Shining Pearl).
/// Set before the device is made. SWRC_NO_HOST_IMPORT=1: off.
pub fn set_host_import(on: bool) {
    HOST_IMPORT.store(on, std::sync::atomic::Ordering::Relaxed);
}

static COPY_GUEST_MEMORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: guest memory copied to the GPU at record time, never imported
/// in place (as on a Steam Deck, or SWRC_NO_HOST_IMPORT=1). Mystery Dungeon
/// DX rewrites the ring its dungeon floor's vertices come from before an
/// imported read reaches them: the floor's later quads were lost (black
/// rooms on a PC; the Deck copies anyway). Set before the device is made.
/// SWRC_HOST_IMPORT=1: imported.
pub fn set_copy_guest_memory(on: bool) {
    COPY_GUEST_MEMORY.store(on, std::sync::atomic::Ordering::Relaxed);
}

static IMPORT_WRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where guest memory is copied to the GPU (AMD on Linux), the pools the
/// GPU writes are imported all the same (quirks.rs: Smash). Set before the
/// device is made.
pub fn set_import_written(on: bool) {
    IMPORT_WRITTEN.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn import_written_wanted() -> bool {
    IMPORT_WRITTEN.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_IMPORT_WRITTEN")
}

static WRITES_IMPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, with `set_import_written`: GPU buffer copies and fills, and
/// image-to-buffer copies, into guest memory that is copied to the GPU
/// import the target's pool and run on the GPU in order, instead of
/// falling back to a CPU copy at record time (Backend::written_in_place).
pub fn set_writes_imported(on: bool) {
    WRITES_IMPORTED.store(on, std::sync::atomic::Ordering::Relaxed);
}

static COMPUTE_SHADOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): a compute dispatch's storage buffers in imported
/// pools (the computer's memory) are copied into GPU memory before it and
/// the ones it writes copied back after. Tomodachi Life's face paint
/// editor runs a small neural network (about 40 dispatches every other
/// frame, few workgroups, many reads each): read from imported memory it
/// took 28 ms of GPU time a frame on an NVIDIA PC and the editor ran at
/// 27 fps; copied, 4 ms and 60 fps. Only on devices that import all guest
/// memory (vk::draw shadow_in). SWRC_COMPUTE_SHADOW=1 any title,
/// SWRC_NO_COMPUTE_SHADOW=1 off.
pub fn set_compute_shadow(on: bool) {
    COMPUTE_SHADOW.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn compute_shadow() -> bool {
    (COMPUTE_SHADOW.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_COMPUTE_SHADOW")) && !crate::env_flag!("SWRC_NO_COMPUTE_SHADOW")
}

pub fn writes_imported() -> bool {
    WRITES_IMPORTED.load(std::sync::atomic::Ordering::Relaxed)
}

static LAYERED_TARGETS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Layered render targets: a 3D or array texture bound as a render target
/// without a layer chosen renders every layer, a draw's gl_Layer picking
/// the one it writes (Pokémon Scarlet/Violet draw their 32x32x32 colour
/// grading table in one 32-instance draw). Off, a pass renders layer 0
/// only and other layers' writes are lost. Per game for now (quirks.rs);
/// SWRC_LAYERED=1 turns it on for any game, SWRC_NO_LAYERED=1 off.
pub fn set_layered_targets(on: bool) {
    LAYERED_TARGETS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn layered_targets() -> bool {
    (LAYERED_TARGETS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_LAYERED")) && !crate::env_flag!("SWRC_NO_LAYERED")
}

static STORAGE_IMAGES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static CUSTOM_BORDERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sampler border colours other than transparent black, opaque black and
/// opaque white are kept (VK_EXT_custom_border_color) instead of rounded
/// to the nearest of those three. Tears of the Kingdom samples its grass map
/// with a (0.5, 0.5, 0.5, 0.5) border. Per game (quirks.rs), before the
/// device is made; SWRC_CUSTOM_BORDERS=1 for any, SWRC_NO_CUSTOM_BORDERS=1 off.
pub fn set_custom_borders(on: bool) {
    CUSTOM_BORDERS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn custom_borders() -> bool {
    (CUSTOM_BORDERS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_CUSTOM_BORDERS")) && !crate::env_flag!("SWRC_NO_CUSTOM_BORDERS")
}

static LAST_VERTEX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LAST_VERTEX_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Flat (not interpolated) values come from a primitive's last vertex, as
/// on the console, not Vulkan's first (VK_EXT_provoking_vertex). Per game
/// (quirks.rs), before the device is made; SWRC_LAST_VERTEX=1 for any,
/// SWRC_NO_LAST_VERTEX=1 off.
pub fn set_last_vertex(on: bool) {
    LAST_VERTEX.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn last_vertex_wanted() -> bool {
    (LAST_VERTEX.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_LAST_VERTEX")) && !crate::env_flag!("SWRC_NO_LAST_VERTEX")
}

/// The device was made with last-vertex flat values (pipelines ask for them).
pub fn last_vertex() -> bool {
    LAST_VERTEX_ON.load(std::sync::atomic::Ordering::Relaxed)
}

static EMPTY_TARGETS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draws with no colour or depth target bound are run in a pass with no
/// attachments, as big as their viewport, for what their fragment shaders
/// write to storage buffers (Bayonetta 3 works out its exposure so). Off,
/// they are skipped. Per game (quirks.rs); SWRC_EMPTY_TARGETS=1 for any,
/// SWRC_NO_EMPTY_TARGETS=1 off.
pub fn set_empty_targets(on: bool) {
    EMPTY_TARGETS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn empty_targets() -> bool {
    (EMPTY_TARGETS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_EMPTY_TARGETS")) && !crate::env_flag!("SWRC_NO_EMPTY_TARGETS")
}

/// Storage images: textures bound with nvnCommandBufferBindImage(s) are
/// bound to the shaders that load, store and do atomics on them, and the
/// colour images that can be (format permitting) are made with storage
/// usage. Off, draws and dispatches using images are skipped (or their
/// writes lost). Per game for now (quirks.rs): storage usage can cost
/// colour compression on some GPUs. SWRC_STORAGE_IMAGES=1 turns it on for
/// any game, SWRC_NO_STORAGE_IMAGES=1 off.
pub fn set_storage_images(on: bool) {
    STORAGE_IMAGES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn storage_images() -> bool {
    (STORAGE_IMAGES.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_STORAGE_IMAGES")) && !crate::env_flag!("SWRC_NO_STORAGE_IMAGES")
}

static TEXEL_BUFFERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Texel buffers: textures and images of buffer type (HLSL Buffer<> and
/// RWBuffer<>) are bound as views of their guest memory. Off, draws and
/// dispatches using them are skipped. Per game for now (quirks.rs: Unreal
/// Engine titles); SWRC_TEXEL_BUFFERS=1 turns it on for any game,
/// SWRC_NO_TEXEL_BUFFERS=1 off.
pub fn set_texel_buffers(on: bool) {
    TEXEL_BUFFERS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn texel_buffers() -> bool {
    (TEXEL_BUFFERS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_TEXEL_BUFFERS")) && !crate::env_flag!("SWRC_NO_TEXEL_BUFFERS")
}

static VIEW_LEVELS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Textures and images bound through a view that starts at a later mip level
/// or array layer, or ends early: views of the one texture (quirks.rs: Civilization VII).
/// Off, the view's levels are taken for the whole texture's, from its first
/// layer.
pub fn set_view_levels(on: bool) {
    VIEW_LEVELS.store(on, std::sync::atomic::Ordering::Relaxed);
}

static MINMAX_SAMPLERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Samplers with a min or max reduction filter made as such (quirks.rs:
/// Legends: Z-A builds its depth pyramid with a min sampler); off, every
/// sampler averages as before. Per game until other games are checked.
pub fn set_minmax_samplers(on: bool) {
    MINMAX_SAMPLERS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn minmax_samplers() -> bool {
    MINMAX_SAMPLERS.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn view_levels() -> bool {
    VIEW_LEVELS.load(std::sync::atomic::Ordering::Relaxed)
}

static SRGB_STORAGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// With storage images: sRGB RGBA8 ones can be written too, as plain RGBA8
/// (made with a changeable format, which can cost colour compression). Per
/// game (quirks.rs). Off, a dispatch writing one is skipped.
pub fn set_srgb_storage(on: bool) {
    SRGB_STORAGE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn srgb_storage() -> bool {
    SRGB_STORAGE.load(std::sync::atomic::Ordering::Relaxed)
}

static GPU_COPIES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Buffer copies and clears in command buffers are done by the GPU, in
/// order with the draws around them. Off, the CPU does them as the commands
/// are recorded, which can be while the GPU still reads the target's old
/// contents for an earlier frame. Per game (quirks.rs);
/// SWRC_NO_GPU_COPIES=1 turns it off.
pub fn set_gpu_copies(on: bool) {
    GPU_COPIES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn gpu_copies() -> bool {
    GPU_COPIES.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_GPU_COPIES")
}

static GPU_SIDE_WRITES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, where guest memory is imported (a PC; quirks.rs: Pikmin 4 on
/// Windows): the GPU's writes land in GPU-memory copies of the buffers it
/// writes rather than in imported system memory, as in Pluckomp (MIT), a
/// Pikmin 4 recompilation whose "VRAM mirror" writes back only at the end
/// of a submission. Every GPU read and write of such a range (storage and
/// texel buffers, vertices, indices, indirect arguments, copies, fills)
/// goes to the copy; it goes back to guest memory at the end of each
/// submission that wrote it (before its fence), skipping pages the CPU
/// wrote meanwhile; the CPU's writes are seen by the write watch.
/// Memory is imported pool by pool (no 1 GiB chunks that pin the game's
/// heap), and the write watch polls only what it needs (no gaps between
/// textures). Off for every title (it was tried for Pikmin 4's blue
/// screens, which turned out to be leaked audio threads, and costs ~3 ms
/// of write-watch polling a frame); opt in with SWRC_GPU_SIDE_WRITES=1
/// (SWRC_NO_GPU_SIDE_WRITES=1 wins). Set before the device is made.
pub fn set_gpu_side_writes(on: bool) {
    GPU_SIDE_WRITES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn gpu_side_writes() -> bool {
    (GPU_SIDE_WRITES.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_GPU_SIDE_WRITES")) && !crate::env_flag!("SWRC_NO_GPU_SIDE_WRITES")
}

static BUFFER_TEXTURES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game (quirks.rs): a buffer texture sampled through a texture handle
/// (texelFetch on NVN_TEXTURE_TARGET_BUFFER) is read as one linear row of
/// texels, not as a block-linear 2D texture (which scrambled every texel past
/// the 16th). SWRC_BUFFER_TEXTURES=1: on for any game, SWRC_NO_BUFFER_TEXTURES=1: off.
pub fn set_buffer_textures(on: bool) {
    BUFFER_TEXTURES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn buffer_textures() -> bool {
    (BUFFER_TEXTURES.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_BUFFER_TEXTURES")) && !crate::env_flag!("SWRC_NO_BUFFER_TEXTURES")
}

static VIEW_CARRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A texture at a rendered target's address, of its format but smaller
/// (dynamic resolution: drawn into at 1920x1080, sampled as 1600x900), gets
/// the target's top-left corner copied in on the GPU instead of the guest
/// memory's stale texels. Per game (quirks.rs); SWRC_NO_VIEW_CARRY=1 off.
pub fn set_view_carry(on: bool) {
    VIEW_CARRY.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn view_carry() -> bool {
    VIEW_CARRY.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_VIEW_CARRY")
}

static PLAIN_FLAT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Textures of one mip level are sampled without the forced anisotropic
/// filtering (Graphics settings): on a single-level lookup table it averages
/// texels across the table's slices where the coordinates jump between
/// pixels (Pokémon BD/SP's colour-grading strip: green and cyan speckles at
/// bright edges). Other games keep it for those textures too (one-level
/// ground and decals seen at an angle). Per game (quirks.rs);
/// SWRC_NO_PLAIN_FLAT=1 turns it off (comparing).
pub fn set_plain_flat_textures(on: bool) {
    PLAIN_FLAT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn plain_flat_textures() -> bool {
    PLAIN_FLAT.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_PLAIN_FLAT")
}

static SELF_READS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draws that sample a colour target they render into read a copy of it
/// made just before the draw, or the target itself in a feedback loop where
/// the GPU has those (`Device::feedback_loop`). Read in place without either,
/// the result is undefined: the Steam Deck (a compressed target) shows
/// garbage 4x4 and 8x8 tiles, NVIDIA the picture. Per game (quirks.rs);
/// SWRC_SELF_READS=1 turns it on for any game, SWRC_NO_SELF_READS=1 off.
pub fn set_self_reads(on: bool) {
    SELF_READS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn self_reads() -> bool {
    (SELF_READS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_SELF_READS")) && !crate::env_flag!("SWRC_NO_SELF_READS")
}

static FRESH_DEPTH_CLEARS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: a small depth target (at most 256x256) that is not the image
/// last drawn into over its memory (made new, or another shape at its
/// address before) starts cleared to the far plane. Mario Tennis Aces draws
/// its crowd pictures into small depth targets it never clears, stepping
/// the depth nearer each frame with a LESS test and counting on its 88x88
/// and 96x96 targets sharing memory; our separate images held older (or,
/// new, undefined: zero on a Steam Deck) depths and the crowd vanished or
/// flickered. SWRC_NO_FRESH_DEPTH_CLEARS=1: off; SWRC_FRESH_DEPTH_CLEARS=1:
/// on for any game.
static PRE_UPLOADS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game, with two GPU threads: a texture made and loaded mid-frame is
/// set up (layout and texels) in a command buffer that runs first in its
/// submission (`Backend::cmd_pre`) instead of ending the render pass for
/// it. Mario Tennis Aces' scene loads make ~650 textures in one frame, one
/// or two per draw: every draw became a pass of its own (1,283 passes,
/// a 1-second frame on a Steam Deck). SWRC_NO_PRE_UPLOADS=1: off;
/// SWRC_PRE_UPLOADS=1: on for any title.
pub fn set_pre_uploads(on: bool) {
    PRE_UPLOADS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn pre_uploads() -> bool {
    (PRE_UPLOADS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_PRE_UPLOADS")) && !crate::env_flag!("SWRC_NO_PRE_UPLOADS")
}

pub fn set_fresh_depth_clears(on: bool) {
    FRESH_DEPTH_CLEARS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn fresh_depth_clears() -> bool {
    (FRESH_DEPTH_CLEARS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_FRESH_DEPTH_CLEARS"))
        && !crate::env_flag!("SWRC_NO_FRESH_DEPTH_CLEARS")
}

static DEPTH_TWINS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: colour images sampled with depth comparison (a shadow
/// sampler) are sampled through a depth copy of them (`Backend::compare_view`).
/// On the console a shadow sampler compares against any format; in Vulkan
/// only formats with SAMPLED_IMAGE_DEPTH_COMPARISON may be, and R16_UNORM /
/// R32_SFLOAT have it on no GPU tried. Breath of the Wild renders its
/// cascaded shadow map (448x448x3) as R16_UNORM colour and samples it with
/// a compare sampler: the only validation error of its opening, at the very
/// frames an RX 9070 XT (Windows) lost the GPU with a page fault.
/// SWRC_DEPTH_TWINS=1 turns it on for any game, SWRC_NO_DEPTH_TWINS=1 off.
pub fn set_depth_twins(on: bool) {
    DEPTH_TWINS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn depth_twins() -> bool {
    (DEPTH_TWINS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_DEPTH_TWINS")) && !crate::env_flag!("SWRC_NO_DEPTH_TWINS")
}

/// Addresses of the targets draws have sampled while rendering into them.
static LOOP_WANTED: std::sync::Mutex<std::collections::BTreeSet<u64>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

fn loop_wanted(addr: u64) -> bool {
    LOOP_WANTED.lock().unwrap().contains(&addr)
}

fn want_loop(addr: u64) {
    LOOP_WANTED.lock().unwrap().insert(addr);
}

static FORMAT_ALIASES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A target used again as a texture of the same shape but another colour
/// format (Mario Tennis Aces renders the finished picture as sRGB and reads
/// it as plain RGBA8, two NVN textures over one memory) keeps its texels.
/// Otherwise the second is loaded from guest memory, where the GPU's
/// picture never was: black. Per game (quirks.rs); SWRC_FORMAT_ALIASES=1
/// turns it on for any game, SWRC_NO_FORMAT_ALIASES=1 off.
pub fn set_format_aliases(on: bool) {
    FORMAT_ALIASES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn format_aliases() -> bool {
    (FORMAT_ALIASES.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_FORMAT_ALIASES")) && !crate::env_flag!("SWRC_NO_FORMAT_ALIASES")
}

static GPU_INDIRECT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Indirect draws take their instance count on the GPU, after the compute
/// shader that counts what is in view, instead of from guest memory as it is
/// when the draw is recorded (the count of an earlier frame, or none yet).
/// Per game (quirks.rs); SWRC_GPU_INDIRECT=1 for any, SWRC_NO_GPU_INDIRECT=1
/// off.
pub fn set_gpu_indirect(on: bool) {
    GPU_INDIRECT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn gpu_indirect() -> bool {
    (GPU_INDIRECT.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_GPU_INDIRECT")) && !crate::env_flag!("SWRC_NO_GPU_INDIRECT")
}

static GPU_INDIRECT_ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The same for draws whose arguments start at a later index or instance,
/// which `gpu_indirect` alone leaves as they were. Per game (quirks.rs);
/// SWRC_GPU_INDIRECT_ALL=1 for any, SWRC_NO_GPU_INDIRECT=1: off.
pub fn set_gpu_indirect_all(on: bool) {
    GPU_INDIRECT_ALL.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn gpu_indirect_all() -> bool {
    (GPU_INDIRECT_ALL.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_GPU_INDIRECT_ALL")) && !crate::env_flag!("SWRC_NO_GPU_INDIRECT")
}

static STORAGE_ON_DEMAND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Addresses of the 2D images bound as storage images so far (on demand).
static STORAGE_WANTED: std::sync::Mutex<std::collections::BTreeSet<u64>> = std::sync::Mutex::new(std::collections::BTreeSet::new());

/// With storage images: only 3D images, and those the game has bound as
/// storage images, are made with storage usage (a 2D one is remade at its
/// first such use). Storage usage can cost a target its colour compression.
/// Per game (quirks.rs); SWRC_STORAGE_ALL=1: all, as before.
pub fn set_storage_on_demand(on: bool) {
    STORAGE_ON_DEMAND.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn storage_wanted(addr: u64, three_d: bool) -> bool {
    !STORAGE_ON_DEMAND.load(std::sync::atomic::Ordering::Relaxed)
        || three_d
        || crate::env_flag!("SWRC_STORAGE_ALL")
        || STORAGE_WANTED.lock().unwrap().contains(&addr)
}

/// Notes that the image at `addr` is bound as a storage image: false when
/// images aren't made on demand (remaking it would change nothing).
fn want_storage(addr: u64) -> bool {
    let on = STORAGE_ON_DEMAND.load(std::sync::atomic::Ordering::Relaxed);
    if on {
        STORAGE_WANTED.lock().unwrap().insert(addr);
    }
    on
}

static STENCIL_VIEWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Stencil sampling: a depth/stencil texture whose view (or builder) asks
/// for NVN_TEXTURE_DEPTH_STENCIL_MODE_STENCIL is sampled through a
/// stencil-aspect view (the stencil value in .x, as the console's texture
/// unit gives it) instead of the depth. Pokémon Scarlet/Violet's deferred
/// lighting reads a stencil bit per pixel to skip pixels; read from the
/// depth's mantissa it cut the lighting into moiré bands. Per game for now
/// (quirks.rs); SWRC_STENCIL_VIEWS=1 turns it on for any game,
/// SWRC_NO_STENCIL_VIEWS=1 off.
pub fn set_stencil_views(on: bool) {
    STENCIL_VIEWS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn stencil_views() -> bool {
    (STENCIL_VIEWS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_STENCIL_VIEWS")) && !crate::env_flag!("SWRC_NO_STENCIL_VIEWS")
}

/// Every graphics card Vulkan lists, with its driver, the one `Device::new`
/// would choose marked (the logs' system block, sysinfo.rs).
pub fn gpu_facts() -> Vec<swrc_profiles::sysinfo::Gpu> {
    use swrc_profiles::sysinfo::{Gpu, GpuKind};
    let Ok(entry) = (unsafe { ash::Entry::load() }) else { return Vec::new() };
    let app = vk::ApplicationInfo::default().application_name(c"swrc").engine_name(c"swrc").api_version(vk::API_VERSION_1_3);
    let Ok(instance) = (unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) }) else { return Vec::new() };
    let mut out = Vec::new();
    for p in unsafe { instance.enumerate_physical_devices() }.unwrap_or_default() {
        let base = unsafe { instance.get_physical_device_properties(p) };
        let mut d = vk::PhysicalDeviceDriverProperties::default();
        // Driver properties: Vulkan 1.2.
        let props = if base.api_version >= vk::API_VERSION_1_2 {
            let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut d);
            unsafe { instance.get_physical_device_properties2(p, &mut p2) };
            p2.properties
        } else {
            base
        };
        let text = |c: &[c_char]| unsafe { CStr::from_ptr(c.as_ptr()) }.to_string_lossy().trim().to_string();
        let (name, info) = (text(&d.driver_name), text(&d.driver_info));
        let v = props.driver_version;
        let numbers = if props.vendor_id == 0x10de {
            format!("{}.{:02}", v >> 22, (v >> 14) & 0xff)
        } else {
            format!("{}.{}.{}", vk::api_version_major(v), vk::api_version_minor(v), vk::api_version_patch(v))
        };
        // "NVIDIA 566.36", "radv Mesa 24.3.1", "AMD proprietary driver 25.10.2 (2.0.317)".
        let driver = match (name.is_empty(), info.is_empty()) {
            (false, false) if info.contains(|c: char| c.is_ascii_digit()) => format!("{name} {info}"),
            (false, _) => format!("{name} {numbers}"),
            _ => numbers,
        };
        let graphics = unsafe { instance.get_physical_device_queue_family_properties(p) }.iter().any(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE));
        let kind = match props.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => GpuKind::Discrete,
            vk::PhysicalDeviceType::INTEGRATED_GPU => GpuKind::Integrated,
            _ => GpuKind::Other,
        };
        // A card without a graphics queue is never chosen: listed as other.
        out.push(Gpu { name: text(&props.device_name), driver, kind: if graphics { kind } else { GpuKind::Other }, used: false });
    }
    unsafe { instance.destroy_instance(None) };
    swrc_profiles::sysinfo::mark_used(&mut out);
    out
}

/// A Vulkan device and its graphics queue.
pub struct Device {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
    pub memory: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
    /// VK_EXT_depth_clip_control: NVN's [-1, 1] clip-space depth.
    pub depth_clip_control: bool,
    /// VK_EXT_external_memory_host: guest memory pools become buffers in place.
    pub host_memory: Option<ash::ext::external_memory_host::Device>,
    /// Pools are not imported but moved into exported GPU memory (AMD on
    /// Linux; see `draw::export`).
    #[cfg(target_os = "linux")]
    pub export: Option<ash::khr::external_memory_fd::Device>,
    /// Every pool is imported (else, with `host_memory`, only the pools the
    /// GPU writes: storage buffers; the rest is copied).
    pub import_all: bool,
    pub host_pointer_align: u64,
    /// VK_EXT_index_type_uint8.
    pub index_u8: bool,
    pub limits: vk::PhysicalDeviceLimits,
    /// VK_KHR_push_descriptor: per-draw resources are pushed into the
    /// command buffer instead of allocating and writing a descriptor set
    /// (a sixth of the GPU thread's time outdoors). SWRC_NO_PUSH: off.
    pub push: Option<ash::khr::push_descriptor::Device>,
    /// Most descriptors one push may hold.
    pub max_push: u32,
    /// samplerAnisotropy.
    pub anisotropy: bool,
    /// samplerFilterMinmax: min/max reduction samplers.
    pub minmax: bool,
    /// Occlusion queries count samples, not just "any".
    pub precise_queries: bool,
    /// VK_EXT_attachment_feedback_loop_layout, with barriers inside dynamic
    /// rendering (VK_KHR_dynamic_rendering_local_read): a draw may sample the
    /// colour target it writes, each pixel what earlier draws left there.
    /// Only made use of by titles with `self_reads`.
    pub feedback_loop: bool,
    /// VK_EXT_custom_border_color (only for titles with `custom_borders`).
    pub custom_border: bool,
    /// VK_EXT_graphics_pipeline_library with fast linking: a new pipeline is
    /// linked on the spot from shader libraries compiled ahead (see
    /// pipeline::Libraries) while the optimised one is built in the
    /// background. SWRC_NO_GPL=1: off.
    pub gpl: bool,
    /// VK_EXT_memory_budget: how much device memory is in use and allowed.
    pub budget: bool,
}

impl Device {
    /// This process's device memory in use, and what it may use before the
    /// system moves some of it out (None: the driver doesn't say).
    pub fn vram(&self) -> Option<(u64, u64)> {
        if !self.budget {
            return None;
        }
        let mut b = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        let mut p = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut b);
        unsafe { self.instance.get_physical_device_memory_properties2(self.physical, &mut p) };
        let heaps = &self.memory.memory_heaps[..self.memory.memory_heap_count as usize];
        let (i, _) = heaps.iter().enumerate().filter(|(_, h)| h.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)).max_by_key(|(_, h)| h.size)?;
        (b.heap_budget[i] != 0).then_some((b.heap_usage[i], b.heap_budget[i]))
    }

    /// Creates a device on the best GPU (discrete first) with a graphics queue.
    pub fn new() -> Result<Device, String> {
        let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("Vulkan is not available: {e}"))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"swrc")
            .engine_name(c"swrc")
            .api_version(vk::API_VERSION_1_3);
        let instance =
            unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) }.map_err(|e| format!("vkCreateInstance: {e}"))?;
        let physicals = unsafe { instance.enumerate_physical_devices() }.map_err(|e| format!("no Vulkan GPU: {e}"))?;
        let rank = |p: &vk::PhysicalDevice| {
            let props = unsafe { instance.get_physical_device_properties(*p) };
            match props.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => 0,
                vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                _ => 2,
            }
        };
        let mut chosen = None;
        for p in physicals.iter().copied() {
            let families = unsafe { instance.get_physical_device_queue_family_properties(p) };
            if let Some(q) = families
                .iter()
                .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE))
                && chosen.as_ref().is_none_or(|(c, _)| rank(&p) < rank(c))
            {
                chosen = Some((p, q as u32));
            }
        }
        let (physical, queue_family) = chosen.ok_or("no Vulkan GPU with a graphics queue")?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        target::probe_depth_formats(&instance, physical);
        let name = unsafe { CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy().into_owned();
        crate::headroom::set_gpu(&name);
        if props.api_version < vk::API_VERSION_1_3 {
            return Err(format!(
                "{name} supports Vulkan {}.{}; 1.3 is needed",
                vk::api_version_major(props.api_version),
                vk::api_version_minor(props.api_version)
            ));
        }
        let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap_or_default();
        let has = |n: &CStr| extensions.iter().any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) } == n);
        crate::session::card(&instance, physical, has(c"VK_EXT_memory_budget"));
        let depth_clip_control = has(c"VK_EXT_depth_clip_control");
        // Guest memory imported in place (VK_EXT_external_memory_host), except
        // on AMD's Linux drivers: imported memory is "userptr" there, which
        // the kernel revalidates on every submission (ACNH on a Steam Deck:
        // vkQueueSubmit 3.3 ms each, 46 ms a frame; copying instead: 1 ms,
        // 15 -> 30 fps). SWRC_HOST_IMPORT=1 / SWRC_NO_HOST_IMPORT=1 force it.
        let amd_linux = {
            let mut drv = vk::PhysicalDeviceDriverProperties::default();
            let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut drv);
            unsafe { instance.get_physical_device_properties2(physical, &mut p2) };
            cfg!(target_os = "linux")
                && matches!(
                    drv.driver_id,
                    vk::DriverId::MESA_RADV | vk::DriverId::AMD_OPEN_SOURCE | vk::DriverId::AMD_PROPRIETARY
                )
        };
        room::init(amd_linux);
        let import_wanted = if crate::env_flag!("SWRC_HOST_IMPORT") {
            true
        } else if HOST_IMPORT.load(std::sync::atomic::Ordering::Relaxed) {
            !crate::env_flag!("SWRC_NO_HOST_IMPORT")
        } else if COPY_GUEST_MEMORY.load(std::sync::atomic::Ordering::Relaxed) {
            false
        } else {
            !amd_linux && !crate::env_flag!("SWRC_NO_HOST_IMPORT")
        };
        if COPY_GUEST_MEMORY.load(std::sync::atomic::Ordering::Relaxed) && !import_wanted && !amd_linux {
            eprintln!("[vk] guest memory is copied to the GPU, not imported (this game; SWRC_HOST_IMPORT=1 imports)");
        }
        if amd_linux && !import_wanted {
            eprintln!("[vk] AMD on Linux: guest memory is copied to the GPU, not imported (SWRC_HOST_IMPORT=1 imports)");
        }
        // Copying, the pools the GPU writes (storage buffers) are still
        // imported, by themselves: a shader's writes to a copy are lost, and
        // whatever reads them later (a vertex shader, the next compute pass)
        // read stale memory. Smash on a Steam Deck drew stages black or as
        // huge flat shapes; the same on a PC with SWRC_NO_HOST_IMPORT=1.
        // SWRC_IMPORT_WRITTEN=1 for any title; SWRC_NO_IMPORT_WRITTEN=1 off.
        let import_written = !import_wanted
            && (import_written_wanted() || crate::env_flag!("SWRC_IMPORT_WRITTEN"))
            && !crate::env_flag!("SWRC_NO_IMPORT_WRITTEN");
        if import_written {
            eprintln!("[vk] guest memory is copied, except pools the GPU writes (imported)");
        }
        let host_memory = has(c"VK_EXT_external_memory_host") && (import_wanted || import_written);
        // With AMD's Linux driver every submission checks all the imported
        // pages again (2-3 ms each on a Steam Deck): the pools are moved
        // into GPU memory mapped at their addresses instead.
        // SWRC_NO_POOL_EXPORT=1: imported.
        let export = host_memory
            && amd_linux
            && has(c"VK_KHR_external_memory_fd")
            && has(c"VK_EXT_external_memory_dma_buf")
            && !crate::env_flag!("SWRC_NO_POOL_EXPORT");
        let index_u8 = has(c"VK_EXT_index_type_uint8");
        let interlock = has(c"VK_EXT_fragment_shader_interlock");
        let push = has(c"VK_KHR_push_descriptor") && !crate::env_flag!("SWRC_NO_PUSH");
        // A point whose shader writes no size is undefined in plain Vulkan
        // (a Steam Deck's GPU can hang on it) and 1.0 with this extension, as
        // on the console. The translator writes 1.0 at the start of every
        // vertex shader, so this is for points out of a tessellation or
        // geometry shader. SWRC_NO_MAINTENANCE5=1: off.
        let maintenance5 = has(c"VK_KHR_maintenance5") && !crate::env_flag!("SWRC_NO_MAINTENANCE5") && {
            let mut f = vk::PhysicalDeviceMaintenance5FeaturesKHR::default();
            let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f);
            unsafe { instance.get_physical_device_features2(physical, &mut f2) };
            f.maintenance5 != 0
        };
        // Feedback loops, for titles whose draws sample their own target
        // (`self_reads`). Not on Intel GPUs nor AMD's before Vega, which drew
        // them wrong (seen by Savage Wind, a Breath of the Wild port, MIT; so
        // is the way they are used here: the layout for the passes that loop,
        // a barrier inside the pass before each such draw).
        // SWRC_NO_FEEDBACK_LOOP=1: a copy of the target before each draw.
        let feedback_loop = self_reads()
            && !crate::env_flag!("SWRC_NO_FEEDBACK_LOOP")
            && has(c"VK_EXT_attachment_feedback_loop_layout")
            && has(c"VK_KHR_dynamic_rendering_local_read")
            && props.vendor_id != 0x8086
            && !["POLARIS", "TONGA", "FIJI", "ICELAND", "CARRIZO", "STONEY", "HAWAII", "BONAIRE", "TAHITI", "PITCAIRN", "VERDE", "OLAND", "HAINAN", "KAVERI", "KABINI", "VEGAM"]
                .iter()
                .any(|c| name.contains(c))
            && {
                let mut l = vk::PhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT::default();
                let mut r = vk::PhysicalDeviceDynamicRenderingLocalReadFeaturesKHR::default();
                let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut l).push_next(&mut r);
                unsafe { instance.get_physical_device_features2(physical, &mut f2) };
                l.attachment_feedback_loop_layout != 0 && r.dynamic_rendering_local_read != 0
            };
        // Pipeline libraries, where linking them is fast and the vertex
        // outputs need not repeat the fragment inputs' interpolation (the
        // translator decorates the fragment side only).
        let gpl = !crate::env_flag!("SWRC_NO_GPL")
            && has(c"VK_EXT_graphics_pipeline_library")
            && has(c"VK_KHR_pipeline_library")
            && {
                let mut f = vk::PhysicalDeviceGraphicsPipelineLibraryFeaturesEXT::default();
                let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f);
                unsafe { instance.get_physical_device_features2(physical, &mut f2) };
                let mut p = vk::PhysicalDeviceGraphicsPipelineLibraryPropertiesEXT::default();
                let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut p);
                unsafe { instance.get_physical_device_properties2(physical, &mut p2) };
                f.graphics_pipeline_library != 0
                    && p.graphics_pipeline_library_fast_linking != 0
                    && p.graphics_pipeline_library_independent_interpolation_decoration != 0
            };
        let custom_border = custom_borders() && has(c"VK_EXT_custom_border_color") && {
            let mut f = vk::PhysicalDeviceCustomBorderColorFeaturesEXT::default();
            let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f);
            unsafe { instance.get_physical_device_features2(physical, &mut f2) };
            f.custom_border_colors != 0 && f.custom_border_color_without_format != 0
        };
        let provoking = last_vertex_wanted() && has(c"VK_EXT_provoking_vertex") && {
            let mut f = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default();
            let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f);
            unsafe { instance.get_physical_device_features2(physical, &mut f2) };
            f.provoking_vertex_last != 0
        };
        LAST_VERTEX_ON.store(provoking, std::sync::atomic::Ordering::Relaxed);
        // What the GPU choked on, told when it is lost (fault.rs).
        let device_fault = has(c"VK_EXT_device_fault") && {
            let mut f = vk::PhysicalDeviceFaultFeaturesEXT::default();
            let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut f);
            unsafe { instance.get_physical_device_features2(physical, &mut f2) };
            f.device_fault != 0
        };
        if self_reads() {
            let how = if feedback_loop { "in feedback loops (SWRC_NO_FEEDBACK_LOOP=1: copies)" } else { "from copies" };
            eprintln!("[vk] draws that sample their own target read it {how}");
        }
        let mut enabled: Vec<*const c_char> = Vec::new();
        for (on, n) in [
            (depth_clip_control, c"VK_EXT_depth_clip_control"),
            (host_memory, c"VK_EXT_external_memory_host"),
            (export, c"VK_KHR_external_memory_fd"),
            (export, c"VK_EXT_external_memory_dma_buf"),
            (index_u8, c"VK_EXT_index_type_uint8"),
            (interlock, c"VK_EXT_fragment_shader_interlock"),
            (push, c"VK_KHR_push_descriptor"),
            (maintenance5, c"VK_KHR_maintenance5"),
            (feedback_loop, c"VK_EXT_attachment_feedback_loop_layout"),
            (feedback_loop, c"VK_KHR_dynamic_rendering_local_read"),
            (device_fault, c"VK_EXT_device_fault"),
            (trail::wanted() && has(c"VK_AMD_buffer_marker"), c"VK_AMD_buffer_marker"),
            (custom_border, c"VK_EXT_custom_border_color"),
            (provoking, c"VK_EXT_provoking_vertex"),
            (gpl, c"VK_KHR_pipeline_library"),
            (gpl, c"VK_EXT_graphics_pipeline_library"),
            (subtrace::wanted() && has(c"VK_EXT_calibrated_timestamps"), c"VK_EXT_calibrated_timestamps"),
        ] {
            if on {
                enabled.push(n.as_ptr());
            }
        }
        // Every core feature the GPU has: translated shaders use many of them
        // (clip distances, draw parameters, 16-bit floats, image formats...).
        let mut v11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut v12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut v13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut v11)
            .push_next(&mut v12)
            .push_next(&mut v13);
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
        let core = features.features;
        if v13.dynamic_rendering == 0 || v13.synchronization2 == 0 {
            return Err(format!("{name} lacks dynamic rendering or synchronization2"));
        }
        let mut v11 = vk::PhysicalDeviceVulkan11Features {
            p_next: std::ptr::null_mut(),
            ..v11
        };
        let mut v12 = vk::PhysicalDeviceVulkan12Features {
            p_next: std::ptr::null_mut(),
            ..v12
        };
        // Not used, and costly: with buffer device addresses or update-after-
        // bind descriptors on, RADV (Steam Deck) hands the kernel every memory
        // allocation with every submission (~3.5 ms each there, 14 a frame).
        // SWRC_ALL_FEATURES=1 keeps them.
        if !crate::env_flag!("SWRC_ALL_FEATURES") {
            v12.buffer_device_address = 0;
            v12.buffer_device_address_capture_replay = 0;
            v12.buffer_device_address_multi_device = 0;
            v12.descriptor_binding_uniform_buffer_update_after_bind = 0;
            v12.descriptor_binding_sampled_image_update_after_bind = 0;
            v12.descriptor_binding_storage_image_update_after_bind = 0;
            v12.descriptor_binding_storage_buffer_update_after_bind = 0;
            v12.descriptor_binding_uniform_texel_buffer_update_after_bind = 0;
            v12.descriptor_binding_storage_texel_buffer_update_after_bind = 0;
            v12.descriptor_binding_update_unused_while_pending = 0;
        }
        let mut v13 = vk::PhysicalDeviceVulkan13Features {
            p_next: std::ptr::null_mut(),
            ..v13
        };
        let priorities = [1.0f32];
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(queue_family)
            .queue_priorities(&priorities)];
        let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default().depth_clip_control(true);
        let mut u8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default().index_type_uint8(true);
        let mut il = vk::PhysicalDeviceFragmentShaderInterlockFeaturesEXT::default()
            .fragment_shader_pixel_interlock(true)
            .fragment_shader_sample_interlock(true);
        let mut m5 = vk::PhysicalDeviceMaintenance5FeaturesKHR::default().maintenance5(true);
        let mut fbl = vk::PhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT::default().attachment_feedback_loop_layout(true);
        let mut lr = vk::PhysicalDeviceDynamicRenderingLocalReadFeaturesKHR::default().dynamic_rendering_local_read(true);
        let mut flt = vk::PhysicalDeviceFaultFeaturesEXT::default().device_fault(true);
        let mut cbc = vk::PhysicalDeviceCustomBorderColorFeaturesEXT::default()
            .custom_border_colors(true)
            .custom_border_color_without_format(true);
        let mut gplf = vk::PhysicalDeviceGraphicsPipelineLibraryFeaturesEXT::default().graphics_pipeline_library(true);
        let mut info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queues)
            .enabled_extension_names(&enabled)
            .enabled_features(&core)
            .push_next(&mut v11)
            .push_next(&mut v12)
            .push_next(&mut v13);
        if depth_clip_control {
            info = info.push_next(&mut clip);
        }
        if index_u8 {
            info = info.push_next(&mut u8);
        }
        if interlock {
            info = info.push_next(&mut il);
        }
        if maintenance5 {
            info = info.push_next(&mut m5);
        }
        if feedback_loop {
            info = info.push_next(&mut fbl).push_next(&mut lr);
        }
        if device_fault {
            info = info.push_next(&mut flt);
        }
        if custom_border {
            info = info.push_next(&mut cbc);
        }
        let mut pv = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default().provoking_vertex_last(true);
        if provoking {
            info = info.push_next(&mut pv);
        }
        if gpl {
            info = info.push_next(&mut gplf);
        }
        let device = unsafe { instance.create_device(physical, &info, None) }.map_err(|e| format!("vkCreateDevice on {name}: {e}"))?;
        fault::init(device_fault.then(|| ash::ext::device_fault::Device::new(&instance, &device)));
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let mut host_props = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
        let mut push_props = vk::PhysicalDevicePushDescriptorPropertiesKHR::default();
        let mut v11_props = vk::PhysicalDeviceVulkan11Properties::default();
        let mut v13_props = vk::PhysicalDeviceVulkan13Properties::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut host_props)
            .push_next(&mut push_props)
            .push_next(&mut v11_props)
            .push_next(&mut v13_props);
        unsafe { instance.get_physical_device_properties2(physical, &mut props2) };
        let mut limits = props2.properties.limits;
        // SWRC_AMD_LIMITS=1: the buffer ranges of AMD's GPUs (4 GB uniform
        // and storage buffers; NVIDIA's uniform ones stop at 64 KB), to
        // follow AMD's paths on another GPU (with validation).
        if crate::env_flag!("SWRC_AMD_LIMITS") {
            limits.max_uniform_buffer_range = u32::MAX;
            limits.max_storage_buffer_range = u32::MAX;
            eprintln!("[vk] SWRC_AMD_LIMITS: uniform and storage buffer ranges as on AMD GPUs");
        }
        // Subgroups of 32 for the titles that need them (`set_warp32`), where
        // the GPU can be asked for them and wouldn't use 32 by itself.
        let warp32 = if WARP32.load(std::sync::atomic::Ordering::Relaxed)
            && v13.subgroup_size_control != 0
            && v11_props.subgroup_size != 32
            && (v13_props.min_subgroup_size..=v13_props.max_subgroup_size).contains(&32)
        {
            v13_props.required_subgroup_size_stages & (vk::ShaderStageFlags::COMPUTE | vk::ShaderStageFlags::FRAGMENT)
        } else {
            vk::ShaderStageFlags::empty()
        };
        WARP32_STAGES.store(warp32.as_raw(), std::sync::atomic::Ordering::Relaxed);
        if !warp32.is_empty() {
            eprintln!("[vk] subgroups of 32 for {warp32:?} (the GPU's own size: {})", v11_props.subgroup_size);
        }
        let host_pointer_align = host_props.min_imported_host_pointer_alignment.max(0x1000);
        let host_memory = host_memory.then(|| ash::ext::external_memory_host::Device::new(&instance, &device));
        #[cfg(target_os = "linux")]
        let export = export.then(|| ash::khr::external_memory_fd::Device::new(&instance, &device));
        if gpl {
            eprintln!("[vk] new pipelines are linked from shader libraries first (SWRC_NO_GPL=1: off)");
        }
        let max_push = push_props.max_push_descriptors;
        let push = push.then(|| ash::khr::push_descriptor::Device::new(&instance, &device));
        COPIES_GUEST.store(!(host_memory.is_some() && import_wanted), std::sync::atomic::Ordering::Relaxed);
        Ok(Device {
            entry,
            instance,
            physical,
            device,
            queue,
            queue_family,
            memory,
            name,
            depth_clip_control,
            import_all: host_memory.is_some() && import_wanted,
            host_memory,
            #[cfg(target_os = "linux")]
            export,
            host_pointer_align,
            index_u8,
            limits,
            push,
            max_push,
            anisotropy: core.sampler_anisotropy != 0,
            minmax: v12.sampler_filter_minmax != 0,
            precise_queries: core.occlusion_query_precise != 0,
            feedback_loop,
            custom_border,
            gpl,
            budget: has(c"VK_EXT_memory_budget"),
        })
    }

    /// A memory type index with `flags` among `bits`.
    pub fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.memory.memory_type_count).find(|&i| bits & (1 << i) != 0 && self.memory.memory_types[i as usize].property_flags.contains(flags))
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_a_device_when_vulkan_is_present() {
        match Device::new() {
            Ok(d) => {
                assert!(!d.name.is_empty());
                eprintln!("Vulkan device: {} (depth clip control: {})", d.name, d.depth_clip_control);
            }
            Err(e) => crate::not_run::not_run(crate::not_run::Missing::Gpu, &e.to_string()),
        }
    }
}
