//! NVN draw state and draws on Vulkan.
//!
//! The ops recorded by `cmd` that feed draws (programs, buffers, textures,
//! state objects, dynamic state) update the draw state here when they
//! execute; a draw turns that state into a Vulkan pipeline, descriptors and
//! dynamic state (vk::draw).
//!
//! Coordinates: NVN's default window origin is lower left (y up) with
//! [-1, 1] clip-space depth. The viewport is flipped (negative height) and
//! scissors mirrored so rendering lands in memory exactly as on the console;
//! VK_EXT_depth_clip_control keeps NVN's depth range.

use super::cmd::Exec;
use super::cmd::{K, Op};
use super::objects::{mp, prog, tdesc};
use crate::vk::backend::Backend;
use crate::vk::draw::{Draw, Dynamic, Index, Res};
use crate::vk::pipeline::{self, Attrib, Blend, IN_UNIFORMS, Key, Kind, SEPARATE, StageInput};
use crate::vk::shader::{self, Program, Stage as ShaderStage, Translated, Translator};
use crate::vk::target::Surface;
use ash::vk;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

/// Bytes of a program object worth capturing (count + six stages).
pub const PROGRAM_CAPTURE: usize = prog::STAGES as usize + 16 * 6;

/// A translated program stage.
#[derive(Clone)]
pub struct Stage {
    pub program: Arc<Program>,
    pub spirv: Arc<Translated>,
    /// Shared: stages are cloned on every program bind.
    pub key: Arc<str>,
}

/// NVNshaderStage order: vertex, fragment, geometry, tess control, tess eval, compute.
const NVN_STAGES: usize = 6;

/// The vertex stream that feeds zeros to inputs with no attribute (NVN has
/// streams 0-15).
const ZERO_STREAM: u32 = 16;

fn nvn_stage(s: ShaderStage) -> usize {
    match s {
        ShaderStage::Vertex => 0,
        ShaderStage::Fragment => 1,
        ShaderStage::Geometry => 2,
        ShaderStage::TessControl => 3,
        ShaderStage::TessEval => 4,
        ShaderStage::Compute => 5,
    }
}

/// Image binding slots per stage. A shader finds an image's handle in the
/// driver bank after the 32 texture handles (byte 0x120 + 8 * slot), so
/// the translator's slot for it (`texture_slot`) is 32 + slot.
pub const IMAGE_SLOTS: usize = 16;

/// The image slot of a translator slot (`Kind::Image`), if it is one.
fn image_slot(slot: u32) -> Option<usize> {
    (slot as usize).checked_sub(32).filter(|s| *s < IMAGE_SLOTS)
}

/// Per NVN stage: separate texture and sampler handles by slot (at 0x168 and
/// 0x568 of the driver bank).
#[derive(Clone, PartialEq)]
pub struct Separate {
    pub textures: [[u64; 128]; NVN_STAGES],
    pub samplers: [[u64; 32]; NVN_STAGES],
}

#[derive(Clone)]
pub struct DrawState {
    /// Graphics stages.
    pub stages: Vec<Stage>,
    /// Bound graphics stages (code, control, stage bits of the bind) with no
    /// translation yet.
    waiting: Vec<(u64, u64, u32)>,
    /// The bound compute program.
    pub compute: Option<Stage>,
    /// Per NVN stage: uniform buffers (address, size) and storage buffers.
    pub ubos: [[(u64, u64); 16]; NVN_STAGES],
    pub ssbos: [[(u64, u64); 16]; NVN_STAGES],
    /// Per NVN stage: texture handles by slot.
    pub textures: [[u64; 32]; NVN_STAGES],
    /// Handles bound apart (None: the title never did).
    pub separate: Option<Arc<Separate>>,
    /// Per NVN stage: image handles (texture pool ids) by slot.
    pub images: [[u64; IMAGE_SLOTS]; NVN_STAGES],
    /// Per NVN stage and slot: the bound handle's sampler descriptor as it
    /// was when the bind was recorded (`set_sampler_snapshot`; None: off).
    pub samplers: Option<Box<[[[u8; 32]; 32]; NVN_STAGES]>>,
    pub texture_pool: (u64, u64),
    pub sampler_pool: (u64, u64),
    pub attribs: Vec<u32>,
    /// (stride, divisor)
    pub streams: Vec<(u32, u32)>,
    pub vertex_buffers: [(u64, u64); 16],
    pub blend: [u64; 8],
    pub color: u32,
    pub channel_mask: u32,
    pub depth_stencil: u64,
    pub polygon: u32,
    pub blend_color: [f32; 4],
    /// SetAlphaRef: what the alpha test (ColorState bits 12-15) compares with.
    pub alpha_ref: f32,
    /// MultisampleState byte 2: alpha to coverage.
    pub alpha_to_coverage: bool,
    /// x, y, w, h as the title gives them.
    pub viewport: Option<[f32; 4]>,
    pub depth_range: (f32, f32),
    pub polygon_offset: (f32, f32, f32),
    pub depth_bounds: Option<(f32, f32)>,
    /// reference, value (compare) mask, write mask: front, back.
    pub stencil: [(u32, u32, u32); 2],
    pub primitive_restart: bool,
    pub rasterizer_discard: bool,
    pub depth_clamp: bool,
    pub patch_size: u32,
    /// Transform feedback buffers bound (address, size).
    pub tfb_buffers: [(u64, u64); 4],
    /// While a capture is active (Begin or Resume to End or Pause): the bytes
    /// written into each buffer so far.
    pub tfb: Option<[u64; 4]>,
    /// The strides of the last capture's vertex program.
    pub tfb_strides: [u32; 4],
}

impl DrawState {
    /// The handle in texture slot `slot + j` (see `SEPARATE`: the two joined).
    fn texture_handle(&self, mem: &crate::memory::GuestMemory, ns: usize, slot: u32, j: u32) -> u64 {
        if slot & (SEPARATE | IN_UNIFORMS) == IN_UNIFORMS {
            let (bank, at) = ((slot >> 16 & 0x1F) as usize, ((slot & 0xFFFF) * 4 + j * 8) as u64);
            let Some(&(addr, size)) = bank.checked_sub(3).and_then(|i| self.ubos[ns].get(i)) else { return 0 };
            if addr == 0 || at + 8 > size {
                return 0;
            }
            return mem.read_vec(addr + at, 8).map(|b| u64_at(&b, 0)).unwrap_or(0);
        }
        if slot & SEPARATE == 0 {
            return self.textures[ns].get((slot + j) as usize).copied().unwrap_or(0);
        }
        let Some(s) = &self.separate else { return 0 };
        let texture = s.textures[ns].get((slot & 0xFF) as usize + j as usize).copied().unwrap_or(0);
        let sampler = s.samplers[ns].get((slot >> 8 & 0xFF) as usize).copied().unwrap_or(0);
        texture & 0xF_FFFF | sampler & 0xFFF0_0000
    }

    /// The handles of a table in one of the program's own uniform buffers
    /// (`IN_UNIFORMS`), 8 bytes each. A row of it can hold numbers besides
    /// the handles: a word that can't be a handle (an id outside the pools,
    /// or one of those NVN keeps for itself) gives 0, no texture.
    fn handle_table(&self, mem: &crate::memory::GuestMemory, ns: usize, slot: u32, count: u32) -> Vec<u64> {
        let (bank, at) = ((slot >> 16 & 0x1F) as usize, (slot & 0xFFFF) as u64 * 4);
        let mut out = vec![0; count as usize];
        let Some(&(addr, size)) = bank.checked_sub(3).and_then(|i| self.ubos[ns].get(i)) else { return out };
        if addr == 0 || at >= size {
            return out;
        }
        let bytes = mem.read_vec(addr + at, (count as u64 * 8).min(size - at) as usize / 8 * 8).unwrap_or_default();
        for (h, b) in out.iter_mut().zip(bytes.as_chunks::<8>().0) {
            *h = plausible_handle(u64::from_le_bytes(*b), self.texture_pool.1, self.sampler_pool.1);
        }
        out
    }

    /// The driver bank of a stage: its texture handles.
    fn c2(&self, ns: usize) -> Vec<u8> {
        let mut c2 = vec![0u8; 0x800];
        let mut put = |at: usize, handles: &[u64]| {
            for (i, t) in handles.iter().enumerate() {
                c2[at + 8 * i..at + 8 + 8 * i].copy_from_slice(&t.to_le_bytes());
            }
        };
        put(0x20, &self.textures[ns]);
        if let Some(s) = &self.separate {
            put(0x168, &s.textures[ns]);
            put(0x568, &s.samplers[ns]);
        }
        c2
    }

    /// BindSeparate{Texture,Sampler}s: `handles` from slot `first` on.
    fn bind_separate(&mut self, sampler: bool, ns: usize, first: usize, handles: impl Iterator<Item = u64>) {
        let s = Arc::make_mut(self.separate.get_or_insert_with(|| {
            Arc::new(Separate {
                textures: [[0; 128]; NVN_STAGES],
                samplers: [[0; 32]; NVN_STAGES],
            })
        }));
        let list = if sampler { s.samplers.get_mut(ns).map(|l| &mut l[..]) } else { s.textures.get_mut(ns).map(|l| &mut l[..]) };
        for (slot, h) in list.into_iter().flatten().skip(first).zip(handles) {
            *slot = h;
        }
    }
}

impl Default for DrawState {
    fn default() -> Self {
        DrawState {
            stages: Vec::new(),
            waiting: Vec::new(),
            compute: None,
            ubos: [[(0, 0); 16]; NVN_STAGES],
            ssbos: [[(0, 0); 16]; NVN_STAGES],
            textures: [[0; 32]; NVN_STAGES],
            separate: None,
            images: [[0; IMAGE_SLOTS]; NVN_STAGES],
            samplers: None,
            texture_pool: (0, 0),
            sampler_pool: (0, 0),
            attribs: Vec::new(),
            streams: Vec::new(),
            vertex_buffers: [(0, 0); 16],
            // The state objects' defaults.
            blend: [2 << 3 | 1 << 10 | 2 << 17 | 1 << 24 | 1 << 31 | 1 << 34; 8],
            color: 3 << 8 | 8 << 12,
            channel_mask: 0xFFFF_FFFF,
            depth_stencil: 0,
            polygon: 1 << 2 | 2 << 3,
            blend_color: [0.0; 4],
            alpha_ref: 0.0,
            alpha_to_coverage: false,
            viewport: None,
            depth_range: (0.0, 1.0),
            polygon_offset: (0.0, 0.0, 0.0),
            depth_bounds: None,
            stencil: [(0, 0xFF, 0xFF); 2],
            primitive_restart: false,
            rasterizer_discard: false,
            depth_clamp: false,
            patch_size: 3,
            tfb_buffers: [(0, 0); 4],
            tfb: None,
            tfb_strides: [0; 4],
        }
    }
}

struct Shaders {
    translator: Translator,
    /// (code address, control address) -> translated stage.
    stages: crate::fasthash::FastMap<(u64, u64), Option<Stage>>,
    /// Stages that failed, with a hash of their control section then: read
    /// again once it changes (Smash binds shaders before loading them).
    failed: crate::fasthash::FastMap<(u64, u64), u64>,
    /// Variants translated for the bound state (integer attributes or outputs).
    variants: HashMap<String, Option<Stage>>,
    /// (stage key, extra fields as JSON) -> variant: found without hashing
    /// the program again (variant_key reads all of its code).
    by_stage: HashMap<(Arc<str>, String), Option<Stage>>,
}

/// A cheap key for job fields: {"attr"|"fout": {location: type}}, and others
/// ("alpha_test": [function, reference], "uflt": targets) by their value.
fn extra_key(extra: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut k = String::new();
    for (name, v) in extra {
        k.push_str(name);
        if let Some(m) = v.as_object() {
            for (loc, t) in m {
                k.push_str(loc);
                k.push(t.as_str().and_then(|t| t.chars().next()).unwrap_or('?'));
            }
        } else {
            k.push_str(&v.to_string());
        }
        k.push(';');
    }
    k
}

thread_local! {
    /// The last `variant` was None because it is still being translated.
    static VARIANT_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `s` translated with `extra` job fields (cached).
fn variant(c: &mut Exec, s: &Stage, extra: serde_json::Map<String, serde_json::Value>) -> Option<Stage> {
    let fast = (s.key.clone(), extra_key(&extra));
    if let Some(v) = shaders().lock().unwrap().by_stage.get(&fast) {
        return v.clone();
    }
    let (v, pending) = variant_slow(c, s, extra);
    VARIANT_PENDING.with(|p| p.set(pending));
    if !pending {
        shaders().lock().unwrap().by_stage.insert(fast, v.clone());
    }
    v
}

/// A stage translated with `extra` if that translation can be had now
/// (`s` itself for none): None while it is translated in the background.
fn ready_variant(c: &mut Exec, s: &Stage, extra: serde_json::Map<String, serde_json::Value>) -> Option<Stage> {
    if extra.is_empty() {
        return Some(s.clone());
    }
    let v = variant(c, s, extra);
    VARIANT_PENDING.with(|p| p.set(false));
    v
}

/// Draws drawn with stand-ins (`standins_on`), for SWRC_SLOWFRAMES.
pub static STANDINS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether a pixel shader's translation for an unsigned float target (its
/// "uflt" variant: negative and NaN results stored as 0, as on Maxwell)
/// that is not ready yet, or whose pipeline is still compiling, is stood
/// in for by its translation without that field: the same picture but for
/// those values, drawn now instead of skipped until the variant is ready.
/// Skipped, a thing seen for the first time was missing, or only part of
/// it drawn, for a few frames (100-300 ms on a Steam Deck: Animal
/// Crossing's message bottle on the beach showed something else first).
/// SWRC_NO_STANDINS=1: skipped as before.
fn standins_on() -> bool {
    !crate::env_flag!("SWRC_NO_STANDINS")
}

/// The variant, and whether it is still being translated (not cached then).
fn variant_slow(c: &mut Exec, s: &Stage, extra: serde_json::Map<String, serde_json::Value>) -> (Option<Stage>, bool) {
    let key = Translator::variant_key(&s.program, &extra);
    if let Some(v) = shaders().lock().unwrap().variants.get(&key) {
        return (v.clone(), false);
    }
    let r = shaders().lock().unwrap().translator.translate_with(&s.program, &extra);
    let v = match r {
        Err(e) if e == crate::vk::shader::PENDING => return (None, true),
        Ok(t) => Some(Stage {
            program: s.program.clone(),
            spirv: t,
            key: key.as_str().into(),
        }),
        Err(e) => {
            c.k.log_line(format!("[nvn] shader variant {key}: {e}"));
            None
        }
    };
    shaders().lock().unwrap().variants.insert(key, v.clone());
    (v, false)
}

fn shaders() -> &'static Mutex<Shaders> {
    static S: OnceLock<Mutex<Shaders>> = OnceLock::new();
    S.get_or_init(|| {
        let dir = std::env::var_os("SWRC_SHADER_CACHE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("shader_cache"));
        Mutex::new(Shaders {
            translator: Translator::new(&dir),
            stages: Default::default(),
            failed: Default::default(),
            variants: HashMap::new(),
            by_stage: HashMap::new(),
        })
    })
}

pub fn state() -> &'static Mutex<DrawState> {
    static S: OnceLock<Mutex<DrawState>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn report(c: &mut Exec, key: &str, msg: impl FnOnce() -> String) {
    if c.k.hle.first_report(key) {
        let m = msg();
        c.k.log_line(m);
    }
}

/// The most shader code a program is read with (one of Smash's declares
/// 10 MB; the bogus lengths are hundreds of MB and up).
const MAX_CODE: usize = 64 << 20;

/// Control sections as nvnProgramSetShaders saw them, by a tagged handle
/// the program keeps in place of the address. NVN reads them there and the
/// title may free them after (Smash does: read at bind time they were other
/// data, and its fighters and stages drew nothing).
const CONTROL_TAG: u64 = 0xC0DE_0000_0000_0000;
static CONTROLS: std::sync::LazyLock<Mutex<HashMap<u64, Arc<Vec<u8>>>>> = std::sync::LazyLock::new(Default::default);

/// Keeps a control section; returns its handle (from its contents).
pub fn keep_control(bytes: Vec<u8>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    let id = CONTROL_TAG | (h.finish() & 0xFFFF_FFFF_FFFF);
    CONTROLS.lock().unwrap().entry(id).or_insert_with(|| Arc::new(bytes));
    id
}

/// A stage's control section: kept at SetShaders, else read from memory.
fn control_bytes(c: &mut Exec, control: u64) -> Result<Vec<u8>, String> {
    if control & 0xFFFF_0000_0000_0000 == CONTROL_TAG {
        return CONTROLS.lock().unwrap().get(&control).map(|b| b.to_vec()).ok_or_else(|| format!("control section {control:x} not kept"));
    }
    c.k.mem.read_vec(control, shader::CONTROL_SIZE).map_err(|e| format!("control section at 0x{control:x}: 0x{e:x}"))
}

/// `v` if it can be a texture handle (texture id in the low 20 bits, sampler
/// id in the next 12) for pools of these sizes (0: not known), else 0. NVN
/// keeps the first 256 ids of each pool.
fn plausible_handle(v: u64, textures: u64, samplers: u64) -> u64 {
    let (tex, smp) = (v & 0xF_FFFF, v >> 20 & 0xFFF);
    let fits = |id: u64, count: u64| id >= 256 && (count == 0 || id < count);
    if v >> 32 == 0 && fits(tex, textures) && fits(smp, samplers) { v } else { 0 }
}

/// Reads and translates the stage at (code, control).
fn stage(c: &mut Exec, code: u64, control: u64, compute: bool) -> Option<Stage> {
    let ctl_hash = |c: &mut Exec| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        control_bytes(c, control).ok().hash(&mut h);
        h.finish()
    };
    let failed = {
        let sh = shaders().lock().unwrap();
        match sh.stages.get(&(code, control)) {
            Some(Some(s)) => return Some(s.clone()),
            Some(None) => sh.failed.get(&(code, control)).copied(),
            None => None,
        }
    };
    if let Some(h) = failed {
        if ctl_hash(c) == h {
            return None;
        }
    }
    let result = (|| {
        let ctl = control_bytes(c, control)?;
        let len = u32::from_le_bytes(ctl[0x704..0x708].try_into().unwrap()) as usize;
        // Real programs are mostly tens of KB. A control section that isn't one
        // (Smash binds some before their data is there) gave lengths up to
        // gigabytes, and with the memory mapped they were copied: 5 GB of
        // the PC's in seconds at a match start.
        if len > MAX_CODE {
            return Err(format!("code length 0x{len:x} (not a program)"));
        }
        let bytes = c.k.mem.read_vec(code, len).map_err(|e| format!("code at 0x{code:x}: 0x{e:x}"))?;
        let p = Program::parse_as(&ctl, &bytes, compute.then_some(ShaderStage::Compute))?;
        let t = shaders().lock().unwrap().translator.translate(&p)?;
        let key: Arc<str> = p.key().into();
        Ok::<_, String>(Stage {
            program: Arc::new(p),
            spirv: t,
            key,
        })
    })();
    let s = match result {
        // Translating in the background: asked again on the next bind.
        Err(e) if e == crate::vk::shader::PENDING => return None,
        Ok(s) => {
            for n in &s.spirv.notes {
                let n = n.clone();
                let k = s.key.clone();
                report(c, &format!("shader-note:{n}"), || format!("[nvn] shader {k}: {n}"));
            }
            Some(s)
        }
        Err(e) => {
            c.k.log_line(format!("[nvn] shader at 0x{code:x}: {e}"));
            None
        }
    };
    let h = if s.is_none() { Some(ctl_hash(c)) } else { None };
    let mut sh = shaders().lock().unwrap();
    match h {
        Some(h) => sh.failed.insert((code, control), h),
        None => sh.failed.remove(&(code, control)),
    };
    sh.stages.insert((code, control), s.clone());
    drop(sh);
    s
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0)
}
/// NVNbufferRange.size at `o` (the range's start): a u64 in 64-bit programs;
/// in 32-bit ones a size_t (u32) followed by 4 bytes of padding the game may
/// leave as garbage.
fn range_size(d: &[u8], o: usize) -> u64 {
    if crate::abi32::is_32bit() { u32_at(d, o + 8) as u64 } else { u64_at(d, o + 8) }
}

fn u64_at(d: &[u8], o: usize) -> u64 {
    d.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).unwrap_or(0)
}
fn f32_at(d: &[u8], o: usize) -> f32 {
    f32::from_bits(u32_at(d, o))
}

/// Sampler descriptors are read when a texture bind is recorded, not when
/// its draws run (quirks.rs: Super Mario Odyssey).
static SAMPLER_SNAPSHOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The sampler pool last set in a command buffer being recorded.
static RECORD_SAMPLER_POOL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A title registers a sampler again, with other settings, for each use of
/// it (one sampler object serving several passes of a frame, and the next
/// frame's): the descriptor a draw meant is the one in the pool when its
/// texture was bound. Read when the draw runs, on the GPU thread, it may be
/// a later use's by then.
pub fn set_sampler_snapshot(on: bool) {
    SAMPLER_SNAPSHOT.store(on, Ordering::Relaxed);
}

fn sampler_snapshot() -> bool {
    SAMPLER_SNAPSHOT.load(Ordering::Relaxed)
}

/// The sampler descriptor `handle` selects, as the pool holds it now.
fn sampler_now(c: &impl crate::hle::CallArgs, handle: u64) -> [u8; 32] {
    let pool = RECORD_SAMPLER_POOL.load(Ordering::Relaxed);
    let mut d = [0u8; 32];
    if pool != 0 {
        d.copy_from_slice(&c.read_vec(pool + ((handle >> 20) & 0xFFF) * 32, 32));
    }
    d
}

/// What to copy when a draw-state command is recorded (None: not one).
pub fn capture(c: &impl crate::hle::CallArgs, name: &str) -> Option<super::cmd::OpData> {
    let read = |a: u64, n: usize| if a == 0 { smallvec::smallvec![0u8; n] } else { c.read_small(a, n) };
    let n = |i: usize| (c.arg(i) as usize).min(64);
    Some(match name {
        "nvnCommandBufferBindProgram" => read(c.arg(1), PROGRAM_CAPTURE),
        "nvnCommandBufferBindVertexAttribState" => read(c.arg(2), 4 * n(1)),
        "nvnCommandBufferBindVertexStreamState" => read(c.arg(2), 8 * n(1)),
        "nvnCommandBufferBindVertexBuffers" => read(c.arg(3), 16 * n(2)),
        "nvnCommandBufferBindTransformFeedbackBuffers" => read(c.arg(3), 16 * n(2)),
        "nvnCommandBufferBindUniformBuffers" | "nvnCommandBufferBindStorageBuffers" => read(c.arg(4), 16 * n(3)),
        "nvnCommandBufferBindTexture" if sampler_snapshot() => super::cmd::OpData::from_slice(&sampler_now(c, c.arg(3))),
        "nvnCommandBufferBindTextures" if sampler_snapshot() => {
            let mut d = read(c.arg(4), 8 * n(3));
            for i in 0..n(3) {
                let s = sampler_now(c, u64_at(&d, 8 * i));
                d.extend_from_slice(&s);
            }
            d
        }
        "nvnCommandBufferBindTextures"
        | "nvnCommandBufferBindImages"
        | "nvnCommandBufferBindSeparateTextures"
        | "nvnCommandBufferBindSeparateSamplers" => read(c.arg(4), 8 * n(3)),
        "nvnCommandBufferBindBlendState" | "nvnCommandBufferBindDepthStencilState" => read(c.arg(1), 8),
        "nvnCommandBufferBindChannelMaskState" | "nvnCommandBufferBindColorState" | "nvnCommandBufferBindPolygonState" => read(c.arg(1), 4),
        "nvnCommandBufferBindMultisampleState" => read(c.arg(1), 0x18),
        "nvnCommandBufferSetBlendColor" => read(c.arg(1), 16),
        "nvnCommandBufferSetDepthRanges" => read(c.arg(3), 8 * n(2)),
        // Set{Texture,Sampler}Pool(cmd, pool): {memory pool, offset, count} -> {base, count}
        "nvnCommandBufferSetTexturePool" | "nvnCommandBufferSetSamplerPool" => {
            let p = c.arg(1);
            if p == 0 {
                smallvec::smallvec![0; 16]
            } else {
                let base = c.r64(c.r64(p) + mp::MEM) + c.r64(p + 8);
                if name == "nvnCommandBufferSetSamplerPool" {
                    RECORD_SAMPLER_POOL.store(base, Ordering::Relaxed);
                }
                super::cmd::OpData::from_slice(&[base.to_le_bytes(), c.r64(p + 0x10).to_le_bytes()].concat())
            }
        }
        _ => return None,
    })
}

/// A float vertex input the game gave no attribute reads (0, 0, 0, 1), the
/// value the GPU gives one, and not all zeros (quirks.rs).
static MISSING_INPUT_W_ONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_missing_input_w_one(on: bool) {
    MISSING_INPUT_W_ONE.store(on, Ordering::Relaxed);
}

/// SWRC_INDIRECTLOG: the instance counts of the previous frame's indirect
/// draws once more, a frame later, when the compute shaders that write them
/// have run: how many were read too early, as 0 or as another number.
fn indirect_log_late(c: &Exec, at: u64, instances: u32) {
    static LAST: std::sync::Mutex<(u64, Vec<(u64, u32)>)> = std::sync::Mutex::new((0, Vec::new()));
    let frame = super::cmd::PRESENTS.load(Ordering::Relaxed) as u64;
    let mut l = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if l.0 != frame {
        let mut n = [0u32; 5];
        for &(a, was) in &l.1 {
            let now = u32_at(&c.k.mem.read_vec(a + 4, 4).unwrap_or_default(), 0);
            n[match (was, now) {
                (0, 0) => 0,
                (0, _) => 1,
                (_, 0) => 2,
                _ if was == now => 3,
                _ => 4,
            }] += 1;
        }
        eprintln!("[indirect] late: frame {} read again in {frame}: still 0: {}, 0 was wrong: {}, now 0: {}, same: {}, other: {}", l.0, n[0], n[1], n[2], n[3], n[4]);
        *l = (frame, Vec::new());
    }
    l.1.push((at, instances));
}

/// Executes a draw-state op or a draw; false when `op` is not one.
/// Whether `execute` needs the back end for `k` (draws and dispatches); the
/// other commands only change the bound state.
pub fn uses_backend(k: K) -> bool {
    matches!(
        k,
        K::DrawArrays
            | K::DrawArraysInstanced
            | K::DrawElements
            | K::DrawElementsBaseVertex
            | K::DrawElementsInstanced
            | K::DrawElementsIndirect
            | K::MultiDrawElementsIndirectCount
            | K::DrawTransformFeedback
            | K::DispatchCompute
            | K::DispatchComputeIndirect
    )
}

pub fn execute(c: &mut Exec, op: &Op, mut g: Option<&mut Backend>) -> bool {
    if crate::env_flag!("SWRC_NODRAW") {
        return false;
    }
    let d = &op.data;
    let x = op.x;
    let mut s = state().lock().unwrap();
    // A draw into a table waits for its program too (bound before the
    // targets, it was left to the background translators).
    if matches!(
        op.kind,
        K::DrawArrays | K::DrawArraysInstanced | K::DrawElements | K::DrawElementsBaseVertex | K::DrawElementsInstanced
    ) && !s.waiting.is_empty()
        && pipeline::table_bound()
    {
        let waiting = std::mem::take(&mut s.waiting);
        drop(s);
        let got: Vec<Stage> = waiting.iter().filter_map(|w| stage(c, w.0, w.1, false)).collect();
        s = state().lock().unwrap();
        for g in got.into_iter().filter(|g| g.program.stage != ShaderStage::Compute) {
            s.stages.retain(|o| o.program.stage != g.program.stage);
            s.stages.push(g);
        }
    }
    match op.kind {
        // BindProgram(cmd, program, stage bits)
        K::BindProgram => {
            let n = u32_at(d, 4).min(6) as usize;
            drop(s);
            if crate::env_flag!("SWRC_PROGLOG") {
                let entries: Vec<(u64, u64)> = (0..6)
                    .map(|i| (u64_at(d, prog::STAGES as usize + 16 * i), u64_at(d, prog::STAGES as usize + 16 * i + 8)))
                    .collect();
                eprintln!("[program] count {n} stage bits {:x} entries {entries:x?}", x[2]);
            }
            let mut stages = Vec::new();
            let mut waiting = Vec::new();
            for i in 0..n {
                let o = prog::STAGES as usize + 16 * i;
                let (code, control) = (u64_at(d, o), u64_at(d, o + 8));
                if code != 0
                    && control != 0
                {
                    match stage(c, code, control, x[2] as u32 == 1 << nvn_stage(ShaderStage::Compute)) {
                        Some(st) => stages.push(st),
                        None => waiting.push((code, control, x[2] as u32)),
                    }
                }
            }
            if stages.is_empty() {
                let entries: Vec<(u64, u64)> = (0..6)
                    .map(|i| (u64_at(d, prog::STAGES as usize + 16 * i), u64_at(d, prog::STAGES as usize + 16 * i + 8)))
                    .collect();
                let key = format!("empty-bind:{n}:{:x}:{:x}", entries[0].0, entries[0].1);
                report(c, &key, || format!("[nvn] program bind gave no stages: count {n}, bits {:x}, entries {entries:x?}", x[2]));
            }
            // Only the stages in the stage bits change (NVN_SHADER_STAGE_*_BIT:
            // vertex 1, fragment 2, geometry 4, tess control 8, tess eval 16,
            // compute 32): titles bind vertex and fragment programs separately.
            let bits = x[2] as u32;
            let bit = |s: ShaderStage| 1u32 << nvn_stage(s);
            // A compute-only bind that gave no compute stage (once per program).
            if bits == bit(ShaderStage::Compute) && !stages.iter().any(|s| s.program.stage == ShaderStage::Compute) {
                let got: Vec<String> = stages.iter().map(|s| format!("{:?} {}", s.program.stage, s.key)).collect();
                let entry = u64_at(d, prog::STAGES as usize);
                report(c, &format!("compute-bind:{entry:x}"), || {
                    format!("[nvn] compute program at 0x{entry:x} gave no compute stage: {got:?}")
                });
            }
            let mut st = state().lock().unwrap();
            if bits & bit(ShaderStage::Compute) != 0 {
                st.compute = stages.iter().find(|s| s.program.stage == ShaderStage::Compute).cloned();
            }
            st.stages.retain(|s| bits & bit(s.program.stage) == 0);
            // What an earlier bind still waits for stays, unless this one
            // replaces its stages.
            st.waiting.retain(|w| w.2 & bits == 0);
            if bits != bit(ShaderStage::Compute) {
                st.waiting.extend(waiting);
            }
            st.stages.extend(
                stages
                    .into_iter()
                    .filter(|s| s.program.stage != ShaderStage::Compute && bits & bit(s.program.stage) != 0),
            );
        }
        // (In place: a new list per bind was an allocation per draw.)
        K::BindVertexAttribState => {
            s.attribs.clear();
            s.attribs.extend(d.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)));
        }
        K::BindVertexStreamState => {
            s.streams.clear();
            s.streams.extend(d.as_chunks::<8>().0.iter().map(|b| (u32_at(b, 0), u32_at(b, 4))));
        }
        // BindVertexBuffer(cmd, index, address, size)
        K::BindVertexBuffer => {
            if let Some(v) = s.vertex_buffers.get_mut(x[1] as usize) {
                *v = (x[2], x[3]);
            }
        }
        K::BindVertexBuffers => {
            for (i, r) in d.as_chunks::<16>().0.iter().enumerate() {
                if let Some(v) = s.vertex_buffers.get_mut(x[1] as usize + i) {
                    *v = (u64_at(r, 0), range_size(r, 0));
                }
            }
        }
        // Bind{Uniform,Storage}Buffer(cmd, stage, index, address, size)
        K::BindUniformBuffer | K::BindStorageBuffer => {
            if crate::env_flag!("SWRC_BINDLOG") && op.kind == K::BindUniformBuffer {
                eprintln!("[bind] ubo stage {} index {} @{:x}+{:x}", x[1], x[2], x[3], x[4]);
            }
            let list = if op.kind == K::BindUniformBuffer { &mut s.ubos } else { &mut s.ssbos };
            if let Some(b) = list.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize)) {
                *b = (x[3], x[4]);
                // (Where the next draw copies it.)
                if op.kind == K::BindUniformBuffer && crate::vk::copies_guest() && x[3] < crate::memory::RESERVED {
                    crate::memory::prefetch(c.k.mem.host_base().wrapping_add(x[3] as usize), x[4] as usize);
                }
            }
        }
        K::BindUniformBuffers | K::BindStorageBuffers => {
            if crate::env_flag!("SWRC_BINDLOG") && op.kind == K::BindUniformBuffers {
                eprintln!("[bind] ubos stage {} first {} count {}", x[1], x[2], d.len() / 16);
            }
            let list = if op.kind == K::BindUniformBuffers { &mut s.ubos } else { &mut s.ssbos };
            for (i, r) in d.as_chunks::<16>().0.iter().enumerate() {
                if let Some(b) = list.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize + i)) {
                    *b = (u64_at(r, 0), range_size(r, 0));
                }
            }
        }
        // BindImage(cmd, stage, index, handle) / BindImages(cmd, stage,
        // first, count, handles): image handles are texture pool ids.
        K::BindImage => {
            if crate::env_flag!("SWRC_BINDLOG") {
                eprintln!("[bind] image stage {} slot {} handle {:x}", x[1], x[2], x[3]);
            }
            if let Some(i) = s.images.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize)) {
                *i = x[3];
            }
        }
        K::BindImages => {
            for (i, h) in d.as_chunks::<8>().0.iter().enumerate() {
                if crate::env_flag!("SWRC_BINDLOG") {
                    eprintln!("[bind] image stage {} slot {} handle {:x}", x[1], x[2] as usize + i, u64::from_le_bytes(*h));
                }
                if let Some(t) = s.images.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize + i)) {
                    *t = u64::from_le_bytes(*h);
                }
            }
        }
        // BindTexture(cmd, stage, index, handle)
        K::BindTexture => {
            if let Some(t) = s.textures.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize)) {
                *t = x[3];
                if let Ok(snap) = <[u8; 32]>::try_from(&d[..]) {
                    s.samplers.get_or_insert_with(Default::default)[x[1] as usize][x[2] as usize] = snap;
                }
            }
        }
        K::BindTextures => {
            // The handles, then (sampler snapshots on) a descriptor each.
            let count = (x[3] as usize).min(64).min(d.len() / 8);
            let (handles, snaps) = d.split_at(8 * count);
            for (i, h) in handles.as_chunks::<8>().0.iter().enumerate() {
                if let Some(t) = s.textures.get_mut(x[1] as usize).and_then(|l| l.get_mut(x[2] as usize + i)) {
                    *t = u64::from_le_bytes(*h);
                    if let Some(snap) = snaps.get(32 * i..32 * i + 32) {
                        s.samplers.get_or_insert_with(Default::default)[x[1] as usize][x[2] as usize + i] = snap.try_into().unwrap();
                    }
                }
            }
        }
        // BindSeparate{Texture,Sampler}(cmd, stage, index, handle), and the
        // plural (cmd, stage, first, count, handles).
        K::BindSeparateTexture | K::BindSeparateSampler => {
            s.bind_separate(op.kind == K::BindSeparateSampler, x[1] as usize, x[2] as usize, std::iter::once(x[3]));
        }
        K::BindSeparateTextures | K::BindSeparateSamplers => {
            let handles = d.as_chunks::<8>().0.iter().map(|h| u64::from_le_bytes(*h));
            s.bind_separate(op.kind == K::BindSeparateSamplers, x[1] as usize, x[2] as usize, handles);
        }
        K::SetTexturePool => s.texture_pool = (u64_at(d, 0), u64_at(d, 8)),
        K::SetSamplerPool => s.sampler_pool = (u64_at(d, 0), u64_at(d, 8)),
        K::BindBlendState => {
            let v = u64_at(d, 0);
            s.blend[(v & 7) as usize] = v;
        }
        K::BindColorState => s.color = u32_at(d, 0),
        K::BindChannelMaskState => s.channel_mask = u32_at(d, 0),
        K::BindDepthStencilState => s.depth_stencil = u64_at(d, 0),
        K::BindPolygonState => s.polygon = u32_at(d, 0),
        K::SetBlendColor => s.blend_color = std::array::from_fn(|i| f32_at(d, 4 * i)),
        // SetViewport(cmd, x, y, w, h) / SetViewports(cmd, first, count, values)
        // SetViewport(cmd, int x, int y, int w, int h): integers (Animal
        // Crossing's call sites; reading the float registers gave every draw
        // a 0x0 viewport). The float registers only if the integers are all 0.
        K::SetViewport => {
            let ints = [x[1] as i32, x[2] as i32, x[3] as i32, x[4] as i32];
            s.viewport = Some(if ints[2] > 0 && ints[3] > 0 || op.f[2] <= 0.0 {
                ints.map(|v| v as f32)
            } else {
                [op.f[0], op.f[1], op.f[2], op.f[3]]
            });
        }
        K::SetViewports => {
            if x[1] == 0 && x[2] > 0 {
                s.viewport = Some(std::array::from_fn(|i| f32_at(d, 4 * i)));
            }
        }
        K::SetDepthRange => s.depth_range = (op.f[0], op.f[1]),
        K::SetDepthRanges => {
            if x[1] == 0 && x[2] > 0 {
                s.depth_range = (f32_at(d, 0), f32_at(d, 4));
            }
        }
        // SetPolygonOffsetClamp(cmd, factor, units, clamp)
        K::SetPolygonOffsetClamp => s.polygon_offset = (op.f[0], op.f[1], op.f[2]),
        // SetDepthBounds(cmd, enable, min, max)
        K::SetDepthBounds => s.depth_bounds = (x[1] & 0xFF != 0).then_some((op.f[0], op.f[1])),
        // SetStencil{Ref,ValueMask,Mask}(cmd, faces, value)
        K::SetStencilRef | K::SetStencilValueMask | K::SetStencilMask => {
            for (f, e) in s.stencil.iter_mut().enumerate() {
                if x[1] & (1 << f) != 0 {
                    let v = x[2] as u32 & 0xFF;
                    match op.kind {
                        K::SetStencilRef => e.0 = v,
                        K::SetStencilValueMask => e.1 = v,
                        _ => e.2 = v,
                    }
                }
            }
        }
        K::SetPrimitiveRestart => s.primitive_restart = x[1] & 0xFF != 0,
        K::SetRasterizerDiscard => s.rasterizer_discard = x[1] & 0xFF != 0,
        K::SetDepthClamp => s.depth_clamp = x[1] & 0xFF != 0,
        K::SetPatchSize => s.patch_size = x[1] as u32,
        // Accepted, not modelled yet.
        K::BindMultisampleState => s.alpha_to_coverage = d.get(2).is_some_and(|b| *b != 0),
        // Conservative rasterisation (enable and dilation) is not done: a
        // draw covers the pixels whose centres it covers.
        K::SetLineWidth
        | K::SetPointSize
        | K::SetSampleMask
        | K::SetConservativeRasterEnable
        | K::SetConservativeRasterDilate
        | K::SaveZCullData
        | K::RestoreZCullData
        | K::SetShaderScratchMemory => {}
        // SetAlphaRef(cmd, float reference)
        K::SetAlphaRef => {
            static SEEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
            s.alpha_ref = alpha_reference(&mut SEEN.lock().unwrap(), op.f[0]);
        }
        // DispatchCompute(cmd, groups x, y, z)
        K::DispatchCompute => {
            // GPU execution runs on one thread: the state is borrowed, not copied.
            let st = &*s;
            let groups = [x[1] as u32, x[2] as u32, x[3] as u32];
            if let Some(g) = g.as_deref_mut()
                && groups.iter().all(|n| *n > 0)
                && !crate::env_flag!("SWRC_NOCOMPUTE")
                && let Err(e) = dispatch(c, g, st, groups, None)
            {
                report(c, &format!("dispatch:{e}"), || format!("[nvn] compute dispatch skipped: {e}"));
            }
        }
        // (Per game until others that use it are tested: not executed there,
        // as before.)
        K::DispatchComputeIndirect if !crate::vk::gpu_copies() => return false,
        // DispatchComputeIndirect(cmd, address of the group counts)
        K::DispatchComputeIndirect => {
            let st = &*s;
            let a = c.k.mem.read_vec(x[1], 12).unwrap_or_else(|_| vec![0; 12]);
            let groups = [u32_at(&a, 0), u32_at(&a, 4), u32_at(&a, 8)];
            if let Some(g) = g.as_deref_mut()
                && !crate::env_flag!("SWRC_NOCOMPUTE")
                && let Err(e) = dispatch(c, g, st, groups, Some(x[1]))
            {
                skip_log("dispatch", &e, st, || format!("groups {groups:?}"));
                report(c, &format!("dispatch:{e}"), || format!("[nvn] compute dispatch skipped: {e}"));
            }
        }
        // DrawArrays(cmd, mode, first, count)
        K::DrawArrays => {
            // GPU execution runs on one thread: the state is borrowed, not copied.
            let st = &*s;
            draw(c, g.as_deref_mut(), st, x[1] as u32, None, x[3] as u32, x[2] as u32, 0, 1, 0);
            after_draw(&mut s, op, g);
        }
        // DrawArraysInstanced(cmd, mode, first, count, base instance, instances)
        K::DrawArraysInstanced => {
            // GPU execution runs on one thread: the state is borrowed, not copied.
            let st = &*s;
            draw(c, g.as_deref_mut(), st, x[1] as u32, None, x[3] as u32, x[2] as u32, 0, x[5] as u32, x[4] as u32);
            after_draw(&mut s, op, g);
        }
        // DrawElements(cmd, mode, type, count, address) / ...BaseVertex(..., base vertex)
        K::DrawElements | K::DrawElementsBaseVertex => {
            let base = if op.name.ends_with("BaseVertex") { x[5] as i32 } else { 0 };
            // GPU execution runs on one thread: the state is borrowed, not copied.
            let st = &*s;
            draw(c, g.as_deref_mut(), st, x[1] as u32, Some((x[4], x[2] as u32)), x[3] as u32, 0, base, 1, 0);
            after_draw(&mut s, op, g);
        }
        // DrawElementsInstanced(cmd, mode, type, count, address, base vertex, base instance, instances)
        K::DrawElementsInstanced => {
            // GPU execution runs on one thread: the state is borrowed, not copied.
            let st = &*s;
            draw(
                c,
                g.as_deref_mut(),
                st,
                x[1] as u32,
                Some((x[4], x[2] as u32)),
                x[3] as u32,
                0,
                x[5] as i32,
                x[7] as u32,
                x[6] as u32,
            );
            after_draw(&mut s, op, g);
        }
        // DrawElementsIndirect(cmd, mode, index type, index buffer, indirect
        // buffer): {count, instances, first index, base vertex, base
        // instance} read from the indirect buffer now (Pokemon Violet's
        // world). A compute shader writing them in the same submission is
        // seen a frame late, or not at all, unless vk::gpu_indirect is on.
        K::DrawElementsIndirect => {
            let st = &*s;
            elements_indirect(c, g.as_deref_mut(), st, x[1], x[2], x[3], x[4]);
        }
        // MultiDrawElementsIndirectCount(cmd, mode, index type, index buffer,
        // indirect buffer, parameter buffer (the draw count), max draws,
        // stride): Bayonetta 3's scene (its GPU culling writes the count and
        // the arguments). The count is read when the command runs, as the
        // arguments are (see DrawElementsIndirect). Per game (with
        // gpu_indirect) until others that use it are tested.
        K::MultiDrawElementsIndirectCount if !crate::vk::gpu_indirect() => return false,
        K::MultiDrawElementsIndirectCount => {
            let n = c.k.mem.read_u32(x[5]).unwrap_or(0).min(x[6] as u32);
            let stride = if x[7] == 0 { 20 } else { x[7] };
            if crate::env_flag!("SWRC_INDIRECTLOG") {
                eprintln!("[indirect] multi frame {} count {n} (max {}) at 0x{:x} stride {stride}", super::cmd::PRESENTS.load(Ordering::Relaxed), x[6], x[4]);
            }
            let st = &*s;
            // The count too is written by a compute shader just before (a
            // pass that leaves out what is hidden): read here, most of the
            // figure in Bayonetta 3's items menu was missing, other parts in
            // each frame. The GPU reads it when it draws.
            if x[2] != 0 && x[1] <= 6 && x[6] > 0 && stride % 4 == 0 && !crate::env_flag!("SWRC_NO_GPU_COUNT") && let Some(g) = g.as_deref_mut() {
                let max = (x[6] as u32).min(4096);
                // The indices the draws use, from their arguments as they
                // are now (the index buffer's size, where it is copied).
                let args = c.k.mem.read_vec(x[4], (max as usize - 1) * stride as usize + 20).unwrap_or_default();
                let used = args.chunks(stride as usize).filter(|a| a.len() >= 12).map(|a| u32_at(a, 0).saturating_add(u32_at(a, 8))).max().unwrap_or(0);
                g.next_indirect = Some((x[4], 0));
                g.next_multi = Some((x[5], max, stride as u32));
                draw(c, Some(&mut *g), st, x[1] as u32, Some((x[3], x[2] as u32)), used.clamp(3, 1 << 24), 0, 0, 1, 0);
                // (A draw that was skipped leaves them.)
                g.next_indirect = None;
                g.next_multi = None;
                return true;
            }
            for i in 0..n as u64 {
                elements_indirect(c, g.as_deref_mut(), st, x[1], x[2], x[3], x[4] + i * stride);
            }
        }
        // Transform feedback is emulated only for the games that turn it on
        // (quirks.rs); for the others these stay recorded but not executed.
        K::BindTransformFeedbackBuffer
        | K::BindTransformFeedbackBuffers
        | K::BeginTransformFeedback
        | K::EndTransformFeedback
        | K::PauseTransformFeedback
        | K::ResumeTransformFeedback
        | K::DrawTransformFeedback
            if !crate::vk::shader::feedback() =>
        {
            return false;
        }
        // BindTransformFeedbackBuffer(cmd, index, address, size)
        K::BindTransformFeedbackBuffer => {
            if let Some(b) = s.tfb_buffers.get_mut(x[1] as usize) {
                *b = (x[2], x[3]);
            }
        }
        // BindTransformFeedbackBuffers(cmd, first, count, const NVNbufferRange *)
        K::BindTransformFeedbackBuffers => {
            for i in 0..x[2] as usize {
                if let Some(b) = s.tfb_buffers.get_mut(x[1] as usize + i) {
                    *b = (u64_at(d, 16 * i), range_size(d, 16 * i));
                }
            }
        }
        // BeginTransformFeedback(cmd, control buffer address)
        K::BeginTransformFeedback => s.tfb = Some([0; 4]),
        // {End,Pause}TransformFeedback(cmd, control buffer): what was written
        // is kept in the title's (opaque, 32-byte) control buffer, in our own
        // form: four u32 byte counts, then four u32 strides.
        K::EndTransformFeedback | K::PauseTransformFeedback => {
            if let Some(o) = s.tfb.take()
                && x[1] != 0
            {
                let mut b = Vec::with_capacity(32);
                o.iter().for_each(|v| b.extend((*v as u32).to_le_bytes()));
                s.tfb_strides.iter().for_each(|v| b.extend(v.to_le_bytes()));
                let _ = c.k.mem.write(x[1], &b);
            }
        }
        // ResumeTransformFeedback(cmd, control buffer)
        K::ResumeTransformFeedback => {
            let b = if x[1] != 0 { c.k.mem.read_vec(x[1], 16).unwrap_or_default() } else { Vec::new() };
            s.tfb = Some(std::array::from_fn(|i| u32_at(&b, 4 * i) as u64));
        }
        // DrawTransformFeedback(cmd, mode, control buffer): the vertices the
        // capture saved there.
        K::DrawTransformFeedback => {
            let b = if x[2] != 0 { c.k.mem.read_vec(x[2], 32).unwrap_or_default() } else { Vec::new() };
            let (bytes, stride) = (u32_at(&b, 0), u32_at(&b, 16));
            let count = if stride > 0 { bytes / stride } else { 0 };
            let st = &*s;
            draw(c, g.as_deref_mut(), st, x[1] as u32, None, count, 0, 0, 1, 0);
        }
        _ => return false,
    }
    true
}

/// After a draw: a capture's vertices advance its buffers' offsets, and
/// draws after it may read them (as vertex streams) in the same submission.
fn after_draw(s: &mut DrawState, op: &Op, g: Option<&mut Backend>) {
    let x = op.x;
    if s.tfb.is_none() {
        return;
    }
    let Some(strides) = capture_strides(s) else { return };
    let (count, instances) = match op.kind {
        K::DrawArraysInstanced => (x[3], x[5]),
        K::DrawElementsInstanced => (x[3], x[7]),
        _ => (x[3], 1),
    };
    s.tfb_strides = strides;
    let runs = capture_runs() && s.rasterizer_discard;
    if let Some(o) = s.tfb.as_mut() {
        for i in 0..4 {
            let n = count * instances * strides[i] as u64;
            if runs && s.tfb_buffers[i].0 != 0 && n != 0 {
                CAPTURED.lock().unwrap().push((s.tfb_buffers[i].0 + o[i], n));
                CAPTURES_WAIT.store(true, Ordering::Relaxed);
            }
            o[i] += n;
        }
    }
    if runs {
        return;
    }
    if let Some(g) = g {
        g.end_rendering();
        g.barrier();
    }
}

/// Whether captures in a row share one barrier (`set_capture_runs`).
static CAPTURE_RUNS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Memory captured since the last barrier (address, size), and whether there
/// is any.
static CAPTURED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
static CAPTURES_WAIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Titles that skin many characters with one capture after another: the
/// render pass ended and the GPU went idle after each. With this, a barrier
/// comes before the first command that could see what a run of them wrote
/// (`sync_captures`), also when that is the next capture.
pub fn set_capture_runs(on: bool) {
    CAPTURE_RUNS.store(on, Ordering::Relaxed);
}

fn capture_runs() -> bool {
    CAPTURE_RUNS.load(Ordering::Relaxed)
}

/// Before `op` is executed: the barrier after the captures so far, unless
/// `op` only sets state or is a capture that has nothing to do with them.
pub fn sync_captures(op: &Op) {
    if !CAPTURES_WAIT.load(Ordering::Relaxed) {
        return;
    }
    let wait = match op.kind {
        // (The commands of a called list come here one by one.)
        K::CallCommands
        | K::CopyCommands
        | K::BindDeferred
        | K::Barrier
        | K::BindProgram
        | K::BindVertexBuffer
        | K::BindVertexBuffers
        | K::BindVertexAttribState
        | K::BindVertexStreamState
        | K::BindUniformBuffer
        | K::BindUniformBuffers
        | K::BindStorageBuffer
        | K::BindStorageBuffers
        | K::BindTransformFeedbackBuffer
        | K::BindTransformFeedbackBuffers
        | K::BeginTransformFeedback
        | K::EndTransformFeedback
        | K::PauseTransformFeedback
        | K::ResumeTransformFeedback
        | K::BindTexture
        | K::BindTextures
        | K::BindBlendState
        | K::BindChannelMaskState
        | K::BindColorState
        | K::BindDepthStencilState
        | K::BindMultisampleState
        | K::BindPolygonState
        | K::SetAlphaRef
        | K::SetBlendColor
        | K::SetConservativeRasterDilate
        | K::SetConservativeRasterEnable
        | K::SetDepthBounds
        | K::SetDepthClamp
        | K::SetDepthRange
        | K::SetDepthRanges
        | K::SetLineWidth
        | K::SetPatchSize
        | K::SetPointSize
        | K::SetPolygonOffsetClamp
        | K::SetPrimitiveRestart
        | K::SetRasterizerDiscard
        | K::SetSampleMask
        | K::SetScissor
        | K::SetScissors
        | K::SetStencilMask
        | K::SetStencilRef
        | K::SetStencilValueMask
        | K::SetViewport
        | K::SetViewports => false,
        K::DrawArrays | K::DrawArraysInstanced | K::DrawElements | K::DrawElementsBaseVertex | K::DrawElementsInstanced => {
            let s = state().lock().unwrap();
            let done = CAPTURED.lock().unwrap();
            !(s.rasterizer_discard && s.tfb.is_some() && capture_strides(&s).is_some()) || touches(&s, op, &done)
        }
        _ => true,
    };
    if wait {
        if crate::env_flag!("SWRC_CAPTURELOG") {
            eprintln!("[capture] {} captured ranges, then {}", CAPTURED.lock().unwrap().len(), op.name);
        }
        CAPTURES_WAIT.store(false, Ordering::Relaxed);
        CAPTURED.lock().unwrap().clear();
        if let Some(mut g) = super::cmd::gpu() {
            g.end_rendering();
            g.barrier();
        }
    }
}

/// Whether the capture `op` reads or writes any of `done`.
fn touches(s: &DrawState, op: &Op, done: &[(u64, u64)]) -> bool {
    let hit = |&(a, n): &(u64, u64)| a != 0 && done.iter().any(|&(b, m)| a < b + m && b < a + n);
    let index = match op.kind {
        K::DrawArrays | K::DrawArraysInstanced => (0, 0),
        _ => (op.x[4], op.x[3] * 4),
    };
    // What it writes: from the offset reached to the end of the buffer.
    let out = |i: usize| s.tfb.map_or((0, 0), |o| (s.tfb_buffers[i].0 + o[i], s.tfb_buffers[i].1.saturating_sub(o[i])));
    let streams = s.attribs.iter().filter(|a| bits(**a as u64, 0, 8) != 0).filter_map(|a| s.vertex_buffers.get(bits(*a as u64, 27, 5) as usize));
    streams.chain(&s.ubos[0]).chain(&s.ssbos[0]).any(hit) || hit(&index) || (0..4).any(|i| s.tfb_buffers[i].0 != 0 && hit(&out(i)))
}

/// The transform feedback strides of the bound vertex program, when its
/// translation captures outputs.
fn capture_strides(st: &DrawState) -> Option<[u32; 4]> {
    let v = st.stages.iter().find(|s| s.program.stage == ShaderStage::Vertex)?;
    if v.spirv.tfe_base < 0 {
        return None;
    }
    v.program.tfb_layout().map(|l| l.0)
}

/// Ryujinx's support buffer fields for emulated transform feedback: each
/// buffer's write position in words (TfeOffset, +0x550) and the vertices per
/// instance (TfeVertexCount, +0x560). With no capture active the positions
/// lie past any buffer, so the shader's stores are dropped (robust buffer
/// access) instead of landing in whatever is bound.
fn feedback_support(support: &[u8], st: &DrawState, count: u32) -> Arc<[u8]> {
    let mut b = support.to_vec();
    b.resize(b.len().max(0x570), 0);
    for i in 0..4 {
        let words = match st.tfb {
            Some(o) if st.tfb_buffers[i].0 != 0 => (o[i] / 4) as u32,
            _ => 0x4000_0000,
        };
        b[0x550 + 4 * i..0x554 + 4 * i].copy_from_slice(&words.to_le_bytes());
        b[0x560 + 4 * i..0x564 + 4 * i].copy_from_slice(&count.to_le_bytes());
    }
    b.into()
}

/// The Vulkan vertex format of an NVN vertex format, and whether the
/// shader sees it as an integer.
fn vertex_format(f: u32) -> Option<(vk::Format, bool)> {
    use vk::Format as F;
    let scaled = match f {
        0x51 => F::R8_USCALED,
        0x52 => F::R8_SSCALED,
        0x53 => F::R16_USCALED,
        0x54 => F::R16_SSCALED,
        0x55 => F::R32_UINT,
        0x56 => F::R32_SINT,
        0x57 => F::R8G8_USCALED,
        0x58 => F::R8G8_SSCALED,
        0x59 => F::R16G16_USCALED,
        0x5A => F::R16G16_SSCALED,
        0x5B => F::R32G32_UINT,
        0x5C => F::R32G32_SINT,
        0x5D => F::R8G8B8_USCALED,
        0x5E => F::R8G8B8_SSCALED,
        0x5F => F::R16G16B16_USCALED,
        0x60 => F::R16G16B16_SSCALED,
        0x61 => F::R32G32B32_UINT,
        0x62 => F::R32G32B32_SINT,
        0x63 => F::R8G8B8A8_USCALED,
        0x64 => F::R8G8B8A8_SSCALED,
        0x65 => F::R16G16B16A16_USCALED,
        0x66 => F::R16G16B16A16_SSCALED,
        0x67 => F::R32G32B32A32_UINT,
        0x68 => F::R32G32B32A32_SINT,
        0x69 => F::A2B10G10R10_SNORM_PACK32,
        0x6A => F::A2B10G10R10_SINT_PACK32,
        0x6B => F::A2B10G10R10_USCALED_PACK32,
        0x6C => F::A2B10G10R10_SSCALED_PACK32,
        0x19 => F::R8G8B8_UNORM,
        0x1A => F::R8G8B8_SNORM,
        0x1B => F::R8G8B8_UINT,
        0x1C => F::R8G8B8_SINT,
        0x1D => F::R16G16B16_SFLOAT,
        0x1E => F::R16G16B16_UNORM,
        0x1F => F::R16G16B16_SNORM,
        0x20 => F::R16G16B16_UINT,
        0x21 => F::R16G16B16_SINT,
        0x22 => F::R32G32B32_SFLOAT,
        0x23 => F::R32G32B32_UINT,
        0x24 => F::R32G32B32_SINT,
        _ => {
            let (vf, _) = crate::vk::target::vk_format(f)?;
            let int = matches!(
                f,
                0x03 | 0x04 | 0x08 | 0x09 | 0x0B | 0x0C | 0x0F | 0x10 | 0x14 | 0x15 | 0x17 | 0x18 | 0x27 | 0x28 | 0x2C | 0x2D | 0x2F | 0x30 | 0x3E
            );
            return Some((vf, int));
        }
    };
    let int = matches!(f, 0x1B | 0x1C | 0x20 | 0x21 | 0x23 | 0x24 | 0x6A);
    Some((scaled, int))
}

fn topology(mode: u32) -> Option<(vk::PrimitiveTopology, u32)> {
    use vk::PrimitiveTopology as T;
    Some(match mode {
        0 => (T::POINT_LIST, 0),
        1 => (T::LINE_LIST, 1),
        2 | 3 => (T::LINE_STRIP, 1),
        4 | 7 => (T::TRIANGLE_LIST, 2),
        5 | 8 => (T::TRIANGLE_STRIP, 2),
        6 | 9 => (T::TRIANGLE_FAN, 2),
        10 => (T::LINE_LIST_WITH_ADJACENCY, 1),
        11 => (T::LINE_STRIP_WITH_ADJACENCY, 1),
        12 => (T::TRIANGLE_LIST_WITH_ADJACENCY, 2),
        13 => (T::TRIANGLE_STRIP_WITH_ADJACENCY, 2),
        14 => (T::PATCH_LIST, 3),
        _ => return None,
    })
}

fn bits(v: u64, lo: u32, w: u32) -> u32 {
    ((v >> lo) & ((1 << w) - 1)) as u32
}

/// Whether the last depth-writing draw tested GREATER or GREATER_OR_EQUAL
/// (reversed depth): where a depth-EQUAL pass is loosened (draw()).
static REVERSED_DEPTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Loosened depth-EQUAL follows REVERSED_DEPTH (quirks.rs: Scarlet/Violet);
/// otherwise it is always LESS_OR_EQUAL, as the games that worked had it.
static FOLLOW_DEPTH_DIRECTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn follow_depth_direction() {
    FOLLOW_DEPTH_DIRECTION.store(true, Ordering::Relaxed);
}

/// Depth EQUAL stays EQUAL (quirks.rs: Sword/Shield).
static EXACT_EQUAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn exact_depth_equal() {
    EXACT_EQUAL.store(true, Ordering::Relaxed);
}

fn compare(f: u32) -> vk::CompareOp {
    vk::CompareOp::from_raw(f.clamp(1, 8) as i32 - 1)
}

fn stencil_op(o: u32) -> vk::StencilOp {
    vk::StencilOp::from_raw(o.clamp(1, 8) as i32 - 1)
}

/// The image a bound image handle (a texture pool id) selects.
fn image_res(c: &Exec, st: &DrawState, handle: Option<u64>) -> Res {
    match handle.filter(|h| *h != 0).and_then(|h| texture(c, st, h & 0xF_FFFF, None)) {
        Some((surface, _, _, swizzle)) => Res::Image {
            surface,
            level: swizzle & !0xFFFF,
        },
        None => Res::Null,
    }
}

/// The surface and sampler a texture handle selects, its target, and how it
/// is seen: the component swizzle, bit 15 for stencil, and a view of some of
/// the levels: the first in bits 16-19 and how many in bits 20-24 (0: all),
/// and of the layers: bits 32-41 and 42-51.
fn texture(c: &Exec, st: &DrawState, handle: u64, snapshot: Option<[u8; 32]>) -> Option<(Surface, [u8; 32], u32, u64)> {
    let (tex, smp) = (handle & 0xF_FFFF, (handle >> 20) & 0xFFF);
    let (tpool, tcount) = st.texture_pool;
    let (spool, _) = st.sampler_pool;
    if tpool == 0 || (tcount != 0 && tex >= tcount) {
        return None;
    }
    let mut d = [0u8; 32];
    c.k.mem.read(tpool + tex * 32, &mut d).ok()?;
    let addr = u64_at(&d, tdesc::ADDR as usize);
    if addr == 0 {
        return None;
    }
    let format = u32::from(u16::from_le_bytes([d[tdesc::FORMAT as usize], d[tdesc::FORMAT as usize + 1]]));
    let flags = u16::from_le_bytes([d[tdesc::LINEAR as usize], d[tdesc::LINEAR as usize + 1]]);
    let linear = flags & 1 != 0;
    // The swizzle's 12 bits, and bit 15 for a stencil view (target.rs view_as).
    let mut swizzle = u64::from(flags >> 4 | (flags & 2) << 14);
    let mut depth = u32_at(&d, tdesc::DEPTH as usize);
    let mut levels = d[tdesc::LEVELS as usize] as u32;
    if crate::vk::view_levels() && !linear {
        let (base, all) = (d[tdesc::BASE_LEVEL as usize] as u32 & 15, d[tdesc::BASE_LEVEL as usize] as u32 >> 4);
        if all != 0 && base < all && (base, levels) != (0, all) {
            swizzle |= u64::from(base << 16 | levels.clamp(1, all - base) << 20);
            levels = all;
        }
        swizzle |= u64::from(depth >> 12) << 32;
        depth &= 0xFFF;
    }
    // STRIDE: the linear pitch, or the layer size / 512 (block linear).
    let stride_field = u32_at(&d, tdesc::STRIDE as usize);
    let surface = Surface::texture(
        addr,
        u32_at(&d, tdesc::WIDTH as usize),
        u32_at(&d, tdesc::HEIGHT as usize),
        format,
        d[tdesc::TILE_H as usize] as u32,
        if linear { stride_field } else { 0 },
        d[tdesc::TARGET as usize] as u32,
        levels,
        depth,
        if linear { 0 } else { stride_field as u64 * 512 },
    );
    let mut sampler = [0u8; 32];
    // (All zero: no pool was set when the bind was recorded, or nothing is
    // registered there: read now, as without snapshots.)
    if let Some(snap) = snapshot.filter(|s| s != &[0u8; 32]) {
        sampler = snap;
    } else if spool != 0 && c.k.mem.read(spool + smp * 32, &mut sampler).is_err() {
        sampler = [0u8; 32];
    }
    Some((surface, sampler, d[tdesc::TARGET as usize] as u32, swizzle))
}

/// SWRC_SIZESTATS=1: draws by viewport and target size (what resolution a
/// title draws its scene at, and how far it lowers it).
static SIZES: Mutex<std::collections::BTreeMap<(u32, u32, u32, u32), u64>> = Mutex::new(std::collections::BTreeMap::new());

/// The sizes most drawn at since the last call.
pub fn size_stats() -> Option<String> {
    let m = std::mem::take(&mut *SIZES.lock().unwrap());
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    let all: u64 = v.iter().map(|x| x.1).sum();
    (all > 0).then(|| {
        v.iter()
            .take(6)
            .map(|((vw, vh, w, h), n)| format!("{vw}x{vh} in {w}x{h} {}%", n * 100 / all))
            .collect::<Vec<_>>()
            .join(", ")
    })
}

/// Ryujinx's support buffer: render scales of 1 and the viewport size.
/// Ryujinx's support buffer: the viewport (in guest pixels) and the
/// render scales: `scales[0]` the bound targets' (fragment coordinates are
/// divided by it), then one per texture of the stage, in the order of its
/// texture bindings (texel fetches are multiplied by them; negative in
/// fragment shaders for a texture at the targets' scale).
fn support_buffer(w: f32, h: f32, scales: &[f32]) -> Vec<u8> {
    let mut b = vec![0u8; 0x570];
    let put = |b: &mut [u8], o: usize, v: f32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut b, 0x90, 2.0 / w.max(1.0));
    put(&mut b, 0x94, 2.0 / h.max(1.0));
    put(&mut b, 0xA0, w);
    put(&mut b, 0xA4, h);
    put(&mut b, 0xA8, 1.0);
    for i in 0..73 {
        put(&mut b, 0xC0 + 16 * i, scales.get(i).copied().unwrap_or(1.0));
    }
    b
}

/// The render scales of a stage's support buffer (see `support_buffer`).
fn stage_scales(g: &Backend, p: &crate::vk::pipeline::Pipeline, stage: ShaderStage, resources: &[Res], target: f32, out: &mut Vec<f32>) {
    out.clear();
    out.push(target);
    let mut offset = 0;
    for b in &p.bindings {
        let n = b.count as usize;
        let r = resources.get(offset..offset + n).unwrap_or_default();
        offset += n;
        if b.stage != stage || !matches!(b.kind, Kind::Texture { .. }) {
            continue;
        }
        if !g.scaled {
            out.push(1.0);
            continue;
        }
        let scale = match r.first() {
            Some(Res::Texture { surface, .. }) if b.count == 1 => g
                .get(surface.addr)
                .filter(|i| i.surface == *surface || i.surface.same_texels(surface) || i.surface.same_layer(surface))
                .map_or(1.0, |i| i.scale),
            _ => 1.0,
        };
        out.push(if scale != 1.0 && stage == ShaderStage::Fragment && (scale - target).abs() < 1e-3 {
            -scale
        } else {
            scale
        });
    }
}

/// One indexed indirect draw: {count, instances, first index, base vertex,
/// base instance} at `at` (DrawElementsIndirect, and each draw of a
/// MultiDrawElementsIndirectCount).
#[allow(clippy::too_many_arguments)]
fn elements_indirect(c: &mut Exec, mut g: Option<&mut Backend>, st: &DrawState, mode: u64, ty: u64, index: u64, at: u64) {
    let a = c.k.mem.read_vec(at, 20).unwrap_or_default();
    let (count, instances, first, base, base_instance) = (u32_at(&a, 0), u32_at(&a, 4), u32_at(&a, 8), u32_at(&a, 12) as i32, u32_at(&a, 16));
    let size = match ty {
        0 => 1,
        1 => 2,
        _ => 4,
    };
    if crate::env_flag!("SWRC_INDIRECTLOG") {
        eprintln!(
            "[indirect] frame {} mode {} type {} count {count} instances {instances} first {first} base {base} base instance {base_instance} at 0x{:x}",
            super::cmd::PRESENTS.load(Ordering::Relaxed),
            mode,
            ty,
            at
        );
        indirect_log_late(c, at, instances);
    }
    // A count made by a compute shader is read by the GPU (but 8-bit
    // indices may be converted).
    let on_gpu = (crate::vk::gpu_indirect_all() || crate::vk::gpu_indirect() && first == 0 && base_instance == 0) && ty != 0 && mode <= 6;
    if count > 0 && (instances > 0 || on_gpu) {
        if on_gpu && let Some(g) = g.as_deref_mut() {
            g.next_indirect = Some((at, first));
        }
        draw(
            c,
            g.as_deref_mut(),
            st,
            mode as u32,
            Some((index + first as u64 * size, ty as u32)),
            count,
            0,
            base,
            instances.max(1),
            base_instance,
        );
        // (A draw that was skipped leaves them.)
        if let Some(g) = g.as_deref_mut() {
            g.next_indirect = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw(
    c: &mut Exec,
    g: Option<&mut Backend>,
    st: &DrawState,
    mode: u32,
    index: Option<(u64, u32)>,
    count: u32,
    first: u32,
    base_vertex: i32,
    instances: u32,
    base_instance: u32,
) {
    // SWRC_DRAWLOG_SIZE=WxH: every draw into targets of that size, any frame.
    let by_size = drawlog_size().is_some_and(|v| {
        g.as_ref()
            .and_then(|g| g.target_extent())
            .is_some_and(|e| v == format!("{}x{}", e.width, e.height))
    });
    if by_size || drawlog_now() {
        eprintln!(
            "[drawcall] frame {} mode {mode} count {count} first {first} inst {instances} idx {index:?} gpu {} extent {:?} rts {:x?} stages {:?}",
            super::cmd::PRESENTS.load(Ordering::Relaxed),
            g.is_some(),
            g.as_ref().and_then(|g| g.target_extent()),
            g.as_ref().map(|g| { let (c, d) = g.targets(); (c.to_vec(), d) }),
            st.stages.iter().map(|s| (s.program.stage, s.key.clone())).collect::<Vec<_>>()
        );
    }
    // SWRC_BATCHES=1: when each instanced draw (indices x instances) comes
    // into the picture and goes.
    if instances > 1 && crate::env_flag!("SWRC_BATCHES") {
        static SEEN: std::sync::Mutex<std::collections::BTreeMap<(u32, u32), u64>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let now = super::cmd::PRESENTS.load(Ordering::Relaxed);
        static CHECKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if CHECKED.swap(now, Ordering::Relaxed) != now {
            for (b, last) in seen.iter().filter(|(_, l)| **l + 4 == now) {
                eprintln!("[batch] {} x {} gone after frame {last}", b.0, b.1);
            }
        }
        let last = seen.insert((count, instances), now).unwrap_or(0);
        if last == 0 || now > last + 3 {
            eprintln!("[batch] {count} x {instances} frame {now} (last {last}) vertices {:x?} constants {:x?}", st.vertex_buffers[0], st.ubos[0]);
        }
    }
    let Some(g) = g else { return };
    if count == 0 || instances == 0 {
        return;
    }
    let r = draw_on(c, g, st, mode, index, count, first, base_vertex, instances, base_instance);
    // SWRC_DUMP_AFTER=<shader key part>: in a DRAWLOG frame, every target
    // written to targets_after/<n>/ right after each draw with that shader
    // (debugging; reads back mid-frame).
    if drawlog_now()
        && let Some(k) = crate::envs::var("SWRC_DUMP_AFTER")
        && let Some(hit) = st.stages.iter().find(|s| k.split(',').any(|k| s.key.contains(k)))
    {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::path::PathBuf::from(format!("targets_after/{n}"));
        if let Ok(mut l) = crate::vk::dump::DUMP_BOUND.lock() {
            let (cs, d) = g.targets();
            *l = cs.iter().flatten().copied().chain(d).collect();
        }
        let k = g.dump_targets(&mut c.k.mem, &dir) + g.dump_depth(&dir);
        // Its uniform buffers too (ubo_s<stage>_<slot>.bin, at most 64 KB each).
        for (si, stage) in st.ubos.iter().enumerate() {
            for (slot, &(addr, size)) in stage.iter().enumerate() {
                if addr != 0 && size != 0 {
                    let mut buf = vec![0u8; (size as usize).min(0x10000)];
                    match c.k.mem.read(addr, &mut buf) {
                        Ok(_) => { let _ = std::fs::write(dir.join(format!("ubo_s{si}_{slot}.bin")), &buf); }
                        Err(e) => eprintln!("[dump-after] ubo s{si} slot {slot} at {addr:#x}: {e:?}"),
                    }
                }
            }
        }
        eprintln!("[dump-after] {n}: {} {k} targets ({r:?}) rts {:x?}", hit.key, { let (c, d) = g.targets(); (c.to_vec(), d) });
    }
    if let Err(e) = r {
        skip_log("draw", &e, st, || {
            let feedback = if st.tfb.is_some() { " into transform feedback" } else { "" };
            format!("count {count} inst {instances}{feedback} extent {:?}", g.target_extent())
        });
        if e != crate::vk::shader::PENDING && e != crate::vk::pipeline::PENDING {
            report(c, &format!("draw:{e}"), || format!("[nvn] draw skipped: {e}"));
        }
    }
}

/// SWRC_SKIPLOG=1: every draw and dispatch left out, with its frame, why and
/// what was bound (a shader or pipeline still being made).
fn skip_log(what: &str, why: &str, st: &DrawState, more: impl FnOnce() -> String) {
    if crate::env_flag!("SWRC_SKIPLOG") {
        let bound: Vec<&str> = if what == "dispatch" {
            st.compute.iter().map(|s| &*s.key).collect()
        } else {
            st.stages.iter().map(|s| &*s.key).collect()
        };
        eprintln!("[skip] frame {} {what}: {why}; {} bound {bound:?} waiting {:x?}", super::cmd::PRESENTS.load(Ordering::Relaxed), more(), st.waiting);
    }
}

type C2Cache = Vec<(Vec<u64>, Arc<[u8]>)>;
type SupportCache = Vec<(u32, u32, Vec<u32>, Arc<[u8]>)>;

/// The frame SWRC_DRAWLOG (or the live script's DRAWLOG line) logs.
fn drawlog_frame() -> Option<u64> {
    let live = crate::input::LIVE_DRAWLOG.load(Ordering::Relaxed);
    if live != 0 {
        return Some(live);
    }
    static AT: std::sync::LazyLock<Option<u64>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_DRAWLOG").and_then(|v| v.parse::<u64>().ok()));
    *AT
}

/// Whether draws are being logged now: the SWRC_DRAWLOG frame, or the
/// SWRC_DRAWLOG_SPAN frames from it (the frame counter is the guest's, and
/// a frame's scene may be replayed under a neighbouring count).
pub(super) fn drawlog_now() -> bool {
    static SPAN: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let span = *SPAN.get_or_init(|| crate::envs::var("SWRC_DRAWLOG_SPAN").and_then(|v| v.parse().ok()).unwrap_or(1));
    let now = super::cmd::PRESENTS.load(Ordering::Relaxed) + 1;
    drawlog_frame().is_some_and(|f| now >= f && now < f + span.max(1))
}

/// SWRC_SKIP_CYCLE=a,b;c;d with SWRC_SKIP_WINDOW=N (debugging): frames go
/// in windows of N; window 0 draws everything, window k skips the draws
/// whose shaders match group k (groups split by ';', keys by ','), then the
/// cycle repeats. One run then shows the same scene with and without each
/// group.
fn skip_cycle(stages: &[String]) -> bool {
    static CYCLE: std::sync::LazyLock<Option<(u64, Vec<Vec<&'static str>>)>> = std::sync::LazyLock::new(|| {
        let groups: Vec<Vec<&'static str>> = crate::envs::var("SWRC_SKIP_CYCLE")?
            .split(';')
            .map(|g| g.split(',').filter(|k| !k.is_empty()).collect())
            .collect();
        let window = crate::envs::var("SWRC_SKIP_WINDOW").and_then(|v| v.parse().ok()).unwrap_or(120u64);
        Some((window.max(1), groups))
    });
    // SWRC_SKIP_IDX=S,N: as the cycle, but window k (1..=N) skips the draws
    // numbered [(k-1)*S, k*S) within each frame.
    static IDX: std::sync::LazyLock<Option<(u64, u64)>> = std::sync::LazyLock::new(|| {
        let (s, n) = crate::envs::var("SWRC_SKIP_IDX")?.split_once(',')?;
        Some((s.parse().ok()?, n.parse().ok()?))
    });
    static FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    static DRAW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static LAST_W: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    if CYCLE.is_none() && IDX.is_none() {
        return false;
    }
    let window = crate::envs::var("SWRC_SKIP_WINDOW").and_then(|v| v.parse().ok()).unwrap_or(120u64).max(1);
    let now = super::cmd::PRESENTS.load(Ordering::Relaxed);
    let idx = if FRAME.swap(now, Ordering::Relaxed) != now {
        DRAW.store(1, Ordering::Relaxed);
        0
    } else {
        DRAW.fetch_add(1, Ordering::Relaxed)
    };
    let windows = match (CYCLE.as_ref(), *IDX) {
        (Some((_, g)), _) => g.len() as u64 + 1,
        (None, Some((_, n))) => n + 1,
        _ => 1,
    };
    let w = (now / window) % windows;
    if LAST_W.swap(w, Ordering::Relaxed) != w {
        eprintln!("[skipcycle] presented {now}: window {w}");
    }
    if w == 0 {
        return false;
    }
    if let Some((_, groups)) = CYCLE.as_ref() {
        return groups[w as usize - 1].iter().any(|k| stages.iter().any(|s| s.contains(k)));
    }
    let (step, _) = IDX.unwrap();
    idx >= (w - 1) * step && idx < w * step
}

thread_local! {
    /// Recent c2 blocks (texture handles) and support buffers: a draw with the
    /// same textures or the same target binds the same allocation, which the
    /// backend uploads once per slot (vk::draw::Resources::shared_upload).
    static C2: std::cell::RefCell<C2Cache> = const { std::cell::RefCell::new(Vec::new()) };
    static SUPPORT: std::cell::RefCell<SupportCache> = const { std::cell::RefCell::new(Vec::new()) };
    /// A draw's resources and vertex buffers: the lists, kept for the next.
    static DRAW_LISTS: std::cell::RefCell<(Vec<Res>, Vec<(u32, u64, u64, u32)>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    static SCALES: std::cell::RefCell<Vec<f32>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn cached_c2(textures: &[u64]) -> Arc<[u8]> {
    C2.with_borrow_mut(|cache| {
        if let Some((_, b)) = cache.iter().find(|(t, _)| t.as_slice() == textures) {
            return b.clone();
        }
        let mut c2 = vec![0u8; 0x800];
        for (i, t) in textures.iter().enumerate() {
            c2[0x20 + 8 * i..0x28 + 8 * i].copy_from_slice(&t.to_le_bytes());
        }
        let b: Arc<[u8]> = c2.into();
        if cache.len() >= 16 {
            cache.remove(0);
        }
        cache.push((textures.to_vec(), b.clone()));
        b
    })
}

fn cached_support(w: f32, h: f32, scales: &[f32]) -> Arc<[u8]> {
    SUPPORT.with_borrow_mut(|cache| {
        if let Some((.., b)) = cache
            .iter()
            .find(|(cw, ch, k, _)| *cw == w.to_bits() && *ch == h.to_bits() && k.len() == scales.len() && k.iter().zip(scales).all(|(a, b)| *a == b.to_bits()))
        {
            return b.clone();
        }
        let b: Arc<[u8]> = support_buffer(w, h, scales).into();
        if cache.len() >= 16 {
            cache.remove(0);
        }
        cache.push((w.to_bits(), h.to_bits(), scales.iter().map(|s| s.to_bits()).collect(), b.clone()));
        b
    })
}

fn stage_support(g: &Backend, p: &crate::vk::pipeline::Pipeline, stage: ShaderStage, resources: &[Res], target: f32, w: f32, h: f32) -> Arc<[u8]> {
    SCALES.with_borrow_mut(|scales| {
        stage_scales(g, p, stage, resources, target, scales);
        cached_support(w, h, scales)
    })
}

/// Adds a scalar binding and pads descriptor arrays with nulls.
fn push_binding(resources: &mut Vec<Res>, count: u32, first: Res) {
    if count == 0 {
        return;
    }
    resources.push(first);
    resources.resize_with(resources.len() + count as usize - 1, || Res::Null);
}

/// What a draw's bound state resolves to: the pipeline, the stages (with
/// variants for integer inputs/outputs) and the vertex streams in use.
pub struct Prepared {
    /// None when skipped.
    pipeline: Option<Arc<pipeline::Pipeline>>,
    order: Vec<Stage>,
    /// For each of the pipeline's bindings, its stage in `order` (looked
    /// for per binding and draw, it was a read of every stage's program).
    stage_of: Vec<usize>,
    streams: Vec<(u32, bool)>,
    key: Key,
    /// SWRC_SKIP matched.
    skip: bool,
    /// An effect's depth pass (writes_depth_pass_yellow): no colour, no depth.
    depth_pass: bool,
    /// Drawn with stand-ins (`standins_on`): asked for again at every draw.
    standin: bool,
}

/// FNV-1a over u64 words: the state signatures are short and hashed per draw.
#[derive(Default)]
struct WordHasher(u64);
impl std::hash::Hasher for WordHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    // A signature's words arrive here as one slice of bytes (integer slices
    // hash that way): a word at a time, not a byte.
    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for w in words {
            self.write_u64(u64::from_le_bytes(*w));
        }
        for b in rest {
            self.0 = (self.0 ^ *b as u64).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0 ^ v).wrapping_mul(0x100_0000_01b3).rotate_left(29);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}
type WordMap<V> = HashMap<Vec<u64>, V, std::hash::BuildHasherDefault<WordHasher>>;

/// Everything `prepare` reads, as numbers: stage identities (their cached
/// translations never move), vertex layout, target formats, blend state.
fn signature(st: &DrawState, class: u32, colors: &[vk::Format], depth: vk::Format, stencil: vk::Format, v: &mut Vec<u64>) {
    v.clear();
    v.push(class as u64);
    v.push(super::DEPTH_ZERO_TO_ONE.load(Ordering::Relaxed) as u64);
    for s in &st.stages {
        v.push(Arc::as_ptr(&s.program) as usize as u64);
        v.push(Arc::as_ptr(&s.spirv) as usize as u64);
    }
    v.push(u64::MAX);
    v.extend(st.attribs.iter().map(|a| *a as u64));
    v.push(u64::MAX);
    v.push(
        st.streams
            .iter()
            .enumerate()
            .fold(0u64, |m, (i, (_, div))| m | (((*div > 0) as u64) << (i & 63))),
    );
    v.extend(colors.iter().map(|f| f.as_raw() as u64));
    v.push(depth.as_raw() as u64);
    v.push(stencil.as_raw() as u64);
    v.extend(st.blend.iter().copied());
    v.push(st.color as u64 | (st.channel_mask as u64) << 32);
    v.push(st.polygon as u64 | (st.patch_size as u64) << 32 | (st.depth_clamp as u64) << 63);
    // (The reference only where there is a test: Smash draws one shader with
    // 0.0 and with 0.5, and the second got the first one's.)
    let tested = (1..=7).contains(&bits(st.color as u64, 12, 4));
    v.push(if tested { st.alpha_ref.to_bits() as u64 } else { 0 } | (st.alpha_to_coverage as u64) << 32);
}

/// The alpha reference to use for `r`. Each is a translation of the shaders
/// drawn with it: a title that fades something by moving the reference every
/// frame gets the nearest of 64 steps once it has used 64 others. (Never 0 or
/// 1 for one between them: all but invisible pixels would be drawn, or none.)
fn alpha_reference(seen: &mut Vec<u32>, r: f32) -> f32 {
    if seen.contains(&r.to_bits()) {
        return r;
    }
    if seen.len() < 64 {
        seen.push(r.to_bits());
        return r;
    }
    let near = (r * 64.0).round() / 64.0;
    if r > 0.0 && r < 1.0 { near.clamp(1.0 / 64.0, 63.0 / 64.0) } else { near }
}

/// The pipeline and stages for the bound state, memoized by signature
/// (building the key, variant lookups and the pipeline lookup by strings
/// took a third of the GPU thread's time).
#[allow(clippy::too_many_arguments)]
fn prepared(
    c: &mut Exec,
    g: &mut Backend,
    st: &DrawState,
    class: u32,
    colors: &[Option<u64>],
    color_formats: &[vk::Format],
    depth_format: vk::Format,
    stencil_format: vk::Format,
) -> Result<Arc<Prepared>, String> {
    static CACHE: OnceLock<Mutex<WordMap<Arc<Prepared>>>> = OnceLock::new();
    thread_local! {
        /// The last signature and its result: runs of draws share one.
        static LAST: std::cell::RefCell<(Vec<u64>, Option<Arc<Prepared>>)> = const { std::cell::RefCell::new((Vec::new(), None)) };
        static SIG: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let cache = CACHE.get_or_init(|| Mutex::new(WordMap::default()));
    // (Kept between draws: allocating was ~5% of the GPU thread.)
    let mut sig = SIG.take();
    signature(st, class, color_formats, depth_format, stencil_format, &mut sig);
    if let Some(p) = LAST.with_borrow(|(s, p)| if *s == sig { p.clone() } else { None }) {
        SIG.set(sig);
        return Ok(p);
    }
    let hit = cache.lock().unwrap().get(&sig).cloned();
    let p = match hit {
        Some(p) => p,
        None => {
            let p = prepare(c, g, st, class, colors, color_formats.to_vec(), depth_format, stencil_format)?;
            // A pipeline linked from libraries is kept only until its
            // optimised one is built: asked for again at every draw.
            if p.standin || p.pipeline.as_ref().is_some_and(|p| p.linked) {
                SIG.set(sig);
                return Ok(p);
            }
            cache.lock().unwrap().insert(sig.clone(), p.clone());
            p
        }
    };
    LAST.with_borrow_mut(|l| {
        SIG.set(std::mem::replace(&mut l.0, sig));
        l.1 = Some(p.clone());
    });
    Ok(p)
}

#[allow(clippy::too_many_arguments)]
fn prepare(
    c: &mut Exec,
    g: &mut Backend,
    st: &DrawState,
    class: u32,
    colors: &[Option<u64>],
    color_formats: Vec<vk::Format>,
    depth_format: vk::Format,
    stencil_format: vk::Format,
) -> Result<Arc<Prepared>, String> {
    let mut attribs = Vec::new();
    let mut attr_types = serde_json::Map::new();
    let mut used_streams: Vec<u32> = Vec::new();
    for (loc, a) in st.attribs.iter().enumerate() {
        let (f, offset, stream) = (bits(*a as u64, 0, 8), bits(*a as u64, 8, 19), bits(*a as u64, 27, 5));
        if f == 0 {
            continue;
        }
        let (format, int) = vertex_format(f).ok_or_else(|| format!("vertex format 0x{f:x} is unknown"))?;
        if int {
            let signed = matches!(
                format,
                vk::Format::R8_SINT
                    | vk::Format::R8G8_SINT
                    | vk::Format::R8G8B8_SINT
                    | vk::Format::R8G8B8A8_SINT
                    | vk::Format::R16_SINT
                    | vk::Format::R16G16_SINT
                    | vk::Format::R16G16B16_SINT
                    | vk::Format::R16G16B16A16_SINT
                    | vk::Format::R32_SINT
                    | vk::Format::R32G32_SINT
                    | vk::Format::R32G32B32_SINT
                    | vk::Format::R32G32B32A32_SINT
                    | vk::Format::A2B10G10R10_SINT_PACK32
            );
            attr_types.insert(loc.to_string(), serde_json::Value::from(if signed { "sint" } else { "uint" }));
        }
        attribs.push(Attrib {
            location: loc as u32,
            stream,
            format,
            offset,
        });
        if !used_streams.contains(&stream) {
            used_streams.push(stream);
        }
    }
    // Inputs the vertex shader declares but the game left without an
    // attribute read zero, as on the console (NVN gives disabled attributes
    // a constant): from a stride-0 zero buffer on a stream of their own.
    // Left undefined, Animal Crossing's ground read leftover vertex data
    // as a colour it adds to the grass (white or cyan, changing frame to
    // frame). Project Dodo does the same (nvn_pipeline.cpp).
    if let Some(vs) = st.stages.iter().find(|s| s.program.stage == ShaderStage::Vertex) {
        let mut zero = false;
        for (loc, kind) in crate::vk::shader::vertex_inputs(&vs.spirv.spirv) {
            if attribs.iter().any(|a: &Attrib| a.location == loc) {
                continue;
            }
            let format = match kind {
                'i' => vk::Format::R32G32B32A32_SINT,
                'u' => vk::Format::R32G32B32A32_UINT,
                // One component read: the rest are the usual 0, 0, 1.
                _ if MISSING_INPUT_W_ONE.load(Ordering::Relaxed) => vk::Format::R32_SFLOAT,
                _ => vk::Format::R32G32B32A32_SFLOAT,
            };
            attribs.push(Attrib {
                location: loc,
                stream: ZERO_STREAM,
                format,
                offset: 0,
            });
            zero = true;
        }
        if zero {
            used_streams.push(ZERO_STREAM);
        }
    }
    used_streams.sort();
    let streams: Vec<(u32, bool)> = used_streams
        .iter()
        .map(|s| (*s, st.streams.get(*s as usize).is_some_and(|(_, div)| *div > 0)))
        .collect();
    // An effect's depth pass writes neither its yellow nor depth (the shaded
    // pass after it does). SWRC_DEPTH_PASS_COLOUR=1 draws it as it is.
    let depth_pass = !crate::env_flag!("SWRC_DEPTH_PASS_COLOUR")
        && st
            .stages
            .iter()
            .any(|s| s.program.stage == ShaderStage::Fragment && crate::vk::shader::writes_depth_pass_yellow(&s.spirv.spirv));
    let cmask = if depth_pass { 0 } else { st.channel_mask };
    let blends: Vec<Blend> = (0..colors.len())
        .map(|i| {
            let b = st.blend[i.min(7)];
            Blend {
                enable: st.color >> i & 1 != 0,
                src_rgb: bits(b, 3, 7),
                dst_rgb: bits(b, 10, 7),
                src_a: bits(b, 17, 7),
                dst_a: bits(b, 24, 7),
                op_rgb: bits(b, 31, 3),
                op_a: bits(b, 34, 3),
                mask: (cmask >> (4 * i)) & 0xF,
            }
        })
        .collect();
    let logic = bits(st.color as u64, 8, 4);
    let poly = st.polygon as u64;
    let polygon_mode = match bits(poly, 3, 2) {
        0 => vk::PolygonMode::POINT,
        1 => vk::PolygonMode::LINE,
        _ => vk::PolygonMode::FILL,
    };
    let depth_minus_one = !super::DEPTH_ZERO_TO_ONE.load(Ordering::Relaxed);
    let mut order = st.stages.clone();
    order.sort_by_key(|s| pipeline::stage_index(s.program.stage));
    // Tessellation needs both its stages. With one still being translated the
    // draw waits for it: a pipeline of the other alone crashes NVIDIA's driver
    // now and then (Mario Tennis Aces' map, its shaders not yet cached).
    let has = |k: ShaderStage| order.iter().any(|s| s.program.stage == k);
    if has(ShaderStage::TessControl) != has(ShaderStage::TessEval) {
        return Err(crate::vk::shader::PENDING.into());
    }
    // Integer vertex inputs and integer colour targets change the shaders.
    let fout: serde_json::Map<String, serde_json::Value> = key_colors_int(&color_formats);
    // The alpha test (NVN's AlphaFunc in ColorState bits 12-15: 1 never ...
    // 8 always) is done in the fragment shader, as on Maxwell: the game's
    // effects draw a sprite's depth first with it (a flat colour, cut to
    // the sprite's shape by the test), so without it every particle was a
    // hard-edged quad (Animal Crossing's campfire; Project Dodo,
    // nvn_spirv_alpha.cpp, found the same).
    // Unsigned float targets (R11G11B10F, E5B9G9R9): Maxwell stores NaN and
    // negative results there as 0, a PC GPU keeps NaN, which then spreads
    // through the game's blurs and mips (Animal Crossing's sky probe: black
    // and red cliff tops, and a washed-out white ground lighting the grass).
    let uflt: Vec<usize> = color_formats
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(**f, vk::Format::B10G11R11_UFLOAT_PACK32 | vk::Format::E5B9G9R9_UFLOAT_PACK32))
        .map(|(i, _)| i)
        .collect();
    let alpha_func = bits(st.color as u64, 12, 4);
    let alpha_test = (1..=7).contains(&alpha_func).then(|| serde_json::json!([alpha_func, st.alpha_ref]));
    // Stand-ins (`standins_on`): for each stage translated for an unsigned
    // float target, itself as translated without that field, and whether
    // it stands in now (its "uflt" variant still being translated).
    let mut alts: Vec<(usize, Stage, serde_json::Map<String, serde_json::Value>)> = Vec::new();
    let mut standin = false;
    for (i, s) in order.iter_mut().enumerate() {
        let mut extra = serde_json::Map::new();
        match s.program.stage {
            ShaderStage::Vertex if !attr_types.is_empty() => {
                extra.insert("attr".to_string(), serde_json::Value::Object(attr_types.clone()));
            }
            ShaderStage::Fragment => {
                if !fout.is_empty() {
                    extra.insert("fout".to_string(), serde_json::Value::Object(fout.clone()));
                }
                if let Some(a) = &alpha_test {
                    extra.insert("alpha_test".to_string(), a.clone());
                }
                if !uflt.is_empty() {
                    extra.insert("uflt".to_string(), serde_json::json!(uflt));
                }
            }
            _ => {}
        }
        if extra.is_empty() {
            continue;
        }
        let alt = (extra.contains_key("uflt") && standins_on()).then(|| {
            let mut e = extra.clone();
            e.remove("uflt");
            (i, s.clone(), e)
        });
        match variant(c, s, extra) {
            Some(v) => {
                *s = v;
                alts.extend(alt);
            }
            None if VARIANT_PENDING.with(|p| p.replace(false)) => {
                // Drawn with its stand-in meanwhile, if that one is ready.
                match alt.and_then(|(_, base, e)| ready_variant(c, &base, e)) {
                    Some(a) => {
                        *s = a;
                        standin = true;
                    }
                    None => return Err(crate::vk::shader::PENDING.into()),
                }
            }
            None => return Err(format!("{} could not be translated for its bound state", s.key)),
        }
    }
    let mut blends = blends;
    if crate::vk::shader::mask_unwritten()
        && let Some(map) = order.iter().find(|s| s.program.stage == ShaderStage::Fragment).and_then(|s| s.spirv.frag_out_map)
    {
        for (i, b) in blends.iter_mut().enumerate() {
            b.mask &= map.checked_shr(4 * i as u32).unwrap_or(0) & 0xF;
        }
    }
    let key = Key {
        stages: order.iter().map(|s| s.key.to_string()).collect(),
        attribs,
        streams: streams.clone(),
        colors: color_formats,
        depth: depth_format,
        stencil: stencil_format,
        blends,
        logic_op: (logic != 3).then_some(logic),
        polygon_mode: polygon_mode.as_raw(),
        topology_class: class,
        depth_clamp: st.depth_clamp,
        depth_minus_one,
        patch_points: st.patch_size,
        alpha_to_coverage: st.alpha_to_coverage,
    };
    // SWRC_SKIP=key,key: skip draws whose shaders match (debugging).
    static SKIP: std::sync::LazyLock<Option<&'static str>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_SKIP"));
    if let Some(list) = *SKIP
        && list.split(',').any(|k| !k.is_empty() && key.stages.iter().any(|s| s.contains(k)))
    {
        return Ok(Arc::new(Prepared {
            pipeline: None,
            order: Vec::new(),
            stage_of: Vec::new(),
            streams: Vec::new(),
            key,
            skip: true,
            depth_pass: false,
            standin: false,
        }));
    }
    let inputs: Vec<StageInput> = order
        .iter()
        .map(|s| StageInput {
            stage: s.program.stage,
            key: &s.key,
            t: &s.spirv,
        })
        .collect();
    let got = {
        let dev = &g.dev;
        let cache = &mut g.res.pipelines;
        if standin {
            // (A stand-in's pipeline is only had without a compile.)
            cache.standin(dev, &key, &inputs).ok_or_else(|| pipeline::PENDING.to_string())
        } else {
            cache.get(dev, &key, &inputs)
        }
    };
    drop(inputs);
    let (pipeline, order, key) = match got {
        // A new variant's pipeline (its shader library still compiling):
        // the stand-ins' pipeline meanwhile, if that one can be had now.
        Err(e) if e == pipeline::PENDING && !alts.is_empty() => {
            let mut alt_order = order.clone();
            for (i, base, extra) in std::mem::take(&mut alts) {
                match ready_variant(c, &base, extra) {
                    Some(a) => alt_order[i] = a,
                    None => return Err(e),
                }
            }
            let alt_key = Key {
                stages: alt_order.iter().map(|s| s.key.to_string()).collect(),
                ..key.clone()
            };
            let alt_inputs: Vec<StageInput> = alt_order.iter().map(|s| StageInput { stage: s.program.stage, key: &s.key, t: &s.spirv }).collect();
            let r = g.res.pipelines.standin(&g.dev, &alt_key, &alt_inputs);
            drop(alt_inputs);
            match r {
                Some(p) => {
                    standin = true;
                    (p, alt_order, alt_key)
                }
                None => return Err(e),
            }
        }
        r => (r?, order, key),
    };
    if standin {
        STANDINS.fetch_add(1, Ordering::Relaxed);
        if crate::env_flag!("SWRC_SKIPLOG") {
            eprintln!("[standin] frame {} draw: {}", super::cmd::PRESENTS.load(Ordering::Relaxed), key.stages.join(" + "));
        }
    }
    let stage_of = pipeline
        .bindings
        .iter()
        .map(|b| order.iter().position(|s| s.program.stage == b.stage).unwrap_or(usize::MAX))
        .collect();
    Ok(Arc::new(Prepared {
        pipeline: Some(pipeline),
        order,
        stage_of,
        streams,
        key,
        skip: false,
        depth_pass,
        standin,
    }))
}

#[allow(clippy::too_many_arguments)]
fn draw_on(
    c: &mut Exec,
    g: &mut Backend,
    st: &DrawState,
    mode: u32,
    index: Option<(u64, u32)>,
    count: u32,
    first: u32,
    base_vertex: i32,
    instances: u32,
    base_instance: u32,
) -> Result<(), String> {
    if st.stages.is_empty() || !st.stages.iter().any(|s| s.program.stage == ShaderStage::Vertex) {
        static SKIPS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SKIPS.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            let bound: Vec<String> = st.stages.iter().map(|s| format!("{:?} {}", s.program.stage, s.key)).collect();
            c.k.log_line(format!(
                "[nvn] draw with no vertex program ({n} so far, frame {}): bound {bound:?}",
                super::cmd::PRESENTS.load(Ordering::Relaxed)
            ));
        }
        return Err("no vertex program bound".into());
    }
    let (topo, class) = topology(mode).ok_or_else(|| format!("draw mode {mode} is unknown"))?;
    // No targets bound: a pass as big as the viewport (vk::empty_targets).
    g.empty_extent = st.viewport.filter(|_| crate::vk::empty_targets()).map(|v| vk::Extent2D {
        width: ((v[0].max(0.0) + v[2].abs()).ceil() as u32).max(1),
        height: ((v[1].max(0.0) + v[3].abs()).ceil() as u32).max(1),
    });
    let Some(extent) = g.target_extent() else { return Ok(()) };
    // The targets' size in guest pixels (they may be rendered larger).
    let scale = g.target_scale();
    let extent_px = extent;
    let extent = if scale == 1.0 {
        extent
    } else {
        vk::Extent2D {
            width: ((extent.width as f32 / scale).round() as u32).max(1),
            height: ((extent.height as f32 / scale).round() as u32).max(1),
        }
    };
    // Pipeline key.
    let (cs, depth) = g.targets();
    let n = cs.len().min(8);
    let mut colors = [None; 8];
    colors[..n].copy_from_slice(&cs[..n]);
    let colors = &colors[..n];
    // Handheld: how far into a larger-than-720p target the frame draws
    // (whether a window texture with no crop is shown whole, cmd.rs).
    if extent.width > 1280 && extent.height > 720 && crate::graphics::handheld() {
        let [vx, vy, vw, vh] = st.viewport.unwrap_or([0.0, 0.0, extent.width as f32, extent.height as f32]);
        let (ew, eh) = ((vx.max(0.0) + vw.abs()) as u32, (vy.max(0.0) + vh.abs()) as u32);
        for k in colors.iter().flatten() {
            super::cmd::note_drawn_extent(*k, ew, eh);
        }
    }
    let color_formats: [vk::Format; 8] =
        std::array::from_fn(|i| colors.get(i).copied().flatten().and_then(|k| g.get(k)).map_or(vk::Format::UNDEFINED, |i| i.format));
    let color_formats = &color_formats[..n];
    let (depth_format, stencil_format) = match depth.and_then(|k| g.get(k)) {
        Some(i) => {
            let a = i.aspect();
            (
                if a.contains(vk::ImageAspectFlags::DEPTH) {
                    i.format
                } else {
                    vk::Format::UNDEFINED
                },
                if a.contains(vk::ImageAspectFlags::STENCIL) {
                    i.format
                } else {
                    vk::Format::UNDEFINED
                },
            )
        }
        None => (vk::Format::UNDEFINED, vk::Format::UNDEFINED),
    };
    let poly = st.polygon as u64;
    let polygon_mode = match bits(poly, 3, 2) {
        0 => vk::PolygonMode::POINT,
        1 => vk::PolygonMode::LINE,
        _ => vk::PolygonMode::FILL,
    };
    let t0 = (*PHASES_ON).then(std::time::Instant::now);
    let prep = prepared(c, g, st, class, colors, color_formats, depth_format, stencil_format);
    if let Some(t0) = t0
        && t0.elapsed().as_millis() >= 50
    {
        eprintln!("[slowdraw] prepared {} ms: {:?}", t0.elapsed().as_millis(), prep.as_ref().err());
    }
    let prep = prep?;
    let t1 = (*PHASES_ON).then(std::time::Instant::now);
    if let (Some(t0), Some(t1)) = (t0, t1)
        && (t1 - t0).as_millis() >= 50
    {
        eprintln!("[slowdraw] prepare {} ms (skip {}): {:?}", (t1 - t0).as_millis(), prep.skip, prep.key.stages);
    }
    if prep.skip || skip_cycle(&prep.key.stages) {
        return Ok(());
    }
    let (Some(p), order, streams, key) = (&prep.pipeline, &prep.order, &prep.streams, &prep.key) else {
        return Ok(());
    };
    // Resources, per binding.
    let (w, h) = (extent.width as f32, extent.height as f32);
    let (mut resources, mut vertex) = DRAW_LISTS.take();
    let mut texlog: Vec<String> = Vec::new();
    // The per-texture log lines are only built for SWRC_DRAWLOG frames.
    let by_key = drawlog_key(st);
    let logging = drawlog_now() || by_key;
    for (b, &at) in p.bindings.iter().zip(&prep.stage_of) {
        let stage = order.get(at).unwrap();
        let ns = nvn_stage(b.stage);
        let r = match b.kind {
            // Filled in below, once the textures are known.
            Kind::Support => Res::Null,
            Kind::Uniform(1) => Res::Bytes(stage.program.c1.clone()),
            Kind::Uniform(2) => Res::Bytes(match &st.separate {
                None => cached_c2(&st.textures[ns]),
                Some(_) => st.c2(ns).into(),
            }),
            Kind::Uniform(bank) if bank >= 3 => {
                let (addr, size) = st.ubos[ns].get(bank as usize - 3).copied().unwrap_or((0, 0));
                if addr != 0 { Res::Guest { addr, size } } else { Res::Null }
            }
            Kind::Uniform(0) => Res::Bytes(graphics_c0(base_instance)),
            Kind::Uniform(_) => Res::Null,
            Kind::Storage { slot, cb } => {
                let (addr, size) = stage_buffer(st, ns, cb, slot);
                let (addr, size) = if addr != 0 { storage_range(c, (addr, size), cb) } else { (addr, size) };
                if addr != 0 { Res::Guest { addr, size } } else { Res::Null }
            }
            Kind::Texture { slot, part, .. } => {
                let table = (b.count > 1 && slot & (SEPARATE | IN_UNIFORMS) == IN_UNIFORMS).then(|| st.handle_table(&c.k.mem, ns, slot, b.count));
                resources.extend((0..b.count).map(|j| {
                    // (A pool array: the same texture in every element.)
                    let j = if part != 0 { 0 } else { j };
                    let handle = match &table {
                        Some(t) if t[j as usize] == 0 => return Res::Null,
                        Some(t) => t[j as usize],
                        None => st.texture_handle(&c.k.mem, ns, slot, j),
                    };
                    let snap = st.samplers.as_ref().and_then(|s| s[ns].get((slot + j) as usize).copied());
                    match texture(c, st, handle, snap) {
                        Some((surface, sampler, target, swizzle)) if !logging => {
                            let _ = target;
                            Res::Texture { surface, sampler, swizzle }
                        }
                        Some((surface, sampler, target, swizzle)) => {
                            let tex = handle & 0xF_FFFF;
                            let raw = c.k.mem.read_vec(st.texture_pool.0 + tex * 32, 32).unwrap_or_default();
                            texlog.push(format!(
                                "slot{} h{handle:x} sp{:x} smp{:?} swz{swizzle:03x} ty{:x} tgt{target} fmt{:x} {}x{} depth{} levels{} base{} tile{} stride{} @{:x}",
                                slot + j,
                                st.sampler_pool.0,
                                (
                                    sampler[0],
                                    sampler[4],
                                    sampler[8],
                                    sampler[12],
                                    f32::from_le_bytes(sampler[20..24].try_into().unwrap()),
                                    f32::from_le_bytes(sampler[24..28].try_into().unwrap()),
                                    f32::from_le_bytes(sampler[28..32].try_into().unwrap()),
                                    u32::from_le_bytes(sampler[16..20].try_into().unwrap()) >> 16,
                                ),
                                match b.kind {
                                    Kind::Texture { ty, .. } => ty,
                                    _ => 0,
                                },
                                surface.format,
                                surface.width,
                                surface.height,
                                u32_at(&raw, tdesc::DEPTH as usize),
                                raw.get(tdesc::LEVELS as usize).copied().unwrap_or(0),
                                raw.get(tdesc::BASE_LEVEL as usize).copied().unwrap_or(0),
                                surface.tile_h,
                                surface.stride,
                                surface.addr
                            ));
                            Res::Texture { surface, sampler, swizzle }
                        }
                        None => {
                            if logging {
                                let tex = handle & 0xF_FFFF;
                                texlog.push(format!(
                                    "slot{} h{handle:x} NO TEXTURE: pool {:x} of {:x}, descriptor {:x?}",
                                    slot + j,
                                    st.texture_pool.0,
                                    st.texture_pool.1,
                                    c.k.mem.read_vec(st.texture_pool.0 + tex * 32, 32).unwrap_or_default()
                                ));
                            }
                            Res::Null
                        }
                    }
                }));
                continue;
            }
            Kind::Image { slot, buffer, .. } if !buffer || crate::vk::texel_buffers() => {
                image_res(c, st, st.images[ns].get(image_slot(slot).unwrap_or(IMAGE_SLOTS)).copied())
            }
            Kind::Image { .. } => Res::Null,
            // A transform feedback buffer, whole: the shader writes at the
            // offsets in its support buffer.
            Kind::Feedback(i) => match st.tfb_buffers[i as usize] {
                (addr, size) if addr != 0 && size != 0 && st.tfb.is_some() => Res::Guest { addr, size },
                _ => Res::Null,
            },
        };
        push_binding(&mut resources, b.count, r);
    }
    let mut offset = 0;
    for b in &p.bindings {
        if matches!(b.kind, Kind::Support) {
            let mut support = stage_support(g, p, b.stage, &resources, scale, w, h);
            if b.stage == ShaderStage::Vertex && p.bindings.iter().any(|x| matches!(x.kind, Kind::Feedback(_))) {
                support = feedback_support(&support, st, count);
            }
            resources[offset] = Res::Bytes(support);
        }
        offset += b.count as usize;
    }
    let t2 = (*PHASES_ON).then(std::time::Instant::now);
    // Vertex buffers.
    vertex.extend(streams.iter().map(|(s, _)| {
        let (addr, size) = st.vertex_buffers.get(*s as usize).copied().unwrap_or((0, 0));
        let stride = st.streams.get(*s as usize).map(|v| v.0).unwrap_or(0);
        (*s, addr, size, stride)
    }));
    // Indices (quads become triangle lists; a line loop draws as a strip).
    let index_type = |t: u32| match t {
        0 => vk::IndexType::UINT8_EXT,
        1 => vk::IndexType::UINT16,
        _ => vk::IndexType::UINT32,
    };
    let (index, count) = if mode == 7 {
        let src: Vec<u32> = match index {
            Some((addr, t)) => {
                let size = match t {
                    0 => 1,
                    1 => 2,
                    _ => 4,
                };
                let raw = c.k.mem.read_vec(addr, count as usize * size).map_err(|e| format!("indices: 0x{e:x}"))?;
                raw.chunks_exact(size).map(|b| b.iter().rev().fold(0u32, |a, x| a << 8 | *x as u32)).collect()
            }
            None => (first..first + count).collect(),
        };
        let mut out = Vec::with_capacity(src.len() / 4 * 6);
        for q in src.as_chunks::<4>().0 {
            out.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
        }
        let n = out.len() as u32;
        (Some(Index::Generated(out)), n)
    } else {
        (index.map(|(a, t)| Index::Guest(a, index_type(t))), count)
    };
    let ds = st.depth_stencil;
    let upper_left = !super::flip_y();
    let [vx, vy, vw, vh] = st.viewport.unwrap_or([0.0, 0.0, w, h]);
    if crate::env_flag!("SWRC_SIZESTATS") {
        *SIZES.lock().unwrap().entry((vw as u32, vh as u32, w as u32, h as u32)).or_default() += 1;
    }
    // NVN's upper-left window origin (Animal Crossing) puts clip y = +1 in
    // memory row 0; Vulkan puts clip y = -1 there. The viewport is flipped so
    // images keep NVN's layout: otherwise every rendered image came out
    // upside down, which a final full-screen copy hid but render-to-texture
    // chains of odd length (a name tag) and face culling did not. The
    // default lower-left origin already matches unflipped Vulkan.
    let origin_upper_left = super::ORIGIN_UPPER_LEFT.load(Ordering::Relaxed);
    let viewport = if upper_left && origin_upper_left {
        vk::Viewport {
            x: vx,
            y: vy + vh,
            width: vw,
            height: -vh,
            min_depth: st.depth_range.0,
            max_depth: st.depth_range.1,
        }
    } else if upper_left {
        vk::Viewport {
            x: vx,
            y: vy,
            width: vw,
            height: vh,
            min_depth: st.depth_range.0,
            max_depth: st.depth_range.1,
        }
    } else {
        vk::Viewport {
            x: vx,
            y: h - vy,
            width: vw,
            height: -vh,
            min_depth: st.depth_range.0,
            max_depth: st.depth_range.1,
        }
    };
    // In the targets' pixels.
    let viewport = vk::Viewport {
        x: viewport.x * scale,
        y: viewport.y * scale,
        width: viewport.width * scale,
        height: viewport.height * scale,
        ..viewport
    };
    let sc = super::cmd::scissor_rect(Some(extent)).scaled(scale);
    let scissor = sc.clip(extent_px.width, extent_px.height).unwrap_or_default();
    // A NaN, infinite or empty viewport draws nothing: a 1x1 one with an
    // empty scissor instead (vertex work still runs); sizes beyond the
    // device's limits are clamped (crate::vk::draw::safe_viewport).
    let l = &g.dev.limits;
    let (viewport, scissor) = match crate::vk::draw::safe_viewport(viewport, l.max_viewport_dimensions, l.viewport_bounds_range) {
        Some(v) => (v, scissor),
        None => {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[nvn] a draw with viewport {viewport:?} is skipped (not finite or empty)"));
            (vk::Viewport { x: 0.0, y: 0.0, width: 1.0, height: 1.0, min_depth: 0.0, max_depth: 1.0 }, vk::Rect2D::default())
        }
    };
    let cull = vk::CullModeFlags::from_raw(bits(poly, 0, 2));
    // NVN: front face 0 = clockwise, 1 = counter-clockwise.
    // NVN's front face is in window coordinates with y up (lower-left
    // origin); Vulkan's framebuffer y points down over the same memory rows,
    // so the winding reads mirrored unless the viewport is flipped.
    let ccw = bits(poly, 2, 1) == 1;
    let mirrored = !super::flip_y() && !super::ORIGIN_UPPER_LEFT.load(Ordering::Relaxed);
    let ccw = if mirrored ^ crate::env_flag!("SWRC_FLIPFRONT") ^ super::FLIP_FRONT.load(Ordering::Relaxed) { !ccw } else { ccw };
    let front = if ccw { vk::FrontFace::COUNTER_CLOCKWISE } else { vk::FrontFace::CLOCKWISE };
    let fill_offset = match polygon_mode {
        vk::PolygonMode::POINT => bits(poly, 5, 1),
        vk::PolygonMode::LINE => bits(poly, 6, 1),
        _ => bits(poly, 7, 1),
    } != 0;
    let ops = |lo: u32| (stencil_op(bits(ds, lo, 4)), stencil_op(bits(ds, lo + 8, 4)), stencil_op(bits(ds, lo + 4, 4)));
    let (f, b) = (ops(15), ops(27));
    let dynamic = Dynamic {
        viewport,
        scissor,
        cull: if crate::env_flag!("SWRC_NOCULL") { vk::CullModeFlags::NONE } else { cull },
        front,
        topology: topo,
        depth_test: bits(ds, 0, 1) != 0 && !crate::env_flag!("SWRC_NODEPTH"),
        depth_write: bits(ds, 1, 1) != 0 && !prep.depth_pass,
        // EQUAL with depth writes off (a pass over the depth an earlier pass
        // laid down) as LEQUAL: the two passes' depths differ in the last
        // bits on PC GPUs, so EQUAL dropped most of the later pass and the
        // layer under it showed (Animal Crossing's ground: snow over the
        // grass; Project Dodo's nvn_pipeline.cpp does the same).
        // SWRC_EXACT_EQUAL=1 keeps EQUAL (comparing), as does a quirk.
        // The loosening goes the way depth-writing draws test: reversed
        // depth (Scarlet/Violet's GREATER) gets GREATER_OR_EQUAL, or the
        // second pass of what a depth pre-pass laid down failed on about
        // half its pixels (see-through characters outdoors).
        depth_op: match compare(bits(ds, 2, 4)) {
            vk::CompareOp::EQUAL
                if bits(ds, 1, 1) == 0 && !EXACT_EQUAL.load(Ordering::Relaxed) && !crate::env_flag!("SWRC_EXACT_EQUAL") =>
            {
                if FOLLOW_DEPTH_DIRECTION.load(Ordering::Relaxed) && REVERSED_DEPTH.load(Ordering::Relaxed) {
                    vk::CompareOp::GREATER_OR_EQUAL
                } else {
                    vk::CompareOp::LESS_OR_EQUAL
                }
            }
            op => {
                if bits(ds, 0, 1) != 0 && bits(ds, 1, 1) != 0 {
                    match op {
                        vk::CompareOp::GREATER | vk::CompareOp::GREATER_OR_EQUAL => REVERSED_DEPTH.store(true, Ordering::Relaxed),
                        vk::CompareOp::LESS | vk::CompareOp::LESS_OR_EQUAL => REVERSED_DEPTH.store(false, Ordering::Relaxed),
                        _ => {}
                    }
                }
                op
            }
        },
        depth_bounds: st.depth_bounds,
        stencil_test: bits(ds, 6, 1) != 0,
        stencil_ops: [(f.0, f.1, f.2, compare(bits(ds, 7, 4))), (b.0, b.1, b.2, compare(bits(ds, 11, 4)))],
        stencil_values: st.stencil,
        depth_bias: fill_offset.then_some(st.polygon_offset).map(|(factor, units, clamp)| (units, factor, clamp)),
        blend_constants: st.blend_color,
        primitive_restart: st.primitive_restart,
        rasterizer_discard: st.rasterizer_discard,
    };
    // SWRC_UBOLOG=<shader key part>: the vertex uniform buffers (first 0x100
    // bytes, as read now from guest memory) of draws using that shader,
    // once per buffer contents (debugging).
    static UBOLOG: std::sync::LazyLock<Option<&'static str>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_UBOLOG"));
    if let Some(k) = *UBOLOG
        && st.stages.iter().any(|s| s.key.contains(k))
    {
        static SEEN: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        static TABLES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if TABLES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
            eprintln!("[ubolog] table vertex {:x?} fragment {:x?}", &st.ubos[0][..8], &st.ubos[1][..8]);
        }
        // The vertex and index buffers too, once: vbuf_<stream>.bin, ibuf.bin.
        static VB_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !VB_DONE.swap(true, std::sync::atomic::Ordering::Relaxed) {
            for (s, addr, size, stride) in &vertex {
                if let Ok(b) = c.k.mem.read_vec(*addr, (*size).min(1 << 20) as usize) {
                    let _ = std::fs::write(format!("vbuf_{s}_stride{stride}.bin"), b);
                }
            }
            if let Some(Index::Guest(a, t)) = &index
                && let Ok(b) = c.k.mem.read_vec(
                    *a,
                    (count as u64
                        * if *t == vk::IndexType::UINT8_EXT {
                            1
                        } else if *t == vk::IndexType::UINT16 {
                            2
                        } else {
                            4
                        }) as usize,
                )
            {
                let _ = std::fs::write(format!("ibuf_{:?}.bin", t), b);
            }
        }
        // The storage buffers too.
        for (ns, list) in st.ssbos.iter().enumerate() {
            for (i, (addr, size)) in list.iter().enumerate().filter(|(_, u)| u.0 != 0) {
                let bytes = c.k.mem.read_vec(*addr, (*size).min(0x400) as usize).unwrap_or_default();
                let words: Vec<String> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|w| format!("{:.4}", f32::from_bits(u32::from_le_bytes(*w))))
                    .collect();
                eprintln!("[ubolog] stage{ns} s{i} @{addr:x}+{size:x}: {}", words.join(" "));
            }
        }
        // The programs' own constant banks (c1) too.
        for s in &st.stages {
            let words: Vec<String> = s
                .program
                .c1
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| format!("{:.4}", f32::from_bits(u32::from_le_bytes(*w))))
                .collect();
            eprintln!("[ubolog] {} c1 ({} bytes): {}", s.key, s.program.c1.len(), words.join(" "));
        }
        for (stage, ns) in [("vertex", nvn_stage(ShaderStage::Vertex)), ("fragment", nvn_stage(ShaderStage::Fragment))] {
            for (i, (addr, size)) in st.ubos[ns].iter().enumerate().filter(|(_, u)| u.0 != 0) {
                let bytes = c.k.mem.read_vec(*addr, (*size).min(0x1000) as usize).unwrap_or_default();
                let h = {
                    use std::hash::{Hash, Hasher};
                    let mut x = std::collections::hash_map::DefaultHasher::new();
                    bytes.hash(&mut x);
                    i.hash(&mut x);
                    x.finish()
                };
                let mut seen = SEEN.lock().unwrap();
                // Every buffer of a logged (DRAWLOG) frame; otherwise once per contents, 2000 at most.
                if !drawlog_now() && (seen.contains(&h) || seen.len() > 2000) {
                    continue;
                }
                seen.push(h);
                let words: Vec<String> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|w| format!("{:.4}", f32::from_bits(u32::from_le_bytes(*w))))
                    .collect();
                eprintln!("[ubolog] {stage} c{} @{addr:x}+{size:x}: {}", i + 3, words.join(" "));
            }
        }
    }
    let by_size = drawlog_size().is_some_and(|v| v == format!("{}x{}", extent.width, extent.height));
    if by_size {
        // Each fragment uniform buffer's first 0x400 bytes, as words.
        let ns = nvn_stage(ShaderStage::Fragment);
        for (i, (addr, size)) in st.ubos[ns].iter().enumerate().filter(|(_, u)| u.0 != 0) {
            let bytes = c.k.mem.read_vec(*addr, (*size).min(0x1000) as usize).unwrap_or_default();
            let words: Vec<String> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| {
                    let v = u32::from_le_bytes(*w);
                    let f = f32::from_bits(v);
                    if v < 0x1000 { format!("{v}") } else { format!("{f:.4}") }
                })
                .collect();
            eprintln!("[drawubo] fragment c{} @{addr:x}+{size:x}: {}", i + 3, words.join(" "));
        }
    }
    if by_size || by_key || drawlog_now() {
        let ubo: Vec<String> = st
            .ubos
            .iter()
            .enumerate()
            .flat_map(|(s, l)| {
                l.iter()
                    .enumerate()
                    .filter(|(_, u)| u.0 != 0)
                    .map(move |(i, u)| format!("s{s}c{}:{:x}+{:x}", i + 3, u.0, u.1))
            })
            .collect();
        let first_floats = st.ubos[0][0];
        let fl: Vec<String> = if first_floats.0 != 0 {
            c.k.mem
                .read_vec(first_floats.0, 64)
                .unwrap_or_default()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| format!("{:.3}", f32::from_le_bytes(*b)))
                .collect()
        } else {
            Vec::new()
        };
        let vb0 = vertex.first().map(|v| {
            c.k.mem
                .read_vec(v.1, 12)
                .unwrap_or_default()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| format!("{:.3}", f32::from_le_bytes(*b)))
                .collect::<Vec<_>>()
        });
        // SWRC_DRAWLOG_GEOM=1: each logged draw's first vertex stream and
        // its guest indices into geom/ (checking geometry the title built).
        if crate::env_flag!("SWRC_DRAWLOG_GEOM") {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = std::fs::create_dir_all("geom");
            if let Some(v) = vertex.first() {
                let bytes = c.k.mem.read_vec(v.1, (v.2 as usize).min(64 << 20)).unwrap_or_default();
                let _ = std::fs::write(format!("geom/{n:04}_vb_{:x}_s{}.bin", v.1, v.3), bytes);
            }
            if let Some(Index::Guest(a, t)) = index.as_ref() {
                let w = if *t == vk::IndexType::UINT32 { 4 } else if *t == vk::IndexType::UINT8_EXT { 1 } else { 2 };
                let bytes = c.k.mem.read_vec(*a, (count as usize) * w).unwrap_or_default();
                let _ = std::fs::write(format!("geom/{n:04}_ib_{a:x}_w{w}_n{count}.bin"), bytes);
            }
        }
        eprintln!(
            "[draw] poly {:x} tex {texlog:?} {} mode {mode} n {count} inst {instances} idx {:?} vp {:?} sc {:?} colors {:?} depth {:?} attribs {:?} streams {:?} rawstreams {:?} vb {:?} vb0 {:?} ubos {:?} c3[0..16] {:?} ds 0x{:x} po {:?} blendc {:?} blend {:x?} color {:x} cmask {:x} aref {} a2c {} ssbo {:x?} stencil {:x?}",
            st.polygon,
            key.stages.join("+"),
            index.as_ref().map(|i| matches!(i, Index::Generated(_))),
            viewport,
            scissor,
            key.colors,
            key.depth,
            key.attribs
                .iter()
                .map(|a| (a.location, a.stream, a.format.as_raw(), a.offset))
                .collect::<Vec<_>>(),
            key.streams,
            st.streams,
            vertex,
            vb0,
            ubo,
            fl,
            ds,
            st.polygon_offset,
            st.blend_color,
            &st.blend[..2],
            st.color,
            st.channel_mask,
            st.alpha_ref,
            st.alpha_to_coverage,
            st.ssbos.iter().map(|l| &l[..2]).collect::<Vec<_>>(),
            st.stencil
        );
        // Every fragment storage buffer bound past the two above, with its
        // first words.
        let fs: Vec<String> = st.ssbos[1]
            .iter()
            .enumerate()
            .filter(|(i, b)| *i >= 2 && b.0 != 0)
            .map(|(i, &(a, n))| {
                let w = c.k.mem.read_vec(a, (n as usize).min(32)).unwrap_or_default();
                let w: Vec<String> = w.chunks(4).map(|b| format!("{:08x}", u32::from_le_bytes(b.try_into().unwrap_or([0; 4])))).collect();
                format!("{i}:{a:x}+{n:x} [{}]", w.join(" "))
            })
            .collect();
        if !fs.is_empty() {
            eprintln!("[draw-ssbo] fs {}", fs.join(" "));
        }
        // SWRC_DRAWLOG_VUBO=<block>:<floats>,...: also the first floats of
        // these vertex uniform blocks (6:48 is c6's first 48: where a model
        // is placed, when the picture doesn't show it).
        static VUBO: std::sync::OnceLock<Vec<(usize, usize)>> = OnceLock::new();
        let want = VUBO.get_or_init(|| {
            crate::envs::var("SWRC_DRAWLOG_VUBO")
                .map(|v| v.split(',').filter_map(|p| p.split_once(':')).filter_map(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?))).collect())
                .unwrap_or_default()
        });
        for &(block, floats) in want {
            // (103 and up: the fragment stage's block 3 and up.)
            let stage = usize::from(block >= 100);
            let Some(&(addr, size)) = (block % 100).checked_sub(3).and_then(|i| st.ubos[stage].get(i)) else {
                continue;
            };
            if addr == 0 {
                continue;
            }
            let n = (floats * 4).min(size as usize);
            let v: Vec<String> = c.k.mem.read_vec(addr, n).unwrap_or_default().as_chunks::<4>().0.iter().map(|b| format!("{:?}", f32::from_le_bytes(*b))).collect();
            eprintln!("[draw]   vertex c{block} 0x{addr:x}+{size:x}: {}", v.join(" "));
        }
    }
    let d = Draw {
        pipeline: p.clone(),
        resources,
        vertex,
        index,
        count,
        first,
        base_vertex,
        instances,
        base_instance,
        dynamic,
    };
    let mem = &c.k.mem;
    let t3 = (*PHASES_ON).then(std::time::Instant::now);
    let r = g.draw(mem, &d);
    if let (Some(t0), Some(t1), Some(t2), Some(t3)) = (t0, t1, t2, t3) {
        let ns = |a: std::time::Instant, b: std::time::Instant| (b - a).as_nanos() as u64;
        let end = std::time::Instant::now();
        if (end - t1).as_millis() >= 50 {
            eprintln!(
                "[slowdraw] resources {} ms, set-up {} ms, record {} ms",
                (t2 - t1).as_millis(),
                (t3 - t2).as_millis(),
                (end - t3).as_millis()
            );
        }
        for (slot, v) in DRAW_PHASES
            .iter()
            .zip([ns(t0, t1), ns(t1, t2), ns(t2, t3), ns(t3, std::time::Instant::now()), 1])
        {
            slot.fetch_add(v, Ordering::Relaxed);
        }
    }
    let Draw {
        mut resources, mut vertex, ..
    } = d;
    resources.clear();
    vertex.clear();
    DRAW_LISTS.set((resources, vertex));
    r
}

/// SWRC_DRAWLOG_KEY=<part of a shader key>: every draw with such a shader,
/// in any frame (its textures and state, not its uniform buffers: cheap
/// enough not to disturb timing).
fn drawlog_key(st: &DrawState) -> bool {
    static V: std::sync::LazyLock<Option<&'static str>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_DRAWLOG_KEY"));
    (*V).is_some_and(|k| k.split(',').any(|k| st.stages.iter().any(|s| s.key.contains(k))))
}

/// SWRC_DRAWLOG_SIZE (looked up once: draws check it), from presented frame
/// SWRC_DRAWLOG_FROM on (a pass that runs at a scene's restart, not at the
/// first load).
fn drawlog_size() -> Option<&'static str> {
    static V: std::sync::LazyLock<Option<&'static str>> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_DRAWLOG_SIZE"));
    static FROM: std::sync::LazyLock<u64> =
        std::sync::LazyLock::new(|| crate::envs::var("SWRC_DRAWLOG_FROM").and_then(|v| v.parse().ok()).unwrap_or(0));
    (*V).filter(|_| super::cmd::PRESENTS.load(Ordering::Relaxed) >= *FROM)
}

/// SWRC_OPPROF: time in each part of a draw (prepare, resources, the rest of
/// the set-up, recording), and the draw count.
static DRAW_PHASES: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
static PHASES_ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| crate::env_flag!("SWRC_OPPROF"));

/// The draw phases since the last call (SWRC_OPPROF).
pub fn draw_phases() -> Option<String> {
    let v: Vec<u64> = DRAW_PHASES.iter().map(|a| a.swap(0, Ordering::Relaxed)).collect();
    (v[4] > 0).then(|| {
        let per = |x: u64| x as f64 / v[4] as f64 / 1000.0;
        format!(
            "draw phases (us per draw over {}): prepare {:.2}, resources {:.2}, set-up {:.2}, record {:.2}",
            v[4],
            per(v[0]),
            per(v[1]),
            per(v[2]),
            per(v[3])
        ) + &{
            let c: Vec<u64> = crate::vk::draw::COPY_STATS.iter().map(|a| a.swap(0, Ordering::Relaxed)).collect();
            format!("; copies reused {}, made {} ({} KB), made again after writes {}", c[0], c[1], c[3] >> 10, c[2])
                + &{
                    let k: Vec<u64> = crate::vk::geometry::STATS.iter().map(|a| a.swap(0, Ordering::Relaxed)).collect();
                    format!("; meshes asked about {}, unwritten {}, kept {}, written {}", k[0], k[1], k[2], k[3])
                }
                + &crate::memory::WRITERS
                    .lock()
                    .take()
                    .map(|w| format!("; guest writes by thread {w:?}"))
                    .unwrap_or_default()
        }
    })
}

/// NVN's driver constants (c0) for compute: {address, size} descriptors of
/// the uniform buffers at 0x210 + 16 * index and of the storage buffers at
/// 0x310 + 16 * index (compute reaches buffers through these), and the
/// dispatch's workgroup counts x, y, z at 0x200 (gl_NumWorkGroups).
const COMPUTE_UBO_DESCS: usize = 0x210;
const COMPUTE_SSBO_DESCS: usize = 0x310;
const COMPUTE_NUM_GROUPS: usize = 0x200;

fn compute_c0(st: &DrawState, groups: [u32; 3]) -> Vec<u8> {
    let mut c0 = vec![0u8; 0x800];
    // Link's Awakening's tiled lighting indexes its per-tile light lists by
    // row * groups.x + column; with 0 here every row landed on row 0, and
    // only the bottom 64 pixels of the screen were lit right (the rest dim).
    for (i, n) in groups.iter().enumerate() {
        let o = COMPUTE_NUM_GROUPS + 4 * i;
        c0[o..o + 4].copy_from_slice(&n.to_le_bytes());
    }
    let ns = nvn_stage(ShaderStage::Compute);
    for (base, list) in [(COMPUTE_UBO_DESCS, &st.ubos[ns]), (COMPUTE_SSBO_DESCS, &st.ssbos[ns])] {
        for (i, (addr, size)) in list.iter().enumerate() {
            let o = base + 16 * i;
            c0[o..o + 8].copy_from_slice(&addr.to_le_bytes());
            c0[o + 8..o + 12].copy_from_slice(&(*size as u32).to_le_bytes());
        }
    }
    c0
}

/// Where NVN's driver keeps the draw's base instance in c0 for the
/// graphics stages. Shaders pick per-instance data with (instance ID, which
/// excludes the base) + this word. Legends: Z-A (793 of its vertex shaders
/// read it): left 0, its occlusion boxes all drew box 0, every query came
/// back hidden, and its characters' legs bent back once they walked.
const STAGE_BASE_INSTANCE: usize = 0x644;

/// c0 for a graphics stage: zeros but for the base instance.
fn graphics_c0(base_instance: u32) -> std::sync::Arc<[u8]> {
    thread_local! {
        static LAST: std::cell::RefCell<Option<(u32, std::sync::Arc<[u8]>)>> = const { std::cell::RefCell::new(None) };
    }
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        if let Some((b, a)) = &*l
            && *b == base_instance
        {
            return a.clone();
        }
        let mut c0 = vec![0u8; 0x800];
        c0[STAGE_BASE_INSTANCE..STAGE_BASE_INSTANCE + 4].copy_from_slice(&base_instance.to_le_bytes());
        let a: std::sync::Arc<[u8]> = c0.into();
        *l = Some((base_instance, a.clone()));
        a
    })
}

/// NVN's driver constants (c0) for the graphics stages: {address, size}
/// descriptors of a stage's storage buffers at 0x110 + 16 * index for the
/// vertex stage, and a table of 16 per stage after it in pipeline order
/// (tessellation control, evaluation, geometry, then the fragment stage at
/// 0x510). Vertex and fragment are what titles were seen to use.
const STAGE_SSBO_DESCS: usize = 0x110;
const STAGE_SSBO_DESCS_LEN: usize = 0x100;

/// Where a stage's storage buffer descriptors are, by NVN stage number.
fn stage_ssbo_descs(ns: usize) -> usize {
    let order = match ns {
        0 => 0, // vertex
        3 => 1, // tessellation control
        4 => 2, // tessellation evaluation
        2 => 3, // geometry
        _ => 4, // fragment
    };
    STAGE_SSBO_DESCS + order * STAGE_SSBO_DESCS_LEN
}

/// The buffer a graphics-stage shader reaches through the c0 descriptor at
/// `cb`. The translator numbers a shader's storage buffers in the order it
/// meets them (`slot`), which is not the NVN binding index: a shader whose
/// only storage buffer is NVN index 1 has slot 0. The descriptor offset
/// gives the index (the campfire's flame read its particle UVs from index 0
/// instead of 1, and was cut in half; Link's Awakening's fragment shaders
/// read their tiled light lists through 0x510 and 0x520, and with the
/// count and list buffers swapped the rooms had pale squares).
fn stage_buffer(st: &DrawState, ns: usize, cb: i32, slot: u32) -> (u64, u64) {
    let cb = cb as i64;
    let at = |base: usize, list: &[(u64, u64); 16]| {
        let i = (cb - base as i64) / 16;
        (cb >= base as i64 && (cb - base as i64) % 16 == 0 && i < 16).then(|| list[i as usize])
    };
    at(stage_ssbo_descs(ns), &st.ssbos[ns])
        .or_else(|| at(STAGE_SSBO_DESCS, &st.ssbos[ns]))
        .or_else(|| at(COMPUTE_SSBO_DESCS, &st.ssbos[ns]))
        .or_else(|| at(COMPUTE_UBO_DESCS, &st.ubos[ns]))
        .unwrap_or_else(|| st.ssbos[ns].get(slot as usize).copied().unwrap_or((0, 0)))
}

/// The translator reaches a storage buffer found through a c0 descriptor at
/// offsets from the descriptor's address rounded down to its storage
/// buffer alignment (16, GlobalToStorage), so the binding must start there
/// too: bound at the exact address, a buffer that isn't 16-byte aligned
/// was read and written shifted by the remainder.
const SBUF_ALIGN: u64 = 16;

fn storage_range(c: &mut Exec, (addr, size): (u64, u64), cb: i32) -> (u64, u64) {
    let rem = addr % SBUF_ALIGN;
    if cb < 0 || rem == 0 {
        return (addr, size);
    }
    report(c, "sbuf-unaligned", || format!("[nvn] storage buffer 0x{addr:x}+0x{size:x} is not {SBUF_ALIGN}-byte aligned: bound from 0x{:x}", addr - rem));
    (addr - rem, size + rem)
}

/// The buffer a compute shader reaches through the c0 descriptor at `cb`.
fn compute_buffer(st: &DrawState, cb: i32, slot: u32) -> (u64, u64) {
    let ns = nvn_stage(ShaderStage::Compute);
    let cb = cb as i64;
    let at = |base: usize, list: &[(u64, u64); 16]| {
        let i = (cb - base as i64) / 16;
        (cb >= base as i64 && (cb - base as i64) % 16 == 0 && i < 16).then(|| list[i as usize])
    };
    at(COMPUTE_SSBO_DESCS, &st.ssbos[ns])
        .or_else(|| at(COMPUTE_UBO_DESCS, &st.ubos[ns]))
        .unwrap_or_else(|| st.ssbos[ns].get(slot as usize).copied().unwrap_or((0, 0)))
}

/// `indirect`: where the GPU reads the group counts when it gets there
/// (`groups` is what is there now, for the shader's constant).
fn dispatch(c: &mut Exec, g: &mut Backend, st: &DrawState, groups: [u32; 3], indirect: Option<u64>) -> Result<(), String> {
    let s = st.compute.as_ref().ok_or("no compute program bound")?;
    // SWRC_LOSE_DISPATCHES=key:n: leaves out the first n of this program, to
    // see what they were for (a result made once stays missing).
    static LOSE: std::sync::LazyLock<Option<(String, u32)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_LOSE_DISPATCHES")?;
        let (k, n) = v.split_once(':')?;
        Some((k.to_string(), n.parse().ok()?))
    });
    if let Some((k, n)) = &*LOSE
        && s.key.contains(k.as_str())
    {
        static LOST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let i = LOST.fetch_add(1, Ordering::Relaxed);
        if i < *n {
            eprintln!("[dispatch] {} left out ({} of {n}), frame {}", s.key, i + 1, super::cmd::PRESENTS.load(Ordering::Relaxed));
            return Ok(());
        }
    }
    if !s.spirv.images.is_empty() && !crate::vk::storage_images() {
        let key = s.key.clone();
        report(c, &format!("compute-image:{key}"), || format!("[nvn] compute {key} writes images (not bound yet): its output is lost"));
    }
    let input = StageInput {
        stage: ShaderStage::Compute,
        key: &s.key,
        t: &s.spirv,
    };
    let p = crate::stats::span("dispatch: pipeline", || {
        let dev = &g.dev;
        g.res.pipelines.get_compute(dev, &input)
    })?;
    let t_res = crate::env_flag!("SWRC_SLOWFRAMES").then(std::time::Instant::now);
    let ns = nvn_stage(ShaderStage::Compute);
    let mut resources = Vec::with_capacity(p.bindings.iter().map(|b| b.count as usize).sum());
    for b in &p.bindings {
        let r = match b.kind {
            Kind::Support => Res::Null,
            Kind::Uniform(0) => Res::Bytes(compute_c0(st, groups).into()),
            Kind::Uniform(1) => Res::Bytes(s.program.c1.clone()),
            Kind::Uniform(2) => Res::Bytes(st.c2(ns).into()),
            Kind::Uniform(bank) => {
                let (addr, size) = st.ubos[ns].get(bank as usize - 3).copied().unwrap_or((0, 0));
                if addr != 0 { Res::Guest { addr, size } } else { Res::Null }
            }
            Kind::Storage { slot, cb } => {
                let (addr, size) = compute_buffer(st, cb, slot);
                let (addr, size) = if addr != 0 { storage_range(c, (addr, size), cb) } else { (addr, size) };
                if addr != 0 { Res::Guest { addr, size } } else { Res::Null }
            }
            Kind::Texture { slot, part, .. } => {
                resources.extend((0..b.count).map(|j| {
                    let j = if part != 0 { 0 } else { j };
                    let mut handle = st.texture_handle(&c.k.mem, ns, slot, j);
                    // Per game: a texture handle in the images' words of the
                    // driver bank is the image's (a size query or fetch on an
                    // image the shader writes; vk::shader::set_tex_from_images).
                    if handle == 0 && slot & SEPARATE == 0 && crate::vk::shader::tex_from_images() {
                        if let Some(h) = image_slot(slot + j).and_then(|i| st.images[ns].get(i).copied()) {
                            handle = h & 0xF_FFFF;
                        }
                    }
                    let snap = st.samplers.as_ref().and_then(|s| s[ns].get((slot + j) as usize).copied());
                    match texture(c, st, handle, snap) {
                        Some((surface, sampler, _, swizzle)) => Res::Texture { surface, sampler, swizzle },
                        None => Res::Null,
                    }
                }));
                continue;
            }
            Kind::Image { slot, buffer, .. } if !buffer || crate::vk::texel_buffers() => {
                image_res(c, st, st.images[ns].get(image_slot(slot).unwrap_or(IMAGE_SLOTS)).copied())
            }
            Kind::Image { .. } | Kind::Feedback(_) => Res::Null,
        };
        push_binding(&mut resources, b.count, r);
    }
    let mut offset = 0;
    for b in &p.bindings {
        if matches!(b.kind, Kind::Support) {
            let support = stage_support(g, &p, ShaderStage::Compute, &resources, 1.0, 1.0, 1.0);
            resources[offset] = Res::Bytes(support);
        }
        offset += b.count as usize;
    }
    if let Some(t) = t_res {
        crate::stats::span_add("dispatch: resources", t.elapsed().as_nanos() as u64);
    }
    let mem = &c.k.mem;
    if crate::env_flag!("SWRC_DISPATCHLOG") {
        let mut parts = Vec::new();
        let mut offset = 0;
        for b in &p.bindings {
            let r = resources.get(offset);
            offset += b.count as usize;
            if let Some(Res::Guest { addr, size }) = r {
                let n = (*size as usize).min(0x10000);
                let nz = mem.read_vec(*addr, n).map(|v| v.iter().filter(|x| **x != 0).count()).unwrap_or(0);
                // Small uniform blocks: their first words too.
                let words = if matches!(b.kind, Kind::Uniform(_)) && *size <= 0x100 {
                    mem.read_vec(*addr, (*size as usize).min(0x20)).map(|v| format!(" {}", v.iter().map(|x| format!("{x:02x}")).collect::<String>())).unwrap_or_default()
                } else {
                    String::new()
                };
                parts.push(format!("{:?}=0x{addr:x}+0x{size:x} nz{nz}/{n}{words}", b.kind));
            }
        }
        eprintln!("[dispatch] frame {} {} groups {groups:?} {}", super::cmd::PRESENTS.load(Ordering::Relaxed), s.key, parts.join(" "));
    }
    if super::cmd::oplog_now() {
        let list: Vec<String> = resources
            .iter()
            .map(|r| match r {
                Res::Guest { addr, size } => format!("buffer 0x{addr:x}+0x{size:x}"),
                Res::Texture { surface, .. } => format!("texture {surface:x?}"),
                Res::Image { .. } => format!("image {r:x?}"),
                _ => String::new(),
            })
            .filter(|s| !s.is_empty())
            .collect();
        eprintln!("[op]   dispatch {} groups {groups:?}: {}", s.key, list.join("; "));
    }
    crate::stats::span("dispatch: backend", || g.dispatch(mem, &p, &resources, groups, indirect))
}

/// Fragment output types for integer colour targets ({index: "uint"|"sint"}).
/// The shader variants a warm-up list entry's draw used, worked out from
/// its state as `prepare` makes them: (program key, extra job fields), for
/// each of its stages translated for that state (a key with a variant
/// suffix). The alpha test isn't in the entry: its function and reference
/// are found from the suffix (a hash of the fields), trying the usual
/// values. Prepare translates these ahead (swrc shaders), so that the
/// pipelines can be built before the first play (swrc prebuild): most
/// entries have such a stage, and none of them could be built without.
pub fn list_variants(k: &Key) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    let int = |f: vk::Format| {
        let n = format!("{f:?}");
        let s = n.strip_suffix("_PACK32").unwrap_or(&n);
        if s.ends_with("_UINT") {
            Some("uint")
        } else if s.ends_with("_SINT") {
            Some("sint")
        } else {
            None
        }
    };
    let mut attr = serde_json::Map::new();
    for a in &k.attribs {
        if let Some(t) = int(a.format) {
            attr.insert(a.location.to_string(), t.into());
        }
    }
    let fout = key_colors_int(&k.colors);
    let uflt: Vec<usize> = k
        .colors
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(**f, vk::Format::B10G11R11_UFLOAT_PACK32 | vk::Format::E5B9G9R9_UFLOAT_PACK32))
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for key in &k.stages {
        let Some((base, _)) = key.rsplit_once("_v").filter(|(b, v)| b.len() > 3 && v.len() == 8) else { continue };
        let mut extra = serde_json::Map::new();
        match ShaderStage::from_key(base) {
            Some(ShaderStage::Vertex) if !attr.is_empty() => {
                extra.insert("attr".into(), serde_json::Value::Object(attr.clone()));
            }
            Some(ShaderStage::Fragment) => {
                if !fout.is_empty() {
                    extra.insert("fout".into(), serde_json::Value::Object(fout.clone()));
                }
                if !uflt.is_empty() {
                    extra.insert("uflt".into(), serde_json::json!(uflt));
                }
            }
            _ => {}
        }
        let fits = |e: &serde_json::Map<String, serde_json::Value>| Translator::variant_key_of(base, e) == *key;
        if !extra.is_empty() && fits(&extra) {
            out.push((base.to_string(), extra));
            continue;
        }
        if ShaderStage::from_key(base) != Some(ShaderStage::Fragment) {
            continue;
        }
        // The alpha test: NVN's function (1 never ... 7 not equal) and a
        // reference, most often a fraction of 255, 100 or 10.
        let refs = (0..=255).map(|n| n as f32 / 255.0).chain((0..=100).map(|n| n as f32 / 100.0)).chain((0..=256).map(|n| n as f32 / 256.0)).chain((0..=128).map(|n| n as f32 / 128.0));
        let found = refs.flat_map(|r| (1..=7).map(move |f| (f, r))).find_map(|(f, r)| {
            let mut e = extra.clone();
            e.insert("alpha_test".into(), serde_json::json!([f, r]));
            fits(&e).then_some(e)
        });
        if let Some(e) = found {
            out.push((base.to_string(), e));
        }
    }
    out
}

fn key_colors_int(colors: &[vk::Format]) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    for (i, f) in colors.iter().enumerate() {
        let name = format!("{f:?}");
        if name.ends_with("_UINT") || name.ends_with("UINT_PACK32") {
            m.insert(i.to_string(), "uint".into());
        } else if name.ends_with("_SINT") || name.ends_with("SINT_PACK32") {
            m.insert(i.to_string(), "sint".into());
        }
    }
    m
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    /// Draws that differ only in the alpha test's reference, or in alpha to
    /// coverage, share neither shader nor pipeline.
    #[test]
    fn alpha_tests_have_keys_of_their_own() {
        let extra = |func: u32, r: f32| {
            let mut e = serde_json::Map::new();
            e.insert("alpha_test".into(), serde_json::json!([func, r]));
            e
        };
        assert_ne!(extra_key(&extra(5, 0.0)), extra_key(&extra(5, 0.5)));
        assert_ne!(extra_key(&extra(5, 0.5)), extra_key(&extra(7, 0.5)));
        assert_eq!(extra_key(&extra(5, 0.5)), extra_key(&extra(5, 0.5)));
        let uflt = |t: &[usize]| {
            let mut e = serde_json::Map::new();
            e.insert("uflt".into(), serde_json::json!(t));
            e
        };
        assert_ne!(extra_key(&uflt(&[0])), extra_key(&uflt(&[1])));

        let sig = |func: u32, alpha_ref: f32, alpha_to_coverage: bool| {
            let mut v = Vec::new();
            let st = DrawState { color: 3 << 8 | func << 12, alpha_ref, alpha_to_coverage, ..Default::default() };
            signature(&st, 3, &[vk::Format::R8G8B8A8_UNORM], vk::Format::UNDEFINED, vk::Format::UNDEFINED, &mut v);
            v
        };
        assert_ne!(sig(5, 0.0, false), sig(5, 0.5, false));
        assert_ne!(sig(5, 0.5, false), sig(5, 0.5, true));
        // Without a test the reference says nothing.
        assert_eq!(sig(8, 0.0, false), sig(8, 0.5, false));
    }

    #[test]
    fn a_moving_alpha_reference_makes_few_shaders() {
        let mut seen = Vec::new();
        let used: std::collections::HashSet<u32> = (0..10_000).map(|i| alpha_reference(&mut seen, i as f32 / 10_000.0).to_bits()).collect();
        assert!(used.len() <= 64 + 65, "{}", used.len());
        // Between nothing and all: never either of them.
        for r in [0.5 / 255.0, 1.5 / 255.0, 253.5 / 255.0, 254.5 / 255.0] {
            let got = alpha_reference(&mut seen, r);
            assert!(got > 0.0 && got < 1.0 && (got - r).abs() < 1.0 / 64.0, "{r}: {got}");
        }
        assert_eq!((alpha_reference(&mut seen, 0.0), alpha_reference(&mut seen, 1.0)), (0.0, 1.0));
        // Those a title uses from the start stay as they are.
        let mut seen = Vec::new();
        for r in [0.0, 0.5, 0.501, 1.0 / 255.0] {
            assert_eq!(alpha_reference(&mut seen, r), r);
        }
    }

    /// A capture waits for an earlier one only where their memory meets.
    #[test]
    fn captures_that_meet_wait() {
        let mut s = DrawState {
            attribs: vec![106 | 2 << 27],
            tfb: Some([0x40, 0, 0, 0]),
            ..Default::default()
        };
        s.vertex_buffers[2] = (0x1000, 0x100);
        s.tfb_buffers[0] = (0x8000, 0x1000);
        let op = Op { kind: K::DrawArrays, name: "DrawArrays".into(), x: [0; 8], f: [0.0; 8], data: crate::nvn::OpData::new() };
        // The same buffer's start, written before; memory nobody uses.
        assert!(!touches(&s, &op, &[(0x8000, 0x40), (0x5000, 0x100)]));
        // Where it writes next, and what it reads.
        assert!(touches(&s, &op, &[(0x8000, 0x41)]));
        assert!(touches(&s, &op, &[(0x10ff, 1)]));
        // A stream no attribute uses is not read.
        s.vertex_buffers[3] = (0x5000, 0x100);
        assert!(!touches(&s, &op, &[(0x5000, 0x100)]));
        s.ubos[0][4] = (0x5080, 0x10);
        assert!(touches(&s, &op, &[(0x5000, 0x100)]));
    }
}

#[cfg(test)]
mod handle_tests {
    use super::*;

    #[test]
    fn a_table_row_gives_its_handles_and_no_numbers() {
        let (textures, samplers) = (0x5000, 0x800);
        // Handles as the ground has them.
        for h in [0x1b901757, 0x1bc0076d, 0x20200772] {
            assert_eq!(plausible_handle(h, textures, samplers), h);
        }
        // Two numbers, a number alone (1.0, 0.5, 0.3), nothing.
        for v in [0x3f80_0000_3f80_0000, 0x3f80_0000, 0x3f00_0000, 0x3e99_999a, 0] {
            assert_eq!(plausible_handle(v, textures, samplers), 0);
        }
        // Past the pools.
        assert_eq!(plausible_handle(0x1b905000, textures, samplers), 0);
        assert_eq!(plausible_handle(0x80000100, textures, samplers), 0);
    }
}
