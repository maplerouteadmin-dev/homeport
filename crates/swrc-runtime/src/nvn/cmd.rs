//! NVN command buffers and queue execution.
//!
//! Recording keeps each command as an op (its arguments, plus a copy of
//! anything it points to, since the title may reuse that memory before it
//! submits). EndRecording turns the ops into a command handle; submitting
//! handles to a queue runs their ops in order. Presenting a window texture
//! decodes it and shows it.
//!
//! Execution runs on Vulkan (vk::backend) when there is a device: render
//! targets, clears (scissored) and texture copies so far. Without one, colour
//! clears run on the CPU. Other commands are recorded and reported once when
//! they first reach execution.

use super::objects::{tb, tex, win};
use crate::hle::{Call, Handler};
use crate::vk::backend::{Backend, Clear, Rect, Region};
use crate::vk::target::Surface;
use ash::vk as ashvk;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

pub use super::opkind::K;

#[derive(Clone, Debug)]
#[allow(dead_code)] // float arguments are kept for the commands that take them
pub struct Op {
    /// (A static name: an `Arc` was a reference count every recording
    /// thread wrote, for each command, on the one cache line.)
    pub name: &'static str,
    /// The command, decoded once when its handler is made (executing
    /// matched the name against every command's).
    pub kind: K,
    pub x: [u64; 8],
    pub f: [f32; 8],
    pub data: OpData,
}

/// A recorded command's data: most are a few dozen bytes (bindings,
/// states), kept inline instead of one heap allocation per command (the
/// title's own thread records ~35,000 a frame in Animal Crossing).
pub type OpData = smallvec::SmallVec<[u8; 48]>;

#[cfg(test)]
mod crop_tests {
    #[test]
    fn handheld_corner_is_shown() {
        // A 6x4 frame, top row first, each pixel's red = its row.
        let rgba: Vec<u8> = (0..4u8).flat_map(|y| (0..6).flat_map(move |_| [y, 0, 0, 255])).collect();
        let f = crate::display::Frame { width: 6, height: 4, rgba };
        // The bottom-left 4x2 (lower-left origin): rows 2 and 3.
        let c = super::crop_frame(f, Some([0.0, 0.0, 4.0 / 6.0, 0.5]), true);
        assert_eq!((c.width, c.height), (4, 2));
        assert_eq!((c.rgba[0], c.rgba[4 * 4]), (2, 3));
    }
}

/// Handheld with no window crop, the whole window texture is shown, not its
/// 1280x720 corner (quirks.rs).
static WHOLE_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_whole_window(on: bool) {
    WHOLE_WINDOW.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Handheld: the largest viewport drawn into each colour target bigger than
/// 1280x720 since the last present (draw.rs). A window texture with no crop
/// whose frame reached past its 1280x720 corner is shown whole: Rhythm
/// Heaven Groove fills its 1920x1080 textures handheld, Link's Awakening
/// draws only the corner.
static DRAWN_EXTENT: std::sync::Mutex<Vec<(u64, u32, u32)>> = std::sync::Mutex::new(Vec::new());

pub fn note_drawn_extent(addr: u64, w: u32, h: u32) {
    let mut v = DRAWN_EXTENT.lock().unwrap();
    if let Some(e) = v.iter_mut().find(|e| e.0 == addr) {
        (e.1, e.2) = (e.1.max(w), e.2.max(h));
    } else if v.len() < 64 {
        v.push((addr, w, h));
    }
}

/// Whether this frame drew past the 1280x720 corner of `addr` (None: no
/// draws into it seen since the last present), and forgets this frame's.
fn drawn_past_corner(addr: u64) -> Option<bool> {
    let mut v = DRAWN_EXTENT.lock().unwrap();
    let r = v.iter().find(|e| e.0 == addr).map(|e| e.1 > 1280 || e.2 > 720);
    v.clear();
    r
}

/// A texture as captured at record time.
#[derive(Clone, Copy, Debug, Default)]
struct Target {
    addr: u64,
    width: u32,
    height: u32,
    format: u32,
    tile_h: u32,
    linear_stride: u32,
    size: u64,
    target: u32,
    levels: u32,
    depth: u32,
}

impl Target {
    /// From a texture object's bytes (tb / tex offsets).
    fn from_bytes(b: &[u8]) -> Option<Target> {
        let u32_at = |o: u64| b.get(o as usize..o as usize + 4).map(|v| u32::from_le_bytes(v.try_into().unwrap()));
        let u64_at = |o: u64| b.get(o as usize..o as usize + 8).map(|v| u64::from_le_bytes(v.try_into().unwrap()));
        Some(Target {
            addr: u64_at(tex::ADDR)?,
            width: u32_at(tb::WIDTH)?,
            height: u32_at(tb::HEIGHT)?,
            format: u32_at(tb::FORMAT)?,
            tile_h: u32_at(tex::TILE_H)?,
            linear_stride: u32_at(tex::LINEAR_STRIDE)?,
            size: u64_at(tex::LAYER_SIZE)?,
            target: u32_at(tb::TARGET)?,
            levels: u32_at(tb::LEVELS)?.max(1),
            depth: u32_at(tb::DEPTH)?.max(u32_at(tex::LAYERS)?),
        })
    }

    fn surface(&self) -> Surface {
        // As the texture pool describes the same texture (objects::write_texture_desc).
        Surface::texture(
            self.addr,
            self.width,
            self.height,
            self.format,
            self.tile_h,
            self.linear_stride,
            self.target,
            self.levels & 0xFF,
            self.depth,
            if self.linear_stride != 0 { 0 } else { self.size / 512 * 512 },
        )
    }
}

/// Bytes of a texture object worth capturing.
const TEXTURE_CAPTURE: usize = 0x78;
/// NVNtextureView: flags and levels, layers, format/target, swizzle.
const VIEW_CAPTURE: usize = 16;

/// (layer, level) a texture view selects (0, 0 when it sets neither).
fn view_sub(v: &[u8]) -> (u32, u32) {
    let w = u32::from_le_bytes(v.get(0..4).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]));
    let layers = u32::from_le_bytes(v.get(4..8).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]));
    let level = if w & 1 != 0 { (w >> 16) & 0xFF } else { 0 };
    let layer = if w & 2 != 0 { layers & 0xFFFF } else { 0 };
    (layer, level)
}

/// NVNcopyRegion: x, y, z, width, height, depth.
const REGION: usize = 24;

fn i32_at(b: &[u8], o: usize) -> i32 {
    b.get(o..o + 4).map(|v| i32::from_le_bytes(v.try_into().unwrap())).unwrap_or(0)
}

fn region(b: &[u8]) -> Region {
    Region {
        x: i32_at(b, 0),
        y: i32_at(b, 4),
        z: i32_at(b, 8),
        w: i32_at(b, 12),
        h: i32_at(b, 16),
        d: i32_at(b, 20),
    }
}

/// What recording a command buffer touches: kept apart from `State`, so the
/// title's recording threads (a lock per command) don't hold up the GPU
/// queue thread's list lookups (Breath of the Wild: a tenth of that thread
/// went to waiting for `State`'s lock). Locked after `State` when both are.
#[derive(Default)]
struct Rec {
    /// Command buffer (guest address) -> ops being recorded.
    recording: crate::fasthash::FastMap<u64, Vec<Op>>,
    /// Command and control memory each command buffer was given and "used".
    memory: crate::fasthash::FastMap<u64, MemUse>,
    /// The memory and use of command buffers when their recording began.
    began: crate::fasthash::FastMap<u64, ((u64, u64), u64)>,
    /// The commands of each command buffer's last list (room for the next).
    last_len: crate::fasthash::FastMap<u64, usize>,
}

impl Rec {
    /// Command buffer `cb` is finalized.
    fn forget(&mut self, cb: u64) {
        self.recording.remove(&cb);
        self.memory.remove(&cb);
        self.began.remove(&cb);
        self.last_len.remove(&cb);
    }
}

/// The condition's occlusion test passed no samples: draws skipped. (Not in
/// `State`: every draw asks, and its lock is the recording threads' too.)
static HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Conditions are tested as the console's GPU does (quirks.rs: Splatoon 3):
/// SetRenderEnableConditional reads the counter's value where it lies, as the
/// commands are executed, and what it turns off is left out, clears too.
/// A time stamp's report has no value: it writes 0 there.
///
/// Its engine clears a target with "render if the target's counter is not
/// zero; report a time stamp to that counter; clear; render": the report
/// takes the request back, and the next such clear of the target is left out
/// until the title asks again (writes the counter itself). Other titles get
/// every such clear once a frame (`conditional_repeat`), which is one too
/// many for a target that is to keep its contents: Splatoon 3's ink map keeps
/// whose ink lies where in its stencil, and the sample counts that tell a
/// character what it stands on are stencil tests there.
static EXACT_CONDITIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_exact_conditions(on: bool) {
    EXACT_CONDITIONS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// SWRC_EXACT_CONDITIONS=1 turns it on for any title, SWRC_NO_EXACT_CONDITIONS=1 off.
fn exact_conditions() -> bool {
    (EXACT_CONDITIONS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_EXACT_CONDITIONS")) && !crate::env_flag!("SWRC_NO_EXACT_CONDITIONS")
}

/// `Rec` comes in shards by command buffer: the title's recording threads
/// each record into buffers of their own, and with one lock for all they
/// waited for each other at every command (Mario Tennis Aces: three threads
/// recording at a camera cut, a tenth of its main thread's frame spent
/// waiting for the lock). A buffer's entries all live in its own shard.
const REC_SHARDS: usize = 64;

/// (A cache line or two each, so shards don't share one.)
#[repr(align(128))]
#[derive(Default)]
struct RecShard(Mutex<Rec>);

fn rec_shards() -> &'static [RecShard; REC_SHARDS] {
    static R: OnceLock<[RecShard; REC_SHARDS]> = OnceLock::new();
    R.get_or_init(|| std::array::from_fn(|_| RecShard::default()))
}

/// The shard holding command buffer `cb`'s recording and memory use.
fn rec(cb: u64) -> &'static Mutex<Rec> {
    let i = (cb.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % REC_SHARDS;
    &rec_shards()[i].0
}

/// Where a handle's list was, for `State::current`.
struct Rewritten {
    region: (u64, u64),
    /// Its place among the lists of that memory.
    place: usize,
    /// The frame it was last called in by this handle (0: never).
    called: u64,
}

/// The lists recorded into one piece of command memory, with their places
/// (the first recorded there is 0). Only those there are: dropped ones left
/// an empty place each, and Fire Emblem: Three Houses, which adds its memory
/// once and records into it for ever, went through all of them at each drop.
#[derive(Default)]
struct Places {
    next: usize,
    /// (list, place), both rising.
    live: std::collections::VecDeque<(u64, usize)>,
}

impl Places {
    fn push(&mut self, h: u64) {
        self.live.push_back((h, self.next));
        self.next += 1;
    }

    fn remove(&mut self, h: u64) {
        if let Ok(i) = self.live.binary_search_by_key(&h, |l| l.0) {
            self.live.remove(i);
        }
    }

    fn get(&self, place: usize) -> Option<u64> {
        let i = self.live.binary_search_by_key(&place, |l| l.1).ok()?;
        Some(self.live[i].0)
    }
}

/// The most of them kept (some 10 MB; Breath of the Wild fills 2,500 as it
/// loads its first field).
const MOST_REWRITTEN: usize = 1 << 18;

#[derive(Default)]
struct State {
    /// Command handle -> recorded ops, and the frame it was last recorded,
    /// submitted or called in.
    lists: crate::fasthash::FastMap<u64, (Arc<Vec<Op>>, u64)>,
    /// Each command buffer's most recent handles (see `end_recording`).
    recent: crate::fasthash::FastMap<u64, std::collections::VecDeque<u64>>,
    /// Handles by the command memory (pool, offset) they were recorded into:
    /// dropped when that memory is given to a command buffer again.
    by_region: crate::fasthash::FastMap<(u64, u64), Places>,
    /// Handles dropped that way from small memory (see `current`).
    rewritten: crate::fasthash::FastMap<u64, Rewritten>,
    /// Where lists lie in command memory.
    spans: Spans,
    /// With `set_called_lists_stay`: list -> the frame it was recorded in,
    /// and whether it was submitted, called or copied since.
    life: crate::fasthash::FastMap<u64, (u64, bool)>,
    /// With `set_called_lists_stay`: lists recorded over by our count and
    /// kept, with the frame they were last looked at.
    held: std::collections::VecDeque<(u64, u64)>,
    /// The bound depth target during execution (guest address).
    depth: Option<u64>,
    /// Inside SetRenderEnableConditional .. SetRenderEnable.
    conditional: bool,
    /// Conditional clears applied: target -> frame.
    cleared_in: crate::fasthash::FastMap<ClearKey, u64>,
    next_handle: u64,
    /// The bound colour targets during execution.
    colors: Vec<Option<Target>>,
    /// The (layer, level) each bound target's view selects: colours, then
    /// depth (as `set_targets_at` takes them).
    subs: Vec<(u32, u32)>,
    /// Buffer row and image strides of texture/buffer copies (0: packed).
    copy_strides: (u64, u64),
}

/// What a command buffer reports about its command and control memory.
/// Engines check the used amounts right after EndRecording and drop a list
/// that used nothing (Animal Crossing recorded ~100 draws a frame and
/// submitted none while we reported 0 used; Project Dodo found the same),
/// and check the free amounts to add memory in time. So usage grows with the
/// commands recorded, survives EndRecording and BeginRecording as real
/// memory would, and is given back when memory is added; it never reaches
/// the size.
#[derive(Default, Clone, Copy)]
struct MemUse {
    /// The command memory last added: (pool, offset).
    region: (u64, u64),
    command_size: u64,
    control_size: u64,
    command_used: u64,
    control_used: u64,
}

/// Bytes a recorded command "uses" of command and control memory.
const COMMAND_BYTES: u64 = 16;
const CONTROL_BYTES: u64 = 8;
/// What a buffer reports before the title gives it memory.
const DEFAULT_MEMORY: u64 = 0x10_0000;

/// Small blocks (up to `SMALL_BLOCK` bytes) count every command recorded into
/// them, past their size too. Mario Golf gives each object a block of about
/// what it measured, records several lists into it and drops a list whose
/// recording left the used amounts as they were: at the cap below, most of a
/// hole's ground, trees and players (quirks.rs).
static COUNT_SMALL_BLOCKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const SMALL_BLOCK: u64 = 0x1000;

pub fn set_count_small_blocks(on: bool) {
    COUNT_SMALL_BLOCKS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Command memory used up wraps to its start, and the lists recorded where
/// newer commands now are go. A title that adds its command memory once and
/// leaves the rest to the out-of-memory callback (which never comes here: we
/// don't run out) otherwise kept every list it ever recorded: Fire Emblem:
/// Three Houses (2.5 MB of lists a frame) ran the PC out of memory in its
/// first battle.
/// Per game (quirks.rs); SWRC_NO_COMMAND_WRAPS=1: off.
static COMMAND_MEMORY_WRAPS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_command_memory_wraps(on: bool) {
    COMMAND_MEMORY_WRAPS.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn command_memory_wraps() -> bool {
    COMMAND_MEMORY_WRAPS.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_COMMAND_WRAPS")
}

static CALLED_LISTS_STAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A list whose memory a later recording seems to lie over (`Spans`) is
/// kept while the title goes on calling it. The spans are estimates (16
/// bytes a command), and Tears of the Kingdom packs the lists of its models
/// into blocks that fit them exactly: one recorded again with a command more
/// reached 16 bytes into its neighbour's block by our count, and past 60,000
/// lists the neighbour was dropped. A minute and a half into a session Link's
/// body lost the lists binding its bones (drawn with whatever block was
/// bound before: invisible, or shards).
/// Lists used for one frame go as before; one called LIVED frames or more
/// after it was recorded, or never used yet, stays until it has not been
/// called for HOLD frames.
/// Per game (quirks.rs); SWRC_NO_CALLED_LISTS_STAY=1: off.
pub fn set_called_lists_stay(on: bool) {
    CALLED_LISTS_STAY.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn called_lists_stay() -> bool {
    CALLED_LISTS_STAY.load(std::sync::atomic::Ordering::Relaxed) && !crate::env_flag!("SWRC_NO_CALLED_LISTS_STAY")
}

/// See `set_called_lists_stay`: frames after its recording from which a
/// call shows a list is not a frame's own (those run within two, the GPU
/// thread being that far behind at most); the age a list is judged at; and
/// how long a kept list may go uncalled (20 minutes at 30 fps).
const LIVED: u64 = 3;
const JUDGED: u64 = 6;
const HOLD: u64 = 36_000;

/// Lists not submitted or called for this many frames go (0: kept until a
/// limit). For titles that record their lists into memory we never hear of
/// (no AddCommandMemory: Pikmin 4, Unreal Engine) and submit each once: none
/// was ever recorded over, so every list stayed (4 a frame, about 0.3 MB
/// each on the host: 16 GB after six minutes). Per game (quirks.rs);
/// SWRC_STALE_LISTS=<frames> overrides (0: off).
static STALE_LISTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_stale_lists(frames: u64) {
    STALE_LISTS.store(frames, std::sync::atomic::Ordering::Relaxed);
}

fn stale_lists() -> u64 {
    crate::envs::var("SWRC_STALE_LISTS").and_then(|v| v.parse().ok()).unwrap_or_else(|| STALE_LISTS.load(std::sync::atomic::Ordering::Relaxed))
}

static COMMAND_FENCES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// nvnCommandBufferFenceSync: the sync gets the job number of the submission
/// holding it, so a wait on it lasts until the GPU queue has run that far.
/// Off, it is never written: a wait on it returns at once, and a title
/// that reuses memory once the sync is reached (Unreal Engine's uniform
/// ring) overwrote what queued work had yet to read. Per game (quirks.rs);
/// SWRC_CMD_FENCES=1 for any.
pub fn set_command_fences(on: bool) {
    COMMAND_FENCES.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn command_fences() -> bool {
    COMMAND_FENCES.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_CMD_FENCES")
}

/// The syncs fenced in `ops` and the lists they call (to `depth` 8).
fn fence_syncs(st: &mut State, ops: &[Op], out: &mut Vec<u64>, depth: u32) {
    for op in ops {
        match op.kind {
            K::FenceSync => out.push(op.x[1]),
            K::CallCommands | K::CopyCommands if depth < 8 => {
                for h in op.data.as_chunks::<8>().0 {
                    let h = st.current(u64::from_le_bytes(*h));
                    if let Some(called) = st.lists.get(&h).map(|e| e.0.clone()) {
                        fence_syncs(st, &called, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The tiny linear colour targets (16 pixels at most) bound in `ops` and
/// the lists they call (to `depth` 8): values the title reads on the CPU a
/// fixed number of frames after drawing them (`tiny_read_back_wait`).
fn tiny_linear_targets(st: &mut State, ops: &[Op], out: &mut Vec<u64>, depth: u32) {
    for op in ops {
        match op.kind {
            K::SetRenderTargets => {
                const ENTRY: usize = TEXTURE_CAPTURE + VIEW_CAPTURE;
                for i in 0..(op.x[1] as usize).min(8) {
                    if let Some(t) = op.data.get(i * ENTRY..i * ENTRY + TEXTURE_CAPTURE).and_then(Target::from_bytes)
                        && t.addr != 0
                        && t.linear_stride != 0
                        && t.width * t.height <= 16
                        && !out.contains(&t.addr)
                    {
                        out.push(t.addr);
                    }
                }
            }
            K::CallCommands | K::CopyCommands if depth < 8 => {
                for h in op.data.as_chunks::<8>().0 {
                    let h = st.current(u64::from_le_bytes(*h));
                    if let Some(called) = st.lists.get(&h).map(|e| e.0.clone()) {
                        tiny_linear_targets(st, &called, out, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Whether the title waits for a submission that draws into the tiny linear
/// target `addr`: for its first 64 draws after 60 frames without one
/// (after a start, a load or a cutscene). Breath of the Wild draws each
/// water material's colours into a 1x1 target, one value every other frame
/// after a load, and reads each two frames later; read before the copy
/// landed, a lake kept the value before it (white) until the next load.
/// Savage Wind Recomp waits for the first 30 of them (its #362, #332).
/// SWRC_TINY_READ_BACK_WAITS=<n> sets the count (0: never).
fn tiny_read_back_wait(addr: u64) -> bool {
    static SEEN: Mutex<Vec<(u64, u64, u32)>> = Mutex::new(Vec::new());
    static WAITS: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let waits = *WAITS.get_or_init(|| crate::envs::var("SWRC_TINY_READ_BACK_WAITS").and_then(|v| v.parse().ok()).unwrap_or(64));
    let frame = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    let mut seen = SEEN.lock().unwrap();
    let e = match seen.iter().position(|e| e.0 == addr) {
        Some(i) => &mut seen[i],
        None => {
            seen.push((addr, frame, 0));
            seen.last_mut().unwrap()
        }
    };
    if frame > e.1 + 60 {
        e.2 = 0;
    }
    e.1 = frame;
    e.2 = e.2.saturating_add(1);
    e.2 <= waits
}

static ZERO_LAYER_VIEWS_WHOLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// With layered targets on: a render-target view that sets layers 0 and a
/// count of 0 binds the whole texture (Unreal Engine sets the layer flag on
/// every view; its 32x32x32 colour grading table, drawn in one 32-instance
/// draw, otherwise kept only the last instance's slice in layer 0). Per game
/// (quirks.rs).
pub fn set_zero_layer_views_whole(on: bool) {
    ZERO_LAYER_VIEWS_WHOLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

static COPIES_TO_MEMORY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A buffer-to-texture copy done on the GPU also puts the texels in the
/// texture's guest memory, as on the console: an image made again from that
/// memory later (its first one parked and dropped while another surface
/// used the address) has them. Per game (quirks.rs): it costs a CPU copy.
pub fn set_texture_copies_to_memory(on: bool) {
    COPIES_TO_MEMORY.store(on, std::sync::atomic::Ordering::Relaxed);
}

impl MemUse {
    fn record(&mut self) {
        let exact = COUNT_SMALL_BLOCKS.load(std::sync::atomic::Ordering::Relaxed);
        let cap = |size: u64| match size {
            1..=SMALL_BLOCK if exact => u64::MAX,
            0 => DEFAULT_MEMORY - 0x100,
            _ => size.saturating_sub(0x100),
        };
        if self.command_size > SMALL_BLOCK && self.command_used + COMMAND_BYTES > cap(self.command_size) && command_memory_wraps() {
            self.command_used = 0;
        }
        self.command_used = (self.command_used + COMMAND_BYTES).min(cap(self.command_size));
        self.control_used = (self.control_used + CONTROL_BYTES).min(cap(self.control_size));
    }
    fn size(&self, control: bool) -> u64 {
        let s = if control { self.control_size } else { self.command_size };
        if s == 0 { DEFAULT_MEMORY } else { s }
    }
    fn used(&self, control: bool) -> u64 {
        if control { self.control_used } else { self.command_used }
    }
}

/// The name ops of proc `n` carry, made once per proc (a handler is made
/// once for each).
fn op_name(n: &str) -> &'static str {
    static NAMES: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let mut v = NAMES.lock().unwrap();
    if let Some(s) = v.iter().find(|s| **s == n) {
        return s;
    }
    let s: &'static str = Box::leak(n.to_string().into_boxed_str());
    v.push(s);
    s
}

/// Records `op` into command buffer `cb`, counting its memory use.
fn record_op(cb: u64, op: Op) {
    // CopyCommands takes the commands as they are now: Mario Tennis Aces
    // records each object into a scratch buffer, measures it, copies it into
    // memory of the object's own and reuses the scratch memory. (A handle we
    // don't know stays a call, reported when it runs.)
    if op.kind == K::CopyCommands {
        let handles: Vec<u64> = op.data.as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b)).collect();
        let lists = {
            let mut s = state().lock().unwrap();
            if called_lists_stay() {
                let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
                for h in &handles {
                    s.used(*h, now);
                }
            }
            handles.iter().map(|h| s.lists.get(h).map(|e| e.0.clone())).collect::<Option<Vec<_>>>()
        };
        if let Some(lists) = lists {
            let n: usize = lists.iter().map(|l| l.len()).sum();
            let mut s = rec(cb).lock().unwrap();
            let Rec { recording, memory, .. } = &mut *s;
            let ops = recording.entry(cb).or_default();
            // (Room for all at once: one copy of the recording at most.)
            ops.reserve(n);
            ops.extend(lists.iter().flat_map(|l| l.iter().cloned()));
            let m = memory.entry(cb).or_default();
            for _ in 0..n {
                m.record();
            }
            return;
        }
    }
    if matches!(op.kind, K::DrawElementsInstanced | K::DrawArrays | K::DrawElements | K::DrawElementsBaseVertex) {
        draw_origin(&op);
    }
    if matches!(op.kind, K::BindUniformBuffer | K::BindUniformBuffers) {
        bind_origin(&op);
    }
    let mut s = rec(cb).lock().unwrap();
    s.recording.entry(cb).or_default().push(op);
    s.memory.entry(cb).or_default().record();
}

/// SWRC_DRAW_BT=<indices>x<instances>[x<how many>]: the guest call stack and
/// registers the first times the title records that instanced draw
/// (`<count>x0`: a plain DrawArrays of that many vertices).
fn draw_origin(op: &Op) {
    static WANT: std::sync::LazyLock<Option<(u64, u64, u64)>> = std::sync::LazyLock::new(|| {
        let n: Vec<u64> = crate::envs::var("SWRC_DRAW_BT")?.split('x').filter_map(|v| v.parse().ok()).collect();
        Some((*n.first()?, *n.get(1)?, n.get(2).copied().unwrap_or(4)))
    });
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some((count, instances, most)) = *WANT else { return };
    let inst = if matches!(op.kind, K::DrawElements | K::DrawElementsBaseVertex) { 1 } else { op.x[7] };
    if (op.x[3], inst) == (count, instances) && SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < most {
        eprintln!("[draw] frame {}: {count} x {instances} recorded by {}\n  {}", super::presents(), crate::crash::backtrace_text(), crate::crash::guest_registers());
    }
}

/// SWRC_BIND_BT=<slot>:<hex size>[:<how many>]: the guest call stack and
/// registers the first times the title binds a vertex uniform block of
/// that size at that slot (debugging).
fn bind_origin(op: &Op) {
    static WANT: std::sync::LazyLock<Option<(u64, u64, u64)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_BIND_BT")?;
        let mut w = v.split(':');
        Some((w.next()?.parse().ok()?, u64::from_str_radix(w.next()?, 16).ok()?, w.next().and_then(|n| n.parse().ok()).unwrap_or(4)))
    });
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some((slot, size, most)) = *WANT else { return };
    let (at, sz) = if op.kind == K::BindUniformBuffers {
        match op.data.as_chunks::<16>().0.get(slot.wrapping_sub(op.x[2]) as usize) {
            Some(r) => (u64::from_le_bytes(r[..8].try_into().unwrap()), u64::from_le_bytes(r[8..].try_into().unwrap())),
            None => return,
        }
    } else if op.x[2] == slot {
        (op.x[3], op.x[4])
    } else {
        return;
    };
    if op.x[1] == 0 && sz == size && SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < most {
        eprintln!("[bind] frame {}: slot {slot} {:x}+{size:x} bound by {}\n  {}", super::presents(), at, crate::crash::backtrace_text(), crate::crash::guest_registers());
    }
}

/// The memory queries: (size, used, free) of command (false) or control
/// (true) memory.
fn memory_query(cb: u64, control: bool) -> (u64, u64, u64) {
    let s = rec(cb).lock().unwrap();
    let m = s.memory.get(&cb).copied().unwrap_or_default();
    let (size, used) = (m.size(control), m.used(control));
    (size, used, size.saturating_sub(used))
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// The Vulkan back end, when there is a Vulkan device. SWRC_GPU=cpu turns it
/// off; colour clears then run on the CPU and nothing else is drawn.
/// Reports GPU completions as they happen (timeline semaphore), so waiters
/// wake without the queue thread's help.
fn start_completion_watcher(t: Arc<crate::vk::backend::Timeline>) {
    std::thread::Builder::new()
        .name("gpu completions".into())
        .spawn(move || {
            let _stop = crate::vk::fault::StopOnPanic("GPU completion");
            loop {
                let next = {
                    let mut p = t.pending.lock().unwrap();
                    while p.is_empty() {
                        p = t.cv.wait(p).unwrap();
                    }
                    p[0]
                };
                let sems = [t.semaphore];
                let values = [next.0];
                let info = ash::vk::SemaphoreWaitInfo::default().semaphores(&sems).values(&values);
                match unsafe { t.device.wait_semaphores(&info, 100_000_000) } {
                    Ok(()) => {}
                    // (Waited for again for ever, every thread behind it.)
                    Err(e @ ashvk::Result::ERROR_DEVICE_LOST) => crate::vk::fault::lost("vkWaitSemaphores", e),
                    Err(_) => continue,
                }
                let done = match unsafe { t.device.get_semaphore_counter_value(t.semaphore) } {
                    Err(e @ ashvk::Result::ERROR_DEVICE_LOST) => crate::vk::fault::lost("vkWaitSemaphores", e),
                    r => r.unwrap_or(next.0),
                };
                crate::vk::subtrace::event(|| format!("completion thread sees v{done} done"));
                crate::vk::counters::land(done);
                crate::vk::record::seen_done(done);
                land_linear_targets();
                let mut tag = 0;
                {
                    let mut p = t.pending.lock().unwrap();
                    while p.front().is_some_and(|(v, _)| *v <= done) {
                        tag = tag.max(p.pop_front().unwrap().1);
                    }
                }
                if tag > 0 {
                    let q = queue();
                    let mut p = q.progress.lock().unwrap();
                    if tag > p.1 {
                        p.1 = tag;
                        q.cv.notify_all();
                    }
                }
            }
        })
        .expect("spawning the GPU completion thread");
}

/// Writes the rendered image whose storage is at `addr` back to guest
/// memory, if it changed since the last time (a title reading on the CPU
/// what it drew: smo.rs). Nothing if there is no such image.
pub fn download_image(k: &mut crate::kernel::Kernel, addr: u64) {
    if let Some(mut g) = gpu() {
        let _ = g.download(&mut k.mem, addr);
    }
}

/// `download_image` without waiting: the image is copied after each
/// submission that draws to it, and the newest finished copy is written to
/// guest memory (vk::backend::take_late). The first call waits, so a picture
/// drawn once (and never again) is there from its first read.
pub fn download_image_late(k: &mut crate::kernel::Kernel, addr: u64) {
    if crate::vk::backend::watch_readback(addr) {
        return download_image(k, addr);
    }
    if let Err(e) = crate::vk::backend::take_late(&mut k.mem, addr) {
        static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[nvn] read-back of 0x{addr:x}: {e}");
        }
    }
}

/// Linear colour targets are written back to guest memory: a title draws
/// into one to read it on the CPU (block-linear targets it would copy to a
/// buffer first, which writes them back anyway). Mario Golf draws a hole's
/// map of surfaces that way and takes the playable area from it (quirks.rs).
/// Only targets of up to this many pixels: each read-back costs a copy
/// (Golf also draws a 1024x1024 linear one every frame, for the GPU only).
static LINEAR_READ_BACK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The linear targets drawn to so far.
static LINEAR_TARGETS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

pub fn set_linear_read_back(max_pixels: u32) {
    LINEAR_READ_BACK.store(max_pixels, std::sync::atomic::Ordering::Relaxed);
}

/// A colour target was bound: a linear one is copied after each submission
/// that draws to it, and `land_linear_targets` writes the copy to memory.
fn note_linear_target(t: &Target) {
    let max = LINEAR_READ_BACK.load(std::sync::atomic::Ordering::Relaxed);
    if max == 0 {
        return;
    }
    // SWRC_LINLOG=1: the bigger ones too, once each (not read back).
    if t.linear_stride != 0 && t.width * t.height > max && crate::env_flag!("SWRC_LINLOG") {
        static BIG: Mutex<Vec<u64>> = Mutex::new(Vec::new());
        let mut big = BIG.lock().unwrap();
        if !big.contains(&t.addr) {
            big.push(t.addr);
            eprintln!("[linear] too big to read back: {}x{} format 0x{:x} at 0x{:x}", t.width, t.height, t.format, t.addr);
        }
    }
    let mut l = LINEAR_TARGETS.lock().unwrap();
    let known = l.iter().position(|a| *a == t.addr);
    match (known, t.linear_stride != 0 && t.width * t.height <= max) {
        (None, true) => {
            l.push(t.addr);
            crate::vk::backend::watch_readback(t.addr);
            if crate::env_flag!("SWRC_LINLOG") {
                eprintln!("[linear] {}x{} format 0x{:x} stride {} at 0x{:x}", t.width, t.height, t.format, t.linear_stride, t.addr);
            }
        }
        (Some(i), false) => {
            l.swap_remove(i);
            crate::vk::backend::unwatch_readback(t.addr);
        }
        _ => {}
    }
}

/// The title's memory as the last submission with a linear target saw it.
static LINEAR_MEMORY: Mutex<Option<crate::memory::GuestMemory>> = Mutex::new(None);

/// Writes the linear targets whose copies have completed to guest memory, to
/// be called before the title hears that their submission is done (it reads
/// them then): from the completion thread and where a slot is freed.
pub fn land_linear_targets() {
    if LINEAR_READ_BACK.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        return;
    }
    // Held while writing: whoever comes second finds it all written.
    let mut mem = LINEAR_MEMORY.lock().unwrap();
    let Some(mem) = mem.as_mut() else { return };
    let drawn: Vec<u64> = LINEAR_TARGETS.lock().unwrap().iter().copied().filter(|a| crate::vk::backend::late_pending(*a)).collect();
    for a in drawn {
        if let Err(e) = crate::vk::backend::take_late_done(mem, a) {
            eprintln!("[nvn] read-back of 0x{a:x}: {e}");
        }
        // SWRC_LINLOG=1: the linear targets read back, and what came.
        if crate::env_flag!("SWRC_LINLOG") {
            let b = mem.read_vec(a, 16).unwrap_or_default();
            let f: Vec<f32> = b.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            eprintln!("[linear] frame {} 0x{a:x}: {b:02x?} {f:?}", PRESENTS.load(std::sync::atomic::Ordering::Relaxed));
        }
    }
}

static BACKEND: OnceLock<Option<Mutex<Backend>>> = OnceLock::new();

pub(super) fn gpu() -> Option<MutexGuard<'static, Backend>> {
    let mut report = None;
    let b = BACKEND.get_or_init(|| {
        if crate::envs::var("SWRC_GPU").is_some_and(|v| v == "cpu") {
            report = Some("[nvn] rendering on the CPU (SWRC_GPU=cpu)".to_string());
            return None;
        }
        crate::startup::reach(swrc_profiles::gamestats::StartStage::Graphics);
        match Backend::new() {
            Ok(b) => {
                crate::startup::reach(swrc_profiles::gamestats::StartStage::GraphicsReady);
                report = Some(format!("[nvn] rendering with Vulkan on {}", b.dev.name));
                if let Some(t) = b.timeline.clone() {
                    start_completion_watcher(t);
                }
                let base = crate::memory::HOST_BASE.load(std::sync::atomic::Ordering::Relaxed);
                if base != 0 {
                    crate::vk::draw::start_importer(&b.dev, base as *mut u8);
                }
                let prebuilding = PREBUILDING.load(std::sync::atomic::Ordering::Relaxed);
                if !crate::env_flag!("SWRC_NO_WARM") && !prebuilding {
                    warm_pass("swrc-pipeline-warm", warm_pipelines);
                }
                if b.dev.gpl && !prebuilding {
                    warm_pass("swrc-pipeline-libs", compile_libraries);
                }
                Some(Mutex::new(b))
            }
            Err(e) => {
                report = Some(format!("[nvn] no Vulkan ({e}); rendering on the CPU"));
                None
            }
        }
    });
    if let Some(r) = report {
        eprintln!("{r}");
    }
    b.as_ref().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()))
}

/// What GPU execution sees: a view of guest memory and the shared system
/// state, not the kernel (submissions run on the GPU queue thread, outside
/// the kernel lock, as a console GPU runs beside the CPU).
pub struct Exec {
    pub k: ExecK,
}

pub struct ExecK {
    pub mem: crate::memory::GuestMemory,
    pub hle: Reports,
    pub system: Arc<crate::services::System>,
}

/// Once-only reports (by key) from GPU execution.
pub struct Reports;

impl Reports {
    pub fn first_report(&mut self, key: &str) -> bool {
        static SEEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
        SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(key.to_string())
    }
}

impl ExecK {
    pub fn log_line(&mut self, line: impl Into<String>) {
        eprintln!("{}", line.into());
    }
}

impl Exec {
    pub fn from_call(c: &Call) -> Exec {
        Exec {
            k: ExecK {
                mem: c.k.mem.view(),
                hle: Reports,
                system: c.k.registry.system.clone(),
            },
        }
    }
    pub fn r32(&self, addr: u64) -> u32 {
        self.k.mem.read_u32(addr).unwrap_or(0)
    }
    pub fn r64(&self, addr: u64) -> u64 {
        self.k.mem.read_u64(addr).unwrap_or(0)
    }
}

/// Work for the GPU queue thread.
enum Job {
    Submit(Exec, Vec<Arc<Vec<Op>>>),
    Present(Exec, u64, u32),
    /// A movie frame for the texture at the address, as tightly packed
    /// rows (`write_texture_rows`), loaded in order with the work before it.
    Rows(crate::memory::GuestMemory, u64, Vec<u8>),
    /// The texture at the address, from guest memory, after a CPU write
    /// (nvnTextureWriteTexels), loaded in order with the work before it.
    Upload(crate::memory::GuestMemory, u64),
}

struct Queue {
    tx: Mutex<std::sync::mpsc::Sender<Job>>,
    /// (jobs sent, jobs whose GPU work has completed)
    progress: Mutex<(u64, u64)>,
    cv: std::sync::Condvar,
    /// The job numbers of the newest presents (for backpressure).
    presents: Mutex<std::collections::VecDeque<u64>>,
}

/// Adds a job's time to the 60 fps measurement when dropped (headroom.rs).
struct HeadroomJob(std::time::Instant);

impl Drop for HeadroomJob {
    fn drop(&mut self) {
        crate::headroom::gpu_job(self.0);
    }
}

/// The GPU queue: one thread runs submissions and presents in order.
fn queue() -> &'static Queue {
    static Q: OnceLock<Queue> = OnceLock::new();
    Q.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("gpu queue".into())
            .spawn(move || {
                let _stop = crate::vk::fault::StopOnPanic("graphics");
                crate::crash::profile_this_thread();
                let mut executed = 0u64;
                let completed = |n: u64| {
                    let q = queue();
                    let mut p = q.progress.lock().unwrap();
                    if n > p.1 {
                        p.1 = n;
                        q.cv.notify_all();
                    }
                };
                loop {
                    let job = match rx.try_recv() {
                        Ok(job) => job,
                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                            // Idle: waiters wake as the GPU finishes, but
                            // a job that comes meanwhile starts at once
                            // (waiting for the GPU to go idle first kept the
                            // next frame's commands from being recorded
                            // beside it: 7 ms a frame in Breath of the Wild
                            // on a Steam Deck).
                            let mut next = None;
                            loop {
                                let done = match gpu() {
                                    Some(mut g) => {
                                        let done = if crate::env_flag!("SWRC_IDLE_WAIT") {
                                            g.wait_idle();
                                            true
                                        } else {
                                            g.finish_done()
                                        };
                                        finish_presents(&mut g);
                                        completed(g.completed_tag);
                                        done
                                    }
                                    None => true,
                                };
                                if done {
                                    completed(executed);
                                    break;
                                }
                                match rx.recv_timeout(std::time::Duration::from_micros(200)) {
                                    Ok(job) => {
                                        next = Some(job);
                                        break;
                                    }
                                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                                    Err(_) => return,
                                }
                            }
                            match next.map_or_else(|| rx.recv(), Ok) {
                                Ok(job) => job,
                                Err(_) => break,
                            }
                        }
                        Err(_) => break,
                    };
                    executed += 1;
                    LAST_JOB.store(executed, std::sync::atomic::Ordering::Relaxed);
                    crate::vk::subtrace::event(|| format!("queue thread starts job {executed}"));
                    let _ran = HeadroomJob(std::time::Instant::now());
                    match job {
                        Job::Submit(mut x, lists) => {
                            let _t = Timed(&SUBMIT_US, std::time::Instant::now());
                            if let Some(mut g) = gpu() {
                                // Submissions made partway through the job
                                // only complete the jobs before it.
                                g.tag = g.tag.max(executed - 1);
                                g.poll_writes(&x.k.mem);
                            }
                            for ops in lists {
                                execute(&mut x, &ops);
                            }
                            match gpu() {
                                Some(mut g) => {
                                    // (Its linear targets are written to this
                                    // memory when it completes.)
                                    if LINEAR_READ_BACK.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                                        *LINEAR_MEMORY.lock().unwrap() = Some(x.k.mem.view());
                                    }
                                    // Runs on the GPU while the next job records.
                                    g.tag = executed;
                                    crate::vk::subtrace::event(|| format!("queue thread: job {executed} recorded, submitting"));
                                    g.submit();
                                    completed(g.completed_tag);
                                    finish_presents(&mut g);
                                }
                                None => completed(executed),
                            }
                        }
                        Job::Rows(..) | Job::Upload(..) => match gpu() {
                            Some(mut g) => {
                                let (texture, r) = match &job {
                                    Job::Rows(mem, texture, rows) => (*texture, g.get(*texture).is_some().then(|| g.upload_rows(mem, *texture, rows))),
                                    Job::Upload(mem, texture) => (*texture, g.get(*texture).is_some().then(|| g.upload(mem, *texture))),
                                    _ => unreachable!(),
                                };
                                if let Some(Err(e)) = r {
                                    eprintln!("[nvn] CPU write to texture 0x{texture:x}: {e}");
                                }
                                g.tag = executed;
                                g.submit();
                                completed(g.completed_tag);
                                finish_presents(&mut g);
                            }
                            None => completed(executed),
                        },
                        Job::Present(mut x, window, index) => {
                            crate::latency::mark("qpresent", PRESENTS.load(std::sync::atomic::Ordering::Relaxed) + 1, format_args!(""));
                            crate::vk::fault::lose_at(PRESENTS.load(std::sync::atomic::Ordering::Relaxed) + 1);
                            present(&mut x, window, index);
                            // A frame read back from the GPU is shown once
                            // the copy completes; others are shown now.
                            let shown = match gpu() {
                                Some(mut g) => {
                                    completed(g.completed_tag);
                                    finish_presents(&mut g)
                                }
                                None => {
                                    completed(executed);
                                    false
                                }
                            };
                            let _ = shown;
                        }
                    }
                }
            })
            .expect("spawning the GPU queue thread");
        Queue {
            tx: Mutex::new(tx),
            progress: Mutex::new((0, 0)),
            cv: std::sync::Condvar::new(),
            presents: Mutex::new(Default::default()),
        }
    })
}

/// Textures written by the CPU (nvnTextureWriteTexels) since the last job:
/// uploaded once, before whatever is queued next, however many calls wrote
/// them. Metroid Dread writes its map a texel a call, up to half a million
/// calls in a row: each waited for the last one's upload of the whole image,
/// and its first world load looked hung.
static WRITTEN: Mutex<Vec<(crate::memory::GuestMemory, u64)>> = Mutex::new(Vec::new());

/// Queues a job, after the uploads of textures written since the last one;
/// returns its number.
fn enqueue(job: Job) -> u64 {
    let mut written = WRITTEN.lock().unwrap();
    for (mem, texture) in written.drain(..) {
        send(Job::Upload(mem, texture));
    }
    send(job)
}

/// Queues the uploads of textures written since the last job.
fn flush_written() {
    for (mem, texture) in WRITTEN.lock().unwrap().drain(..) {
        send(Job::Upload(mem, texture));
    }
}

fn send(job: Job) -> u64 {
    let q = queue();
    let mut p = q.progress.lock().unwrap();
    p.0 += 1;
    let n = p.0;
    crate::vk::subtrace::event(|| {
        let kind = match &job {
            Job::Submit(_, l) => format!("submit ({} lists)", l.len()),
            Job::Present(..) => "present".into(),
            Job::Rows(..) => "rows".into(),
            Job::Upload(..) => "upload".into(),
        };
        format!("job {n} queued: {kind}")
    });
    q.tx.lock().unwrap().send(job).expect("GPU queue thread");
    n
}

/// Waits until job `n` (and every job before it) is done.
pub fn wait_for_job(n: u64) {
    let q = queue();
    let mut p = q.progress.lock().unwrap();
    while p.1 < n {
        p = q.cv.wait(p).unwrap();
    }
}

/// The number of the newest job queued so far.
pub fn last_job() -> u64 {
    queue().progress.lock().unwrap().0
}

/// The newest job whose GPU work completed.
pub fn done_job() -> u64 {
    queue().progress.lock().unwrap().1
}

/// Job `n` is done.
pub fn job_done(n: u64) -> bool {
    queue().progress.lock().unwrap().1 >= n
}

/// Waits for every queued job (CPU access to GPU results).
pub fn drain() {
    flush_written();
    wait_for_job(last_job());
}

thread_local! {
    /// A job this thread must wait for once it has released the kernel lock.
    static WAIT_AFTER_UNLOCK: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// When this thread's next frame is due (pacing), slept for unlocked.
    static PACE_UNTIL: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
    /// Or: the screen refresh this thread's next frame is due at (vsync).
    static PACE_VBLANK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Paces the presenting title to the window's present interval (vertical
/// blanks of 60 Hz per frame; Shield uses 2, 30 fps): its present returns
/// once the frame is due. SWRC_UNPACED runs as fast as possible;
/// SWRC_FAST_UNTIL=<frame> does until that frame (scripted runs through a
/// long intro), SWRC_UNPACED_FROM=<frame> from that frame (headroom in a
/// scene whose load takes time, not frames).
fn pace(interval: u32) {
    if crate::env_flag!("SWRC_UNPACED") {
        return;
    }
    static FAST_UNTIL: OnceLock<u64> = OnceLock::new();
    let until = *FAST_UNTIL.get_or_init(|| crate::envs::var("SWRC_FAST_UNTIL").and_then(|v| v.parse().ok()).unwrap_or(0));
    static UNPACED_FROM: OnceLock<u64> = OnceLock::new();
    let from = *UNPACED_FROM.get_or_init(|| crate::envs::var("SWRC_UNPACED_FROM").and_then(|v| v.parse().ok()).unwrap_or(u64::MAX));
    let shown = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    if shown < until || shown >= from {
        // Unpaced from a frame (headroom runs): frame times still counted.
        if shown >= from {
            frame_time_histogram();
        }
        return;
    }
    crate::headroom::interval(interval);
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap();
    let now = std::time::Instant::now();
    // SWRC_PRESENT_INTERVAL overrides the title's interval (1: 60 fps).
    let interval = crate::envs::var("SWRC_PRESENT_INTERVAL").and_then(|v| v.parse().ok()).unwrap_or(interval);
    let frame = std::time::Duration::from_nanos(16_666_667) * interval.clamp(1, 4);
    crate::session::interval(interval.clamp(1, 4));
    // With a refresh clock and a whole number of refreshes per frame, frames
    // are due on refreshes: each stays on screen equally long.
    let per = crate::vsync::refreshes_per_frame(frame.as_secs_f64());
    crate::vsync::FRAME_REFRESHES.store(per.unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
    if let Some(per) = per {
        static LAST_VB: Mutex<Option<u64>> = Mutex::new(None);
        let mut lv = LAST_VB.lock().unwrap();
        let now_vb = crate::vsync::count();
        let due = lv.map(|v| v + per).filter(|d| *d + 2 * per > now_vb).unwrap_or(now_vb + 1);
        *lv = Some(due);
        *last = Some(now);
        if pace_at_acquire() {
            DEFERRED.lock().unwrap().1 = Some(due);
        } else {
            PACE_VBLANK.with(|p| p.set(Some(due)));
        }
        return;
    }
    // Fast frames make up for slow ones (a frame may start late as long as
    // the schedule is less than two frames behind).
    let due = last.map(|t| t + frame).filter(|d| *d + frame * 2 > now).unwrap_or(now);
    *last = Some(due);
    if pace_at_acquire() {
        DEFERRED.lock().unwrap().0 = Some(due);
    } else {
        PACE_UNTIL.with(|p| p.set(Some(due)));
    }
}

static PACE_AT_ACQUIRE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the last present left to wait for when pacing at acquire: when the
/// frame is due (a time or a refresh) and the job before it.
static DEFERRED: Mutex<(Option<std::time::Instant>, Option<u64>, u64)> = Mutex::new((None, None, 0));

/// A console's present returns at once; acquiring the next window texture
/// is what waits (for the refresh that frees one). Titles that time their
/// frame without that wait (Echoes of Wisdom: 60 fps while its frame takes
/// under 1/60 s) counted our wait in present as their own work. With this
/// (quirks.rs; SWRC_PACE_AT_ACQUIRE=1 any title, SWRC_NO_PACE_AT_ACQUIRE=1
/// off) present queues the frame and the next acquire waits for it.
pub fn set_pace_at_acquire(on: bool) {
    PACE_AT_ACQUIRE.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn pace_at_acquire() -> bool {
    (PACE_AT_ACQUIRE.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_PACE_AT_ACQUIRE")) && !crate::env_flag!("SWRC_NO_PACE_AT_ACQUIRE")
}

/// nvnWindowAcquireTexture: the wait the last present left, done once the
/// kernel lock is released (as a present's own).
pub fn acquire_waits() {
    if !pace_at_acquire() {
        return;
    }
    let (t, vb, n) = std::mem::take(&mut *DEFERRED.lock().unwrap());
    if let Some(t) = t {
        PACE_UNTIL.with(|p| p.set(Some(t)));
    }
    if let Some(v) = vb {
        PACE_VBLANK.with(|p| p.set(Some(v)));
    }
    if n != 0 {
        wait_after_unlock_for(n, "wait: frames ahead");
    }
}

/// SWRC_FRAMETIMES: a histogram of the time between presents as the title
/// sees them (after pacing), printed every 300 frames.
fn frame_time_histogram() {
    if !crate::env_flag!("SWRC_FRAMETIMES") {
        return;
    }
    static S: Mutex<Option<(std::time::Instant, Vec<u32>)>> = Mutex::new(None);
    let mut g = S.lock().unwrap();
    let now = std::time::Instant::now();
    let (last, v) = g.get_or_insert_with(|| (now, Vec::new()));
    let us = now.duration_since(*last).as_micros() as u32;
    *last = now;
    if us > 0 {
        v.push(us);
    }
    if v.len() >= 300 {
        // SWRC_FRAMETIMES=2: each frame's time too, in milliseconds.
        if crate::envs::var("SWRC_FRAMETIMES").is_some_and(|v| v == "2") {
            let list: Vec<String> = v.iter().map(|u| format!("{:.1}", *u as f64 / 1000.0)).collect();
            eprintln!("[frametimes] each: {}", list.join(" "));
        }
        v.sort_unstable();
        let p = |q: f64| v[((v.len() - 1) as f64 * q) as usize] as f64 / 1000.0;
        let over = v.iter().filter(|&&u| u > 34_500).count();
        eprintln!(
            "[frametimes] {} frames: median {:.2} ms, p95 {:.2}, p99 {:.2}, max {:.2}; {} over 34.5 ms",
            v.len(),
            p(0.5),
            p(0.95),
            p(0.99),
            p(1.0),
            over
        );
        v.clear();
    }
}

/// Has the calling thread wait for job `n` after it releases the kernel
/// lock (before it returns to guest code).
pub fn wait_after_unlock(n: u64) {
    WAIT_AFTER_UNLOCK.with(|w| w.set(w.get().max(n)));
}

/// As `wait_after_unlock`, naming why (SWRC_SLOWFRAMES times each reason).
pub fn wait_after_unlock_for(n: u64, why: &'static str) {
    WAIT_WHY.with(|w| w.set(why));
    wait_after_unlock(n);
}

thread_local! {
    static WAIT_WHY: std::cell::Cell<&'static str> = const { std::cell::Cell::new("other") };
}

/// Called by the host with the kernel lock released.
pub fn after_unlock() {
    let n = WAIT_AFTER_UNLOCK.with(|w| w.replace(0));
    let pace = PACE_UNTIL.with(|p| p.take());
    let pace_vb = PACE_VBLANK.with(|p| p.take());
    if n == 0 && pace.is_none() && pace_vb.is_none() {
        return;
    }
    crate::sched::blocking(|| {
        if n != 0 {
            let why = WAIT_WHY.with(|w| w.replace("other"));
            crate::vk::subtrace::event(|| format!("title waits for job {n} ({why}); {} done", done_job()));
            crate::stats::span(why, || wait_for_job(n));
            crate::vk::subtrace::event(|| format!("title's wait for job {n} over"));
        }
        if let Some(t) = pace {
            let now = std::time::Instant::now();
            crate::vk::subtrace::event(|| format!("title paced: sleeps {:.1} ms", t.saturating_duration_since(now).as_secs_f64() * 1e3));
            if t > now {
                std::thread::sleep(t - now);
            }
            crate::latency::paced();
            crate::headroom::paced(now, std::time::Instant::now());
            frame_time_histogram();
        }
        if let Some(v) = pace_vb {
            let now = std::time::Instant::now();
            crate::vk::subtrace::event(|| format!("title paced: waits for refresh {v} (now {})", crate::vsync::count()));
            crate::vsync::wait_until(v);
            crate::vk::subtrace::event(|| "title paced: refresh came".to_string());
            crate::latency::paced();
            crate::headroom::paced(now, std::time::Instant::now());
            frame_time_histogram();
        }
    });
}

fn gpu_error(c: &mut Exec, what: &str, e: String) {
    if c.k.hle.first_report(&format!("gpu-error:{what}")) {
        c.k.log_line(format!("[nvn] {what}: {e}"));
    }
}

fn h(f: impl Fn(&mut Call) + Send + Sync + 'static) -> Handler {
    Arc::new(f)
}

/// Copies what a recorded command points to.
fn capture(c: &impl crate::hle::CallArgs, name: &str) -> OpData {
    if let Some(d) = super::draw::capture(c, name) {
        return d;
    }
    let read = |a: u64, n: usize| if a == 0 { smallvec::smallvec![0u8; n] } else { c.read_small(a, n) };
    match name {
        // SetRenderTargets(cmd, n, const NVNtexture *const *colors, views, depth, depth view):
        // the colour textures, then the depth texture.
        "nvnCommandBufferSetRenderTargets" => {
            let n = (c.arg(1) as usize).min(8);
            let (list, views) = (c.arg(2), c.arg(3));
            let mut out = OpData::new();
            for i in 0..n as u64 {
                let t = if list == 0 { 0 } else { super::ptr_at(c, list, i) };
                let v = if views == 0 { 0 } else { super::ptr_at(c, views, i) };
                out.extend_from_slice(&read(t, TEXTURE_CAPTURE));
                out.extend_from_slice(&read(v, VIEW_CAPTURE));
            }
            out.extend_from_slice(&read(c.arg(4), TEXTURE_CAPTURE));
            out.extend_from_slice(&read(c.arg(5), VIEW_CAPTURE));
            out
        }
        // ClearColor{,i,ui}(cmd, index, const T *rgba, mask)
        "nvnCommandBufferClearColor" | "nvnCommandBufferClearColori" | "nvnCommandBufferClearColorui" => read(c.arg(2), 16),
        // UpdateUniformBuffer(cmd, buffer, buffer size, offset, size, const void *data):
        // the data as it was when recorded (at most 64 KiB, the NVN limit).
        "nvnCommandBufferUpdateUniformBuffer" => read(c.arg(5), (c.arg(4) as usize).min(0x1_0000)),
        // SetScissors / SetViewports(cmd, first, count, values)
        "nvnCommandBufferSetScissors" | "nvnCommandBufferSetViewports" => read(c.arg(3), 16 * (c.arg(2) as usize).min(16)),
        // CopyTextureToTexture(cmd, src, src view, src region, dst, dst view, dst region, flags):
        // the textures and regions, then both views (which pick a level and
        // layer: a title builds a reflection probe's mip chain with filtered
        // copies from each level into the next).
        "nvnCommandBufferCopyTextureToTexture" => {
            let mut out = read(c.arg(1), TEXTURE_CAPTURE);
            out.extend_from_slice(&read(c.arg(3), REGION));
            out.extend_from_slice(&read(c.arg(4), TEXTURE_CAPTURE));
            out.extend_from_slice(&read(c.arg(6), REGION));
            out.extend_from_slice(&read(c.arg(2), VIEW_CAPTURE));
            out.extend_from_slice(&read(c.arg(5), VIEW_CAPTURE));
            out
        }
        // Downsample(cmd, const NVNtexture *src, const NVNtexture *dst)
        "nvnCommandBufferDownsample" => {
            let mut out = read(c.arg(1), TEXTURE_CAPTURE);
            out.extend_from_slice(&read(c.arg(2), TEXTURE_CAPTURE));
            out
        }
        // CopyTextureToBuffer(cmd, src, src view, src region, dst, flags)
        "nvnCommandBufferCopyTextureToBuffer" => {
            let mut out = read(c.arg(1), TEXTURE_CAPTURE);
            out.extend_from_slice(&read(c.arg(3), REGION));
            out.extend_from_slice(&read(c.arg(2), VIEW_CAPTURE));
            out
        }
        // CopyBufferToTexture(cmd, src, dst, dst view, dst region, flags)
        "nvnCommandBufferCopyBufferToTexture" => {
            let mut out = read(c.arg(2), TEXTURE_CAPTURE);
            out.extend_from_slice(&read(c.arg(4), REGION));
            out.extend_from_slice(&read(c.arg(3), VIEW_CAPTURE));
            out
        }
        // CallCommands / CopyCommands(cmd, count, const NVNcommandHandle *handles)
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => read(c.arg(2), 8 * (c.arg(1) as usize).min(4096)),
        // ClearTexture{,i,ui}(cmd, texture, view, region, const T *color, mask)
        "nvnCommandBufferClearTexture" | "nvnCommandBufferClearTexturei" | "nvnCommandBufferClearTextureui" => {
            let mut out = read(c.arg(1), TEXTURE_CAPTURE);
            out.extend_from_slice(&read(c.arg(3), REGION));
            out.extend_from_slice(&read(c.arg(4), 16));
            out.extend_from_slice(&read(c.arg(2), VIEW_CAPTURE));
            out
        }
        _ => OpData::new(),
    }
}

/// The command-buffer and queue procs.
/// Lock-free versions of the command buffer procs (recording needs only the
/// arguments, guest memory and the NVN state, which has its own lock).
/// SWRC_LOCKED_RECORDING keeps them under the kernel lock (debugging).
pub fn fast_handler(name: &str) -> Option<crate::hle::FastFn> {
    use crate::hle::guest::{w64, write_zero};
    use crate::hle::{Args, FastFn};
    if crate::env_flag!("SWRC_LOCKED_RECORDING") || !name.starts_with("nvnCommandBuffer") {
        return None;
    }
    let f: FastFn = match name {
        "nvnCommandBufferInitialize" => Box::new(|c, m| {
            let cb = c.x[0];
            rec(cb).lock().unwrap().memory.remove(&cb);
            write_zero(m, cb, 0xA0);
            w64(m, cb + 0x20, u64::MAX);
            w64(m, cb + 0x28, 0);
            c.x[0] = 1;
        }),
        "nvnCommandBufferFinalize" => Box::new(|c, _| {
            rec(c.x[0]).lock().unwrap().forget(c.x[0]);
        }),
        "nvnCommandBufferSetMemoryCallback" | "nvnCommandBufferSetMemoryCallbackData" | "nvnCommandBufferSetDebugLabel" => Box::new(|_, _| {}),
        // AddCommandMemory(cmd, pool, offset, size) / AddControlMemory(cmd, memory, size)
        "nvnCommandBufferAddCommandMemory" => Box::new(|c, _| add_command_memory(c.x[0], (c.x[1], c.x[2]), c.x[3])),
        "nvnCommandBufferAddControlMemory" => Box::new(|c, _| {
            let mut s = rec(c.x[0]).lock().unwrap();
            let e = s.memory.entry(c.x[0]).or_default();
            e.control_size = c.x[2];
            e.control_used = 0;
        }),
        "nvnCommandBufferGetCommandMemoryFree" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], false).2),
        "nvnCommandBufferGetControlMemoryFree" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], true).2),
        "nvnCommandBufferGetCommandMemorySize" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], false).0),
        "nvnCommandBufferGetControlMemorySize" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], true).0),
        "nvnCommandBufferGetCommandMemoryUsed" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], false).1),
        "nvnCommandBufferGetControlMemoryUsed" => Box::new(|c, _| c.x[0] = memory_query(c.x[0], true).1),
        "nvnCommandBufferBeginRecording" => Box::new(|c, _| {
            begin_recording(c.x[0]);
        }),
        "nvnCommandBufferEndRecording" => Box::new(|c, _| {
            let mut s = state().lock().unwrap();
            c.x[0] = end_recording(&mut s, c.x[0]);
        }),
        n => {
            let name = op_name(n);
            let kind = K::of(n);
            Box::new(move |c, m| {
                let a = Args { cpu: c, m };
                let op = Op {
                    name,
                    kind,
                    x: std::array::from_fn(|i| c.x[i]),
                    f: std::array::from_fn(|i| crate::hle::CallArgs::farg(&a, i)),
                    data: capture(&a, name),
                };
                record_op(c.x[0], op);
            })
        }
    };
    Some(f)
}

pub fn handler(name: &str) -> Option<Handler> {
    Some(match name {
        // NVN's headers inline fast paths into titles that write GPU methods
        // straight into command memory when the buffer's write pointer (+0x20)
        // leaves room before its end (+0x28): ~0 and 0 never leave room, so
        // every command comes through the API.
        "nvnCommandBufferInitialize" => h(|c| {
            let cb = c.arg(0);
            rec(cb).lock().unwrap().memory.remove(&cb);
            c.zero(cb, 0xA0);
            c.w64(cb + 0x20, u64::MAX);
            c.w64(cb + 0x28, 0);
            c.ret(1)
        }),
        "nvnCommandBufferFinalize" => h(|c| {
            rec(c.arg(0)).lock().unwrap().forget(c.arg(0));
        }),
        // Command memory is the title's; ours is unbounded. Its usage is
        // reported as real memory would be (MemUse).
        "nvnCommandBufferSetMemoryCallback" | "nvnCommandBufferSetMemoryCallbackData" | "nvnCommandBufferSetDebugLabel" => h(|_| {}),
        // AddCommandMemory(cmd, pool, offset, size) / AddControlMemory(cmd, memory, size)
        "nvnCommandBufferAddCommandMemory" => h(|c| add_command_memory(c.arg(0), (c.arg(1), c.arg(2)), c.arg(3))),
        "nvnCommandBufferAddControlMemory" => h(|c| {
            let m = &mut rec(c.arg(0)).lock().unwrap().memory;
            let e = m.entry(c.arg(0)).or_default();
            e.control_size = c.arg(2);
            e.control_used = 0;
        }),
        "nvnCommandBufferGetCommandMemoryFree" => h(|c| c.ret(memory_query(c.arg(0), false).2)),
        "nvnCommandBufferGetControlMemoryFree" => h(|c| c.ret(memory_query(c.arg(0), true).2)),
        "nvnCommandBufferGetCommandMemorySize" => h(|c| c.ret(memory_query(c.arg(0), false).0)),
        "nvnCommandBufferGetControlMemorySize" => h(|c| c.ret(memory_query(c.arg(0), true).0)),
        "nvnCommandBufferGetCommandMemoryUsed" => h(|c| c.ret(memory_query(c.arg(0), false).1)),
        "nvnCommandBufferGetControlMemoryUsed" => h(|c| c.ret(memory_query(c.arg(0), true).1)),
        "nvnCommandBufferBeginRecording" => h(|c| {
            begin_recording(c.arg(0));
        }),
        "nvnCommandBufferEndRecording" => h(|c| {
            let mut s = state().lock().unwrap();
            let handle = end_recording(&mut s, c.arg(0));
            c.ret(handle);
        }),
        n if n.starts_with("nvnCommandBuffer") => {
            let name = op_name(n);
            let kind = K::of(n);
            h(move |c| {
                let op = Op {
                    name,
                    kind,
                    x: std::array::from_fn(|i| c.arg(i)),
                    f: std::array::from_fn(|i| c.farg(i)),
                    data: capture(c, name),
                };
                record_op(c.arg(0), op);
            })
        }
        // SubmitCommands(queue, count, const NVNcommandHandle *handles)
        // Queued for the GPU thread; the title waits through syncs.
        "nvnQueueSubmitCommands" => h(|c| {
            let (n, list) = (c.arg(1), c.arg(2));
            if crate::env_flag!("SWRC_CMDSTATS") && PRESENTS.load(std::sync::atomic::Ordering::Relaxed) == 1500 {
                let hs: Vec<String> = (0..n.min(16)).map(|i| format!("{}", c.r64(list + 8 * i))).collect();
                eprintln!("[cmdlist] submit on queue {:x}: count {n:#x}, handles {hs:?}", c.arg(0));
            }
            let lists: Vec<Arc<Vec<Op>>> = {
                let mut st = state().lock().unwrap();
                let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
                (0..n)
                    .filter_map(|i| {
                        let h = c.r64(list + 8 * i);
                        let h = st.current(h);
                        let Some(e) = st.lists.get_mut(&h) else {
                            static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                            if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
                                eprintln!("[nvn] submitted command handle 0x{h:x} is not one we recorded: skipped");
                            }
                            return None;
                        };
                        e.1 = now;
                        if let Some(l) = st.life.get_mut(&h) {
                            l.1 = true;
                        }
                        let Some(e) = st.lists.get(&h) else { return None };
                        if crate::env_flag!("SWRC_CMDSTATS") {
                            use std::sync::atomic::Ordering::Relaxed;
                            CMDSTATS[2].fetch_add(1, Relaxed);
                            CMDSTATS[3].fetch_add(e.0.iter().filter(|o| is_draw(o.kind)).count() as u64, Relaxed);
                        }
                        Some(e.0.clone())
                    })
                    .collect()
            };
            let mut tiny = Vec::new();
            if LINEAR_READ_BACK.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                let mut st = state().lock().unwrap();
                for l in &lists {
                    tiny_linear_targets(&mut st, l, &mut tiny, 0);
                }
            }
            let mut syncs = Vec::new();
            if command_fences() {
                let mut st = state().lock().unwrap();
                for l in &lists {
                    fence_syncs(&mut st, l, &mut syncs, 0);
                }
            }
            let count = lists.len();
            crate::latency::submitted();
            let n = enqueue(Job::Submit(Exec::from_call(c), lists));
            for sync in syncs {
                c.w32(sync + 4, 1);
                c.w64(sync + 8, n);
            }
            if oplog_now() {
                eprintln!("[op] submit of {count} lists: job {n} (done {}) from {:x}", done_job(), c.cpu.x[30]);
            }
            // A tiny value the title reads back soon (tiny_read_back_wait):
            // there before it reads.
            if tiny.into_iter().fold(false, |w, a| tiny_read_back_wait(a) | w) {
                wait_after_unlock_for(n, "read-back");
            }
            // SWRC_SYNC_GPU: the title waits for each submission (debugging).
            if crate::env_flag!("SWRC_SYNC_GPU") {
                wait_after_unlock(n);
            }
        }),
        "nvnDeviceFinalizeCommandHandle" => h(|_| {}),
        // PresentTexture(queue, window, index)
        // Queued too; the title runs at most one frame ahead of the display.
        "nvnQueuePresentTexture" => h(|c| {
            // A live "STEP" script that has run its frames: the game waits
            // here for the next script (playing step by step).
            if crate::input::step_held(crate::input::presented()) {
                crate::input::wait_live_change();
            }
            crate::latency::game_present();
            pace(c.r32(c.arg(1) + win::INTERVAL));
            let n = enqueue(Job::Present(Exec::from_call(c), c.arg(1), c.arg(2) as u32));
            let mut p = queue().presents.lock().unwrap();
            p.push_back(n);
            let depth = crate::envs::var("SWRC_FRAMES_AHEAD").and_then(|v| v.parse::<usize>().ok()).unwrap_or(2).max(1) + 1;
            while p.len() > depth {
                p.pop_front();
            }
            if p.len() == depth {
                if pace_at_acquire() {
                    DEFERRED.lock().unwrap().2 = p[0];
                } else {
                    wait_after_unlock_for(p[0], "wait: frames ahead");
                }
            }
        }),
        // WriteTexels / ReadTexels(texture, view, const NVNcopyRegion *region, data)
        "nvnTextureWriteTexels" => h(|c| texels(c, true, (0, 0))),
        "nvnTextureReadTexels" => h(|c| texels(c, false, (0, 0))),
        // ...Strided(texture, view, region, data, row stride, image stride)
        "nvnTextureWriteTexelsStrided" => h(|c| texels(c, true, (c.arg(4), c.arg(5)))),
        "nvnTextureReadTexelsStrided" => h(|c| texels(c, false, (c.arg(4), c.arg(5)))),
        // CPU caches are coherent here.
        "nvnTextureFlushTexels" | "nvnTextureInvalidateTexels" => h(|_| {}),
        _ => return None,
    })
}

fn execute(c: &mut Exec, ops: &[Op]) {
    execute_at(c, ops, 0)
}

static OCCLUSION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Occlusion tests read back to skip the draws of hidden objects (Super
/// Mario Odyssey; quirks.rs).
pub fn set_occlusion(on: bool) {
    OCCLUSION.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn occlusion_on() -> bool {
    OCCLUSION.load(std::sync::atomic::Ordering::Relaxed)
}

/// SWRC_OPPROF: time per op name, printed with the [perf] lines.
/// Op name -> (nanoseconds, count).
type OpTimes = HashMap<Arc<str>, (u64, u64)>;
pub static OP_TIMES: Mutex<Option<OpTimes>> = Mutex::new(None);

struct OpTimer(&'static str, std::time::Instant);

impl Drop for OpTimer {
    fn drop(&mut self) {
        let us = self.1.elapsed().as_nanos() as u64;
        if us >= 50_000_000 {
            eprintln!("[slowop] f{} {} {} ms", PRESENTS.load(std::sync::atomic::Ordering::Relaxed), self.0, us / 1_000_000);
        }
        let mut t = OP_TIMES.lock().unwrap();
        let e = t.get_or_insert_with(HashMap::new).entry(Arc::from(self.0)).or_default();
        e.0 += us;
        e.1 += 1;
    }
}

/// The most expensive ops since the last call (SWRC_OPPROF).
pub fn op_profile() -> Option<String> {
    let mut t = OP_TIMES.lock().unwrap();
    let m = t.take()?;
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by_key(|(_, (ns, _))| std::cmp::Reverse(*ns));
    Some(
        v.iter()
            .take(crate::envs::var("SWRC_OPPROF_TOP").and_then(|n| n.parse().ok()).unwrap_or(8))
            .map(|(n, (ns, c))| format!("{} {:.1}ms/{}", n.trim_start_matches("nvnCommandBuffer"), *ns as f64 / 1e6, c))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// GPU time for counter reports: nanoseconds since the first report.
fn report_clock() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    // Never 0: the first report starts the clock, and on Windows (100 ns
    // ticks) it read 0 about one start in three. Mario & Luigi: Brothership
    // (Unreal Engine 4) waits until both time stamps of a pair are non-zero
    // (written) and hung at its fifth frame.
    (START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64).max(1)
}

/// Bind...Deferred(cmd, stage, first, count, list) as the bind it is when it
/// runs. The plain binds copy the list into the command buffer; the deferred
/// ones (API 55) only its address, for the GPU to read, so a title may fill
/// it in after recording. (NVN's own procs, run on the SDK of a title that
/// has both: the plain one loads the handles, the deferred one none.)
fn bound_now(c: &Exec, op: &Op) -> Op {
    let name = op.name.strip_suffix("Deferred").unwrap_or(op.name);
    let entry = if name.ends_with("Buffers") { 16 } else { 8 };
    let len = entry * (op.x[3] as usize).min(64);
    let data = c.k.mem.read_vec(op.x[4], len).unwrap_or_else(|_| vec![0; len]);
    Op {
        name,
        kind: K::of(name),
        x: op.x,
        f: op.f,
        data: OpData::from_vec(data),
    }
}

/// SWRC_OPLOG=N: log every executed op from presented frame N on; a line
/// "OPLOG [frames]" in the live script: for one frame, or as many.
pub fn oplog_now() -> bool {
    static FROM: OnceLock<Option<u64>> = OnceLock::new();
    let from = FROM.get_or_init(|| crate::envs::var("SWRC_OPLOG").and_then(|v| v.parse().ok()));
    let live = crate::input::LIVE_OPLOG.load(std::sync::atomic::Ordering::Relaxed);
    if from.is_none() && live == 0 {
        return false;
    }
    let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    from.is_some_and(|n| now >= n) || (live != 0 && now + 1 >= live && now + 1 < live + crate::input::LIVE_OPLOG_FRAMES.load(std::sync::atomic::Ordering::Relaxed))
}

/// Runs the recorded lists `hs` (up to 16) in turn, looked up together;
/// after one marked in `ends`, what it left to read back lands first.
fn call_lists(c: &mut Exec, hs: &[u64], ends: &[bool], depth: u32) {
    let mut batch: [(u64, Option<Arc<Vec<Op>>>); 16] = Default::default();
    let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    let mut s = state().lock().unwrap();
    let mut runs = [0; 16];
    for (h, run) in hs.iter().zip(&mut runs) {
        *run = *h;
        if !s.lists.contains_key(run) {
            // A list whose memory was recorded into again
            // runs what is there now.
            *run = s.current(*run);
        }
        if let Some(e) = s.lists.get_mut(run) {
            e.1 = now;
            crate::memory::prefetch(Arc::as_ptr(&e.0) as *const u8, 1);
        }
        if let Some(l) = s.life.get_mut(run) {
            l.1 = true;
        }
    }
    for ((b, h), run) in batch.iter_mut().zip(hs).zip(&runs) {
        *b = (*h, s.lists.get(run).map(|e| e.0.clone()));
    }
    drop(s);
    for ops in batch[..hs.len()].iter().filter_map(|(_, o)| o.as_ref()) {
        crate::memory::prefetch(ops.as_ptr() as *const u8, std::mem::size_of_val(ops.as_slice()));
    }
    for ((h, ops), end) in batch[..hs.len()].iter_mut().map(|(h, o)| (*h, o.take())).zip(ends) {
        match ops {
            Some(ops) if depth < 8 => execute_at(c, &ops, depth + 1),
            Some(_) => gpu_error(c, "command calls", "nested more than 8 deep".into()),
            None => {
                if crate::env_flag!("SWRC_CMDSTATS") {
                    let why = DROPPED.lock().unwrap().get(&h).copied();
                    let over = OVER_WHY.lock().unwrap().remove(&h).unwrap_or_default();
                    eprintln!("[cmdlist] f{} unknown handle 0x{h:x}: dropped {why:x?} {over}", PRESENTS.load(std::sync::atomic::Ordering::Relaxed));
                }
                gpu_error(c, "command calls", format!("unknown command handle 0x{h:x}"))
            }
        }
        if *end && READS_PENDING.load(std::sync::atomic::Ordering::Relaxed) {
            flush_reads(c);
        }
    }
}

fn execute_at(c: &mut Exec, ops: &[Op], depth: u32) {
    let oplog = oplog_now();
    static OPPROF: OnceLock<bool> = OnceLock::new();
    let prof = *OPPROF.get_or_init(|| crate::env_flag!("SWRC_OPPROF"));
    // Calls already made with an earlier one's (see CallCommands).
    let mut skip = 0;
    for (i, op) in ops.iter().enumerate() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        // Regions read back for guest memory land before anything that
        // could look at it (a run of such copies waits for the GPU once).
        if READS_PENDING.load(std::sync::atomic::Ordering::Relaxed) && !matches!(op.kind, K::CopyTextureToBuffer | K::SetCopyRowStride | K::SetCopyImageStride)
        {
            flush_reads(c);
        }
        if oplog {
            eprintln!("[op] f{} {} {:x?}", PRESENTS.load(std::sync::atomic::Ordering::Relaxed), op.name, &op.x[1..6]);
        }
        // Calls are left out: their time is the ops inside, counted already.
        let _prof = (prof && !matches!(op.kind, K::CallCommands | K::CopyCommands)).then(|| OpTimer(op.name, std::time::Instant::now()));
        if is_draw(op.kind) {
            crate::vk::counters::draw_asked();
        }
        super::draw::sync_captures(op);
        match op.kind {
            K::SetRenderTargets => {
                let n = (op.x[1] as usize).min(8);
                const ENTRY: usize = TEXTURE_CAPTURE + VIEW_CAPTURE;
                // A view that sets a format (flag 4; format in the low 16 bits
                // of +8) renders in
                // that format: Animal Crossing draws into its RGBA8 window
                // textures through an RGBA8_SRGB view, so writes are sRGB
                // encoded (without it the whole picture lacked display gamma:
                // dark and over-saturated, a sunset deep red).
                let at = |i: usize| {
                    let mut t = op
                        .data
                        .get(i * ENTRY..i * ENTRY + TEXTURE_CAPTURE)
                        .and_then(Target::from_bytes)
                        .filter(|t| t.addr != 0)?;
                    let v = op.data.get(i * ENTRY + TEXTURE_CAPTURE..(i + 1) * ENTRY).unwrap_or(&[]);
                    let word = |o: usize| u32::from_le_bytes(v.get(o..o + 4).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]));
                    // +8 holds the format (low 16 bits) and the target (high).
                    if word(0) & 4 != 0 && word(8) & 0xFFFF != 0 {
                        t.format = word(8) & 0xFFFF;
                    }
                    Some(t)
                };
                let sub = |i: usize| view_sub(op.data.get(i * ENTRY + TEXTURE_CAPTURE..(i + 1) * ENTRY).unwrap_or(&[]));
                let colors: Vec<Option<Target>> = (0..n).map(at).collect();
                let depth = at(n);
                for (i, t) in colors.iter().enumerate() {
                    if let Some(t) = t
                        && (t.target == 2 || t.depth > 1)
                        && c.k.hle.first_report(&format!("rt3d:{:x}:{}", t.addr, sub(i).0))
                    {
                        c.k.log_line(format!(
                            "[nvn] render target {i}: 3D/layered texture 0x{:x} {}x{}x{} (target {}) at layer {} (frame {})",
                            t.addr,
                            t.width,
                            t.height,
                            t.depth,
                            t.target,
                            sub(i).0,
                            PRESENTS.load(std::sync::atomic::Ordering::Relaxed)
                        ));
                    }
                }
                // Draws into a small table wait for their shaders.
                let table = |t: &Target| (t.target == 2 || t.depth > 1) && t.width <= 256 && t.height <= 256;
                let subs: Vec<(u32, u32)> = (0..=n).map(sub).collect();
                // So do draws into a small picture that was not being drawn
                // until now: games draw some once and keep them (the labels
                // of Kirby and the Forgotten Land's buttons), and a draw
                // skipped there is never made again. Left out are targets of
                // a whole scene: as large as the screen, or with a depth
                // buffer of more than an icon's size.
                let picture = |t: &Target| {
                    let area = t.width as u64 * t.height as u64;
                    area <= 512 * 512 || (depth.is_none() && (area < 1280 * 720 || crate::vk::pipeline::screen_pictures()))
                };
                static RECENT: Mutex<Option<crate::vk::pipeline::RecentTargets>> = Mutex::new(None);
                let mut recent = RECENT.lock().unwrap();
                let recent = recent.get_or_insert_default();
                let frame = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
                let mut waits = colors.iter().flatten().any(table);
                for (t, sub) in colors.iter().zip(&subs) {
                    if let Some(t) = t
                        && picture(t)
                    {
                        waits |= recent.bind((t.addr, t.width, t.height, t.format, *sub), frame);
                    }
                }
                crate::vk::pipeline::set_table_bound(waits);
                // Layered targets bound whole (no layer chosen by the view):
                // the pass renders all their layers (the fewest of them).
                let layers = if crate::vk::layered_targets() {
                    let zero_whole = ZERO_LAYER_VIEWS_WHOLE.load(std::sync::atomic::Ordering::Relaxed);
                    let whole = |i: usize, t: &Target| {
                        let v = op.data.get(i * ENTRY + TEXTURE_CAPTURE..(i + 1) * ENTRY).unwrap_or(&[]);
                        let w = u32::from_le_bytes(v.get(0..4).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]));
                        let layers = u32::from_le_bytes(v.get(4..8).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]));
                        // A view of every layer (first 0, count = depth) is
                        // the whole texture too (Metroid Prime Remastered's
                        // reflection cube, six faces in one draw).
                        let all_layers = layers & 0xFFFF == 0 && layers >> 16 >= t.depth;
                        ((w & 2 == 0 || all_layers || (zero_whole && layers == 0)) && t.depth > 1).then_some(t.depth)
                    };
                    let all: Vec<Option<u32>> = colors
                        .iter()
                        .enumerate()
                        .filter_map(|(i, t)| t.as_ref().map(|t| whole(i, t)))
                        .chain(depth.as_ref().map(|t| whole(n, t)))
                        .collect();
                    if !all.is_empty() && all.iter().all(|l| l.is_some()) { all.iter().flatten().copied().min().unwrap_or(1) } else { 1 }
                } else {
                    1
                };
                // SWRC_RTLOG=1: each render target set (address, size, levels, view layer/level, raw view words).
                if crate::env_flag!("SWRC_RTLOG") && (crate::envs::var("SWRC_DRAWLOG").is_none() || super::draw::drawlog_now()) {
                    for (i, t) in colors.iter().enumerate() {
                        if let Some(t) = t {
                            let v = op.data.get(i * ENTRY + TEXTURE_CAPTURE..(i + 1) * ENTRY).unwrap_or(&[]);
                            let words: Vec<String> = v
                                .chunks(4)
                                .take(8)
                                .map(|b| format!("{:x}", u32::from_le_bytes(b.try_into().unwrap_or([0; 4]))))
                                .collect();
                            eprintln!(
                                "[rt] {i}: {:x} {}x{}x{} levels {} fmt {:x} sub {:?} view [{}] (frame {})",
                                t.addr,
                                t.width,
                                t.height,
                                t.depth,
                                t.levels,
                                t.format,
                                subs[i],
                                words.join(" "),
                                PRESENTS.load(std::sync::atomic::Ordering::Relaxed)
                            );
                        }
                    }
                }
                {
                    let mut s = state().lock().unwrap();
                    s.colors = colors.clone();
                    s.depth = depth.map(|t| t.addr);
                    s.subs = subs.clone();
                }
                colors.iter().flatten().for_each(note_linear_target);
                if let Some(mut g) = gpu() {
                    let mut key = |t: Option<Target>, c: &mut Exec| {
                        let t = t?;
                        g.image(&c.k.mem, t.surface()).map_err(|e| gpu_error(c, "render target", e)).ok()
                    };
                    let keys: Vec<Option<u64>> = colors.iter().map(|t| key(*t, c)).collect();
                    let dk = key(depth, c);
                    g.set_targets_layered(keys, dk, subs, layers);
                }
            }
            K::BindDeferred => {
                let now = bound_now(c, op);
                execute_at(c, std::slice::from_ref(&now), depth);
            }
            K::SetScissors => {
                if op.x[1] == 0 && op.x[2] > 0 {
                    let d = &op.data;
                    let r = Rect {
                        x: i32_at(d, 0),
                        y: i32_at(d, 4),
                        w: i32_at(d, 8).max(0) as u32,
                        h: i32_at(d, 12).max(0) as u32,
                    };
                    *SCISSOR.lock().unwrap() = Some(r);
                }
            }
            // Conditional rendering. Engines clear a target each time a pass
            // binds it, guarded by a condition the GPU keeps (a timestamp
            // counter pair) so only the first clear of a frame happens
            // (Animal Crossing's clear-on-bind; Project Dodo measured the
            // same). Inside the condition, clears apply once per target per
            // frame, the frame counted in replay order; draws are unaffected.
            // SetRenderEnableConditional(cmd, mode, counter): mode 1 renders
            // when the counter is not zero. With occlusion tests on, a
            // condition on a box whose last test passed no samples skips
            // its draws (vk/occlusion.rs).
            K::SetRenderEnableConditional => {
                let mut hidden = op.x[1] == 1 && occlusion_on() && gpu().is_some_and(|mut g| g.occlusion_hidden(op.x[2]));
                if exact_conditions() {
                    // Mode 0 renders when the counter is zero, 1 when not.
                    let zero = c.k.mem.read_vec(op.x[2], 8).is_ok_and(|b| b.iter().all(|x| *x == 0));
                    hidden = zero == (op.x[1] == 1);
                    if crate::env_flag!("SWRC_CONDLOG") {
                        eprintln!("[cond] f{} mode {} 0x{:x}: {}", PRESENTS.load(std::sync::atomic::Ordering::Relaxed), op.x[1], op.x[2], if hidden { "off" } else { "on" });
                    }
                }
                let mut s = state().lock().unwrap();
                s.conditional = true;
                HIDDEN.store(hidden, std::sync::atomic::Ordering::Relaxed);
            }
            // UpdateUniformBuffer: a write into the buffer in GPU order (a
            // CPU write now would give every draw of the frame the last
            // value: Animal Crossing updates its constants many times a frame).
            K::UpdateUniformBuffer => {
                let (buf, size, off) = (op.x[1], op.x[2], op.x[3]);
                let n = (op.data.len() as u64).min(size.saturating_sub(off));
                if buf != 0 && n > 0 {
                    let data = &op.data[..n as usize];
                    let on_gpu = gpu().is_some_and(|mut g| g.update_buffer(&c.k.mem, buf + off, data));
                    if super::draw::drawlog_now() {
                        let words: Vec<String> = data
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .take(16)
                            .map(|w| format!("{:.4}", f32::from_le_bytes(*w)))
                            .collect();
                        eprintln!("[ubupdate] 0x{buf:x}+{off:x} of {size:x}: {} bytes, gpu {on_gpu}: {words:?}", data.len());
                    }
                    // (Checked without a string and a lock per update.)
                    static REPORTED: [std::sync::atomic::AtomicBool; 2] = [const { std::sync::atomic::AtomicBool::new(false) }; 2];
                    if !REPORTED[on_gpu as usize].load(std::sync::atomic::Ordering::Relaxed)
                        && c.k.hle.first_report(&format!("ubupdate:{on_gpu}"))
                    {
                        REPORTED[on_gpu as usize].store(true, std::sync::atomic::Ordering::Relaxed);
                        c.k.log_line(format!(
                            "[nvn] uniform update at 0x{:x}+{:x} ({} bytes): {}",
                            buf,
                            off,
                            data.len(),
                            if on_gpu { "on the GPU" } else { "CPU write (not imported)" }
                        ));
                    }
                    if !on_gpu {
                        let _ = c.k.mem.write(buf + off, data);
                    }
                }
            }
            K::SetRenderEnable => {
                let mut s = state().lock().unwrap();
                s.conditional = false;
                HIDDEN.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            K::ClearColor | K::ClearColori | K::ClearColorui | K::ClearDepthStencil
                if if exact_conditions() { HIDDEN.load(std::sync::atomic::Ordering::Relaxed) } else { conditional_repeat(op) } => {}
            K::ClearColor | K::ClearColori | K::ClearColorui => {
                let index = op.x[1] as usize;
                let bits: [u32; 4] = std::array::from_fn(|i| op.data.get(4 * i..4 * i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0));
                let mask = op.x[3] as u32 & 0xF;
                if let Some(mut g) = gpu() {
                    let value = match op.kind {
                        K::ClearColor => ashvk::ClearColorValue {
                            float32: bits.map(f32::from_bits),
                        },
                        K::ClearColori => ashvk::ClearColorValue { int32: bits.map(|b| b as i32) },
                        _ => ashvk::ClearColorValue { uint32: bits },
                    };
                    // Some channels only (Skyward Sword HD clears its
                    // picture's alpha alone): drawn, see masked_clear.rs.
                    if mask != 0xF && mask != 0 && c.k.hle.first_report("clear-mask") {
                        let action = if crate::env_flag!("SWRC_NO_MASKED_CLEAR") {
                            "clears all channels because SWRC_NO_MASKED_CLEAR is set"
                        } else {
                            "drawn through a write mask"
                        };
                        c.k.log_line(format!("[nvn] colour clear with channel mask 0x{mask:x}: {action}"));
                    }
                    if mask != 0 {
                        let rect = scissor_rect(g.guest_extent());
                        g.clear_masked(index, value, mask, rect);
                    }
                } else if op.kind == K::ClearColor {
                    let target = state().lock().unwrap().colors.get(index).copied().flatten();
                    if let Some(t) = target {
                        clear(c, &t, bits.map(f32::from_bits), mask);
                    }
                }
            }
            // ClearDepthStencil(cmd, float depth, bool depth mask, int stencil, int stencil mask)
            K::ClearDepthStencil => {
                if let Some(mut g) = gpu() {
                    let depth = (op.x[1] & 0xFF != 0).then_some(op.f[0]);
                    let stencil = (op.x[3] & 0xFF != 0).then_some(op.x[2] as u32 & 0xFF);
                    let rect = scissor_rect(g.guest_extent());
                    g.clear(Clear::DepthStencil { depth, stencil }, rect);
                }
            }
            K::CopyTextureToTexture => {
                let d = &op.data;
                let part = |o: usize| d.get(o..).unwrap_or(&[]);
                let (src, dst) = (Target::from_bytes(d), Target::from_bytes(part(TEXTURE_CAPTURE + REGION)));
                let (mut sr, mut dr) = (region(part(TEXTURE_CAPTURE)), region(part(2 * TEXTURE_CAPTURE + REGION)));
                let (Some(src), Some(dst)) = (src.filter(|t| t.addr != 0), dst.filter(|t| t.addr != 0)) else {
                    continue;
                };
                // The views' layer and level: the regions are relative to them.
                let (sv, dv) = (
                    view_sub(part(2 * (TEXTURE_CAPTURE + REGION))),
                    view_sub(part(2 * (TEXTURE_CAPTURE + REGION) + VIEW_CAPTURE)),
                );
                sr.z += sv.0 as i32;
                dr.z += dv.0 as i32;
                if crate::env_flag!("SWRC_COPYLOG")
                    && c.k
                        .hle
                        .first_report(&format!("t2t:{:x}:{:x}:{:x}:{}:{}", src.addr, dst.addr, op.x[7], sv.1, dv.1))
                {
                    c.k.log_line(format!(
                        "[copy] tex->tex 0x{:x} {}x{} fmt 0x{:x} level {} region {:?} -> 0x{:x} {}x{} fmt 0x{:x} level {} region {:?} flags 0x{:x}",
                        src.addr, src.width, src.height, src.format, sv.1, sr, dst.addr, dst.width, dst.height, dst.format, dv.1, dr, op.x[7]
                    ));
                }
                if dst.width > 1280 && dst.height > 720 && crate::graphics::handheld() {
                    note_drawn_extent(dst.addr, (dr.x.max(0) + dr.w.max(0)) as u32, (dr.y.max(0) + dr.h.max(0)) as u32);
                }
                if let Some(mut g) = gpu() {
                    let keys = g.image(&c.k.mem, src.surface()).and_then(|s| Ok((s, g.image(&c.k.mem, dst.surface())?)));
                    match keys {
                        Ok((s, t)) => g.copy(s, sr, sv.1, t, dr, dv.1, op.x[7] as u32),
                        Err(e) => gpu_error(c, "copy", e),
                    }
                }
            }
            // The resolve of a multisample texture (its samples averaged)
            // into a single-sample one of the same size: textures here
            // have one sample, so it is a copy of the whole texture (a
            // blit where the formats differ: Bayonetta resolves its RGBA8
            // picture into its BGRA8 window textures).
            K::Downsample => {
                let d = &op.data;
                let (src, dst) = (Target::from_bytes(d), Target::from_bytes(d.get(TEXTURE_CAPTURE..).unwrap_or(&[])));
                let (Some(src), Some(dst)) = (src.filter(|t| t.addr != 0), dst.filter(|t| t.addr != 0)) else {
                    continue;
                };
                if crate::env_flag!("SWRC_COPYLOG") && c.k.hle.first_report(&format!("downsample:{:x}:{:x}", src.addr, dst.addr)) {
                    c.k.log_line(format!(
                        "[copy] downsample 0x{:x} {}x{} fmt 0x{:x} -> 0x{:x} {}x{} fmt 0x{:x}",
                        src.addr, src.width, src.height, src.format, dst.addr, dst.width, dst.height, dst.format
                    ));
                }
                if dst.width > 1280 && dst.height > 720 && crate::graphics::handheld() {
                    note_drawn_extent(dst.addr, dst.width, dst.height);
                }
                if let Some(mut g) = gpu() {
                    let whole = |t: &Target| Region { x: 0, y: 0, z: 0, w: t.width as i32, h: t.height as i32, d: 1 };
                    let keys = g.image(&c.k.mem, src.surface()).and_then(|s| Ok((s, g.image(&c.k.mem, dst.surface())?)));
                    match keys {
                        Ok((s, t)) => g.copy(s, whole(&src), 0, t, whole(&dst), 0, crate::vk::backend::copy_flags::LINEAR_FILTER),
                        Err(e) => gpu_error(c, "downsample", e),
                    }
                }
            }
            K::CallCommands | K::CopyCommands => {
                // Titles record a list per draw or two, thousands a frame,
                // on other threads: each was three waits for memory (the
                // map, the list, its commands), one after the other. They
                // are looked up and fetched a batch at a time.
                // (A batch on the stack: a Vec per call was an allocation
                // per list called.)
                // Breath of the Wild calls one list at a time, a call per
                // draw: calls in a row are batched together (up to 16
                // lists), and what an earlier one leaves to read back lands
                // before the next as it would between the calls.
                let own = op.data.len() / 8;
                let mut handles = [0u64; 16];
                let mut ends = [false; 16];
                let mut n = 0;
                if !oplog && !prof && own <= 16 {
                    for h in op.data.as_chunks::<8>().0 {
                        handles[n] = u64::from_le_bytes(*h);
                        n += 1;
                    }
                    while let Some(next) = ops.get(i + 1 + skip)
                        && matches!(next.kind, K::CallCommands | K::CopyCommands)
                        && n + next.data.len() / 8 <= 16
                    {
                        if n > 0 {
                            ends[n - 1] = true;
                        }
                        for h in next.data.as_chunks::<8>().0 {
                            handles[n] = u64::from_le_bytes(*h);
                            n += 1;
                        }
                        skip += 1;
                    }
                }
                if skip > 0 {
                    call_lists(c, &handles[..n], &ends[..n], depth);
                } else {
                    for hs in op.data.as_chunks::<8>().0.chunks(16) {
                        let mut handles = [0u64; 16];
                        for (h, b) in handles.iter_mut().zip(hs) {
                            *h = u64::from_le_bytes(*b);
                        }
                        call_lists(c, &handles[..hs.len()], &[false; 16][..hs.len()], depth);
                    }
                }
            }
            // SetScissor(cmd, x, y, w, h)
            K::SetScissor => {
                let r = Rect {
                    x: op.x[1] as i32,
                    y: op.x[2] as i32,
                    w: (op.x[3] as i32).max(0) as u32,
                    h: (op.x[4] as i32).max(0) as u32,
                };
                *SCISSOR.lock().unwrap() = Some(r);
            }
            K::ClearTexture | K::ClearTexturei | K::ClearTextureui => {
                let d = &op.data;
                let Some(t) = Target::from_bytes(d).filter(|t| t.addr != 0) else { continue };
                let r = region(d.get(TEXTURE_CAPTURE..).unwrap_or(&[]));
                let bits: [u32; 4] = std::array::from_fn(|i| {
                    let o = TEXTURE_CAPTURE + REGION + 4 * i;
                    d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0)
                });
                let (vlayer, vlevel) = view_sub(d.get(TEXTURE_CAPTURE + REGION + 16..).unwrap_or(&[]));
                let mask = op.x[5] as u32 & 0xF;
                if let Some(mut g) = gpu() {
                    let value = match op.kind {
                        K::ClearTexture => ashvk::ClearColorValue {
                            float32: bits.map(f32::from_bits),
                        },
                        K::ClearTexturei => ashvk::ClearColorValue { int32: bits.map(|b| b as i32) },
                        _ => ashvk::ClearColorValue { uint32: bits },
                    };
                    match g.image(&c.k.mem, t.surface()) {
                        Ok(k) => {
                            let (colors, depth, subs) = g.bound();
                            let layers = g.layers();
                            let sub = (r.z.max(0) as u32 + vlayer, vlevel);
                            g.set_targets_at(vec![Some(k)], None, vec![sub, (0, 0)]);
                            let rect = Rect {
                                x: r.x,
                                y: r.y,
                                w: r.w.max(0) as u32,
                                h: r.h.max(0) as u32,
                            };
                            if mask == 0xF {
                                g.clear(Clear::Color { index: 0, value }, rect);
                            } else {
                                g.clear_masked(0, value, mask, rect);
                            }
                            g.set_targets_layered(colors, depth, subs, layers);
                        }
                        Err(e) => gpu_error(c, "texture clear", e),
                    }
                }
            }
            K::SetCopyRowStride => state().lock().unwrap().copy_strides.0 = op.x[1],
            K::SetCopyImageStride => state().lock().unwrap().copy_strides.1 = op.x[1],
            K::CopyTextureToBuffer | K::CopyBufferToTexture => {
                let to_buffer = op.name.ends_with("ToBuffer");
                let Some(t) = Target::from_bytes(&op.data).filter(|t| t.addr != 0) else {
                    continue;
                };
                let mut r = region(op.data.get(TEXTURE_CAPTURE..).unwrap_or(&[]));
                // The view's layer and level: the region is relative to them.
                let (vlayer, level) = view_sub(op.data.get(TEXTURE_CAPTURE + REGION..).unwrap_or(&[]));
                r.z += vlayer as i32;
                let buffer = if to_buffer { op.x[4] } else { op.x[1] };
                let (row_stride, image_stride) = state().lock().unwrap().copy_strides;
                if crate::env_flag!("SWRC_COPYLOG") && c.k.hle.first_report(&format!("copylog:{:x}:{:x}:{level}", t.addr, buffer)) {
                    c.k.log_line(format!(
                        "[copy] {} tex 0x{:x} fmt 0x{:x} {}x{} tgt {} level {level} region {:?} buffer 0x{buffer:x} row stride {row_stride}",
                        op.name, t.addr, t.format, t.width, t.height, t.target, r
                    ));
                }
                // On the GPU, straight between the image and guest memory, or
                // (memory not imported) through a buffer of the region's size
                // written to guest memory before the next other op.
                if let Some(mut g) = gpu() {
                    let done = g.image(&c.k.mem, t.surface()).and_then(|k| {
                        let direct = g.copy_guest(&c.k.mem, k, r, level, buffer, row_stride, image_stride, !to_buffer)?;
                        if !direct && to_buffer {
                            let read = g.read_region(k, r, level, buffer, row_stride)?;
                            READS_PENDING.store(g.reads_pending(), std::sync::atomic::Ordering::Relaxed);
                            return Ok(read);
                        }
                        Ok(direct)
                    });
                    match done {
                        Ok(true) => {
                            if !to_buffer && COPIES_TO_MEMORY.load(std::sync::atomic::Ordering::Relaxed) {
                                let image_stride = state().lock().unwrap().copy_strides.1;
                                let span = texel_copy_source_span(t, r, row_stride, image_stride).unwrap_or(0);
                                if span != 0 && g.guest_write_pending(buffer, span) {
                                    if c.k.hle.first_report("texture-copy-memory-wait") {
                                        c.k.log_line(format!(
                                            "[nvn] waiting for a pending GPU write before mirroring texture-copy source 0x{buffer:x}..0x{:x}",
                                            buffer.saturating_add(span)
                                        ));
                                    }
                                    g.wait_idle();
                                }
                                // Keep the GPU lock out of the CPU guest-memory copy.
                                drop(g);
                                let _ = copy_texels_into(c, t, r, level, buffer, true, row_stride, image_stride, false);
                            }
                            continue;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            gpu_error(c, "texture/buffer copy", e);
                            continue;
                        }
                    }
                }
                if let Err(e) = copy_texels(c, t, r, level, buffer, !to_buffer, row_stride) {
                    gpu_error(c, "texture/buffer copy", e);
                }
            }
            // ClearBuffer(cmd, buffer, size, value): filled with the word
            K::ClearBuffer => {
                let (addr, size) = (op.x[1], op.x[2] & !3);
                if let Some(mut g) = gpu() {
                    g.gpu_writes(addr, size);
                    if crate::vk::gpu_copies() && g.fill_buffer(&c.k.mem, addr, size, op.x[3] as u32) {
                        continue;
                    }
                    g.settle_for_cpu(addr, size);
                }
                const PART: u64 = 0x10_0000;
                let words = (op.x[3] as u32).to_le_bytes().repeat(size.min(PART) as usize / 4);
                let mut at = 0;
                while at + 4 <= size {
                    let n = (size - at).min(PART) as usize & !3;
                    if let Err(e) = c.k.mem.write(addr + at, &words[..n]) {
                        gpu_error(c, "buffer clear", format!("0x{e:x}"));
                        break;
                    }
                    at += n as u64;
                }
            }
            // CopyBufferToBuffer(cmd, src, dst, size, flags)
            K::CopyBufferToBuffer => {
                // Written during execution: geometry there is read in place.
                if let Some(mut g) = gpu() {
                    g.gpu_writes(op.x[2], op.x[3]);
                    if crate::vk::gpu_copies() && g.copy_buffer(&c.k.mem, op.x[1], op.x[2], op.x[3]) {
                        continue;
                    }
                    g.settle_for_cpu(op.x[1], op.x[3]);
                    g.settle_for_cpu(op.x[2], op.x[3]);
                }
                if let Err(e) = c.k.mem.copy(op.x[2], op.x[1], op.x[3]) {
                    gpu_error(c, "buffer copy", format!("0x{e:x}"));
                }
            }
            // ReportCounter(cmd, counter, address): {value, timestamp}. The
            // GPU's own for the titles that steer by them (vk/counters.rs).
            // Else: work is done by the time it is reported, and counters other than the
            // timestamps (0, and 16: TIMESTAMP_TOP, the top of the pipe) read 0
            // (1 for samples passed: everything is visible). A top timestamp of
            // 0 makes GPU time (bottom - top) look like the whole uptime.
            K::ReportCounter => {
                if op.x[1] == 1
                    && occlusion_on()
                    && let Some(mut g) = gpu()
                {
                    g.occlusion_report(op.x[2]);
                }
                if c.k.hle.first_report(&format!("counter:{}", op.x[1])) {
                    c.k.log_line(format!("[nvn] counter type {} reported", op.x[1]));
                }
                let again = i > 0 && ops[i - 1].kind == K::ReportCounter;
                // (Exact conditions: a time stamp's value is 0, there as
                // soon as a condition after it is tested.)
                let stamp = exact_conditions() && matches!(op.x[1], 0 | 16);
                if !stamp && crate::vk::counters::on() && gpu().is_some_and(|mut g| g.counter_report(op.x[1] as u32, op.x[2], again)) {
                    continue;
                }
                let ns = report_clock();
                let value = match op.x[1] {
                    0 | 16 if !stamp => ns,
                    1 => 1,
                    _ => 0,
                };
                let mut b = value.to_le_bytes().to_vec();
                b.extend(ns.to_le_bytes());
                let _ = c.k.mem.write(op.x[2], &b);
            }
            // ReportValue(cmd, value, address)
            K::ReportValue => {
                let _ = c.k.mem.write(op.x[2], &(op.x[1] as u32).to_le_bytes());
            }
            // SignalEvent(cmd, event, mode WRITE 0 / ADD 1, location, flags, value)
            K::SignalEvent => {
                let a = c.r64(op.x[1]);
                if a != 0 {
                    let v = op.x[5] as u32;
                    let v = if op.x[2] == 1 { c.r32(a).wrapping_add(v) } else { v };
                    let _ = c.k.mem.write(a, &v.to_le_bytes());
                }
            }
            // Submissions run in order: nothing to wait for.
            K::WaitEvent => {}
            // Synchronisation: every submission completes before the next.
            K::Barrier | K::DebugGroup => {}
            K::DrawArrays
            | K::DrawArraysInstanced
            | K::DrawElements
            | K::DrawElementsBaseVertex
            | K::DrawElementsInstanced
            | K::DrawElementsIndirect
            | K::MultiDrawElementsIndirectCount
                if HIDDEN.load(std::sync::atomic::Ordering::Relaxed) => {}
            // Samples-passed counter (type 1) resets and reports bracket an
            // occlusion test's box (vk/occlusion.rs).
            K::ResetCounter if op.x[1] == 1 && occlusion_on() => {
                if let Some(mut g) = gpu() {
                    g.enable_occlusion();
                    g.occlusion_reset();
                }
            }
            K::ResetCounter if op.x[1] == 1 && crate::vk::counters::on() => {
                if let Some(mut g) = gpu() {
                    g.counter_reset();
                }
            }
            // Other counters are not counted (they report 0, or the clock
            // for timestamps): nothing to reset.
            K::ResetCounter => {}
            // (Its sync was given the submission's job when submitted.)
            K::FenceSync if command_fences() => {}
            // (The back end is locked only for the commands that use it:
            // a lock per binding was a few percent of the queue thread.)
            _ if if super::draw::uses_backend(op.kind) {
                let mut g = gpu();
                super::draw::execute(c, op, g.as_deref_mut())
            } else {
                super::draw::execute(c, op, None)
            } => {}
            _ => {
                let other = &*op.name;
                if c.k.hle.first_report(&format!("exec:{other}")) {
                    c.k.log_line(format!("[nvn] {other} is recorded but not executed yet"));
                }
            }
        }
    }
    if READS_PENDING.load(std::sync::atomic::Ordering::Relaxed) {
        flush_reads(c);
    }
}

/// Set while `read_region` copies wait for `flush_reads`.
static READS_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Writes the regions read back from images into guest memory.
fn flush_reads(c: &mut Exec) {
    READS_PENDING.store(false, std::sync::atomic::Ordering::Relaxed);
    let r = match gpu() {
        Some(mut g) => g.flush_reads(&mut c.k.mem),
        None => Ok(()),
    };
    if let Err(e) = r {
        gpu_error(c, "texture/buffer copy", e);
    }
}

/// What a conditional clear is remembered by: (texture address, depth,
/// layer, level).
type ClearKey = (u64, bool, u32, u32);

/// The target a clear applies to: the texture and the layer and level its
/// view selects. Each cube face, array layer, 3D slice and mip level is a
/// target of its own: keyed by the address alone, the first clear of face 0
/// made the clears of the other faces that frame look like repeats of it,
/// and they kept the last frame's contents under the new draws. A re-bind
/// of the same face or level is still a repeat.
fn clear_key(addr: u64, depth: bool, (layer, level): (u32, u32)) -> ClearKey {
    (addr, depth, layer, level)
}

/// Whether a clear is a repeat of a conditional clear already applied to the
/// same target this frame (and so skipped); records it otherwise.
fn conditional_repeat(op: &Op) -> bool {
    let mut s = state().lock().unwrap();
    if !s.conditional {
        return false;
    }
    let depth = op.kind == K::ClearDepthStencil;
    // The depth target's view follows the colours' in `subs`.
    let (addr, sub) = if depth {
        (s.depth, s.subs.get(s.colors.len()))
    } else {
        let i = op.x[1] as usize;
        (s.colors.get(i).copied().flatten().map(|t| t.addr), s.subs.get(i))
    };
    let Some(addr) = addr else { return false };
    let key = clear_key(addr, depth, sub.copied().unwrap_or_default());
    let frame = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    repeat_in_frame(&mut s.cleared_in, key, frame)
}

/// Whether `key` was already cleared in `frame`; records it otherwise.
fn repeat_in_frame(cleared_in: &mut crate::fasthash::FastMap<ClearKey, u64>, key: ClearKey, frame: u64) -> bool {
    if cleared_in.get(&key) == Some(&frame) {
        return true;
    }
    if cleared_in.len() > 4096 {
        cleared_in.retain(|_, f| *f + 2 >= frame);
    }
    cleared_in.insert(key, frame);
    false
}

#[cfg(test)]
mod deferred_tests {
    use super::{Exec, ExecK, K, Op, Reports, bound_now};
    use crate::memory::{GuestMemory, perm, state};

    #[test]
    fn deferred_binds_read_their_list_when_they_run() {
        const LIST: u64 = 0x1000_0000;
        let mut mem = GuestMemory::new().unwrap();
        mem.map(LIST, 0x1000, state::HEAP, perm::RW).unwrap();
        let k = crate::kernel::Kernel::new(GuestMemory::new().unwrap());
        let c = Exec {
            k: ExecK { mem: mem.view(), hle: Reports, system: k.registry.system.clone() },
        };
        let name = "nvnCommandBufferBindTexturesDeferred";
        let op = Op { name: name.into(), kind: K::of(name), x: [0, 1, 2, 3, LIST, 0, 0, 0], f: [0.0; 8], data: crate::nvn::OpData::new() };
        assert_eq!(op.kind, K::BindDeferred);
        // Filled in after the bind was recorded.
        for i in 0..3u64 {
            mem.write(LIST + 8 * i, &(0x100 + i).to_le_bytes()).unwrap();
        }
        let now = bound_now(&c, &op);
        assert_eq!(now.kind, K::BindTextures);
        assert_eq!(now.x, op.x);
        let want: Vec<u8> = (0..3u64).flat_map(|i| (0x100 + i).to_le_bytes()).collect();
        assert_eq!(now.data.as_slice(), want.as_slice());
        let name = "nvnCommandBufferBindUniformBuffersDeferred";
        let now = bound_now(&c, &Op { name: name.into(), kind: K::of(name), ..op });
        assert_eq!((now.kind, now.data.len()), (K::BindUniformBuffers, 48));
    }
}

#[cfg(test)]
mod clear_tests {
    use super::{clear_key, repeat_in_frame};

    #[test]
    fn each_face_and_level_is_cleared_once_a_frame() {
        let mut cleared = Default::default();
        let face = |layer| clear_key(0x1000, false, (layer, 0));
        assert!(!repeat_in_frame(&mut cleared, face(0), 7));
        // The other faces of the cube are targets of their own.
        for layer in 1..6 {
            assert!(!repeat_in_frame(&mut cleared, face(layer), 7));
        }
        // A re-bind of a face (clear-on-bind) is a repeat; so is a level.
        assert!(repeat_in_frame(&mut cleared, face(3), 7));
        assert!(!repeat_in_frame(&mut cleared, clear_key(0x1000, false, (0, 1)), 7));
        assert!(repeat_in_frame(&mut cleared, clear_key(0x1000, false, (0, 1)), 7));
        // The depth aspect of the same address is apart; a new frame clears again.
        assert!(!repeat_in_frame(&mut cleared, clear_key(0x1000, true, (0, 0)), 7));
        assert!(!repeat_in_frame(&mut cleared, face(0), 8));
    }
}

/// Scissor 0 as the title gives it (origin per the device's mode). Apart
/// from `State`: every draw reads it, and waited for the threads recording.
static SCISSOR: Mutex<Option<Rect>> = Mutex::new(None);

/// Scissor 0 in upper-left pixels of the bound targets.
pub(super) fn scissor_rect(extent: Option<ashvk::Extent2D>) -> Rect {
    let Some(r) = *SCISSOR.lock().unwrap() else { return Rect::full() };
    if !super::flip_y() {
        return r;
    }
    let h = extent.map(|e| e.height as i64).unwrap_or(0);
    let y = (h - r.y as i64 - r.h as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    Rect { y, ..r }
}

/// WriteTexels / ReadTexels: copies between rows of texels, tightly packed
/// or `strides` (rows, images) apart, and the level and layers of a texture
/// that the view selects (none: level 0).
fn texels(c: &mut Call, write: bool, strides: (u64, u64)) {
    if crate::env_flag!("SWRC_NOTEXELS") {
        return;
    }
    let (texture, region_ptr, data) = (c.arg(0), c.arg(2), c.arg(3));
    let Some(t) = c.k.mem.read_vec(texture, TEXTURE_CAPTURE).ok().as_deref().and_then(Target::from_bytes) else {
        return;
    };
    let mut r = region(&c.k.mem.read_vec(region_ptr, REGION).unwrap_or_default());
    let view = if c.arg(1) == 0 { Vec::new() } else { c.k.mem.read_vec(c.arg(1), VIEW_CAPTURE).unwrap_or_default() };
    let (layer, level) = view_sub(&view);
    r.z += layer as i32;
    if crate::env_flag!("SWRC_COPYLOG") && c.k.hle.first_report(&format!("texels:{write}:{:x}:{level}", t.addr)) {
        c.k.log_line(format!(
            "[copy] {} texels 0x{:x} {}x{} fmt 0x{:x} linear stride {} level {level} region {r:?} data 0x{data:x}",
            if write { "write" } else { "read" },
            t.addr,
            t.width,
            t.height,
            t.format,
            t.linear_stride
        ));
    }
    // A read waits for the GPU work queued. A write does not: as on the
    // console the bytes are in guest memory at once, and the GPU queue loads
    // them in order with the work before it. (Metroid Dread writes its
    // minimap every frame: the wait there had the CPU and GPU take turns,
    // 47-55 fps. SWRC_TEXELS_WAIT=1 waits, to compare.)
    if !write || crate::env_flag!("SWRC_TEXELS_WAIT") {
        drain();
    }
    let mut x = Exec::from_call(c);
    // A write's upload goes on the GPU queue, in order after the work before
    // it: getting the backend here holds the kernel lock while it waits,
    // and the first one creates the Vulkan device (Scarlet/Violet write a
    // colour table before drawing anything: ~200 ms in which no other
    // thread's system call ran, and the boot jingle cut out for 0.8 s
    // while its stream's file read waited).
    if let Err(e) = copy_texels_into(&mut x, t, r, level, data, write, strides.0, strides.1, !write)
        && c.k.hle.first_report(&format!("texels:{e}"))
    {
        c.k.log_line(format!("[nvn] texel access: {e}"));
    }
    if write {
        let mut written = WRITTEN.lock().unwrap();
        if !written.iter().any(|w| w.1 == t.addr) {
            written.push((c.k.mem.view(), t.addr));
        }
        crate::vk::subtrace::event(|| format!("texels written to 0x{:x}", t.addr));
    }
}

/// A texture object's level-0 size and NVN format, for a host-side write
/// (None: `texture` is not an initialised NVNtexture).
pub fn texture_info(k: &crate::kernel::Kernel, texture: u64) -> Option<(u32, u32, u32)> {
    let t = k.mem.read_vec(texture, TEXTURE_CAPTURE).ok().as_deref().and_then(Target::from_bytes)?;
    (t.addr != 0).then_some((t.width, t.height, t.format))
}

/// Writes tightly packed rows of texels (host memory) over level 0 of the
/// texture object at `texture`, as the hardware blit the movie decoder does
/// into a title's texture would: packed into the texture's layout in guest
/// memory, then uploaded.
pub fn write_texture_rows(k: &mut crate::kernel::Kernel, texture: u64, rows: &[u8]) -> Result<(), String> {
    let t = k
        .mem
        .read_vec(texture, TEXTURE_CAPTURE)
        .ok()
        .as_deref()
        .and_then(Target::from_bytes)
        .ok_or("not a texture")?;
    let (_, bpp) = crate::vk::target::vk_format(t.format).ok_or_else(|| format!("format 0x{:x} is not supported yet", t.format))?;
    let s = t.surface();
    let mut guest = k
        .mem
        .read_vec(s.addr, s.guest_size(bpp) as usize)
        .map_err(|e| format!("texture at 0x{:x}: 0x{e:x}", s.addr))?;
    s.pack(bpp, rows, &mut guest);
    k.mem.write(s.addr, &guest).map_err(|e| format!("texture at 0x{:x}: 0x{e:x}", s.addr))?;
    // Loaded by the GPU queue in order with the work queued before it,
    // rather than waiting here for all of it to finish (Link's Awakening's
    // intro on the Deck waited ~6 ms a movie frame).
    if BACKEND.get().is_some_and(|b| b.is_some()) {
        enqueue(Job::Rows(k.mem.view(), t.addr, rows.to_vec()));
    }
    Ok(())
}

/// Copies a region of a texture to (write: from) linear memory at `data`,
/// rows `row_stride` bytes apart (0: packed).
fn copy_texels(c: &mut Exec, t: Target, r: Region, level: u32, data: u64, write: bool, row_stride: u64) -> Result<(), String> {
    let image_stride = state().lock().unwrap().copy_strides.1;
    copy_texels_strided(c, t, r, level, data, write, row_stride, image_stride)
}

/// As `copy_texels`, for every layer of the region (layers `image_stride`
/// bytes apart in linear memory; 0: packed) at mip `level`.
#[allow(clippy::too_many_arguments)]
fn copy_texels_strided(c: &mut Exec, t: Target, r: Region, level: u32, data: u64, write: bool, row_stride: u64, image_stride: u64) -> Result<(), String> {
    copy_texels_into(c, t, r, level, data, write, row_stride, image_stride, true)
}

/// The byte envelope read from linear memory by `copy_texels_into`.
fn texel_copy_source_span(t: Target, r: Region, row_stride: u64, image_stride: u64) -> Option<u64> {
    let (_, bpp) = crate::vk::target::vk_format(t.format)?;
    let (bw, bh) = crate::vk::target::block_dims(t.format);
    let (rw, rh) = ((r.w.max(0) as u32).div_ceil(bw), (r.h.max(0) as u32).div_ceil(bh));
    let row_bytes = u64::from(rw) * u64::from(bpp);
    let row = if row_stride != 0 { row_stride } else { row_bytes };
    let span = row.saturating_mul(u64::from(rh.saturating_sub(1))).saturating_add(row_bytes);
    if span == 0 {
        return Some(0);
    }
    let layer_bytes = if image_stride != 0 {
        image_stride
    } else {
        row.saturating_mul(u64::from(rh))
    };
    let requested = r.d.max(1) as u32;
    let layers = t.surface().layer_count();
    let copied = if layers > 1 {
        requested.min(layers.saturating_sub(r.z.max(0) as u32))
    } else {
        requested
    };
    if copied == 0 {
        return Some(0);
    }
    Some(layer_bytes.saturating_mul(u64::from(copied.saturating_sub(1))).saturating_add(span))
}

/// As `copy_texels_strided`; a write uploads the texture only if `upload`.
#[allow(clippy::too_many_arguments)]
fn copy_texels_into(c: &mut Exec, t: Target, r: Region, level: u32, data: u64, write: bool, row_stride: u64, image_stride: u64, upload: bool) -> Result<(), String> {
    let s = t.surface();
    let (_, bpp) = crate::vk::target::vk_format(t.format).ok_or_else(|| format!("format 0x{:x} is not supported yet", t.format))?;
    if !write && let Some(mut g) = gpu() {
        let _ = g.download(&mut c.k.mem, t.addr);
    }
    // In blocks (texels for uncompressed formats).
    let (bw, bh) = crate::vk::target::block_dims(t.format);
    let (rw, rh) = ((r.w.max(0) as u32).div_ceil(bw), (r.h.max(0) as u32).div_ceil(bh));
    let (rx, ry) = (r.x.max(0) as u32 / bw, r.y.max(0) as u32 / bh);
    let row = if row_stride != 0 { row_stride as usize } else { (rw * bpp) as usize };
    let span = row * rh.saturating_sub(1) as usize + (rw * bpp) as usize;
    let layer_bytes = if image_stride != 0 { image_stride as usize } else { row * rh as usize };
    // A layered texture: each layer of the region is its own 2D surface.
    let layers = s.layer_count();
    let (z0, nz) = (r.z.max(0) as u32, r.d.max(1) as u32);
    for k in 0..nz {
        let z = z0 + k;
        if layers > 1 && z >= layers {
            break;
        }
        let ls = if layers > 1 || level > 0 {
            s.level(if layers > 1 { z } else { 0 }, level)
        } else {
            s
        };
        let at_data = data + k as u64 * layer_bytes as u64;
        let mut packed = c.k.mem.read_vec(at_data, span).map_err(|e| format!("buffer at 0x{at_data:x}: 0x{e:x}"))?;
        let size = ls.guest_size(bpp);
        let unmapped = |e: u32| format!("texture at 0x{:x}: 0x{e:x}", ls.addr);
        if write {
            // The region's bytes only: the GPU queue may be storing others.
            let put = |put: &mut dyn FnMut(u64, &[u8])| {
                ls.rect(bpp, rx, ry, rw, rh, row, |from, at, n| {
                    if let Some(bytes) = packed.get(from..from + n) {
                        put(at, bytes);
                    }
                });
            };
            c.k.mem.write_pieces(ls.addr, size, put).map_err(unmapped)?;
        } else {
            let guest = c.k.mem.read_vec(ls.addr, size as usize).map_err(unmapped)?;
            ls.rect(bpp, rx, ry, rw, rh, row, |from, at, n| {
                if let (Some(a), Some(b)) = (packed.get_mut(from..from + n), guest.get(at as usize..at as usize + n)) {
                    a.copy_from_slice(b);
                }
            });
            c.k.mem.write(at_data, &packed).map_err(|e| format!("buffer at 0x{at_data:x}: 0x{e:x}"))?;
        }
    }
    if write
        && upload
        && let Some(mut g) = gpu()
        && g.get(t.addr).is_some()
    {
        g.upload(&c.k.mem, t.addr)?;
    }
    Ok(())
}

#[cfg(test)]
mod texel_copy_span_tests {
    use super::{Region, Target, texel_copy_source_span};

    #[test]
    fn source_span_matches_packing_strides_blocks_and_layers() {
        let rgba = Target { format: 0x25, target: 1, depth: 1, ..Default::default() };
        let rect = Region { w: 5, h: 3, d: 1, ..Default::default() };
        assert_eq!(texel_copy_source_span(rgba, rect, 0, 0), Some(60));
        assert_eq!(texel_copy_source_span(rgba, rect, 32, 0), Some(84));

        let array = Target { target: 4, depth: 4, ..rgba };
        let layers = Region { d: 3, ..rect };
        assert_eq!(texel_copy_source_span(array, layers, 0, 128), Some(316));
        assert_eq!(texel_copy_source_span(array, layers, 0, 0), Some(180));

        let bc1 = Target { format: 0x42, ..rgba };
        let blocks = Region { w: 7, h: 5, d: 1, ..Default::default() };
        assert_eq!(texel_copy_source_span(bc1, blocks, 0, 0), Some(32));

        // Only the last available layer is read when the request runs past it.
        assert_eq!(texel_copy_source_span(array, Region { z: 3, ..layers }, 0, 0), Some(60));
    }
}

/// The render-target format (gpu::rt_format) of an NVN colour format.
fn rt_format(f: u32) -> Option<u32> {
    use crate::gpu::rt_format::*;
    Some(match f {
        0x25 | 0x6D => RGBA8_UNORM,
        0x38 | 0x37 => RGBA8_SRGB,
        0x9A | 0x99 => BGRA8_UNORM,
        0x9C | 0x9B => BGRA8_SRGB,
        0x29 => RGBA16F,
        0x2E => RGBA32F,
        0x3D => RGB10A2_UNORM,
        0x3C => B5G6R5_UNORM,
        _ => return None,
    })
}

/// Fills a whole colour target (block linear or linear) with `rgba` (CPU path).
fn clear(c: &mut Exec, t: &Target, rgba: [f32; 4], mask: u32) {
    let Some(fmt) = rt_format(t.format) else {
        if c.k.hle.first_report(&format!("clear-format:{:x}", t.format)) {
            c.k.log_line(format!("[nvn] clear of format 0x{:x} is not supported yet", t.format));
        }
        return;
    };
    let Some((pixel, bpp)) = crate::gpu::pack_color(fmt, rgba) else { return };
    let byte_mask = crate::gpu::channel_byte_mask(fmt, mask & 0xF, bpp);
    let size = if t.linear_stride != 0 {
        t.linear_stride as u64 * t.height as u64
    } else {
        t.size
    };
    let Ok(mut bytes) = c.k.mem.read_vec(t.addr, size as usize) else { return };
    for px in bytes.chunks_exact_mut(bpp) {
        for i in 0..bpp {
            px[i] = (px[i] & !byte_mask[i]) | (pixel[i] & byte_mask[i]);
        }
    }
    let _ = c.k.mem.write(t.addr, &bytes);
}

/// Shows window texture `index`.
/// Host time spent presenting and executing submissions (microseconds).
static PRESENT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SUBMIT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Adds the time until it is dropped to a counter.
struct Timed(&'static std::sync::atomic::AtomicU64, std::time::Instant);
impl Drop for Timed {
    fn drop(&mut self) {
        self.0.fetch_add(self.1.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Runs a warm-up pass on a thread of its own; after the last one the
/// pipeline cache is saved once (during them it is not saved every few
/// pipelines: `vk::pipeline::warm_pass_begin`).
fn warm_pass(name: &str, pass: fn()) {
    crate::vk::pipeline::warm_pass_begin();
    let run = move || {
        pass();
        if crate::vk::pipeline::warm_pass_end()
            && let Some(mut g) = gpu()
        {
            let g = &mut *g;
            g.res.pipelines.save_after_warm(&g.dev);
        }
    };
    if std::thread::Builder::new().name(name.into()).spawn(run).is_err() {
        crate::vk::pipeline::warm_pass_end();
    }
}

/// Builds the pipelines of earlier runs (the warm-up list) in the
/// background, so area changes and battle starts find them ready instead of
/// building dozens in one frame. Only the layout and modules are made under
/// the GPU lock; the driver compile runs outside it, below the game's
/// threads in priority.
fn warm_pipelines() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 10);
    }
    // Keys other players' games built for this game build, when Homeport's
    // sharing setting is on (crate::warmshare): fetched on a thread of its
    // own while this computer's list warms, so a slow or missing network
    // holds nothing up; they join the list afterwards and are built like
    // its own.
    let shared = crate::warmshare::start_download();
    let keys = crate::vk::pipeline::warm_list();
    crate::startup::to_warm(keys.len() as u32);
    let started = std::time::Instant::now();
    let mut built = warm_keys(&keys, false);
    // Shared keys accepted in earlier runs (their own list; only while
    // sharing is on), then the new ones.
    if crate::warmshare::on() {
        built += warm_keys(&crate::warmshare::accepted(), true);
    }
    if let Some(shared) = shared {
        let added = crate::warmshare::merge(shared, |keys| {
            let caps = match gpu() {
                Some(g) => crate::warmshare::Caps::of(&g.dev, &keys),
                None => return Vec::new(),
            };
            keys.into_iter().filter(|k| caps.supported(k)).collect()
        });
        if !added.is_empty() {
            built += warm_keys(&added, true);
        }
    }
    if crate::env_flag!("SWRC_SLOWFRAMES") {
        eprintln!("[pipelines] {built} of {} warmed in {:.1} s", keys.len(), started.elapsed().as_secs_f64());
    }
}

/// Builds the pipelines of `keys` whose shaders are translated (the
/// warm-up's work, on the calling thread). How many were built. `shared`:
/// keys from a shared list, checked further first (`warmshare::fits`) and
/// noted while built (`warmshare::building`), in play as in Prepare.
fn warm_keys(keys: &[crate::vk::pipeline::Key], shared: bool) -> usize {
    use crate::vk::pipeline::StageInput;
    use crate::vk::shader::Stage;
    {
        let mut built = 0;
        for key in keys {
            // The translations, read outside the lock.
            // Not one with a shader the driver crashed on, or whose SPIR-V
            // is for another stage (vk::shader::DRIVER_SKIP, stage_agrees).
            let skips = crate::vk::shader::driver_skips();
            let Some(ts) = key
                .stages
                .iter()
                .map(|k| {
                    let t = crate::vk::shader::cached(k).filter(|t| !skips.contains(k) && t.stage_agrees(k))?;
                    Some((Stage::from_key(k)?, k.as_str(), t))
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if shared {
                let stages: Vec<(&str, &crate::vk::shader::Translated)> = ts.iter().map(|(_, k, t)| (*k, &**t)).collect();
                if !crate::warmshare::fits(key, &stages) {
                    continue;
                }
                crate::warmshare::building(Some(key));
            }
            journal(&key.stages.join(" "));
            if !shared {
                crate::startup::warmed();
            }
            let inputs: Vec<StageInput> = ts.iter().map(|(stage, k, t)| StageInput { stage: *stage, key: k, t }).collect();
            let job = {
                let Some(mut g) = gpu() else {
                    if shared {
                        crate::warmshare::building(None);
                    }
                    return built;
                };
                let g = &mut *g;
                g.res.pipelines.warm_prepare(&g.dev, key, &inputs)
            };
            drop(inputs);
            if let Some(job) = job
                && job.build()
            {
                built += 1;
            }
            if shared {
                crate::warmshare::building(None);
            }
        }
        built
    }
}

/// While `prebuild` runs: the shaders each thread is building with the
/// driver, in the cache's PREBUILD_JOURNAL (all threads', rewritten each
/// time). If the driver crashes, `swrc shaders` reads it, adds those to
/// vk::shader::DRIVER_SKIP and builds again without them.
fn journal(what: &str) {
    use std::io::Write;
    if !PREBUILDING.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    static NOW: std::sync::Mutex<Option<HashMap<std::thread::ThreadId, String>>> = std::sync::Mutex::new(None);
    let mut now = NOW.lock().unwrap();
    let now = now.get_or_insert_with(HashMap::new);
    now.insert(std::thread::current().id(), what.to_string());
    let dir = std::env::var_os("SWRC_SHADER_CACHE").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("shader_cache"));
    if let Ok(mut f) = std::fs::File::create(dir.join(PREBUILD_JOURNAL)) {
        let _ = f.write_all(now.values().map(|v| format!("{v}\n")).collect::<String>().as_bytes());
    }
    // SWRC_PREBUILD_CRASH=<key>: crash on it (for testing the above).
    if let Some(k) = crate::envs::var("SWRC_PREBUILD_CRASH")
        && what.split(' ').any(|w| w == k)
    {
        eprintln!("[prebuild] crashing on {k} (SWRC_PREBUILD_CRASH)");
        std::process::abort();
    }
}

/// The file `journal` writes in the shader cache.
pub const PREBUILD_JOURNAL: &str = "prebuild.journal";

/// Set while `prebuild` runs: the device is made without starting the
/// warm-up and library threads (prebuild does their work itself).
static PREBUILDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Builds the warm-up list's pipelines and the shader libraries ahead of
/// play (Prepare, `swrc shaders`), on `threads` threads, so that the
/// driver's caches hold them and a first play is as smooth as a second:
/// built in the background during play, a Steam Deck spent its first
/// minute on them, each draw waiting for one it needed (Kirby and the
/// Forgotten Land). `progress(phase, done, total)` is called as the work
/// moves: "pipelines" counts the pipelines and, with pipeline libraries,
/// the shader libraries too (compiled alongside, and by every thread once
/// the pipelines are done: they were uncounted, the bar sat at 100% for
/// most of the step); a total of 0 is a step without a count
/// ("compute shaders", "pipeline cache": the driver's cache saved).
/// None without a Vulkan device.
///
/// With `computes`, the compute shaders in the shader cache are built too
/// (`compile_computes_on`), before the graphics pipelines.
pub fn prebuild(threads: usize, computes: bool, progress: &(dyn Fn(&str, usize, usize) + Sync)) -> Option<(usize, usize)> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    PREBUILDING.store(true, Relaxed);
    let gpl = gpu()?.dev.gpl;
    let own = crate::vk::pipeline::warm_list();
    // Then the accepted shared keys (crate::warmshare).
    let shared = crate::warmshare::accepted();
    let keys: Vec<(bool, crate::vk::pipeline::Key)> = own.into_iter().map(|k| (false, k)).chain(shared.into_iter().map(|k| (true, k))).collect();
    let total = keys.len();
    let libraries = if gpl { library_keys() } else { Vec::new() };
    // A shader library counts six: about how much longer one takes than
    // a pipeline linked from them (Mario Tennis Aces on a PC: 12,960
    // pipelines in 10 s, then 31,781 libraries in 85 s; 0.4.17: 12,960 in
    // 9 s, 16,275 libraries in 95 s, the bar at 23% after the first 9 s
    // when they counted three), so the bar moves at about one speed.
    const LIB: usize = 6;
    let all = total + LIB * libraries.len();
    let done = AtomicUsize::new(0);
    let built = AtomicUsize::new(0);
    let threads = threads.max(1);
    let chunk = 16;
    let next = AtomicUsize::new(0);
    let (lib_next, lib_built) = (AtomicUsize::new(0), AtomicUsize::new(0));
    // Saved once, below.
    crate::vk::pipeline::warm_pass_begin();
    if computes {
        progress("compute shaders", 0, 0);
        let (n, of, secs) = compile_computes_on(threads);
        println!("Built {n} of {of} compute shaders ahead of play in {secs:.0} s.");
    }
    progress("pipelines", 0, all);
    let lib_done = || {
        let d = done.fetch_add(LIB, Relaxed) + LIB;
        if (d / LIB).is_multiple_of(chunk) || d == all {
            progress("pipelines", d, all);
        }
    };
    std::thread::scope(|s| {
        // Shader libraries from the start on half the threads...
        for _ in 0..threads.div_ceil(2).min(libraries.len()) {
            s.spawn(|| compile_libraries_from(&libraries, &lib_next, &lib_built, &lib_done));
        }
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let at = next.fetch_add(chunk, Relaxed);
                    if at >= total {
                        break;
                    }
                    let part = &keys[at..(at + chunk).min(total)];
                    let (shared, own): (Vec<_>, Vec<_>) = part.iter().partition(|(s, _)| *s);
                    let own: Vec<_> = own.into_iter().map(|(_, k)| k.clone()).collect();
                    let shared: Vec<_> = shared.into_iter().map(|(_, k)| k.clone()).collect();
                    built.fetch_add(warm_keys(&own, false) + warm_keys(&shared, true), Relaxed);
                    let d = done.fetch_add(part.len(), Relaxed) + part.len();
                    progress("pipelines", d, all);
                }
                // ...and on every thread once the pipelines are done.
                compile_libraries_from(&libraries, &lib_next, &lib_built, &lib_done);
            });
        }
    });
    crate::vk::pipeline::warm_pass_end();
    if let Some(mut g) = gpu() {
        progress("pipeline cache", 0, 0);
        let g = &mut *g;
        g.res.pipelines.save_now(&g.dev);
    }
    let dir = std::env::var_os("SWRC_SHADER_CACHE").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("shader_cache"));
    let _ = std::fs::remove_file(dir.join(PREBUILD_JOURNAL));
    if !libraries.is_empty() {
        println!("Compiled {} of {} shader libraries ahead of play.", lib_built.into_inner(), libraries.len());
    }
    Some((built.into_inner(), total))
}

/// Builds a compute pipeline for each compute shader in the shader cache on
/// `threads` threads, for the driver's caches only: Tomodachi Life's face
/// paint editor makes 38 when it opens, about 13 s of the driver's compile
/// on a Steam Deck the first time (4 s on a PC), all in one frame.
/// (built, compute shaders in the cache, seconds).
fn compile_computes_on(threads: usize) -> (usize, usize, f64) {
    use crate::vk::pipeline::StageInput;
    use crate::vk::shader::Stage;
    let dir = std::env::var_os("SWRC_SHADER_CACHE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("shader_cache"));
    let mut keys: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let key = e.file_name().to_string_lossy().strip_suffix(".res.json")?.to_string();
            (Stage::from_key(&key) == Some(Stage::Compute)).then_some(key)
        })
        .collect();
    keys.sort();
    let started = std::time::Instant::now();
    let built = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for i in 0..threads.max(1) {
            let (keys, built) = (&keys, &built);
            s.spawn(move || {
                for key in keys.iter().skip(i).step_by(threads.max(1)) {
                    let Some(t) = crate::vk::shader::cached(key) else { continue };
                    if crate::vk::shader::driver_skips().contains(key) || !t.stage_agrees(key) {
                        continue;
                    }
                    let job = {
                        let Some(mut g) = gpu() else { return };
                        let g = &mut *g;
                        g.res.pipelines.compute_prepare(&g.dev, &StageInput { stage: Stage::Compute, key, t: &*t })
                    };
                    if let Some(job) = job {
                        journal(key);
                        if job.build() {
                            built.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    (built.into_inner(), keys.len(), started.elapsed().as_secs_f64())
}

/// With pipeline libraries (vk/pipeline/library.rs): compiles every vertex
/// and fragment shader in the shader cache as a library, newest first, so
/// that a pipeline first needed later is linked on the spot instead of its
/// draws being skipped while it compiles (pop-in on entering a new area).
/// On two to four threads, below the game in priority, as the warm-up.
fn compile_libraries() {
    // A third of the CPU's threads, two to four (two on a Steam Deck).
    compile_libraries_on(std::thread::available_parallelism().map_or(2, |n| n.get() / 3).clamp(2, 4));
}

fn compile_libraries_on(threads: usize) {
    let keys = library_keys();
    let started = std::time::Instant::now();
    let built = std::sync::atomic::AtomicUsize::new(0);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| compile_libraries_from(&keys, &next, &built, &|| {}));
        }
    });
    if crate::env_flag!("SWRC_SLOWFRAMES") {
        eprintln!(
            "[pipelines] {} shader libraries of {} cached shaders compiled in {:.1} s",
            built.into_inner(),
            keys.len(),
            started.elapsed().as_secs_f64()
        );
    }
}

/// The vertex and fragment shaders in the shader cache, newest first: the
/// shader libraries `compile_libraries_on` compiles.
fn library_keys() -> Vec<String> {
    use crate::vk::shader::Stage;
    let dir = std::env::var_os("SWRC_SHADER_CACHE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("shader_cache"));
    let mut keys: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let key = name.strip_suffix(".res.json")?.to_string();
            matches!(Stage::from_key(&key), Some(Stage::Vertex | Stage::Fragment)).then(|| (e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), key))
        })
        .collect();
    keys.sort_by(|a, b| b.cmp(a));
    keys.into_iter().map(|(_, k)| k).collect()
}

/// Compiles shader libraries of `keys` (taken one at a time from `next`,
/// shared with other threads) until none is left, below the game in
/// priority; `built` counts those compiled, `each` is called after every
/// key (compiled, already there or left out).
fn compile_libraries_from(keys: &[String], next: &std::sync::atomic::AtomicUsize, built: &std::sync::atomic::AtomicUsize, each: &(dyn Fn() + Sync)) {
    use crate::vk::pipeline::library::{LibId, PreRasterKey};
    use crate::vk::shader::Stage;
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 10);
    }
    loop {
        let Some(key) = keys.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else { return };
        let job = (|| {
            let (stage, t) = (Stage::from_key(key)?, crate::vk::shader::cached(key)?);
            if crate::vk::shader::driver_skips().contains(key) || !t.stage_agrees(key) {
                return None;
            }
            let id = match stage {
                Stage::Vertex => LibId::Pre(PreRasterKey::vertex(key, !super::DEPTH_ZERO_TO_ONE.load(std::sync::atomic::Ordering::Relaxed))),
                _ => LibId::Frag(key.clone()),
            };
            let mut g = gpu()?;
            let g = &mut *g;
            g.res.pipelines.lib_prepare(&g.dev, &id, &[(stage, key.as_str(), &t)])
        })();
        if let Some(job) = job {
            journal(key);
            job.build();
            built.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        each();
    }
}

/// The frame a live "DELTASCAN" line starts at (0: none).
pub static DELTA_AT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The words a live "TRACK" line asked for: (address, words).
static TRACKED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

pub fn track(list: Vec<(u64, u64)>) {
    *TRACKED.lock().unwrap() = list;
}

/// Appends this frame's time (ms) and the tracked words to track.csv.
fn track_frame(c: &mut Exec, n: u64) {
    use std::io::Write;
    static OUT: Mutex<Option<(std::time::Instant, std::io::BufWriter<std::fs::File>)>> = Mutex::new(None);
    let list = TRACKED.lock().unwrap().clone();
    let mut out = OUT.lock().unwrap();
    if list.is_empty() {
        *out = None;
        return;
    }
    if out.is_none() {
        *out = std::fs::OpenOptions::new().create(true).append(true).open("track.csv").ok().map(|f| (std::time::Instant::now(), std::io::BufWriter::new(f)));
    }
    let Some((t, f)) = out.as_mut() else { return };
    let mut line = format!("{n},{:.3}", t.elapsed().as_secs_f64() * 1e3);
    for (a, words) in list {
        for i in 0..words {
            line += &format!(",{}", f32::from_bits(c.k.mem.read_u32(a + 4 * i).unwrap_or(0)));
        }
    }
    let _ = writeln!(f, "{line}");
    let _ = f.flush();
}

/// Debugging the title's state by its memory (finding its frame step):
/// SWRC_SCAN=f32:VALUE@N or u32:VALUE@N lists the writable guest addresses
/// holding VALUE at frame N (to scan_<N>.txt); SWRC_SCAN_KEEP=FILE@N keeps
/// those of FILE that still hold it at frame N; SWRC_POKE=ADDR=f32:VALUE[,..]
/// writes values at every frame from SWRC_POKE_FROM (default 1).
fn memory_tools(c: &mut Exec, n: u64) {
    track_frame(c, n);
    let parse = |v: &str| -> Option<(bool, u32)> {
        let (ty, val) = v.split_once(':')?;
        match ty {
            "f32" => Some((true, val.parse::<f32>().ok()?.to_bits())),
            "u32" => Some((false, val.parse::<u32>().ok()?)),
            _ => None,
        }
    };
    // f32r:LO:HI matches floats in [LO, HI] (either sign with HI < 0 too).
    let range = |what: &str| -> Option<(f32, f32)> {
        let rest = what.strip_prefix("f32r:")?;
        let (lo, hi) = rest.split_once(':')?;
        Some((lo.parse().ok()?, hi.parse().ok()?))
    };
    if let Some(spec) = crate::envs::var("SWRC_SCAN")
        && let Some((what, at)) = spec.rsplit_once('@')
        && at.parse::<u64>().ok() == Some(n)
        && let Some(matches) = parse(what)
            .map(|(_, bits)| Box::new(move |w: u32| w == bits) as Box<dyn Fn(u32) -> bool>)
            .or_else(|| range(what).map(|(lo, hi)| Box::new(move |w: u32| (lo..=hi).contains(&f32::from_bits(w).abs())) as Box<dyn Fn(u32) -> bool>))
    {
        let mut hits = Vec::new();
        for (start, size) in c.k.mem.writable_regions() {
            let Ok(bytes) = c.k.mem.read_vec(start, size as usize) else { continue };
            for (i, w) in bytes.as_chunks::<4>().0.iter().enumerate() {
                if matches(u32::from_le_bytes(*w)) {
                    hits.push(start + 4 * i as u64);
                }
            }
        }
        let text: String = hits.iter().map(|a| format!("{a:x}\n")).collect();
        let _ = std::fs::write(format!("scan_{n}.txt"), text);
        eprintln!("[scan] frame {n}: {} addresses hold {what} (scan_{n}.txt)", hits.len());
    }
    if let Some(spec) = crate::envs::var("SWRC_SCAN_KEEP")
        && let Some((file, at)) = spec.rsplit_once('@')
        && at.parse::<u64>().ok() == Some(n)
        && let Some(what) = crate::envs::var("SWRC_SCAN").and_then(|s| s.rsplit_once('@').map(|x| x.0))
        && let Some((_, bits)) = parse(what)
    {
        let kept: Vec<u64> = std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| u64::from_str_radix(l.trim(), 16).ok())
            .filter(|a| c.k.mem.read_u32(*a).ok() == Some(bits))
            .collect();
        let text: String = kept.iter().map(|a| format!("{a:x}\n")).collect();
        let _ = std::fs::write(format!("scan_keep_{n}.txt"), text);
        eprintln!("[scan] frame {n}: {} of {file} still hold {what} (scan_keep_{n}.txt)", kept.len());
    }
    // SWRC_WATCH_FRAME=N with SWRC_WATCH=ADDR[,LEN]: a data watchpoint from
    // frame N (the writers are logged with guest backtraces).
    if crate::envs::var("SWRC_WATCH_FRAME").and_then(|v| v.parse::<u64>().ok()) == Some(n)
        && let Some(w) = crate::envs::var("SWRC_WATCH")
    {
        // `hid+OFF` is an offset into the hid shared memory (mapped at a
        // different address each run); LEN is hex too.
        let mut it = w.split(',');
        let hex = |a: &str| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok();
        let addr = it.next().and_then(|a| match a.strip_prefix("hid+") {
            Some(off) => Some(c.k.system.hid_shmem_base()? + hex(off)?),
            None => hex(a),
        });
        if let Some(a) = addr {
            crate::crash::arm_watch(a, it.next().and_then(hex).unwrap_or(4));
        }
    }
    let live = crate::input::LIVE_POKE.lock().unwrap().clone();
    let set = crate::envs::var("SWRC_POKE").filter(|_| n >= crate::envs::var("SWRC_POKE_FROM").and_then(|v| v.parse().ok()).unwrap_or(1));
    if let Some(spec) = (!live.is_empty()).then_some(live).or(set.map(|s| s.to_string())) {
        for item in spec.split(',') {
            let Some((addr, what)) = item.split_once('=') else { continue };
            let (Ok(addr), Some((_, bits))) = (u64::from_str_radix(addr.trim_start_matches("0x"), 16), parse(what)) else {
                continue;
            };
            let _ = c.k.mem.write_u32(addr, bits);
        }
    }
}

/// SWRC_DELTA_SCAN=N: guest words that advance by a frame step. Writable
/// memory is copied at frame N; at N+1 the 32-bit floats that grew by 1/30
/// (a clock in seconds), the 64-bit floats that did, and the integers that
/// grew by 1 or 2 (frame or vsync counters) are kept; at N+2 those that
/// grew by the same again are written to delta_<kind>.txt.
fn delta_scan(c: &mut Exec, n: u64) {
    /// (frame taken, each range's start and bytes).
    type Snapshot = (u64, Vec<(u64, Vec<u8>)>);
    static SNAP: Mutex<Option<Snapshot>> = Mutex::new(None);
    static CANDS: Mutex<Vec<(u64, u8, f64)>> = Mutex::new(Vec::new());
    let live = DELTA_AT.load(std::sync::atomic::Ordering::Relaxed);
    let Some(at) = (live != 0).then_some(live).or_else(|| crate::envs::var("SWRC_DELTA_SCAN").and_then(|v| v.parse::<u64>().ok())) else {
        return;
    };
    if n == at {
        let regions =
            c.k.mem
                .writable_regions()
                .into_iter()
                .filter_map(|(s, z)| c.k.mem.read_vec(s, z as usize).ok().map(|b| (s, b)))
                .collect();
        *SNAP.lock().unwrap() = Some((n, regions));
    } else if n == at + 1 {
        let Some((_, regions)) = SNAP.lock().unwrap().take() else { return };
        let mut cands = Vec::new();
        for (start, old) in &regions {
            let Ok(new) = c.k.mem.read_vec(*start, old.len()) else { continue };
            for (i, (o, w)) in old.as_chunks::<4>().0.iter().zip(new.as_chunks::<4>().0).enumerate() {
                let a = start + 4 * i as u64;
                let (fo, fw) = (f32::from_le_bytes(*o), f32::from_le_bytes(*w));
                let d = fw as f64 - fo as f64;
                // SWRC_DELTA_MOVE: any steady change of 0.001..50 (positions
                // moving at a constant speed), else a clock in seconds.
                let moving = crate::env_flag!("SWRC_DELTA_MOVE");
                let wanted = if moving {
                    (0.001..50.0).contains(&d.abs()) && fo.abs() < 1e6
                } else {
                    (d - 1.0 / 30.0).abs() < 2e-4 && fo.abs() < 1e5
                };
                if fo.is_finite() && fw.is_finite() && wanted {
                    cands.push((a, 0, d));
                }
                let (uo, uw) = (u32::from_le_bytes(*o), u32::from_le_bytes(*w));
                if uo > 16 && (uw.wrapping_sub(uo) == 1 || uw.wrapping_sub(uo) == 2) {
                    cands.push((a, 1, uw.wrapping_sub(uo) as f64));
                }
            }
            for (i, (o, w)) in old.as_chunks::<8>().0.iter().zip(new.as_chunks::<8>().0).enumerate() {
                let (fo, fw) = (f64::from_le_bytes(*o), f64::from_le_bytes(*w));
                if fo.is_finite() && fw.is_finite() && ((fw - fo) - 1.0 / 30.0).abs() < 1e-6 {
                    cands.push((start + 8 * i as u64, 2, fw - fo));
                }
            }
        }
        eprintln!("[delta] frame {n}: {} candidates", cands.len());
        *CANDS.lock().unwrap() = cands;
        // Next frame's comparison needs this frame's values.
        let mut snap = Vec::new();
        for (a, k, _) in CANDS.lock().unwrap().iter() {
            let v = if *k == 2 {
                c.k.mem.read_u64(*a).unwrap_or(0)
            } else {
                c.k.mem.read_u32(*a).unwrap_or(0) as u64
            };
            snap.push((*a, v.to_le_bytes().to_vec()));
        }
        *SNAP.lock().unwrap() = Some((n, snap));
    } else if n == at + 2 {
        let Some((_, prev)) = SNAP.lock().unwrap().take() else { return };
        let cands = std::mem::take(&mut *CANDS.lock().unwrap());
        let mut out = [String::new(), String::new(), String::new()];
        for ((a, k, d0), (_, p)) in cands.iter().zip(&prev) {
            let p = u64::from_le_bytes(p[..8].try_into().unwrap());
            let (ok, now) = match k {
                0 => {
                    let v = f32::from_bits(c.k.mem.read_u32(*a).unwrap_or(0));
                    let d = v as f64 - f32::from_bits(p as u32) as f64;
                    ((d - d0).abs() < 2e-4 + d0.abs() * if crate::env_flag!("SWRC_DELTA_MOVE") { 0.4 } else { 1e-3 }, format!("{v}"))
                }
                1 => {
                    let v = c.k.mem.read_u32(*a).unwrap_or(0);
                    (v.wrapping_sub(p as u32) as f64 == *d0, format!("{v}"))
                }
                _ => {
                    let v = f64::from_bits(c.k.mem.read_u64(*a).unwrap_or(0));
                    ((v - f64::from_bits(p) - d0).abs() < 1e-6, format!("{v}"))
                }
            };
            if ok {
                out[*k as usize] += &format!(
                    "{a:x} step {d0} now {now}
"
                );
            }
        }
        for (k, name) in ["f32", "int", "f64"].iter().enumerate() {
            eprintln!("[delta] {name}: {} steady", out[k].lines().count());
            let _ = std::fs::write(format!("delta_{name}.txt"), &out[k]);
        }
    }
}

/// Finishes recording into command buffer `cmdbuf`: its ops become a
/// command handle. NVN has no call to free one: a handle is good until the
/// command memory it was recorded into is used again, so a list is dropped
/// when that memory (pool, offset) is added to a command buffer again
/// (`add_command_memory`). Lists recorded once at load and called much later
/// (Animal Crossing's, thousands of frames on) stay. A safety net bounds the
/// count: past MAX_LISTS, lists go whose memory was recorded over from another
/// offset. The rest are alive however long ago they were used (Breath of the
/// Wild keeps 55,000 outdoors; a tree not looked at for a minute lost its
/// lists and was drawn with another's buffers). Only past MOST_LISTS do lists
/// not among their command buffer's last KEEP_RECENT recordings go, least
/// recently used first.
/// SWRC_CMDSTATS: command lists recorded and submitted (and their draws),
/// printed every 300 frames: draws recorded but never submitted show here.
/// SWRC_CMDSTATS: how a list was dropped (its memory reused, or the count
/// bounded), in which frame, with how many draws and from which memory.
static DROPPED: Mutex<std::collections::BTreeMap<u64, (&'static str, u64, usize, (u64, u64))>> = Mutex::new(std::collections::BTreeMap::new());

/// SWRC_CMDSTATS: which recording went over a list's span.
static OVER_WHY: Mutex<std::collections::BTreeMap<u64, String>> = Mutex::new(std::collections::BTreeMap::new());

pub(super) static CMDSTATS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

fn is_draw(k: K) -> bool {
    matches!(
        k,
        K::DrawArrays
            | K::DrawElements
            | K::DrawElementsBaseVertex
            | K::DrawArraysInstanced
            | K::DrawElementsInstanced
            | K::DrawElementsIndirect
            | K::MultiDrawElementsIndirectCount
    )
}

/// Starts a recording into command buffer `cmdbuf`, with room for as many
/// commands as its last one had: growing the list step by step took a tenth
/// of a game's render thread (Unicorn Overlord, 5,000 draws a frame).
/// (Rec only: the state lock is the GPU thread's and the other recording
/// threads' too.)
fn begin_recording(cmdbuf: u64) {
    let mut r = rec(cmdbuf).lock().unwrap();
    let room = r.last_len.get(&cmdbuf).map_or(0, |n| (*n).min(1 << 16));
    let ops = ops_with_room(room);
    r.recording.insert(cmdbuf, ops);
    let m = r.memory.get(&cmdbuf).copied().unwrap_or_default();
    r.began.insert(cmdbuf, (m.region, m.command_used));
}

/// Where the lists lie in command memory, as the memory use told to the title
/// counts it, and those whose memory a later list was recorded over.
#[derive(Default)]
struct Spans {
    /// Pool -> from -> to, list: the newest lists, none over another.
    pools: crate::fasthash::FastMap<u64, std::collections::BTreeMap<u64, (u64, u64)>>,
    /// List -> the memory it was recorded into, and where its span starts.
    of: crate::fasthash::FastMap<u64, ((u64, u64), u64)>,
    over: std::collections::VecDeque<u64>,
}

impl Spans {
    fn add(&mut self, h: u64, region: (u64, u64), from: u64, to: u64) {
        self.of.insert(h, (region, from));
        if from >= to {
            return;
        }
        let pool = self.pools.entry(region.0).or_default();
        while let Some((&at, &(end, old))) = pool.range(..to).next_back() {
            if end <= from {
                break;
            }
            pool.remove(&at);
            self.over.push_back(old);
            if crate::env_flag!("SWRC_CMDSTATS") {
                let was = self.of.get(&old).map(|o| o.0);
                OVER_WHY.lock().unwrap().insert(old, format!("span {at:x}..{end:x} of memory {was:x?} under list {h:#x} span {from:x}..{to:x} of memory {region:x?} in frame {}", PRESENTS.load(std::sync::atomic::Ordering::Relaxed)));
            }
        }
        pool.insert(from, (to, h));
        // (Most were dropped since, their memory added again.)
        if self.over.len() > 1024 && self.over.len() > 2 * self.of.len() {
            let of = &self.of;
            self.over.retain(|h| of.contains_key(h));
        }
    }

    /// List `h` is gone; the memory it was recorded into.
    fn remove(&mut self, h: u64) -> Option<(u64, u64)> {
        let (region, from) = self.of.remove(&h)?;
        if let Some(pool) = self.pools.get_mut(&region.0)
            && pool.get(&from).is_some_and(|s| s.1 == h)
        {
            pool.remove(&from);
        }
        Some(region)
    }
}

impl State {
    /// List `h` was copied into a recording (see `set_called_lists_stay`).
    fn used(&mut self, h: u64, now: u64) {
        if let Some(l) = self.life.get_mut(&h) {
            l.1 = true;
            if let Some(e) = self.lists.get_mut(&h) {
                e.1 = now;
            }
        }
    }

    /// The list a handle runs now. A handle is an address on the console, so
    /// one whose memory was recorded into again runs what is there now:
    /// Breath of the Wild records three small lists of vertex bindings,
    /// records them again for another buffer, and calls them by the first
    /// handles every frame outdoors.
    fn current(&mut self, h: u64) -> u64 {
        if self.lists.contains_key(&h) {
            return h;
        }
        let Some(r) = self.rewritten.get_mut(&h) else { return h };
        r.called = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
        self.by_region.get(&r.region).and_then(|l| l.get(r.place)).unwrap_or(h)
    }

    /// Remembers where the list `h` was, its memory being recorded into
    /// again. With `most` of them, a quarter go: those never called since,
    /// then those called longest ago, the oldest first. (Not simply the
    /// oldest: Breath of the Wild calls some by their first handles all the
    /// time. And not the new ones, as it was: late in a long session, what
    /// was recorded again was missing.)
    fn remember(&mut self, h: u64, region: (u64, u64), place: usize, most: usize) {
        if self.rewritten.len() >= most {
            let mut old: Vec<(u64, u64)> = self.rewritten.iter().map(|(h, r)| (r.called, *h)).collect();
            let n = (most / 4).max(1).min(old.len());
            old.select_nth_unstable(n - 1);
            for (_, h) in &old[..n] {
                self.rewritten.remove(h);
            }
            if crate::env_flag!("SWRC_CMDSTATS") {
                eprintln!("[cmdstats] {n} of {} old handles forgotten, {} of them called before", old.len(), old[..n].iter().filter(|o| o.0 > 0).count());
            }
        }
        self.rewritten.insert(h, Rewritten { region, place, called: 0 });
    }
}

/// Command memory this small holds lists made once and called by handle; a
/// title's per-frame memory is larger, and its old handles are never called.
const SMALL_COMMANDS: u64 = 0x400;

fn end_recording(s: &mut State, cmdbuf: u64) -> u64 {
    const KEEP_RECENT: usize = 256;
    const MAX_LISTS: usize = 60_000;
    const MOST_LISTS: usize = 1_000_000;
    let (ops, memory, began) = {
        let mut r = rec(cmdbuf).lock().unwrap();
        let ops = r.recording.remove(&cmdbuf).unwrap_or_default();
        // (A hint only: a title that records into ever new buffers
        // doesn't make it grow for ever.)
        if r.last_len.len() >= 4096 {
            r.last_len.clear();
        }
        r.last_len.insert(cmdbuf, ops.len());
        (ops, r.memory.get(&cmdbuf).copied().unwrap_or_default(), r.began.remove(&cmdbuf))
    };
    if crate::env_flag!("SWRC_CMDSTATS") {
        use std::sync::atomic::Ordering::Relaxed;
        // One frame in detail: every list recorded during frame 1500.
        if PRESENTS.load(Relaxed) == 1500 {
            let names: Vec<&str> = ops.iter().take(4).map(|o| o.name.trim_start_matches("nvnCommandBuffer")).collect();
            let calls: Vec<String> = ops
                .iter()
                .filter(|o| matches!(o.kind, K::CallCommands | K::CopyCommands))
                .map(|o| format!("{:x?}", o.data.as_chunks::<8>().0.iter().map(|b| u64::from_le_bytes(*b)).collect::<Vec<_>>()))
                .collect();
            eprintln!(
                "[cmdlist] buffer {cmdbuf:x} -> handle {}: {} ops, {} draws, starts {names:?}, calls {calls:?}",
                s.next_handle + 1,
                ops.len(),
                ops.iter().filter(|o| is_draw(o.kind)).count()
            );
        }
        CMDSTATS[0].fetch_add(1, Relaxed);
        CMDSTATS[1].fetch_add(ops.iter().filter(|o| is_draw(o.kind)).count() as u64, Relaxed);
    }
    s.next_handle += 1;
    let handle = s.next_handle;
    let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
    s.lists.insert(handle, (Arc::new(ops), now));
    let stay = called_lists_stay();
    if stay {
        s.life.insert(handle, (now, false));
    }
    let region = memory.region;
    if region != (0, 0) {
        s.by_region.entry(region).or_default().push(handle);
        // (Memory added while recording: the part in it.)
        let from = began.filter(|b| b.0 == region && b.1 <= memory.command_used).map_or(0, |b| b.1);
        s.spans.add(handle, region, region.1 + from, region.1 + memory.command_used);
    }
    let recent = s.recent.entry(cmdbuf).or_default();
    recent.push_back(handle);
    if recent.len() > KEEP_RECENT {
        recent.pop_front();
    }
    // SWRC_LISTS=N: from N lists on (is one still in use lost?).
    static MOST_UNSWEPT: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| crate::envs::var("SWRC_LISTS").and_then(|v| v.parse().ok()).unwrap_or(MAX_LISTS));
    // (A few at a time: all at once stopped the picture for a second.)
    // (Wrapping command memory: lists recorded over go at once.)
    let sweep = if command_memory_wraps() { 64 } else { 4 };
    for _ in 0..sweep {
        if s.lists.len() <= *MOST_UNSWEPT && !command_memory_wraps() {
            break;
        }
        let Some(h) = s.spans.over.pop_front() else { break };
        if stay && let (Some(&(_, called)), Some(&(born, used))) = (s.lists.get(&h), s.life.get(&h)) {
            if !used || called >= born + LIVED {
                // Still called, or not shown yet: not a frame's own list.
                s.held.push_back((h, now));
                continue;
            }
            if now < born + JUDGED {
                // Too new to tell.
                s.spans.over.push_back(h);
                break;
            }
        }
        drop_list(s, h, now);
    }
    if stay {
        // Kept lists not called for a long time go after all.
        for _ in 0..4 {
            let Some(&(h, _)) = s.held.front().filter(|l| l.1 + HOLD <= now) else { break };
            s.held.pop_front();
            match s.lists.get(&h) {
                Some(l) if l.1 + HOLD > now => s.held.push_back((h, now)),
                Some(_) => drop_list(s, h, now),
                None => {}
            }
        }
    }
    // Lists long unused (per game), looked for every 60 frames; the ones
    // each buffer recorded last stay.
    let stale = stale_lists();
    static LAST_STALE_SWEEP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if stale > 0 && now >= LAST_STALE_SWEEP.load(std::sync::atomic::Ordering::Relaxed) + 60 {
        LAST_STALE_SWEEP.store(now, std::sync::atomic::Ordering::Relaxed);
        // Command buffers that recorded nothing for as long go from `recent`
        // (Pikmin 4 records into ever new ones: the last lists of each stayed,
        // thousands after a few minutes).
        let lists = &s.lists;
        s.recent.retain(|_, r| r.back().and_then(|h| lists.get(h)).is_some_and(|(_, used)| used + stale >= now));
        let keep: std::collections::HashSet<u64> = s.recent.values().flat_map(|r| r.iter().rev().take(4)).copied().collect();
        let old: Vec<u64> = s.lists.iter().filter(|(h, (_, used))| used + stale < now && !keep.contains(h)).map(|(h, _)| *h).collect();
        let mut gone = Vec::with_capacity(old.len());
        for h in old {
            if let Some(region) = s.spans.remove(h)
                && let Some(hs) = s.by_region.get_mut(&region)
            {
                hs.remove(h);
                if hs.live.is_empty() {
                    s.by_region.remove(&region);
                }
            }
            s.life.remove(&h);
            if let Some(l) = s.lists.remove(&h) {
                gone.push(l.0);
            }
        }
        free_later(gone);
    }
    if s.lists.len() > MOST_LISTS {
        let keep: std::collections::HashSet<u64> = s.recent.values().flatten().copied().collect();
        let mut old: Vec<(u64, u64)> = s.lists.iter().filter(|(h, _)| !keep.contains(h)).map(|(h, (_, used))| (*used, *h)).collect();
        old.sort_unstable();
        eprintln!("[nvn] more than {MOST_LISTS} command lists: the {} longest unused dropped", (MOST_LISTS / 4).min(old.len()));
        for (_, h) in old.into_iter().take(MOST_LISTS / 4) {
            drop_list(s, h, now);
        }
    }
    handle
}

/// Drops list `h` (if it is not gone already).
fn drop_list(s: &mut State, h: u64, now: u64) {
    if let Some(region) = s.spans.remove(h)
        && let Some(hs) = s.by_region.get_mut(&region)
    {
        // (The others keep their places: `current` goes by them.)
        hs.remove(h);
        if hs.live.is_empty() {
            s.by_region.remove(&region);
        }
    }
    let l = s.lists.remove(&h);
    s.life.remove(&h);
    if crate::env_flag!("SWRC_CMDSTATS") && l.is_some() {
        DROPPED.lock().unwrap().insert(h, ("limit", now, l.map_or(0, |l| l.0.iter().filter(|o| is_draw(o.kind)).count()), (0, 0)));
    }
}

/// Frees recorded lists on a thread of its own: each command owns its
/// memory, and freeing a frame's lists took the game's main thread 4% of its
/// time in Bayonetta 3 (with the state lock held, too). Too many waiting:
/// freed here.
fn free_later(lists: Vec<Arc<Vec<Op>>>) {
    static TX: std::sync::LazyLock<Option<std::sync::mpsc::SyncSender<Vec<Arc<Vec<Op>>>>>> = std::sync::LazyLock::new(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<Arc<Vec<Op>>>>(256);
        std::thread::Builder::new()
            .name("nvn-free".into())
            .spawn(move || {
                for lists in rx {
                    for l in lists {
                        // A list nobody else holds: its commands are freed
                        // here, its memory kept for a later recording.
                        if let Ok(mut v) = Arc::try_unwrap(l) {
                            v.clear();
                            recycle_ops(v);
                        }
                    }
                }
            })
            .ok()
            .map(|_| tx)
    });
    // Sent in batches: a title that reuses command memory for each object
    // (Mario Tennis Aces) frees thousands of lists a frame, and each send
    // wakes the freeing thread, which costs the title's own thread more than
    // the freeing saves. At most FREE_BATCH lists, or FREE_BATCH_OPS
    // commands, wait per thread: big lists go at once (Unicorn Overlord kept
    // 450 MB more on a Steam Deck while 64 of them waited).
    const FREE_BATCH: usize = 64;
    const FREE_BATCH_OPS: usize = 4096;
    thread_local! {
        static PENDING: std::cell::RefCell<(Vec<Arc<Vec<Op>>>, usize)> = const { std::cell::RefCell::new((Vec::new(), 0)) };
    }
    if lists.is_empty() {
        return;
    }
    let full = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        p.1 += lists.iter().map(|l| l.capacity()).sum::<usize>();
        p.0.extend(lists);
        (p.0.len() >= FREE_BATCH || p.1 >= FREE_BATCH_OPS).then(|| {
            p.1 = 0;
            std::mem::take(&mut p.0)
        })
    });
    if let Some(batch) = full
        && let Some(tx) = TX.as_ref()
    {
        let _ = tx.try_send(batch);
    }
}

/// Emptied op lists with their memory, for the next recordings: a fresh
/// list of a few thousand commands each time (megabytes a frame, faulted in
/// page by page) cost the title's own thread in Animal Crossing. At most
/// OPS_POOL_BYTES are kept.
static OPS_POOL: Mutex<Vec<Vec<Op>>> = Mutex::new(Vec::new());
const OPS_POOL_BYTES: usize = 64 << 20;

fn recycle_ops(v: Vec<Op>) {
    let bytes = |v: &Vec<Op>| v.capacity() * std::mem::size_of::<Op>();
    if v.capacity() < 64 || bytes(&v) > OPS_POOL_BYTES / 4 {
        return;
    }
    let mut p = OPS_POOL.lock().unwrap();
    if p.iter().map(bytes).sum::<usize>() + bytes(&v) <= OPS_POOL_BYTES {
        p.push(v);
    }
}

/// An empty op list with room for at least `room` commands.
fn ops_with_room(room: usize) -> Vec<Op> {
    if room >= 64 && crate::envs::ab() {
        let mut p = OPS_POOL.lock().unwrap();
        if let Some(i) = p.iter().rposition(|v| v.capacity() >= room) {
            return p.swap_remove(i);
        }
    }
    Vec::with_capacity(room)
}

/// AddCommandMemory(cmd, pool, offset, size): the lists recorded into that
/// memory before are gone (it will be written over).
fn add_command_memory(cb: u64, region: (u64, u64), size: u64) {
    let mut gone = Vec::new();
    let mut s = state().lock().unwrap();
    if let Some(old) = s.by_region.remove(&region) {
        for (h, place) in old.live {
            if size <= SMALL_COMMANDS {
                // SWRC_REWRITTEN=N: room for N (testing).
                static MOST: std::sync::LazyLock<usize> =
                    std::sync::LazyLock::new(|| crate::envs::var("SWRC_REWRITTEN").and_then(|v| v.parse().ok()).unwrap_or(MOST_REWRITTEN));
                s.remember(h, region, place, *MOST);
            }
            let l = s.lists.remove(&h);
            s.life.remove(&h);
            s.spans.remove(h);
            if crate::env_flag!("SWRC_CMDSTATS") {
                let now = PRESENTS.load(std::sync::atomic::Ordering::Relaxed);
                let draws = l.as_ref().map_or(0, |l| l.0.iter().filter(|o| is_draw(o.kind)).count());
                DROPPED.lock().unwrap().insert(h, ("reused", now, draws, region));
            }
            gone.extend(l.map(|l| l.0));
        }
    }
    drop(s);
    free_later(gone);
    let mut r = rec(cb).lock().unwrap();
    let e = r.memory.entry(cb).or_default();
    e.region = region;
    e.command_size = size;
    e.command_used = 0;
}

/// Frames presented so far.
pub(super) static PRESENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn present(c: &mut Exec, window: u64, index: u32) {
    let n = PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    // SWRC_PEEK=hexaddr:bytes (debug): those bytes of guest memory as
    // floats every 100 frames.
    if n.is_multiple_of(100)
        && let Some(v) = crate::envs::var("SWRC_PEEK")
        && let Some((a, len)) = v.split_once(':')
        && let (Ok(a), Ok(len)) = (u64::from_str_radix(a.trim_start_matches("0x"), 16), len.parse::<usize>())
    {
        let b = c.k.mem.read_vec(a, len).unwrap_or_default();
        let f: Vec<String> = b.chunks(4).map(|w| format!("{:.3}", f32::from_le_bytes(w.try_into().unwrap_or([0; 4])))).collect();
        eprintln!("[peek] f{n} {a:x}: {}", f.join(" "));
    }
    if n.is_multiple_of(300) && crate::env_flag!("SWRC_CMDSTATS") {
        use std::sync::atomic::Ordering::Relaxed;
        let v: Vec<u64> = CMDSTATS.iter().map(|a| a.swap(0, Relaxed)).collect();
        let (recording, kept, places, rewritten) = {
            let s = state().lock().unwrap();
            let places = s.by_region.values().map(|l| l.live.len()).max().unwrap_or(0);
            if called_lists_stay() {
                eprintln!("[cmdstats] frame {n}: {} lists recorded over and kept, {} waiting", s.held.len(), s.spans.over.len());
            }
            if stale_lists() > 0 {
                eprintln!("[cmdstats] frame {n}: {} command buffers with recent lists", s.recent.len());
            }
            (rec_shards().iter().map(|r| r.0.lock().unwrap().recording.len()).sum::<usize>(), s.lists.len(), places, s.rewritten.len())
        };
        eprintln!(
            "[cmdstats] frames to {n}: recorded {} lists ({} draws), submitted {} lists ({} draws); {} buffers recording now, {} lists kept, at most {} in one memory, {} old handles",
            v[0], v[1], v[2], v[3], recording, kept, places, rewritten
        );
    }
    memory_tools(c, n);
    delta_scan(c, n);
    if crate::env_flag!("SWRC_MEMLOG")
        && n.is_multiple_of(60)
        && let Some(g) = gpu()
    {
        eprintln!("[mem] frame {n}: guest mapped {} MB; {}", c.k.mem.mapped_bytes() >> 20, g.mem_report());
    }
    // SWRC_EXIT_AFTER=N: a clean exit after N frames (benchmarks, and
    // instrumented modules, which write their profile at exit).
    if crate::envs::var("SWRC_EXIT_AFTER")
        .and_then(|v| v.parse::<u64>().ok())
        .is_some_and(|max| n >= max)
    {
        eprintln!("[exit] {n} frames presented (SWRC_EXIT_AFTER)");
        std::process::exit(0);
    }
    // SWRC_PEEK=addr,addr: log the u64s there on the first frame (debugging).
    // An entry a>o1>o2 reads a, then the u64 at (value + o1), and so on;
    // SWRC_PEEK_EVERY=<frames> repeats it.
    let every: u64 = crate::envs::var("SWRC_PEEK_EVERY").and_then(|v| v.parse().ok()).unwrap_or(0);
    if (n == crate::envs::var("SWRC_PEEK_FRAME").and_then(|v| v.parse().ok()).unwrap_or(1) || (every > 0 && n % every == 0))
        && let Ok(list) = std::env::var("SWRC_PEEK")
    {
        for e in list.split(',') {
            let mut parts = e.split('>').filter_map(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok());
            let Some(a) = parts.next() else { continue };
            let mut v = c.r64(a);
            for o in parts {
                if v == 0 {
                    break;
                }
                v = c.r64(v.wrapping_add(o));
            }
            c.k.log_line(format!("[peek] f{n} {e} = 0x{v:x}"));
        }
    }
    // SWRC_SLOWFRAMES: each present more than 45 ms after the last, with what
    // the runtime spent in between (the rest is the title's own work).
    if crate::env_flag!("SWRC_SLOWFRAMES") {
        use std::sync::Mutex as M;
        type Last = (std::time::Instant, u64, u64, u64, u64, u64, u64, u64);
        static L: M<Option<Last>> = M::new(None);
        let now = std::time::Instant::now();
        let (wait, draw, poll, upload) = gpu()
            .map(|g| (g.stats.wait_us, g.stats.draw_us, g.stats.poll_us, g.stats.upload_us))
            .unwrap_or_default();
        let sub = SUBMIT_US.load(std::sync::atomic::Ordering::Relaxed);
        let pc = crate::vk::pipeline::CREATE_US.load(std::sync::atomic::Ordering::Relaxed);
        let pn = crate::vk::pipeline::CREATED.load(std::sync::atomic::Ordering::Relaxed);
        static SP: M<Vec<(&'static str, u64, u64)>> = M::new(Vec::new());
        let spans = crate::stats::spans();
        let span_text = {
            let prev = SP.lock().unwrap();
            spans
                .iter()
                .filter_map(|(n, us, c)| {
                    let (pu, pc) = prev.iter().find(|(m, _, _)| m == n).map(|(_, u, c)| (*u, *c)).unwrap_or((0, 0));
                    (us - pu >= 1000).then(|| format!("{n} {:.1} ms/{}", (us - pu) as f64 / 1000.0, c - pc))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        *SP.lock().unwrap() = spans;
        let waits = crate::threads::take_frame_waits();
        let over = crate::threads::SLEEP_OVER.swap(0, std::sync::atomic::Ordering::Relaxed);
        let relock = crate::threads::SLEEP_RELOCK.swap(0, std::sync::atomic::Ordering::Relaxed);
        let locked = std::mem::take(&mut *crate::threads::LOCKED.lock().unwrap());
        let mut l = L.lock().unwrap();
        if let Some((t, w0, d0, p0, u0, s0, pc0, pn0)) = *l {
            let ms = now.duration_since(t).as_secs_f64() * 1000.0;
            if ms > 45.0 {
                // The game's threads: blocked time this frame, longest first.
                let blocked: Vec<String> = waits
                    .iter()
                    .take(5)
                    .map(|(id, (tot, max, imm, at))| {
                        let asked = if *imm == 0x0B {
                            format!(", asked {:.1} ms", (at >> 40) as f64 / 1000.0)
                        } else {
                            String::new()
                        };
                        format!(
                            "t{id:x} {:.0} ms (longest {:.0} in svc 0x{imm:x} from {:x}{asked})",
                            *tot as f64 / 1000.0,
                            *max as f64 / 1000.0,
                            at & 0xFF_FFFF_FFFF
                        )
                    })
                    .collect();
                c.k.log_line(format!(
                    "[slowframe] frame {n}: worst sleep overshoot {:.1} ms, kernel relock {:.1} ms; kernel held {:.1} ms in all, longest {:.1} ms by {}; game threads blocked: {}",
                    over as f64 / 1000.0,
                    relock as f64 / 1000.0,
                    locked.2 as f64 / 1000.0,
                    locked.0 as f64 / 1000.0,
                    locked.1,
                    blocked.join(", ")
                ));
                c.k.log_line(format!(
                    "[slowframe] frame {n}: {ms:.1} ms; runtime: submits {:.1} (GPU waits {:.1}, draw recording {:.1}, write polls {:.1}, texture loads {:.1}); {} pipelines created in {:.1} ms; {span_text}",
                    (sub - s0) as f64 / 1000.0,
                    (wait - w0) as f64 / 1000.0,
                    (draw - d0) as f64 / 1000.0,
                    (poll - p0) as f64 / 1000.0,
                    (upload - u0) as f64 / 1000.0,
                    pn - pn0,
                    (pc - pc0) as f64 / 1000.0
                ));
            }
        }
        *l = Some((now, wait, draw, poll, upload, sub, pc, pn));
    }
    // SWRC_SLOWFRAMES: pipelines linked from libraries so far, every 120
    // frames when there are new ones.
    if crate::env_flag!("SWRC_SLOWFRAMES") && n.is_multiple_of(120) {
        use crate::vk::pipeline::library::{LIB_US, LIB_WAIT_US, LIBS, LINK_US, LINKED};
        use std::sync::atomic::Ordering::Relaxed;
        static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let (linked, libs) = (LINKED.load(Relaxed), LIBS.load(Relaxed));
        if SEEN.swap(linked + libs, Relaxed) != linked + libs {
            c.k.log_line(format!(
                "[gpl] frame {n}: {linked} pipelines linked ({:.1} ms on the GPU thread in all, {:.1} ms more waiting for libraries), {libs} shader libraries compiled ({:.1} s)",
                LINK_US.load(Relaxed) as f64 / 1000.0,
                LIB_WAIT_US.load(Relaxed) as f64 / 1000.0,
                LIB_US.load(Relaxed) as f64 / 1e6
            ));
        }
    }
    // SWRC_SLOWFRAMES: also the span totals per frame every 120 frames.
    if crate::env_flag!("SWRC_SLOWFRAMES") && n.is_multiple_of(120) {
        static PREV: std::sync::Mutex<Vec<(&'static str, u64, u64)>> = std::sync::Mutex::new(Vec::new());
        let now = crate::stats::spans();
        let mut prev = PREV.lock().unwrap();
        let text: Vec<String> = now
            .iter()
            .filter_map(|(name, us, cnt)| {
                let (pu, pc) = prev.iter().find(|(m, _, _)| m == name).map(|(_, u, c)| (*u, *c)).unwrap_or((0, 0));
                (us > &pu).then(|| format!("{name} {:.2} ms/frame ({} calls)", (us - pu) as f64 / 120_000.0, cnt - pc))
            })
            .collect();
        c.k.log_line(format!("[spans] frames {}-{n}: {}", n.saturating_sub(119), text.join(", ")));
        *prev = now;
    }
    // Frame timing: wall time and host time per 120 frames.
    {
        use std::sync::Mutex as M;
        type Mark = (std::time::Instant, u64, u64, u64, u64);
        static T: OnceLock<M<Mark>> = OnceLock::new();
        let t = T.get_or_init(|| M::new((std::time::Instant::now(), 0, 0, 0, 0)));
        let mut t = t.lock().unwrap();
        if n.is_multiple_of(120) {
            let secs = t.0.elapsed().as_secs_f64();
            let (wait, draw, poll, upload) = gpu()
                .map(|g| (g.stats.wait_us, g.stats.draw_us, g.stats.poll_us, g.stats.upload_us))
                .unwrap_or_default();
            static PU: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            static UP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let (p0, u0) = (
                PU.swap(poll, std::sync::atomic::Ordering::Relaxed),
                UP.swap(upload, std::sync::atomic::Ordering::Relaxed),
            );
            let (pres, sub) = (
                PRESENT_US.load(std::sync::atomic::Ordering::Relaxed),
                SUBMIT_US.load(std::sync::atomic::Ordering::Relaxed),
            );
            let per = |a: u64, b: u64| a.saturating_sub(b) as f64 / 120_000.0;
            c.k.log_line(format!(
                "[perf] frames {}-{n}: {:.1} fps ({:.1} ms/frame): submits {:.1} ms (GPU waits {:.1}, draw recording {:.1}, write polls {:.1}, texture loads {:.1}), present {:.1} ms",
                n - 119,
                120.0 / secs,
                secs * 1000.0 / 120.0,
                per(sub, t.3),
                per(wait, t.1),
                per(draw, t.2),
                per(poll, p0),
                per(upload, u0),
                per(pres, t.4)
            ));
            *t = (std::time::Instant::now(), wait, draw, sub, pres);
            // Two GPU threads: the second thread's share (the passes'
            // Vulkan calls), and how long submissions waited for it.
            if gpu().is_some_and(|g| g.rec.is_some()) {
                use crate::vk::record::{RECORD_NS, SYNC_WAIT_NS};
                static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
                let mut l = LAST.lock().unwrap();
                let now = (
                    RECORD_NS.load(std::sync::atomic::Ordering::Relaxed),
                    SYNC_WAIT_NS.load(std::sync::atomic::Ordering::Relaxed),
                );
                c.k.log_line(format!(
                    "[perf] recording thread: {:.1} ms/frame (submits waited {:.1} ms for it)",
                    (now.0 - l.0) as f64 / 120e6,
                    (now.1 - l.1) as f64 / 120e6
                ));
                *l = now;
            }
            if let Some(mut g) = gpu() {
                static LAST: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));
                let mut l = LAST.lock().unwrap();
                let (p, b, d) = (g.stats.passes, g.stats.barriers, g.res.draws);
                c.k.log_line(format!(
                    "[perf] per frame: {:.0} draws, {:.0} render passes, {:.0} barriers",
                    (d - l.2) as f64 / 120.0,
                    (p - l.0) as f64 / 120.0,
                    (b - l.1) as f64 / 120.0
                ));
                *l = (p, b, d);
                if crate::vk::updates::pass_log() {
                    c.k.log_line(format!("[passes] {}", g.pass_log.report(120)));
                }
                static SELF: Mutex<(u64, u64)> = Mutex::new((0, 0));
                let (now, mut l) = ((g.stats.loops, g.stats.self_copies), SELF.lock().unwrap());
                if now != *l {
                    c.k.log_line(format!(
                        "[perf] draws sampling their own target, per frame: {:.1} in place, {:.1} from a copy",
                        (now.0 - l.0) as f64 / 120.0,
                        (now.1 - l.1) as f64 / 120.0
                    ));
                    *l = now;
                }
                if let Some((tested, skipped, missed)) = g.occlusion_stats() {
                    c.k.log_line(format!(
                        "[perf] occlusion: {:.0} conditions a frame, {:.0} skipped as hidden ({missed} of them visible by then)",
                        tested as f64 / 120.0,
                        skipped as f64 / 120.0
                    ));
                }
            }
            if let Some(g) = gpu()
                && crate::env_flag!("SWRC_OPPROF")
            {
                static LAST: Mutex<(u64, u64, u64, u64, u64)> = Mutex::new((0, 0, 0, 0, 0));
                let mut l = LAST.lock().unwrap();
                let st = &g.stats;
                let now = (st.tex_checks, st.tex_check_bytes, st.tex_checks_dynamic, st.tex_changes, st.tex_unwritten);
                c.k.log_line(format!(
                    "[perf] texture checks per frame: {:.1} ({:.1} skipped, no page written; {:.2} MB hashed), {:.1} of changing textures, {:.2} changed",
                    (now.0 - l.0) as f64 / 120.0,
                    (now.4 - l.4) as f64 / 120.0,
                    (now.1 - l.1) as f64 / 120.0 / 1048576.0,
                    (now.2 - l.2) as f64 / 120.0,
                    (now.3 - l.3) as f64 / 120.0
                ));
                *l = now;
                let w: Vec<u64> = crate::vk::backend::WHY
                    .iter()
                    .map(|a| a.swap(0, std::sync::atomic::Ordering::Relaxed))
                    .collect();
                c.k.log_line(format!(
                    "[perf] texture hashes not skipped (120 frames): unknown {}, decommit {}, horizon {}, cpu {}, gpu {}; scans {:.2} ms/frame",
                    w[0],
                    w[1],
                    w[2],
                    w[3],
                    w[4],
                    crate::vk::backend::WATCH_NS.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 120e6
                ));
            }
            if let Some(p) = op_profile() {
                c.k.log_line(format!("[perf] ops over 120 frames: {p}"));
            }
            if let Some(p) = super::draw::draw_phases() {
                c.k.log_line(format!("[perf] {p}"));
            }
        }
    }
    if n.is_multiple_of(300)
        && let Some(s) = super::draw::size_stats()
    {
        c.k.log_line(format!("[sizes] draws of the last 300 frames: {s}"));
    }
    if n == 1 || n.is_power_of_two() || n.is_multiple_of(600) {
        let stats = gpu().map(|g| format!(", {} draws, {:?}", g.res.draws, g.stats)).unwrap_or_default();
        c.k.log_line(format!("[nvn] presented {n} frames{stats}"));
    }
    let _t = Timed(&PRESENT_US, std::time::Instant::now());
    // The window's present interval paces the display (2: 30 fps).
    let interval = c.r32(window + win::INTERVAL);
    c.k.system.display.interval.store(interval, std::sync::atomic::Ordering::Relaxed);
    use crate::display::{PixelFormat, Surface};
    let texture = c.r64(window + win::TEXTURES + 8 * index as u64);
    let Some(t) = c.k.mem.read_vec(texture, TEXTURE_CAPTURE).ok().as_deref().and_then(Target::from_bytes) else {
        return;
    };
    // The part of the texture the window shows (nvnWindowSetCrop): handheld,
    // Shield draws 1280x720 into the corner of its 1920x1080 textures.
    let crop = {
        let r = |i: u64| c.r32(window + win::CROP + 4 * i);
        let (x, y, mut w, mut h) = (r(0), r(1), r(2), r(3));
        // No crop set: the window shows the layer's size, 1280x720 in
        // handheld mode (what the console reports as its display). Link's
        // Awakening draws 1280x720 into the corner of 1920x1080 textures
        // without nvnWindowSetCrop (Shield and ACNH set it); on a Steam Deck
        // its picture was two thirds of the screen, in the corner.
        // Super Mario 3D World fills them handheld too (WHOLE_WINDOW).
        // Otherwise a frame that draws past that corner (Rhythm Heaven
        // Groove) is shown whole; a frame with no draws seen keeps the last
        // frame's choice.
        let whole_window = WHOLE_WINDOW.load(std::sync::atomic::Ordering::Relaxed);
        static DRAWN_WHOLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let drawn = drawn_past_corner(t.addr);
        if let Some(d) = drawn {
            if d != DRAWN_WHOLE.swap(d, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("[nvn] handheld frame drawn {} its window texture", if d { "over all of" } else { "into the 1280x720 corner of" });
            }
        }
        let drawn_whole = DRAWN_WHOLE.load(std::sync::atomic::Ordering::Relaxed);
        if w == 0 && h == 0 && crate::graphics::handheld() && !whole_window && !drawn_whole && t.width > 1280 && t.height > 720 {
            (w, h) = (1280, 720);
        }
        let whole = x == 0 && y == 0 && w == t.width && h == t.height;
        (w > 0 && h > 0 && !whole && x + w <= t.width && y + h <= t.height && t.width > 0 && t.height > 0).then(|| {
            let (tw, th) = (t.width as f32, t.height as f32);
            [x as f32 / tw, y as f32 / th, w as f32 / tw, h as f32 / th]
        })
    };
    {
        // Logged when the window texture's size or crop changes.
        static LAST: std::sync::Mutex<(u32, u32, [u32; 4])> = std::sync::Mutex::new((0, 0, [0; 4]));
        let r = |i: u64| c.r32(window + win::CROP + 4 * i);
        let now = (t.width, t.height, [r(0), r(1), r(2), r(3)]);
        let mut last = LAST.lock().unwrap();
        if *last != now {
            *last = now;
            eprintln!("[nvn] window texture {}x{}, crop {:?} (handheld {})", t.width, t.height, now.2, crate::graphics::handheld());
        }
    }
    if let Some(mut g) = gpu() {
        if crate::env_flag!("SWRC_RTLOG") {
            let i = g.get(t.addr).map(|i| (i.rendered, i.depth, i.surface.width, i.surface.height, i.surface.format));
            eprintln!("[rt] f{n} present window texture {index} at {:x} fmt {:x} {}x{}: image {i:?}", t.addr, t.format, t.width, t.height);
        }
        // SWRC_DUMP_TEXTURES=N: textures sampled for frame N + 1 (armed
        // from present N to present N + 1).
        // The live script's DUMP line arms both for the next frame.
        let live = crate::input::LIVE_DUMP.load(std::sync::atomic::Ordering::Relaxed);
        if let Some(d) = crate::envs::var("SWRC_DUMP_TEXTURES")
            .and_then(|v| v.parse::<u64>().ok())
            .or((live != 0).then_some(live))
        {
            crate::vk::dump::DUMP_TEXTURES.store(n == d, std::sync::atomic::Ordering::Relaxed);
        }
        if crate::envs::var("SWRC_DUMP_TARGETS").and_then(|v| v.parse::<u64>().ok()) == Some(n) || (live != 0 && n == live + 1) {
            let k = g.dump_targets(&mut c.k.mem, std::path::Path::new("targets"));
            let k = k + g.dump_depth(std::path::Path::new("targets"));
            c.k.log_line(format!("[nvn] frame {n}: wrote {k} render targets to targets/"));
        }
        // Rendered on the GPU: read its pixels back without waiting; the
        // frame is shown once the copy completes (finish_presents).
        if s_matches(&g, &t) {
            // Shown bigger than rendered: FSR 1 upscales it on the GPU.
            let rendered = g.get(t.addr).map(|i| i.dims(0)).unwrap_or((t.width, t.height));
            let tag = LAST_JOB.load(std::sync::atomic::Ordering::Relaxed);
            let fsr = match crate::graphics::shown_size() {
                Some((w, h)) if crop.is_none() && crate::graphics::fsr() && w > rendered.0 && h > rendered.1 && w <= 7680 && h <= 4320 => {
                    g.read_rows_fsr(t.addr, w, h, tag).unwrap_or(None)
                }
                _ => None,
            };
            if let Some(rb) = fsr {
                // RGBA8 rows, whatever the window texture's format.
                PENDING.lock().unwrap().push_back(PendingFrame {
                    n,
                    target: Target { format: 0x25, ..t },
                    readback: rb,
                    system: c.k.system.clone(),
                    crop,
                });
                return;
            }
            if crate::graphics::fxaa() {
                match g.read_rows_fxaa(t.addr, tag) {
                    Ok(Some(rb)) => {
                        // FXAA's output is RGBA8, whatever the window
                        // texture's format.
                        PENDING.lock().unwrap().push_back(PendingFrame {
                            n,
                            target: Target { format: 0x25, ..t },
                            readback: rb,
                            system: c.k.system.clone(),
                            crop,
                        });
                        return;
                    }
                    Ok(None) => {}
                    Err(e) => gpu_error(c, "FXAA present", e),
                }
            }
            // Only the part shown is read back (then it needs no crop).
            // SWRC_READBACK_WHOLE=1: all of it, cropped on the CPU.
            let part = if crate::env_flag!("SWRC_READBACK_WHOLE") { None } else { crop };
            match g.read_rows_async(t.addr, tag, part) {
                Ok(Some(rb)) => {
                    PENDING.lock().unwrap().push_back(PendingFrame {
                        n,
                        target: t,
                        readback: rb,
                        system: c.k.system.clone(),
                        crop: if part.is_some() { None } else { crop },
                    });
                    return;
                }
                Ok(None) => {}
                Err(e) => gpu_error(c, "present", e),
            }
        }
        if let Err(e) = g.download(&mut c.k.mem, t.addr) {
            gpu_error(c, "present", e);
        }
    }
    let format = match t.format {
        0x25 | 0x38 | 0x6D | 0x37 => PixelFormat::Rgba8888,
        0x99..=0x9C => PixelFormat::Bgra8888,
        f => {
            if c.k.hle.first_report(&format!("present-format:{f:x}")) {
                c.k.log_line(format!("[nvn] presenting format 0x{f:x} is not supported yet"));
            }
            return;
        }
    };
    let surface = Surface {
        width: t.width,
        height: t.height,
        pitch: if t.linear_stride != 0 {
            t.linear_stride
        } else {
            (t.width * 4).next_multiple_of(64)
        },
        format,
        block_linear: t.linear_stride == 0,
        block_height_log2: t.tile_h & 0xF,
    };
    let Ok(bytes) = c.k.mem.read_vec(t.addr, surface.byte_size()) else { return };
    let mut frame = crate::display::decode(&surface, &bytes);
    // With NVN's default lower-left window origin, row 0 of the window
    // texture is the bottom of the screen.
    let lower_left = !super::ORIGIN_UPPER_LEFT.load(std::sync::atomic::Ordering::Relaxed);
    if lower_left {
        let row = frame.width as usize * 4;
        let flipped: Vec<u8> = frame.rgba.chunks_exact(row).rev().flatten().copied().collect();
        frame.rgba = flipped;
    }
    show(c, n, crop_frame(frame, crop, lower_left));
}

/// A frame whose pixels are being read back from the GPU.
struct PendingFrame {
    n: u64,
    target: Target,
    readback: crate::vk::backend::Readback,
    system: Arc<crate::services::System>,
    /// The part shown (x, y, w, h as fractions; NVN's window origin).
    crop: Option<[f32; 4]>,
}

static PENDING: Mutex<std::collections::VecDeque<PendingFrame>> = Mutex::new(std::collections::VecDeque::new());

/// The job the GPU queue thread is running.
static LAST_JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The window texture can be shown from a GPU readback (an RGBA8/BGRA8
/// image the GPU rendered at the texture's size).
fn s_matches(g: &Backend, t: &Target) -> bool {
    g.get(t.addr)
        .is_some_and(|i| i.rendered && !i.depth && i.surface.width == t.width && i.surface.height == t.height)
        && matches!(t.format, 0x25 | 0x37 | 0x38 | 0x6D | 0x99..=0x9C)
}

/// Shows the presented frames whose readbacks have completed; true when it
/// showed one.
fn finish_presents(g: &mut Backend) -> bool {
    let mut shown = false;
    loop {
        let f = {
            let mut p = PENDING.lock().unwrap();
            match p.front() {
                Some(f) if f.readback.tag <= g.completed_tag => p.pop_front().unwrap(),
                _ => break,
            }
        };
        let t0 = std::time::Instant::now();
        let (read, rows) = g.take_staged(f.readback);
        crate::latency::mark("gpu", f.n, format_args!("copy {} us {}x{}", t0.elapsed().as_micros(), read.width, read.height));
        // Flipping and converting the frame (8 MB at 1080p) happens on the
        // present thread, off the GPU queue thread. Its size is the one it
        // was rendered at (resolution scaling).
        let flip = !super::ORIGIN_UPPER_LEFT.load(std::sync::atomic::Ordering::Relaxed);
        let target = Target {
            width: read.width,
            height: read.height,
            ..f.target
        };
        present_thread().send((f.n, target, f.system, rows, flip, f.crop)).ok();
        shown = true;
    }
    shown
}

type Presented = (u64, Target, Arc<crate::services::System>, crate::vk::backend::StagedRows, bool, Option<[f32; 4]>);

/// The thread that turns read-back frames into display frames, in order.
/// At most a few frames wait for it: each is 8 MB at 1080p, and with no
/// bound a present thread starved of CPU (a busy or paging PC) let the queue
/// grow by gigabytes until an allocation failed (Legends: Z-A, 19 GB in a
/// minute). A full queue holds the GPU queue thread back instead.
fn present_thread() -> &'static std::sync::mpsc::SyncSender<Presented> {
    static TX: OnceLock<std::sync::mpsc::SyncSender<Presented>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Presented>(4);
        std::thread::Builder::new()
            .name("swrc-present".into())
            .spawn(move || {
                let memlog = crate::env_flag!("SWRC_MEMLOG");
                for (n, target, system, staged, flip, crop) in rx {
                    let t0 = std::time::Instant::now();
                    let rows = staged.bytes();
                    let whole = rows.len() >= target.width as usize * target.height as usize * 4;
                    let frame = if !whole || copy_rows() {
                        crop_frame(frame_from_rows(&target, rows, flip), crop, flip)
                    } else {
                        convert_frame(&target, rows, flip, crop)
                    };
                    crate::vk::backend::give_back_rows(staged);
                    let t1 = std::time::Instant::now();
                    show_on(&system, n, frame);
                    // SWRC_MEMLOG: a present thread that falls behind (the
                    // queue to it holds the GPU queue thread back).
                    if memlog && t0.elapsed() > std::time::Duration::from_millis(200) {
                        eprintln!(
                            "[present] frame {n}: {} ms converting, {} ms showing",
                            (t1 - t0).as_millis(),
                            t1.elapsed().as_millis()
                        );
                    }
                }
            })
            .expect("present thread");
        tx
    })
}

/// The part of a frame (top row first) the window shows: `crop` is x, y,
/// w, h as fractions of it, from its bottom-left when `lower_left`.
pub(crate) fn crop_frame(frame: crate::display::Frame, crop: Option<[f32; 4]>, lower_left: bool) -> crate::display::Frame {
    let Some([fx, fy, fw, fh]) = crop else { return frame };
    let (w, h) = (frame.width as f32, frame.height as f32);
    let cw = ((fw * w).round() as u32).clamp(1, frame.width);
    let ch = ((fh * h).round() as u32).clamp(1, frame.height);
    let cx = ((fx * w).round() as u32).min(frame.width - cw);
    let cy = ((fy * h).round() as u32).min(frame.height - ch);
    // Rows are top first: a bottom-left crop starts that far from the bottom.
    let top = if lower_left { frame.height - cy - ch } else { cy };
    let row = frame.width as usize * 4;
    let mut rgba = Vec::with_capacity(cw as usize * ch as usize * 4);
    for y in top..top + ch {
        let start = y as usize * row + cx as usize * 4;
        rgba.extend_from_slice(&frame.rgba[start..start + cw as usize * 4]);
    }
    crate::display::Frame { width: cw, height: ch, rgba }
}

/// Read-back rows are converted (flipped, cropped, made opaque RGBA) in one
/// pass from the readback buffer into a buffer the window hands back once
/// it has shown the frame (display.rs). SWRC_PRESENT_COPY=1: the old way
/// (a copy, then the conversion, then the crop); SWRC_PRESENT_COPY=0: the
/// one pass.
///
/// Linux keeps the old way: on a Steam Deck the one pass took the present
/// thread from 13% to 3% of the game's CPU time, and the CPU then stayed at
/// 2.4 GHz instead of boosting to 3.5 (amd-pstate-epp): Mario Tennis Aces
/// unpaced went from ~95 to ~85 fps (p10 74 to 67), every thread slower.
fn copy_rows() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| match crate::envs::var("SWRC_PRESENT_COPY") {
        Some("1") => true,
        Some("0") => false,
        _ => cfg!(target_os = "linux"),
    })
}

/// A read-back window texture (`rows`, at least width x height texels) as
/// the opaque RGBA frame shown, top row first, cropped as `crop_frame`
/// does: in one pass from the readback buffer into a recycled one.
fn convert_frame(t: &Target, rows: &[u8], flip: bool, crop: Option<[f32; 4]>) -> crate::display::Frame {
    let bgra = (0x99..=0x9C).contains(&t.format);
    let (w, h) = (t.width, t.height);
    // Source rows cy..cy + ch either way (a lower-left crop counts from
    // the bottom, which is where flipped rows start).
    let (cx, cy, cw, ch) = crop.map_or((0, 0, w, h), |c| crate::vk::backend::crop_rect(w, h, c));
    let (row, out_row) = (w as usize * 4, cw as usize * 4);
    let mut rgba = crate::vk::backend::Backend::row_buffer();
    rgba.reserve_exact(out_row * ch as usize);
    let out = &mut rgba.spare_capacity_mut()[..out_row * ch as usize];
    for (i, line) in out.chunks_exact_mut(out_row).enumerate() {
        let y = if flip { cy + ch - 1 - i as u32 } else { cy + i as u32 } as usize;
        let src = &rows[y * row + cx as usize * 4..][..out_row];
        let dst = line.as_mut_ptr() as *mut u32;
        for (k, s) in src.as_chunks::<4>().0.iter().enumerate() {
            let v = u32::from_le_bytes(*s);
            // Opaque, and in RGBA order.
            let v = if bgra { (v >> 16 & 0xFF) | (v & 0xFF00) | (v & 0xFF) << 16 } else { v } | 0xFF00_0000;
            // (k < cw: within the line.)
            unsafe { dst.add(k).write_unaligned(v.to_le()) };
        }
    }
    // (All of it written above.)
    unsafe { rgba.set_len(out_row * ch as usize) };
    crate::display::Frame {
        width: cw,
        height: ch,
        rgba,
    }
}

/// A read-back window texture as an opaque RGBA frame, top row first.
fn frame_from_rows(t: &Target, rows: &[u8], flip: bool) -> crate::display::Frame {
    let bgra = (0x99..=0x9C).contains(&t.format);
    let row = t.width as usize * 4;
    let mut rgba = Vec::with_capacity(rows.len());
    // Lower-left origin: row 0 is the bottom of the screen.
    let lines: Box<dyn Iterator<Item = &[u8]>> = if flip {
        Box::new(rows.chunks_exact(row).rev())
    } else {
        Box::new(rows.chunks_exact(row))
    };
    for line in lines {
        rgba.extend_from_slice(line);
    }
    // Opaque, and in RGBA order (whole words at a time).
    if bgra {
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [px[2], px[1], px[0], 255];
        }
    } else {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    crate::display::Frame {
        width: t.width,
        height: t.height,
        rgba,
    }
}

/// Hands a finished frame to the display (and the frame dumps).
fn show(c: &mut Exec, n: u64, frame: crate::display::Frame) {
    let system = c.k.system.clone();
    show_on(&system, n, frame);
}

/// A title presenting through Vulkan (vkhle): its present is paced as
/// NVN's (`interval` vertical blanks a frame), and a live "STEP" script that
/// has run its frames holds it there. Called with the kernel lock released.
pub fn pace_foreign_present(interval: u32) {
    if crate::input::step_held(crate::input::presented()) {
        crate::input::wait_live_change();
    }
    pace(interval);
    after_unlock();
}

/// A frame such a title presented: counted, timed and shown as NVN's are.
pub fn show_foreign_frame(system: &crate::services::System, frame: crate::display::Frame) {
    let n = PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if crate::envs::var("SWRC_EXIT_AFTER").and_then(|v| v.parse::<u64>().ok()).is_some_and(|max| n >= max) {
        eprintln!("[exit] {n} frames presented (SWRC_EXIT_AFTER)");
        std::process::exit(0);
    }
    {
        static T: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        let mut t = T.lock().unwrap();
        let start = *t.get_or_insert_with(std::time::Instant::now);
        if n.is_multiple_of(120) {
            let secs = start.elapsed().as_secs_f64();
            eprintln!("[perf] frames {}-{n}: {:.1} fps ({:.1} ms/frame)", n - 119, 120.0 / secs, secs * 1000.0 / 120.0);
            *t = Some(std::time::Instant::now());
        }
    }
    if n == 1 || n.is_power_of_two() || n.is_multiple_of(600) {
        eprintln!("[vk] presented {n} frames");
    }
    show_on(system, n, frame);
}

fn show_on(system: &crate::services::System, n: u64, frame: crate::display::Frame) {
    crate::calltrace::frame(n);
    if crate::latency::on() {
        let (d, m) = crate::latency::diff(&frame.rgba, frame.width as usize, frame.height as usize);
        crate::latency::mark("conv", n, format_args!("diff {d} {m}"));
    }
    crate::input::note_presented(n);
    if let Some(held) = crate::input::scripted(n) {
        // Directions also push the left stick (games move with the stick);
        // RUP, RDOWN, RLEFT and RRIGHT push the right one (the camera).
        use crate::input::{STICK_MAX, button as b};
        let axis = |buttons: u64, plus: u64, minus: u64| {
            if buttons & plus != 0 {
                STICK_MAX
            } else if buttons & minus != 0 {
                -STICK_MAX
            } else {
                0
            }
        };
        let left = |k: u64| (axis(k, b::STICK_L_RIGHT, b::STICK_L_LEFT), axis(k, b::STICK_L_UP, b::STICK_L_DOWN));
        let right = |k: u64| (axis(k, b::STICK_R_RIGHT, b::STICK_R_LEFT), axis(k, b::STICK_R_UP, b::STICK_R_DOWN));
        for (p, buttons) in held.iter().enumerate().take(crate::input::scripted_players()) {
            system.input.set_player(p, Some((*buttons, left(*buttons), right(*buttons))));
        }
    }
    // SWRC_FRAME_HASH=1: a hash of each frame shown (how long each picture
    // of a movie stays on screen).
    if crate::env_flag!("SWRC_FRAME_HASH") {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in frame.rgba.iter().step_by(61) {
            h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
        }
        eprintln!("[framehash] {n} {h:016x}");
    }
    // Live scripted runs keep the newest frame in live.bmp (every 15th, or
    // every SWRC_LIVE_EVERY frames: bots that react to the picture).
    let every = crate::envs::var("SWRC_LIVE_EVERY").and_then(|v| v.parse::<u64>().ok()).unwrap_or(15).max(1);
    if crate::env_flag!("SWRC_PRESS_LIVE") && n.is_multiple_of(every) {
        let _ = frame.write_bmp(std::path::Path::new("live.tmp.bmp"));
        let _ = std::fs::rename("live.tmp.bmp", "live.bmp");
        let _ = std::fs::write("live_frame.txt", n.to_string());
    }
    // A live "STEP" script's last frames (the game waits in its next
    // present): their pictures.
    if crate::env_flag!("SWRC_PRESS_LIVE") && crate::input::step_held(n) {
        let _ = frame.write_bmp(std::path::Path::new("live.tmp.bmp"));
        let _ = std::fs::rename("live.tmp.bmp", "live.bmp");
        let _ = std::fs::write("live_frame.txt", n.to_string());
        let _ = std::fs::write("live_held.txt", n.to_string());
    }
    // SWRC_SCALE_AT=frame:scale changes the resolution scale at that frame
    // (testing the in-game menu's live change).
    if let Some((at, s)) = crate::envs::var("SWRC_SCALE_AT").and_then(|v| {
        let (a, b) = v.split_once(':')?;
        Some((a.parse::<u64>().ok()?, b.parse::<f32>().ok()?))
    }) && n == at
    {
        eprintln!("swrc: resolution scale {s} from frame {n}");
        crate::graphics::set_resolution_scale(s);
    }
    // SWRC_SHOT_EVERY=N saves every Nth frame as shots/frame_<n>.bmp, at
    // most SWRC_SHOT_MAX frames (default 400, about 3 GB at 1080p): a long
    // live session once filled a disk with them.
    // (The "Building shaders" strip in them as on screen: looked at every
    // frame, for its timing.)
    let bar = crate::envs::var("SWRC_SHOT_EVERY").is_some().then(crate::shaderbar::shot_view).flatten();
    if let Some(every) = crate::envs::var("SWRC_SHOT_EVERY").and_then(|v| v.parse::<u64>().ok())
        && every > 0
        && n.is_multiple_of(every)
        && n >= crate::envs::var("SWRC_SHOT_FROM").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
    {
        static SAVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let max = crate::envs::var("SWRC_SHOT_MAX").and_then(|v| v.parse::<u64>().ok()).unwrap_or(400);
        let saved = SAVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if saved < max {
            let _ = std::fs::create_dir_all("shots");
            let path = format!("shots/frame_{n:05}.bmp");
            // A message to the player is drawn by the window: shown here too.
            let message = crate::menu_ui::message_text();
            if let Some(v) = bar {
                let (w, h) = (frame.width as usize, frame.height as usize);
                let mut buf: Vec<u32> = frame.rgba.chunks_exact(4).map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])).collect();
                crate::shaderbar::draw_on(&mut buf, w, h, &v);
                let rgba = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
                let (width, height) = (frame.width, frame.height);
                let _ = crate::display::Frame { width, height, rgba }.write_bmp(std::path::Path::new(&path));
            } else if let Some(text) = message.clone().or_else(crate::menu_ui::notice) {
                let (w, h) = (frame.width as usize, frame.height as usize);
                let mut buf: Vec<u32> = frame.rgba.chunks_exact(4).map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])).collect();
                if message.is_some() {
                    crate::menu_ui::draw_message(&mut buf, w, h, &text);
                } else {
                    crate::menu_ui::draw_notice(&mut buf, w, h, &text);
                }
                let rgba = buf.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
                let (width, height) = (frame.width, frame.height);
                let _ = crate::display::Frame { width, height, rgba }.write_bmp(std::path::Path::new(&path));
            } else {
                let _ = frame.write_bmp(std::path::Path::new(&path));
            }
        } else if saved == max {
            eprintln!("swrc: {max} screenshots saved; no more (SWRC_SHOT_MAX)");
        }
    }
    system.display.present(frame);
}

#[cfg(test)]
mod span_tests {
    use super::{Places, Spans, State, drop_list};

    /// One memory recorded into for ever, its lists dropped as newer ones
    /// come: nothing is kept of those that are gone, whatever stays.
    #[test]
    fn dropped_lists_leave_nothing_behind() {
        let mut s = State::default();
        s.by_region.entry((7, 0)).or_default().push(1);
        s.spans.add(1, (7, 0), 0, 0);
        for h in 2..5000u64 {
            s.by_region.entry((7, 0)).or_default().push(h);
            s.spans.add(h, (7, 0), 0, 0);
            if h > 10 {
                drop_list(&mut s, h - 8, 0);
            }
        }
        let p = &s.by_region[&(7, 0)];
        // The first list stays all along, in its place; so do the last ones.
        assert!(p.live.len() < 16, "{}", p.live.len());
        assert_eq!((p.get(0), p.get(4998), p.get(100)), (Some(1), Some(4999), None));
    }

    #[test]
    fn places_stay_when_a_list_before_goes() {
        let mut p = Places::default();
        [10, 11, 12].into_iter().for_each(|h| p.push(h));
        p.remove(11);
        p.remove(99);
        p.push(13);
        assert_eq!([0, 1, 2, 3, 4].map(|i| p.get(i)), [Some(10), None, Some(12), Some(13), None]);
    }

    /// With the table of rewritten lists full, new ones still get in, and
    /// those the title calls by their old handles stay.
    #[test]
    fn a_full_table_of_rewritten_lists_forgets_the_unused() {
        let mut s = State::default();
        // Handle 1's memory now holds list 1_000_000.
        s.by_region.entry((7, 0)).or_default().push(1_000_000);
        s.remember(1, (7, 0), 0, 64);
        s.rewritten.get_mut(&1).unwrap().called = 5;
        for h in 2..1000 {
            s.remember(h, (7, 0x100), 0, 64);
            assert!(s.rewritten.len() <= 64);
            assert!(s.rewritten.contains_key(&h));
        }
        assert_eq!(s.current(1), 1_000_000);
        // The newest of the others are there, the oldest are not.
        assert!(s.rewritten.contains_key(&960) && !s.rewritten.contains_key(&2));
        // A handle nobody knows stays as it is.
        assert_eq!(s.current(2), 2);
    }

    #[test]
    fn lists_under_newer_ones_are_found() {
        let mut s = Spans::default();
        // One after the other in a block; the block taken again from the
        // middle; another pool; a list that recorded nothing.
        s.add(1, (7, 0), 0, 0x100);
        s.add(2, (7, 0), 0x100, 0x200);
        s.add(3, (7, 0), 0x200, 0x300);
        s.add(4, (8, 0), 0, 0x300);
        s.add(5, (7, 0x180), 0x180, 0x180);
        assert!(s.over.is_empty());
        s.add(6, (7, 0x180), 0x180, 0x240);
        s.add(7, (7, 0x240), 0x240, 0x280);
        let mut over: Vec<u64> = s.over.iter().copied().collect();
        over.sort_unstable();
        assert_eq!(over, [2, 3]);
        // Removed ones are under nothing.
        assert_eq!(s.remove(1), Some((7, 0)));
        assert_eq!(s.remove(1), None);
        s.add(8, (7, 0), 0, 0x180);
        assert_eq!(s.over.len(), 2);
        // Over several.
        s.add(9, (7, 0), 0x10, 0x250);
        let mut over: Vec<u64> = s.over.iter().copied().collect();
        over.sort_unstable();
        assert_eq!(over, [2, 3, 6, 7, 8]);
    }
}
