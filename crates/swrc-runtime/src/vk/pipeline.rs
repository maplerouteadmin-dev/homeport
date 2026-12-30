//! Graphics pipelines from translated NVN programs and NVN state.
//!
//! Each translated stage numbers its resources from binding 0 (Ryujinx's
//! support buffer) in set 0; stages are given disjoint ranges by adding
//! `STAGE_BINDINGS * stage` to every Binding decoration, so a program's
//! stages share one descriptor set.
//!
//! What can be dynamic state (viewports, scissors, cull mode, front face,
//! topology, depth and stencil tests, depth bias, blend constants, vertex
//! strides, primitive restart) is; the rest is part of the pipeline key.

use super::Device;
use super::shader::{Stage, Translated};
use ash::vk;
use std::collections::HashMap;
use std::sync::Arc;

pub mod library;
pub mod outputs;
pub use library::FRAGMENT_BASE;

/// Bindings reserved per stage.
pub const STAGE_BINDINGS: u32 = 64;

pub fn stage_index(s: Stage) -> u32 {
    match s {
        Stage::Vertex => 0,
        Stage::TessControl => 1,
        Stage::TessEval => 2,
        Stage::Geometry => 3,
        Stage::Fragment => 4,
        Stage::Compute => 0,
    }
}

fn stage_flags(s: Stage) -> vk::ShaderStageFlags {
    match s {
        Stage::Vertex => vk::ShaderStageFlags::VERTEX,
        Stage::TessControl => vk::ShaderStageFlags::TESSELLATION_CONTROL,
        Stage::TessEval => vk::ShaderStageFlags::TESSELLATION_EVALUATION,
        Stage::Geometry => vk::ShaderStageFlags::GEOMETRY,
        Stage::Fragment => vk::ShaderStageFlags::FRAGMENT,
        Stage::Compute => vk::ShaderStageFlags::COMPUTE,
    }
}

/// `stage`, asking for subgroups of 32 where the title needs them
/// (super::set_warp32). `warp` is shared by the stages: nothing follows it.
fn with_warp32<'a>(
    mut stage: vk::PipelineShaderStageCreateInfo<'a>,
    warp: &'a vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo<'a>,
) -> vk::PipelineShaderStageCreateInfo<'a> {
    if super::warp32_stages().contains(stage.stage) {
        stage.p_next = (warp as *const vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo).cast();
    }
    stage
}

/// Adds `base` to every Binding decoration.
pub fn rebase_bindings(spirv: &[u32], base: u32) -> Vec<u32> {
    const OP_DECORATE: u32 = 71;
    const BINDING: u32 = 33;
    let mut out = spirv.to_vec();
    let mut i = 5;
    while i < out.len() {
        let (op, n) = (out[i] & 0xFFFF, (out[i] >> 16) as usize);
        if n == 0 {
            break;
        }
        if op == OP_DECORATE && n >= 4 && out[i + 2] == BINDING {
            out[i + 3] += base;
        }
        i += n;
    }
    out
}

/// Decorates the Position output Invariant. Engines draw a depth pre-pass
/// and then colour with a depth test of EQUAL, from two vertex shaders that
/// compute the same position; without the decoration a compiler may
/// arrange the arithmetic differently in each (fused multiply-adds), the
/// depths differ in the last bit and the colour pass loses pixels or whole
/// meshes (Animal Crossing on NVIDIA: a villager without a head). The
/// translator does not emit it.
pub fn invariant_position(spirv: &[u32]) -> Vec<u32> {
    const OP_DECORATE: u32 = 71;
    const OP_MEMBER_DECORATE: u32 = 72;
    const BUILT_IN: u32 = 11;
    const POSITION: u32 = 0;
    const INVARIANT: u32 = 18;
    let mut out = Vec::with_capacity(spirv.len() + 8);
    out.extend_from_slice(&spirv[..spirv.len().min(5)]);
    let mut i = 5;
    while i < spirv.len() {
        let (op, n) = (spirv[i] & 0xFFFF, (spirv[i] >> 16) as usize);
        if n == 0 || i + n > spirv.len() {
            out.extend_from_slice(&spirv[i..]);
            break;
        }
        let ins = &spirv[i..i + n];
        // Already decorated: leave the module as it is.
        if (op == OP_DECORATE && n >= 3 && ins[2] == INVARIANT) || (op == OP_MEMBER_DECORATE && n >= 4 && ins[3] == INVARIANT) {
            return spirv.to_vec();
        }
        out.extend_from_slice(ins);
        if op == OP_DECORATE && n >= 4 && ins[2] == BUILT_IN && ins[3] == POSITION {
            out.extend_from_slice(&[(3 << 16) | OP_DECORATE, ins[1], INVARIANT]);
        } else if op == OP_MEMBER_DECORATE && n >= 5 && ins[3] == BUILT_IN && ins[4] == POSITION {
            out.extend_from_slice(&[(4 << 16) | OP_MEMBER_DECORATE, ins[1], ins[2], INVARIANT]);
        }
        i += n;
    }
    out
}

/// Reads a multisampled texture as the ordinary one it is here: images have
/// one sample a pixel, and a multisampled type in the shader reads such an
/// image as nothing. Every sample becomes the pixel (Civilization VII copies
/// its depth buffer with a shader that looks at all four). None: the shader
/// has no such texture.
pub fn single_sample(spirv: &[u32]) -> Option<Vec<u32>> {
    const TYPE_INT: u32 = 21;
    const TYPE_IMAGE: u32 = 25;
    const CONSTANT: u32 = 43;
    const IMAGE_FETCH: u32 = 95;
    const IMAGE_QUERY_SIZE: u32 = 104;
    const IMAGE_QUERY_SIZE_LOD: u32 = 103;
    const IMAGE_QUERY_SAMPLES: u32 = 107;
    const COPY_OBJECT: u32 = 83;
    const LOD: u32 = 2;
    const SAMPLE: u32 = 0x40;
    let ops = || {
        let mut i = 5;
        std::iter::from_fn(move || {
            let n = (*spirv.get(i)? >> 16) as usize;
            let op = spirv.get(i..i + n.max(1))?;
            i += n.max(1);
            Some(op)
        })
    };
    let multisampled = |o: &[u32]| o[0] & 0xFFFF == TYPE_IMAGE && o.get(6) == Some(&1);
    if !ops().any(multisampled) {
        return None;
    }
    let (zero, one) = (spirv[3], spirv[3] + 1);
    let mut out = spirv[..5].to_vec();
    out[3] += 2;
    let mut constants = false;
    for o in ops() {
        let at = out.len();
        out.extend_from_slice(o);
        match o[0] & 0xFFFF {
            // The constants the changed instructions use, after the first
            // 32-bit integer type.
            TYPE_INT if o.get(2) == Some(&32) && !constants => {
                constants = true;
                out.extend([4 << 16 | CONSTANT, o[1], zero, 0, 4 << 16 | CONSTANT, o[1], one, 1]);
            }
            TYPE_IMAGE if multisampled(o) => out[at + 6] = 0,
            // type, result, image, coordinates, operand mask, operands (the
            // sample is the only one these have)
            IMAGE_FETCH if o.len() == 7 && o[5] == SAMPLE => {
                out[at + 5] = LOD;
                out[at + 6] = zero;
            }
            IMAGE_QUERY_SIZE if o.len() == 4 => {
                out[at] = 5 << 16 | IMAGE_QUERY_SIZE_LOD;
                out.push(zero);
            }
            IMAGE_QUERY_SAMPLES if o.len() == 4 => {
                out[at] = 4 << 16 | COPY_OBJECT;
                out[at + 3] = one;
            }
            _ => {}
        }
    }
    Some(out)
}

/// What a descriptor binding holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// The support buffer (binding 0 of each stage).
    Support,
    /// A constant bank (1: the program's constants, 3 and up: user buffers).
    Uniform(u32),
    /// A storage buffer: the translator's slot, and the c0 byte offset of
    /// its descriptor (-1: unknown).
    Storage { slot: u32, cb: i32 },
    /// A combined texture: its NVN texture slot (or, bound apart, see
    /// `SEPARATE`), whether it is a texel buffer, and its Ryujinx SamplerType
    /// (dimension, array, shadow bits).
    /// `part`: 0 a combined image and sampler; for a pool array (see
    /// `POOL_HANDLE`) 1 the images alone, 2 the samplers alone.
    Texture { slot: u32, buffer: bool, ty: u32, part: u8 },
    /// A storage image slot (the translator's texture slot: 32 + the NVN
    /// image slot), whether it is a texel buffer, and its SamplerType.
    Image { slot: u32, buffer: bool, ty: u32 },
    /// Transform feedback buffer n, written by an emulating vertex shader.
    Feedback(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub binding: u32,
    pub stage: Stage,
    pub kind: Kind,
    pub count: u32,
    /// Uniform blocks: how many bytes the shader can read
    /// (`shader::uniform_reach`; u32::MAX: not known). Not part of what
    /// makes two bindings the same: they share their layouts.
    pub reach: u32,
    /// Storage buffers: the shader writes it. (As `reach`, not part of what
    /// makes two bindings the same.)
    pub written: bool,
}

impl PartialEq for Binding {
    fn eq(&self, o: &Binding) -> bool {
        (self.binding, self.stage, self.kind, self.count) == (o.binding, o.stage, o.kind, o.count)
    }
}

impl Eq for Binding {}

impl std::hash::Hash for Binding {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        (self.binding, self.stage, self.kind, self.count).hash(h);
    }
}

impl Binding {
    pub fn descriptor_type(&self) -> vk::DescriptorType {
        match self.kind {
            Kind::Support | Kind::Uniform(_) => vk::DescriptorType::UNIFORM_BUFFER,
            Kind::Storage { .. } | Kind::Feedback(_) => vk::DescriptorType::STORAGE_BUFFER,
            Kind::Texture { buffer: false, part: 1, .. } => vk::DescriptorType::SAMPLED_IMAGE,
            Kind::Texture { buffer: false, part: 2, .. } => vk::DescriptorType::SAMPLER,
            Kind::Texture { buffer: false, .. } => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            Kind::Texture { buffer: true, .. } => vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
            Kind::Image { buffer: false, .. } => vk::DescriptorType::STORAGE_IMAGE,
            Kind::Image { buffer: true, .. } => vk::DescriptorType::STORAGE_TEXEL_BUFFER,
        }
    }
}

/// Ryujinx's SamplerType: the low bits are the dimension (2 = buffer).
const SAMPLER_BUFFER: u32 = 2;
/// A texture slot that is a separate texture (the low 8 bits) and a separate
/// sampler (bits 8-15, 0xFF: none, a texel fetch): the shader joins two
/// handles, bound with nvnCommandBufferBindSeparateTexture and -Sampler.
pub const SEPARATE: u32 = 1 << 31;
/// Their first words in the driver bank, and how many of each there can be.
const SEPARATE_TEXTURE_WORD: i64 = 0x168 / 4;
const SEPARATE_SAMPLER_WORD: i64 = 0x568 / 4;

/// A texture slot whose handle is in one of the program's own uniform
/// buffers: the constant bank in bits 16-20, the handle's word below.
pub const IN_UNIFORMS: u32 = 1 << 30;

static UNIFORM_HANDLES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: texture handles a program keeps in its own uniform buffers are
/// read from there. (Taken for words of the driver bank otherwise: another
/// texture, or none.)
pub fn set_uniform_handles(on: bool) {
    UNIFORM_HANDLES.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The slot of a texture whose handle is word `word` of uniform bank `bank`.
fn uniform_slot(bank: u32, word: i64) -> Option<u32> {
    (0..0x4000).contains(&word).then_some(IN_UNIFORMS | bank << 16 | word as u32)
}

/// The translator's handle of a texture (or sampler) array indexed by pool
/// id, for a handle it could not trace to the driver bank (fully bindless).
pub const POOL_HANDLE: i64 = 0x4000_0000;

static POOL_FROM_SEPARATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Per game: pool arrays (`POOL_HANDLE`) bind, in every element, the texture
/// of separate texture slot 0 with separate sampler slot 0. Final Fantasy
/// Resonance's screen-space ray march (cs_b6871050) joins exactly those two
/// driver bank words on every path, but through branches the translator does
/// not follow, so it made a 32-entry pool array; bound empty, it sampled
/// black in hard-edged blocks over the sky and walls.
pub fn set_pool_arrays_from_separate(on: bool) {
    POOL_FROM_SEPARATE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The image slot of a translator's handle: 32 + the NVN image slot.
fn image_slot(handle: i64) -> u32 {
    ((handle - 8).max(0) / 2) as u32
}

/// The texture slot of a translator's handle. NVN's combined texture handles
/// are the driver bank's (c2) words 8 + 2 * slot. A handle joined from two
/// has both words, 14 bits each, in either order, and 1 in the top four bits.
pub fn texture_slot(handle: i64) -> u32 {
    let (texture, sampler) = match (handle >> 28, handle & 0x3FFF, handle >> 14 & 0x3FFF) {
        (0, ..) => (handle, None),
        (_, a, b) if a >= SEPARATE_SAMPLER_WORD => (b, Some(a)),
        (_, a, b) => (a, Some(b)),
    };
    let separate = |t: i64, s: u32| SEPARATE | s << 8 | ((t - SEPARATE_TEXTURE_WORD) / 2) as u32;
    if (SEPARATE_TEXTURE_WORD..SEPARATE_SAMPLER_WORD).contains(&texture) {
        match sampler {
            None => return separate(texture, 0xFF),
            Some(s) if s >= SEPARATE_SAMPLER_WORD => return separate(texture, ((s - SEPARATE_SAMPLER_WORD) / 2).min(0xFE) as u32),
            _ => {}
        }
    }
    ((handle - 8).max(0) / 2) as u32
}

/// The descriptor bindings of a translated stage, rebased.
pub fn bindings(stage: Stage, t: &Translated) -> Vec<Binding> {
    let base = STAGE_BINDINGS * stage_index(stage);
    let mut out = vec![Binding {
        binding: base,
        stage,
        kind: Kind::Support,
        count: 1,
        reach: u32::MAX,
        written: false,
    }];
    let reach = super::shader::uniform_reach(&t.spirv);
    for b in &t.cbufs {
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Uniform(b.slot.max(0) as u32),
            count: 1,
            // (In steps, so that stages reading one buffer mostly share
            // its copy.)
            reach: reach.get(&b.binding).map_or(u32::MAX, |n| n.next_multiple_of(256).max(256)),
            written: false,
        });
    }
    for b in &t.sbufs {
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Storage {
                slot: b.slot.max(0) as u32,
                cb: b.cb_offset as i32,
            },
            count: 1,
            reach: u32::MAX,
            written: b.written,
        });
    }
    if t.tfe_base >= 0 {
        out.extend((0..4).map(|i| Binding {
            binding: base + t.tfe_base as u32 + i,
            stage,
            kind: Kind::Feedback(i),
            count: 1,
            reach: u32::MAX,
            written: true,
        }));
    }
    for b in &t.textures {
        let buffer = b.kind & 0xFF == SAMPLER_BUFFER;
        let pool = b.slot == POOL_HANDLE && !buffer && POOL_FROM_SEPARATE.load(std::sync::atomic::Ordering::Relaxed);
        let part = match (pool, b.kind & 0xFF, b.separate) {
            (false, ..) => 0,
            (true, 0, _) => 2,
            (true, _, true) => 1,
            _ => 0,
        };
        let own = b.bank.filter(|_| UNIFORM_HANDLES.load(std::sync::atomic::Ordering::Relaxed)).and_then(|bank| uniform_slot(bank, b.slot));
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Texture {
                slot: own.unwrap_or_else(|| if pool { SEPARATE } else { texture_slot(b.slot) }),
                buffer,
                ty: b.kind,
                part,
            },
            count: b.count.max(1),
            reach: u32::MAX,
            written: false,
        });
    }
    for b in &t.images {
        let buffer = b.kind & 0xFF == SAMPLER_BUFFER;
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Image {
                slot: image_slot(b.slot),
                buffer,
                ty: b.kind,
            },
            count: b.count.max(1),
            reach: u32::MAX,
            written: false,
        });
    }
    out
}

/// One colour target's blending.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Blend {
    pub enable: bool,
    pub src_rgb: u32,
    pub dst_rgb: u32,
    pub op_rgb: u32,
    pub src_a: u32,
    pub dst_a: u32,
    pub op_a: u32,
    /// r 1, g 2, b 4, a 8
    pub mask: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Attrib {
    pub location: u32,
    pub stream: u32,
    pub format: vk::Format,
    pub offset: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// Translated stage keys, by stage.
    pub stages: Vec<String>,
    pub attribs: Vec<Attrib>,
    /// Streams in use: (index, per instance).
    pub streams: Vec<(u32, bool)>,
    pub colors: Vec<vk::Format>,
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub blends: Vec<Blend>,
    pub logic_op: Option<u32>,
    /// vk::PolygonMode raw value.
    pub polygon_mode: i32,
    pub topology_class: u32,
    pub depth_clamp: bool,
    pub depth_minus_one: bool,
    pub patch_points: u32,
    /// Alpha to coverage (MultisampleState): with one sample, a fragment
    /// whose alpha is under one half is dropped (foliage edges).
    pub alpha_to_coverage: bool,
}

impl Key {
    /// One line of the warm-up list (see `warm_list`).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "s": self.stages,
            "a": self.attribs.iter().map(|a| [a.location as i64, a.stream as i64, a.format.as_raw() as i64, a.offset as i64]).collect::<Vec<_>>(),
            "st": self.streams,
            "c": self.colors.iter().map(|f| f.as_raw()).collect::<Vec<_>>(),
            "d": self.depth.as_raw(),
            "sc": self.stencil.as_raw(),
            "b": self.blends.iter().map(|b| [b.enable as u32, b.src_rgb, b.dst_rgb, b.op_rgb, b.src_a, b.dst_a, b.op_a, b.mask]).collect::<Vec<_>>(),
            "l": self.logic_op,
            "pm": self.polygon_mode,
            "tc": self.topology_class,
            "dc": self.depth_clamp,
            "dm": self.depth_minus_one,
            "pp": self.patch_points,
            "atc": self.alpha_to_coverage,
        })
    }

    pub fn from_json(v: &serde_json::Value) -> Option<Key> {
        let u = |v: &serde_json::Value| v.as_u64().map(|n| n as u32);
        let list = |k: &str| v.get(k).and_then(|x| x.as_array());
        Some(Key {
            stages: list("s")?.iter().map(|s| s.as_str().map(String::from)).collect::<Option<_>>()?,
            attribs: list("a")?
                .iter()
                .map(|a| {
                    let a = a.as_array()?;
                    Some(Attrib {
                        location: u(a.first()?)?,
                        stream: u(a.get(1)?)?,
                        format: vk::Format::from_raw(a.get(2)?.as_i64()? as i32),
                        offset: u(a.get(3)?)?,
                    })
                })
                .collect::<Option<_>>()?,
            streams: list("st")?.iter().map(|s| Some((u(s.get(0)?)?, s.get(1)?.as_bool()?))).collect::<Option<_>>()?,
            colors: list("c")?
                .iter()
                .map(|f| Some(vk::Format::from_raw(f.as_i64()? as i32)))
                .collect::<Option<_>>()?,
            depth: vk::Format::from_raw(v.get("d")?.as_i64()? as i32),
            stencil: vk::Format::from_raw(v.get("sc")?.as_i64()? as i32),
            blends: list("b")?
                .iter()
                .map(|b| {
                    let b: Vec<u32> = b.as_array()?.iter().map(u).collect::<Option<_>>()?;
                    (b.len() == 8).then(|| Blend {
                        enable: b[0] != 0,
                        src_rgb: b[1],
                        dst_rgb: b[2],
                        op_rgb: b[3],
                        src_a: b[4],
                        dst_a: b[5],
                        op_a: b[6],
                        mask: b[7],
                    })
                })
                .collect::<Option<_>>()?,
            logic_op: v.get("l").and_then(u),
            polygon_mode: v.get("pm")?.as_i64()? as i32,
            topology_class: u(v.get("tc")?)?,
            depth_clamp: v.get("dc")?.as_bool()?,
            depth_minus_one: v.get("dm")?.as_bool()?,
            patch_points: u(v.get("pp")?)?,
            alpha_to_coverage: v.get("atc").and_then(|b| b.as_bool()).unwrap_or(false),
        })
    }
}

/// The pipelines built in earlier runs (shader_cache/pipelines.list), one
/// key per line, so they can be built again at start instead of mid-game.
fn warm_list_path() -> std::path::PathBuf {
    vk_cache_path().with_file_name("pipelines.list")
}

/// Keys from the warm-up list, without repeats (newest last).
pub fn warm_list() -> Vec<Key> {
    // Opening it first cleans a list with repeated lines (`WarmList::open`).
    with_warm_list(|_| ());
    keys_of(&std::fs::read_to_string(warm_list_path()).unwrap_or_default())
}

/// The keys of a warm-up list's text, without repeats.
fn keys_of(text: &str) -> Vec<Key> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| Key::from_json(&v))
        .filter(|k| seen.insert(k.clone()))
        .collect()
}

/// The warm-up list's file (for shared lists: `crate::warmshare`).
pub fn warm_list_file() -> std::path::PathBuf {
    warm_list_path()
}

/// The warm-up list open for adding to, with the keys it holds: a key is
/// added once. It used to be added again each time its pipeline was built
/// on a draw (one built by a draw before the warm-up got to it, or after
/// the driver's cache lost it), and the file kept growing: one Shining
/// Pearl list had 17,010 lines for 3,094 pipelines.
struct WarmList {
    known: std::collections::HashSet<Key>,
    file: Option<std::fs::File>,
}

impl WarmList {
    /// Reads the list at `path`; one with repeated lines is written again
    /// without them, once (via a temporary file).
    fn open(path: &std::path::Path) -> WarmList {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let mut known = std::collections::HashSet::new();
        let mut lines = std::collections::HashSet::new();
        let mut kept = String::with_capacity(text.len());
        let mut dropped = 0usize;
        for l in text.lines() {
            // By key (a line of an older version may spell one differently);
            // a line this version cannot read is kept, once.
            let new = match serde_json::from_str::<serde_json::Value>(l).ok().and_then(|v| Key::from_json(&v)) {
                Some(k) => known.insert(k),
                None => !l.trim().is_empty() && lines.insert(l),
            };
            if new {
                kept.push_str(l);
                kept.push('\n');
            } else {
                dropped += 1;
            }
        }
        if dropped > 0 {
            let tmp = path.with_extension("list.tmp");
            if std::fs::write(&tmp, &kept).is_ok() && std::fs::rename(&tmp, path).is_ok() {
                eprintln!("[vk] warm-up list: {dropped} repeated lines removed, {} kept", known.len());
            }
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
        WarmList { known, file }
    }

    /// Adds `key` unless the list has it; whether it was new.
    fn add(&mut self, key: &Key) -> bool {
        if !self.known.insert(key.clone()) {
            return false;
        }
        if let Some(f) = self.file.as_mut() {
            use std::io::Write;
            let _ = writeln!(f, "{}", key.to_json());
        }
        true
    }
}

fn with_warm_list<R>(f: impl FnOnce(&mut WarmList) -> R) -> R {
    static LIST: std::sync::Mutex<Option<WarmList>> = std::sync::Mutex::new(None);
    let mut l = LIST.lock().unwrap();
    f(l.get_or_insert_with(|| WarmList::open(&warm_list_path())))
}

/// Adds a built pipeline's key to the warm-up list; whether it was new to
/// it (one that was not is in the driver's cache too, as a rule).
fn remember(key: &Key) -> bool {
    with_warm_list(|l| l.add(key))
}

/// A pipeline for tests that draw: `wgsl` with a vertex entry `vs__` and a
/// fragment entry `fs__` (one RGBA8 target), whose one uniform buffer is
/// group 0, binding 0, for the fragment shader.
#[cfg(test)]
pub(crate) fn test_pipeline(dev: &Device, wgsl: &str) -> Arc<Pipeline> {
    test_pipeline_of(dev, wgsl, false)
}

#[cfg(test)]
pub(crate) fn test_pipeline_of(dev: &Device, wgsl: &str, storage: bool) -> Arc<Pipeline> {
    let d = &dev.device;
    let parsed = naga::front::wgsl::parse_str(wgsl).unwrap();
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&parsed)
        .unwrap();
    let module = |stage: naga::ShaderStage, entry: &str| {
        let po = naga::back::spv::PipelineOptions { shader_stage: stage, entry_point: entry.into() };
        let words = naga::back::spv::write_vec(&parsed, &info, &naga::back::spv::Options::default(), Some(&po)).unwrap();
        // (`build` starts every stage at "main".)
        let words = rename_entry(words, entry);
        unsafe { d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None) }.unwrap()
    };
    let stages = [
        (vk::ShaderStageFlags::VERTEX, module(naga::ShaderStage::Vertex, "vs__")),
        (vk::ShaderStageFlags::FRAGMENT, module(naga::ShaderStage::Fragment, "fs__")),
    ];
    let binding = [vk::DescriptorSetLayoutBinding::default()
        .binding(0)
        .descriptor_type(if storage { vk::DescriptorType::STORAGE_BUFFER } else { vk::DescriptorType::UNIFORM_BUFFER })
        .descriptor_count(1)
        .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
    let push = dev.push.is_some();
    let flags = if push { vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR } else { vk::DescriptorSetLayoutCreateFlags::empty() };
    let set_layout = unsafe { d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().flags(flags).bindings(&binding), None) }.unwrap();
    let layout = unsafe { d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]), None) }.unwrap();
    let key = Key {
        stages: vec!["test".into()],
        attribs: Vec::new(),
        streams: Vec::new(),
        colors: vec![vk::Format::R8G8B8A8_UNORM],
        depth: vk::Format::UNDEFINED,
        stencil: vk::Format::UNDEFINED,
        blends: Vec::new(),
        logic_op: None,
        polygon_mode: 0,
        topology_class: 2,
        depth_clamp: false,
        depth_minus_one: false,
        patch_points: 0,
        alpha_to_coverage: false,
    };
    let pipeline = build(d, false, vk::PipelineCache::null(), &key, &stages, layout, vk::PipelineCreateFlags::empty()).unwrap();
    Arc::new(Pipeline {
        pipeline,
        layout,
        set_layout,
        bindings: vec![Binding { binding: 0, stage: Stage::Fragment, kind: if storage { Kind::Storage { slot: 0, cb: -1 } } else { Kind::Uniform(0) }, count: 1, reach: if storage { u32::MAX } else { 256 }, written: storage }],
        push,
        again: None,
        frag_set_layout: vk::DescriptorSetLayout::null(),
        linked: false,
    })
}

/// The four-letter entry point `from` called "main" in SPIR-V words.
#[cfg(test)]
fn rename_entry(mut words: Vec<u32>, from: &str) -> Vec<u32> {
    let word = |s: &str| u32::from_le_bytes(s.as_bytes().try_into().unwrap());
    let at = words.windows(2).position(|w| w == [word(from), 0]).expect("the entry point's name");
    words[at] = word("main");
    words
}

/// The driver's part of making a graphics pipeline (its compile, the slow
/// part): from owned inputs, so it can run on a worker thread.
fn build(
    device: &ash::Device,
    depth_clip_control: bool,
    pc: vk::PipelineCache,
    key: &Key,
    stages: &[(vk::ShaderStageFlags, vk::ShaderModule)],
    layout: vk::PipelineLayout,
    flags: vk::PipelineCreateFlags,
) -> Result<vk::Pipeline, String> {
    let warp = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(32);
    let infos: Vec<vk::PipelineShaderStageCreateInfo> = stages
        .iter()
        .map(|(f, m)| with_warp32(vk::PipelineShaderStageCreateInfo::default().stage(*f).module(*m).name(c"main"), &warp))
        .collect();
    let (vb, va) = vertex_descriptions(key);
    let vertex = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&vb)
        .vertex_attribute_descriptions(&va);
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(topology(key));
    let tess = vk::PipelineTessellationStateCreateInfo::default().patch_control_points(key.patch_points.max(1));
    let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default().negative_one_to_one(key.depth_minus_one);
    let mut viewport = vk::PipelineViewportStateCreateInfo::default();
    if depth_clip_control {
        viewport = viewport.push_next(&mut clip);
    }
    let mut provoking = vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT::default().provoking_vertex_mode(vk::ProvokingVertexModeEXT::LAST_VERTEX);
    let mut raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::from_raw(key.polygon_mode))
        .depth_clamp_enable(key.depth_clamp)
        .line_width(1.0);
    if super::last_vertex() {
        raster = raster.push_next(&mut provoking);
    }
    let ms = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1)
        .alpha_to_coverage_enable(key.alpha_to_coverage);
    let ds = vk::PipelineDepthStencilStateCreateInfo::default();
    let attachments = blend_attachments(key);
    let mut blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    if let Some(op) = key.logic_op {
        blend = blend.logic_op_enable(true).logic_op(vk::LogicOp::from_raw(op as i32));
    }
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&DYNAMIC);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&key.colors)
        .depth_attachment_format(key.depth)
        .stencil_attachment_format(key.stencil);
    let mut info = vk::GraphicsPipelineCreateInfo::default()
        .flags(flags)
        .stages(&infos)
        .vertex_input_state(&vertex)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&ms)
        .depth_stencil_state(&ds)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering);
    if key.topology_class == 3 {
        info = info.tessellation_state(&tess);
    }
    let pipeline = unsafe { device.create_graphics_pipelines(pc, &[info], None) }
        .map_err(|(_, e)| format!("vkCreateGraphicsPipelines ({}): {e}", key.stages.join(" + ")))?[0];
    crate::startup::built();
    Ok(pipeline)
}

/// A key's vertex streams and attributes (strides are dynamic).
fn vertex_descriptions(key: &Key) -> (Vec<vk::VertexInputBindingDescription>, Vec<vk::VertexInputAttributeDescription>) {
    let vb: Vec<vk::VertexInputBindingDescription> = key
        .streams
        .iter()
        .map(|(i, inst)| {
            vk::VertexInputBindingDescription::default().binding(*i).stride(0).input_rate(if *inst {
                vk::VertexInputRate::INSTANCE
            } else {
                vk::VertexInputRate::VERTEX
            })
        })
        .collect();
    let va: Vec<vk::VertexInputAttributeDescription> = key
        .attribs
        .iter()
        .map(|a| {
            vk::VertexInputAttributeDescription::default()
                .location(a.location)
                .binding(a.stream)
                .format(a.format)
                .offset(a.offset)
        })
        .collect();
    (vb, va)
}

fn topology(key: &Key) -> vk::PrimitiveTopology {
    match key.topology_class {
        0 => vk::PrimitiveTopology::POINT_LIST,
        1 => vk::PrimitiveTopology::LINE_LIST,
        3 => vk::PrimitiveTopology::PATCH_LIST,
        _ => vk::PrimitiveTopology::TRIANGLE_LIST,
    }
}

fn blend_attachments(key: &Key) -> Vec<vk::PipelineColorBlendAttachmentState> {
    (0..key.colors.len())
        .map(|i| {
            let b = key.blends.get(i).copied().unwrap_or(Blend {
                mask: 0xF,
                ..Default::default()
            });
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(b.enable)
                .src_color_blend_factor(blend_factor(b.src_rgb))
                .dst_color_blend_factor(blend_factor(b.dst_rgb))
                .color_blend_op(blend_op(b.op_rgb))
                .src_alpha_blend_factor(blend_factor(b.src_a))
                .dst_alpha_blend_factor(blend_factor(b.dst_a))
                .alpha_blend_op(blend_op(b.op_a))
                .color_write_mask(vk::ColorComponentFlags::from_raw(b.mask & 0xF))
        })
        .collect()
}

pub struct Pipeline {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub set_layout: vk::DescriptorSetLayout,
    pub bindings: Vec<Binding>,
    /// The set layout is for push descriptors (see Device::push).
    pub push: bool,
    /// What `Cache::loop_variant` makes it again from (feedback loops only).
    again: Option<Arc<Again>>,
    /// Linked from libraries (library.rs), drawn with until the optimised
    /// pipeline is built: its bindings from FRAGMENT_BASE on are in a second
    /// set, of this layout (null: one set).
    pub frag_set_layout: vk::DescriptorSetLayout,
    pub linked: bool,
}

/// A graphics pipeline's key and shaders.
struct Again {
    key: Key,
    modules: Vec<(vk::ShaderStageFlags, vk::ShaderModule)>,
}

impl Again {
    fn of(dev: &Device, key: &Key, modules: &[(vk::ShaderStageFlags, vk::ShaderModule)]) -> Option<Arc<Again>> {
        dev.feedback_loop.then(|| {
            Arc::new(Again {
                key: key.clone(),
                modules: modules.to_vec(),
            })
        })
    }
}

/// The stages of one pipeline.
#[derive(Clone, Copy)]
pub struct StageInput<'a> {
    pub stage: Stage,
    pub key: &'a str,
    pub t: &'a Translated,
}

pub struct Cache {
    modules: HashMap<String, vk::ShaderModule>,
    compute: HashMap<String, Result<Arc<Pipeline>, String>>,
    layouts: HashMap<Vec<Binding>, (vk::DescriptorSetLayout, vk::PipelineLayout, bool)>,
    pipelines: HashMap<Key, Arc<Pipeline>>,
    /// Pipelines made again for draws that sample their own target in a
    /// feedback loop, by the ordinary one (None: being made, or it failed).
    loops: HashMap<vk::Pipeline, Option<vk::Pipeline>>,
    failed: HashMap<Key, String>,
    /// Being compiled on a worker thread.
    building: std::collections::HashSet<Key>,
    /// The driver's pipeline cache, kept on disk between runs so pipelines
    /// built before need no driver compile (first-time stutter).
    vk_cache: vk::PipelineCache,
    /// Pipelines created since the cache was last saved.
    unsaved: u32,
    /// Pipeline libraries (library.rs).
    libs: library::Libraries,
    /// Linked pipelines replaced by their optimised ones, destroyed after
    /// this many more submissions have completed (`tick`).
    retired: Vec<(vk::Pipeline, usize)>,
    /// Vertex shaders with the outputs a fragment shader reads and they
    /// never write (outputs.rs), by vertex and fragment key: the changed
    /// shader's key and translation (None: nothing to add).
    defaults: HashMap<String, HashMap<String, Option<(String, Arc<Translated>)>>>,
}

/// SWRC_NO_DEFAULT_OUTPUTS=1: vertex shaders are used as translated, the
/// outputs they never write left undefined (outputs.rs).
fn default_outputs_on() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| !crate::env_flag!("SWRC_NO_DEFAULT_OUTPUTS"));
    *ON
}

/// Where the pipeline cache lives: next to the translated shaders.
fn vk_cache_path() -> std::path::PathBuf {
    std::env::var_os("SWRC_SHADER_CACHE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("shader_cache"))
        .join("pipelines.vkcache")
}

/// Time spent creating pipelines (microseconds) and how many, for
/// SWRC_SLOWFRAMES.
pub static CREATE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static CREATED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The error while a pipeline compiles on a worker thread: draws that need
/// it are skipped until it is ready (the driver compile of a new pipeline
/// took milliseconds on the GPU thread, dozens at once in a new area).
pub const PENDING: &str = "pipeline compiling";

/// Set for a title whose draws must wait for their shader and pipeline
/// instead of being skipped while those are made in the background
/// (quirks.rs): one that renders a table once, at a scene's load, and
/// samples it for the rest of the scene. Super Mario Odyssey's colour
/// grading table is one draw into eight layers; skipped, the whole scene
/// stays black.
static DRAWS_WAIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_draws_wait(on: bool) {
    DRAWS_WAIT.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether shaders and pipelines are made on the GPU thread, the draw
/// waiting (SWRC_SYNC_SHADERS and SWRC_SYNC_PIPELINES do the same for one
/// run of any title).
pub fn draws_wait() -> bool {
    DRAWS_WAIT.load(std::sync::atomic::Ordering::Relaxed) || table_bound()
}

/// Whether the targets bound now are a small 3D, layered or cube texture: a
/// table (colour grading, lighting probes) that games often draw once, at a
/// scene's load. Draws into it wait in every title; skipped, the table stays
/// empty and the scene black (Animal Crossing's opening, with no shaders
/// cached yet). Or a picture that may be drawn only now (`new_picture`).
static TABLE_BOUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_table_bound(on: bool) {
    TABLE_BOUND.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn table_bound() -> bool {
    TABLE_BOUND.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set for a title that keeps pictures as large as the screen too: draws into
/// one that has only just begun to be drawn (no depth buffer) wait as the
/// small ones do.
static SCREEN_PICTURES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_screen_pictures(on: bool) {
    SCREEN_PICTURES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn screen_pictures() -> bool {
    SCREEN_PICTURES.load(std::sync::atomic::Ordering::Relaxed)
}

/// A colour target: address, size, format, and the layer and level drawn.
pub type TargetId = (u64, u32, u32, u32, (u32, u32));

/// Colour targets drawn lately: the first and the last presented frame of the
/// run of frames each was bound in.
#[derive(Default)]
pub struct RecentTargets(HashMap<TargetId, (u64, u64)>);

impl RecentTargets {
    /// Frames a target stays new for, and the longest pause in a run (games
    /// take turns between two or three copies of a target).
    const NEW: u64 = 8;
    const PAUSE: u64 = 3;

    /// Notes that `t` is bound in `frame`; whether it has only just begun to
    /// be drawn, so that this could be the one time.
    pub fn bind(&mut self, t: TargetId, frame: u64) -> bool {
        if self.0.len() >= 1024 {
            self.0.retain(|_, r| frame <= r.1 + Self::PAUSE);
        }
        let run = self.0.entry(t).or_insert((frame, frame));
        if frame > run.1 + Self::PAUSE {
            run.0 = frame;
        }
        run.1 = frame;
        frame - run.0 < Self::NEW
    }
}

/// Pipelines finished by the workers, for `Cache::collect`.
static BUILT: std::sync::Mutex<Vec<(Key, Result<Pipeline, String>)>> = std::sync::Mutex::new(Vec::new());

/// Warm-up pipelines finished outside the GPU lock, for `Cache::collect`
/// (already in the warm-up list and in the driver's cache: not counted).
static WARMED: std::sync::Mutex<Vec<(Key, Result<Pipeline, String>)>> = std::sync::Mutex::new(Vec::new());

/// A warm-up pipeline's inputs (`Cache::warm_prepare`).
pub struct WarmJob {
    key: Key,
    device: ash::Device,
    dcc: bool,
    pc: vk::PipelineCache,
    modules: Vec<(vk::ShaderStageFlags, vk::ShaderModule)>,
    layout: vk::PipelineLayout,
    set_layout: vk::DescriptorSetLayout,
    bindings: Vec<Binding>,
    push: bool,
    again: Option<Arc<Again>>,
}

impl WarmJob {
    /// The driver's compile (the pipeline cache is synchronized by the
    /// driver); the result goes to the next `Cache::collect`. Whether it
    /// was built.
    pub fn build(self) -> bool {
        let r = build(&self.device, self.dcc, self.pc, &self.key, &self.modules, self.layout, vk::PipelineCreateFlags::empty()).map(|pipeline| Pipeline {
            pipeline,
            layout: self.layout,
            set_layout: self.set_layout,
            bindings: self.bindings,
            push: self.push,
            again: self.again,
            frag_set_layout: vk::DescriptorSetLayout::null(),
            linked: false,
        });
        let ok = r.is_ok();
        WARMED.lock().unwrap().push((self.key, r));
        ok
    }
}

/// A compute pipeline built with the driver only for its caches (the
/// pipeline cache and the driver's own on disk): `Cache::compute_prepare`.
pub struct ComputeJob {
    key: String,
    device: ash::Device,
    pc: vk::PipelineCache,
    module: vk::ShaderModule,
    layout: vk::PipelineLayout,
}

impl ComputeJob {
    /// Builds the pipeline and lets it go (the next one made the same way
    /// comes from the caches). Whether it was built.
    pub fn build(self) -> bool {
        match create_compute(&self.device, self.pc, self.module, self.layout) {
            Ok(p) => {
                unsafe { self.device.destroy_pipeline(p, None) };
                true
            }
            Err(e) => {
                eprintln!("[vk] compute pipeline {} not built ahead: {e}", self.key);
                false
            }
        }
    }
}

/// The compute pipeline of `module` (made the same way during play and
/// ahead of it, so that one finds the other in the caches).
fn create_compute(d: &ash::Device, pc: vk::PipelineCache, module: vk::ShaderModule, layout: vk::PipelineLayout) -> Result<vk::Pipeline, vk::Result> {
    let warp = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(32);
    let stage = with_warp32(vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(c"main"), &warp);
    let info = vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout);
    unsafe { d.create_compute_pipelines(pc, &[info], None) }.map(|v| v[0]).map_err(|(_, e)| e)
}

/// Feedback loop variants finished by the workers: (ordinary, variant).
static LOOPS_BUILT: std::sync::Mutex<Vec<(vk::Pipeline, vk::Pipeline)>> = std::sync::Mutex::new(Vec::new());

/// Runs `job` on one of the pipeline workers (three), after the jobs
/// already waiting.
fn background(job: Box<dyn FnOnce() + Send>) {
    queue(job, false);
}

/// Runs `job` on a pipeline worker before the jobs waiting: a shader library
/// a draw is waiting for, which links in a fraction of the time of the
/// optimised pipelines queued with it.
fn background_first(job: Box<dyn FnOnce() + Send>) {
    queue(job, true);
}

type Job = Box<dyn FnOnce() + Send>;

/// The workers' jobs: those to run first, then the rest, each in order.
type Queues = (std::sync::Mutex<[std::collections::VecDeque<Job>; 2]>, std::sync::Condvar);

fn queue(job: Job, first: bool) {
    static Q: std::sync::OnceLock<Arc<Queues>> = std::sync::OnceLock::new();
    let q = Q.get_or_init(|| {
        let q: Arc<Queues> = Arc::new(Default::default());
        for i in 0..3 {
            let q = q.clone();
            let _ = std::thread::Builder::new().name(format!("swrc-pipeline-{i}")).spawn(move || {
                loop {
                    let job = {
                        let mut jobs = q.0.lock().unwrap();
                        loop {
                            match jobs[0].pop_front().or_else(|| jobs[1].pop_front()) {
                                Some(j) => break j,
                                None => jobs = q.1.wait(jobs).unwrap(),
                            }
                        }
                    };
                    job();
                }
            });
        }
        q
    });
    q.0.lock().unwrap()[if first { 0 } else { 1 }].push_back(job);
    q.1.notify_one();
}

/// Saves after this many new pipelines (and when the device goes away).
const SAVE_EVERY: u32 = 16;

fn blend_factor(f: u32) -> vk::BlendFactor {
    use vk::BlendFactor as B;
    match f {
        1 => B::ZERO,
        2 => B::ONE,
        3 => B::SRC_COLOR,
        4 => B::ONE_MINUS_SRC_COLOR,
        5 => B::SRC_ALPHA,
        6 => B::ONE_MINUS_SRC_ALPHA,
        7 => B::DST_ALPHA,
        8 => B::ONE_MINUS_DST_ALPHA,
        9 => B::DST_COLOR,
        10 => B::ONE_MINUS_DST_COLOR,
        11 => B::SRC_ALPHA_SATURATE,
        16 => B::SRC1_COLOR,
        17 => B::ONE_MINUS_SRC1_COLOR,
        18 => B::SRC1_ALPHA,
        19 => B::ONE_MINUS_SRC1_ALPHA,
        97 => B::CONSTANT_COLOR,
        98 => B::ONE_MINUS_CONSTANT_COLOR,
        99 => B::CONSTANT_ALPHA,
        100 => B::ONE_MINUS_CONSTANT_ALPHA,
        _ => B::ONE,
    }
}

fn blend_op(e: u32) -> vk::BlendOp {
    match e {
        2 => vk::BlendOp::SUBTRACT,
        3 => vk::BlendOp::REVERSE_SUBTRACT,
        4 => vk::BlendOp::MIN,
        5 => vk::BlendOp::MAX,
        _ => vk::BlendOp::ADD,
    }
}

/// The dynamic states every pipeline takes.
pub const DYNAMIC: [vk::DynamicState; 21] = [
    vk::DynamicState::VIEWPORT_WITH_COUNT,
    vk::DynamicState::SCISSOR_WITH_COUNT,
    vk::DynamicState::CULL_MODE,
    vk::DynamicState::FRONT_FACE,
    vk::DynamicState::PRIMITIVE_TOPOLOGY,
    vk::DynamicState::DEPTH_TEST_ENABLE,
    vk::DynamicState::DEPTH_WRITE_ENABLE,
    vk::DynamicState::DEPTH_COMPARE_OP,
    vk::DynamicState::DEPTH_BOUNDS_TEST_ENABLE,
    vk::DynamicState::STENCIL_TEST_ENABLE,
    vk::DynamicState::STENCIL_OP,
    vk::DynamicState::DEPTH_BIAS_ENABLE,
    vk::DynamicState::PRIMITIVE_RESTART_ENABLE,
    vk::DynamicState::RASTERIZER_DISCARD_ENABLE,
    vk::DynamicState::VERTEX_INPUT_BINDING_STRIDE,
    vk::DynamicState::DEPTH_BIAS,
    vk::DynamicState::BLEND_CONSTANTS,
    vk::DynamicState::DEPTH_BOUNDS,
    vk::DynamicState::STENCIL_COMPARE_MASK,
    vk::DynamicState::STENCIL_WRITE_MASK,
    vk::DynamicState::STENCIL_REFERENCE,
];

impl Cache {
    pub fn new() -> Cache {
        Cache {
            modules: HashMap::new(),
            compute: HashMap::new(),
            layouts: HashMap::new(),
            pipelines: HashMap::new(),
            loops: HashMap::new(),
            failed: HashMap::new(),
            building: Default::default(),
            vk_cache: vk::PipelineCache::null(),
            unsaved: 0,
            libs: Default::default(),
            retired: Vec::new(),
            defaults: HashMap::new(),
        }
    }

    /// The vertex shader of a vertex + fragment pipeline, with the outputs
    /// the fragment shader reads and it never writes (outputs.rs): its key
    /// and translation, None when it needs none.
    fn with_default_outputs(&mut self, stages: &[StageInput]) -> Option<(usize, String, Arc<Translated>)> {
        if stages.len() != 2 || !default_outputs_on() {
            return None;
        }
        let v = stages.iter().position(|s| s.stage == Stage::Vertex)?;
        let f = stages.iter().position(|s| s.stage == Stage::Fragment)?;
        let (vs, fs) = (stages[v], stages[f]);
        if let Some(got) = self.defaults.get(vs.key).and_then(|m| m.get(fs.key)) {
            return got.as_ref().map(|(k, t)| (v, k.clone(), t.clone()));
        }
        let made = outputs::with_defaults(&vs.t.spirv, &fs.t.spirv).map(|spirv| {
            let mask = outputs::missing_mask(&vs.t.spirv, &fs.t.spirv);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("[vk] vertex shaders get the outputs their fragment shaders read and they never write, as (0, 0, 0, 1) (SWRC_NO_DEFAULT_OUTPUTS=1: off)"));
            if crate::env_flag!("SWRC_SHADERLOG") {
                eprintln!("[vk] {} + {}: outputs {mask:#x} added as (0, 0, 0, 1)", vs.key, fs.key);
            }
            (format!("{}+out{mask:x}", vs.key), Arc::new(Translated { spirv, ..vs.t.clone() }))
        });
        let r = made.as_ref().map(|(k, t)| (v, k.clone(), t.clone()));
        self.defaults.entry(vs.key.to_string()).or_default().insert(fs.key.to_string(), made);
        r
    }

    /// The pipeline cache, loaded from disk on first use. Data from another
    /// driver or GPU is ignored by Vulkan (its header does not match).
    fn vk_cache(&mut self, dev: &Device) -> vk::PipelineCache {
        if self.vk_cache == vk::PipelineCache::null() && !crate::env_flag!("SWRC_NO_PIPELINE_CACHE") {
            let data = std::fs::read(vk_cache_path()).unwrap_or_default();
            let create = |d: &[u8]| unsafe { dev.device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(d), None) };
            self.vk_cache = match create(&data) {
                Ok(c) => {
                    if !data.is_empty() {
                        *LAST_SAVED.lock().unwrap() = Some(data_id(&data));
                    }
                    c
                }
                Err(_) => create(&[]).unwrap_or(vk::PipelineCache::null()),
            };
        }
        self.vk_cache
    }

    /// Counts a new pipeline. The cache is saved later, in a quiet moment
    /// (`tick`), not now: new pipelines come at loads.
    fn created(&mut self, _dev: &Device) {
        self.unsaved += 1;
        note_new_pipeline();
    }

    /// Writes the pipeline cache to disk on a thread of its own: the cache of
    /// a title with thousands of pipelines is tens of MB (Smash's 86 MB took
    /// ~200 ms to read out and write, a hitch every 16 new pipelines when it
    /// was done on the GPU thread). Skipped while the last save still runs
    /// (the count stays, so the next new pipeline tries again).
    /// Also skipped while a warm-up pass runs: it saves once at its end
    /// (`save_after_warm`).
    fn save_in_background(&mut self, d: &ash::Device) {
        if self.vk_cache == vk::PipelineCache::null() || self.unsaved == 0 || warming() {
            return;
        }
        let mut saver = SAVER.lock().unwrap();
        if saver.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        // At most one save a minute in play (SWRC_PIPELINE_SAVE_SECS), and
        // only once no new pipeline came for a while (`quiet_for_a_save`):
        // the whole cache is written each time, and Mario Tennis Aces' is
        // 46 MB. On a Steam Deck's SD card 27 saves in ten minutes, most of
        // them at loads, held the game's own file reads back for seconds
        // (loads felt frozen). The count stays, so a later quiet moment
        // saves. (The driver keeps its own disk cache too: what a quit
        // before the next save loses is built again from it.)
        static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
        static SECS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let secs = *SECS.get_or_init(|| crate::envs::var("SWRC_PIPELINE_SAVE_SECS").and_then(|v| v.parse().ok()).unwrap_or(60));
        {
            let mut last = LAST.lock().unwrap();
            if last.is_some_and(|t| t.elapsed().as_secs() < secs) {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        self.unsaved = 0;
        // Pipeline caches are synchronized by the driver: reading one out
        // while workers create pipelines with it is allowed.
        let (d, cache) = (d.clone(), self.vk_cache);
        *saver = std::thread::Builder::new()
            .name("swrc-pipeline-save".into())
            .spawn(move || {
                crate::host::idle_io();
                write_cache(&d, cache)
            })
            .ok();
    }

    /// After the last warm-up pass (`warm_pass_end`): takes in its pipelines
    /// and saves the cache in the background (only if its data changed).
    /// If a save still runs, the next new pipeline saves.
    pub fn save_after_warm(&mut self, dev: &Device) {
        self.collect(dev);
        self.unsaved = self.unsaved.max(1);
        self.save_in_background(&dev.device);
        if self.unsaved > 0 {
            self.unsaved = SAVE_EVERY;
        }
    }

    /// Takes in the warm-up's pipelines and writes the pipeline cache now,
    /// whether or not new pipelines were counted (`nvn::prebuild`).
    pub fn save_now(&mut self, dev: &Device) {
        self.collect(dev);
        self.unsaved = self.unsaved.max(1);
        self.save(&dev.device);
    }

    /// Writes the pipeline cache to disk now (after any save in progress),
    /// if its data changed: warm-up pipelines are not counted, so this is
    /// checked even with none counted.
    pub fn save(&mut self, d: &ash::Device) {
        if let Some(h) = SAVER.lock().unwrap().take() {
            let _ = h.join();
        }
        if self.vk_cache == vk::PipelineCache::null() {
            return;
        }
        self.unsaved = 0;
        write_cache(d, self.vk_cache);
    }
}

/// When the last new pipeline was made (`note_new_pipeline`).
static LAST_NEW: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn note_new_pipeline() {
    *LAST_NEW.lock().unwrap() = Some(std::time::Instant::now());
}

/// No new pipeline for 10 s: the game is not loading (a pipeline-cache
/// save then doesn't compete with the game's own file reads).
fn quiet_for_a_save() -> bool {
    LAST_NEW.lock().unwrap().is_none_or(|t| t.elapsed().as_secs() >= 10)
}

/// The background pipeline-cache save in progress, if any.
static SAVER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Warm-up passes running (pipelines of the warm-up list, shader
/// libraries, Prepare's prebuild). While one runs the cache is not saved
/// every SAVE_EVERY pipelines: libraries and warm-up pipelines from the
/// driver's cache were counted as new, and a start wrote the whole cache
/// (~10 MB) about 190 times; on a Steam Deck's busy SD card that held
/// Shining Pearl's first picture back for over 8 minutes.
static WARMING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn warming() -> bool {
    WARMING.load(std::sync::atomic::Ordering::Relaxed) > 0
}

/// Before a warm-up pass starts.
pub fn warm_pass_begin() {
    WARMING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// After a warm-up pass; whether it was the last one running (then the
/// cache is to be saved: `Cache::save_after_warm`).
pub fn warm_pass_end() -> bool {
    WARMING.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) == 1
}

/// Length and hash of the pipeline cache's data as last read or written.
static LAST_SAVED: std::sync::Mutex<Option<(usize, u64)>> = std::sync::Mutex::new(None);

fn data_id(data: &[u8]) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    (data.len(), h.finish())
}

/// Writes `data` to `path` (via a temporary file) unless it is what `last`
/// says the file holds; whether it was written.
fn write_if_changed(path: &std::path::Path, data: &[u8], last: &mut Option<(usize, u64)>) -> bool {
    let id = data_id(data);
    if *last == Some(id) {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        *last = Some(id);
        return true;
    }
    false
}

/// Reads the pipeline cache out and writes it, if it changed.
fn write_cache(d: &ash::Device, cache: vk::PipelineCache) {
    let Ok(data) = (unsafe { d.get_pipeline_cache_data(cache) }) else {
        return;
    };
    if write_if_changed(&vk_cache_path(), &data, &mut LAST_SAVED.lock().unwrap()) {
        eprintln!("[vk] pipeline cache saved ({} KB)", data.len() / 1024);
    }
}

impl Cache {
    fn module(&mut self, dev: &Device, key: &str, stage: Stage, t: &Translated) -> Result<vk::ShaderModule, String> {
        if let Some(m) = self.modules.get(key) {
            return Ok(*m);
        }
        let mut code = rebase_bindings(&t.spirv, STAGE_BINDINGS * stage_index(stage));
        if !matches!(stage, Stage::Fragment | Stage::Compute) && !crate::env_flag!("SWRC_NO_INVARIANT") {
            code = invariant_position(&code);
        }
        if let Some(plain) = single_sample(&code) {
            code = plain;
        }
        let m = unsafe { dev.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None) }
            .map_err(|e| format!("vkCreateShaderModule {key}: {e}"))?;
        self.modules.insert(key.to_string(), m);
        Ok(m)
    }

    fn layout(&mut self, dev: &Device, bindings: &[Binding]) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout, bool), String> {
        if let Some(l) = self.layouts.get(bindings) {
            return Ok(*l);
        }
        let list: Vec<vk::DescriptorSetLayoutBinding> = bindings
            .iter()
            .map(|b| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(b.binding)
                    .descriptor_type(b.descriptor_type())
                    .descriptor_count(b.count)
                    .stage_flags(stage_flags(b.stage))
            })
            .collect();
        let d = &dev.device;
        // Push descriptors when they fit the device's limit.
        let total: u32 = bindings.iter().map(|b| b.count).sum();
        let push = dev.push.is_some() && total <= dev.max_push;
        let flags = if push {
            vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR
        } else {
            vk::DescriptorSetLayoutCreateFlags::empty()
        };
        let set = unsafe { d.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().flags(flags).bindings(&list), None) }
            .map_err(|e| format!("vkCreateDescriptorSetLayout: {e}"))?;
        let sets = [set];
        let layout = unsafe { d.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets), None) }
            .map_err(|e| format!("vkCreatePipelineLayout: {e}"))?;
        self.layouts.insert(bindings.to_vec(), (set, layout, push));
        Ok((set, layout, push))
    }

    /// The pipeline for `key` (created on first use).
    pub fn get(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Result<Arc<Pipeline>, String> {
        let patched = self.with_default_outputs(stages);
        let mut own = stages.to_vec();
        if let Some((i, k, t)) = &patched {
            own[*i] = StageInput { stage: Stage::Vertex, key: k, t };
        }
        let stages = &own[..];
        let r = self.get_inner(dev, key, stages);
        if let Ok(p) = &r {
            super::trail::name(p.pipeline, || format!("{} (streams {:?}{})", key.stages.join(" + "), key.streams, if p.linked { ", linked" } else { "" }));
        }
        r
    }

    /// The pipeline for `key` if it can be had now without a compile: one
    /// made before, or linked from shader libraries that are ready. For a
    /// draw that stands in for one whose own pipeline is still being made
    /// (nvn::draw stand-ins), so no optimised pipeline is built for it nor
    /// put in the warm-up list.
    pub fn standin(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Option<Arc<Pipeline>> {
        let patched = self.with_default_outputs(stages);
        let mut own = stages.to_vec();
        if let Some((i, k, t)) = &patched {
            own[*i] = StageInput { stage: Stage::Vertex, key: k, t };
        }
        let stages = &own[..];
        self.collect(dev);
        if let Some(p) = self.pipelines.get(key) {
            return Some(p.clone());
        }
        if self.failed.contains_key(key) || crate::env_flag!("SWRC_SYNC_PIPELINES") {
            return None;
        }
        self.link(dev, key, stages, false)
    }

    fn get_inner(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Result<Arc<Pipeline>, String> {
        if let Some(p) = self.pipelines.get(key)
            && !p.linked
        {
            return Ok(p.clone());
        }
        self.collect(dev);
        if let Some(p) = self.pipelines.get(key) {
            return Ok(p.clone());
        }
        if let Some(e) = self.failed.get(key) {
            return Err(e.clone());
        }
        let sync = crate::env_flag!("SWRC_SYNC_PIPELINES");
        if self.building.contains(key) {
            // Its shader libraries may be ready by now.
            if !sync
                && let Some(p) = self.link(dev, key, stages, false)
            {
                return Ok(p);
            }
            // A draw that must wait waits for the worker that has it.
            let from = std::time::Instant::now();
            while draws_wait() && self.building.contains(key) && from.elapsed().as_secs() < 10 {
                std::thread::sleep(std::time::Duration::from_micros(200));
                self.collect(dev);
            }
            return match (self.pipelines.get(key), self.failed.get(key)) {
                (Some(p), _) => Ok(p.clone()),
                (None, Some(e)) => Err(e.clone()),
                (None, None) => Err(PENDING.into()),
            };
        }
        // Linked from libraries for now (or skipped while they compile, or
        // made here for a draw that waits when they cannot be had); the
        // optimised pipeline is built in the background in either case.
        // A draw that waits compiles the libraries it lacks: each is about
        // half the optimised pipeline's compile, and the next pipeline with
        // either stage needs no compile here at all.
        let linked = if sync { None } else { self.link(dev, key, stages, draws_wait()) };
        // SWRC_GPL_ONLY=1 (debugging): linked pipelines are kept, no
        // optimised ones are built for them.
        if let Some(p) = &linked
            && crate::env_flag!("SWRC_GPL_ONLY")
        {
            return Ok(p.clone());
        }
        if !sync && (linked.is_some() || !draws_wait()) {
            let r = self.build_in_background(dev, key, stages);
            return linked.map_or(r, Ok);
        }
        let r = {
            let _counted = crate::shaderbar::pipeline();
            self.create(dev, key, stages)
        };
        match &r {
            Ok(p) => {
                self.pipelines.insert(key.clone(), p.clone());
                remember(key);
            }
            Err(e) => {
                self.failed.insert(key.clone(), e.clone());
            }
        }
        r
    }

    /// Starts a pipeline's driver compile on a worker thread (layout and
    /// modules are made here); PENDING until `collect` picks it up.
    fn build_in_background(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Result<Arc<Pipeline>, String> {
        let mut bindings: Vec<Binding> = stages.iter().flat_map(|s| bindings(s.stage, s.t)).collect();
        bindings.sort_by_key(|b| b.binding);
        let (set_layout, layout, push) = self.layout(dev, &bindings)?;
        let mut modules = Vec::new();
        for s in stages {
            modules.push((stage_flags(s.stage), self.module(dev, s.key, s.stage, s.t)?));
        }
        let pc = self.vk_cache(dev);
        self.building.insert(key.clone());
        let (device, dcc, key) = (dev.device.clone(), dev.depth_clip_control, key.clone());
        let again = Again::of(dev, &key, &modules);
        let mut counted = crate::shaderbar::pipeline_queued();
        background(Box::new(move || {
            crate::shaderbar::begin(&mut counted);
            let t = std::time::Instant::now();
            let r = build(&device, dcc, pc, &key, &modules, layout, vk::PipelineCreateFlags::empty()).map(|pipeline| Pipeline {
                pipeline,
                layout,
                set_layout,
                bindings,
                push,
                again,
                frag_set_layout: vk::DescriptorSetLayout::null(),
                linked: false,
            });
            CREATE_US.fetch_add(t.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            BUILT.lock().unwrap().push((key, r));
        }));
        Err(PENDING.into())
    }

    /// `p` made for a draw that samples a colour target it writes, in a
    /// feedback loop: None while a worker makes it (the draw reads a copy of
    /// its target meanwhile, so it needs no waiting in any title).
    pub fn loop_variant(&mut self, dev: &Device, p: &Pipeline) -> Option<vk::Pipeline> {
        match self.loops.get(&p.pipeline) {
            Some(Some(v)) => return Some(*v),
            Some(None) => {
                for (from, v) in std::mem::take(&mut *LOOPS_BUILT.lock().unwrap()) {
                    self.loops.insert(from, Some(v));
                }
                return self.loops.get(&p.pipeline).copied().flatten();
            }
            None => {}
        }
        self.loops.insert(p.pipeline, None);
        let again = p.again.clone()?;
        let pc = self.vk_cache(dev);
        self.unsaved += 1;
        let (device, dcc, layout, from) = (dev.device.clone(), dev.depth_clip_control, p.layout, p.pipeline);
        let mut counted = crate::shaderbar::pipeline_queued();
        background(Box::new(move || {
            crate::shaderbar::begin(&mut counted);
            let flags = vk::PipelineCreateFlags::COLOR_ATTACHMENT_FEEDBACK_LOOP_EXT;
            match build(&device, dcc, pc, &again.key, &again.modules, layout, flags) {
                Ok(v) => LOOPS_BUILT.lock().unwrap().push((from, v)),
                Err(e) => eprintln!("[vk] no feedback loop pipeline, its draws copy their target: {e}"),
            }
        }));
        None
    }

    /// Takes in the pipelines the workers finished.
    fn collect(&mut self, _dev: &Device) {
        self.collect_libs();
        // Warm-up pipelines: kept when built; one that failed is left to
        // its first draw to try again (and report).
        for (key, r) in std::mem::take(&mut *WARMED.lock().unwrap()) {
            self.building.remove(&key);
            if let Ok(p) = r {
                self.install(key, p);
            }
        }
        let done = std::mem::take(&mut *BUILT.lock().unwrap());
        for (key, r) in done {
            self.building.remove(&key);
            match r {
                Ok(p) => {
                    // One the warm-up list had came from the driver's cache
                    // as a rule: nothing new to save.
                    if remember(&key) {
                        self.unsaved += 1;
                        note_new_pipeline();
                    }
                    self.install(key, p);
                }
                // A linked pipeline stands in for good.
                Err(e) if self.pipelines.contains_key(&key) => eprintln!("[vk] kept the linked pipeline: {e}"),
                Err(e) => {
                    self.failed.insert(key, e);
                }
            }
        }
    }

    /// Puts a finished pipeline in place; a linked one it replaces is
    /// destroyed once the submissions that may use it are done.
    fn install(&mut self, key: Key, p: Pipeline) {
        if let Some(old) = self.pipelines.insert(key, Arc::new(p))
            && old.linked
        {
            self.loops.remove(&old.pipeline);
            self.retired.push((old.pipeline, super::backend::SLOTS * 2));
        }
    }

    /// After a submission completed: destroys the replaced linked pipelines
    /// whose time is up (command buffers in flight are fewer than the count).
    pub fn tick(&mut self, d: &ash::Device) {
        if self.unsaved >= SAVE_EVERY && quiet_for_a_save() {
            self.save_in_background(d);
        }
        if self.retired.is_empty() {
            return;
        }
        for (_, left) in &mut self.retired {
            *left -= 1;
        }
        for (p, _) in self.retired.extract_if(.., |(_, left)| *left == 0) {
            unsafe { d.destroy_pipeline(p, None) };
        }
    }

    /// Gets a pipeline from the warm-up list ready to be built ahead of its
    /// first draw: its layout and modules are made here, under the GPU lock;
    /// the driver's part (`WarmJob::build`) runs after the lock is let go.
    /// Building whole pipelines under the lock made every submission of the
    /// game wait for one: Breath of the Wild's 8,400 held its start-up 7 s
    /// on a PC, its Nintendo logo coming that much later than with no cache.
    /// None when it is there, failed, is being built, or cannot be made.
    pub fn warm_prepare(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Option<WarmJob> {
        if self.pipelines.contains_key(key) || self.failed.contains_key(key) || self.building.contains(key) {
            return None;
        }
        let patched = self.with_default_outputs(stages);
        let mut own = stages.to_vec();
        if let Some((i, k, t)) = &patched {
            own[*i] = StageInput { stage: Stage::Vertex, key: k, t };
        }
        let stages = &own[..];
        let mut bindings: Vec<Binding> = stages.iter().flat_map(|s| bindings(s.stage, s.t)).collect();
        bindings.sort_by_key(|b| b.binding);
        let (set_layout, layout, push) = self.layout(dev, &bindings).ok()?;
        let mut modules = Vec::new();
        for s in stages {
            modules.push((stage_flags(s.stage), self.module(dev, s.key, s.stage, s.t).ok()?));
        }
        let pc = self.vk_cache(dev);
        self.building.insert(key.clone());
        let again = Again::of(dev, key, &modules);
        Some(WarmJob {
            key: key.clone(),
            device: dev.device.clone(),
            dcc: dev.depth_clip_control,
            pc,
            modules,
            layout,
            set_layout,
            bindings,
            push,
            again,
        })
    }

    /// The compute pipeline of a translated compute stage.
    pub fn get_compute(&mut self, dev: &Device, s: &StageInput) -> Result<Arc<Pipeline>, String> {
        let r = self.get_compute_inner(dev, s);
        if let Ok(p) = &r {
            super::trail::name(p.pipeline, || s.key.to_string());
        }
        r
    }

    fn get_compute_inner(&mut self, dev: &Device, s: &StageInput) -> Result<Arc<Pipeline>, String> {
        if let Some(p) = self.compute.get(s.key) {
            return p.clone();
        }
        let pc = self.vk_cache(dev);
        let r = (|| {
            let mut list = bindings(s.stage, s.t);
            list.sort_by_key(|b| b.binding);
            let (set_layout, layout, push) = self.layout(dev, &list)?;
            let m = self.module(dev, s.key, s.stage, s.t)?;
            let _counted = crate::shaderbar::pipeline();
            let pipeline = create_compute(&dev.device, pc, m, layout).map_err(|e| format!("vkCreateComputePipelines ({}): {e}", s.key))?;
            Ok(Arc::new(Pipeline {
                pipeline,
                layout,
                set_layout,
                bindings: list,
                push,
                again: None,
                frag_set_layout: vk::DescriptorSetLayout::null(),
                linked: false,
            }))
        })();
        if r.is_ok() {
            self.created(dev);
        }
        self.compute.insert(s.key.to_string(), r.clone());
        r
    }

    /// What a compute pipeline needs from the cache (its layout and
    /// module), made under the GPU lock, for `ComputeJob::build` to create
    /// it with the driver outside the lock: `nvn::prebuild` builds the
    /// shader cache's compute shaders so that the driver's caches hold them.
    /// None when the pipeline is made already or its parts can't be.
    pub fn compute_prepare(&mut self, dev: &Device, s: &StageInput) -> Option<ComputeJob> {
        if self.compute.contains_key(s.key) {
            return None;
        }
        let pc = self.vk_cache(dev);
        let mut list = bindings(s.stage, s.t);
        list.sort_by_key(|b| b.binding);
        let (_, layout, _) = self.layout(dev, &list).ok()?;
        let module = self.module(dev, s.key, s.stage, s.t).ok()?;
        Some(ComputeJob {
            key: s.key.to_string(),
            device: dev.device.clone(),
            pc,
            module,
            layout,
        })
    }

    fn create(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Result<Arc<Pipeline>, String> {
        let t = std::time::Instant::now();
        let r = self.create_inner(dev, key, stages);
        CREATE_US.fetch_add(t.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
        CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        r
    }

    fn create_inner(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> Result<Arc<Pipeline>, String> {
        let mut bindings: Vec<Binding> = stages.iter().flat_map(|s| bindings(s.stage, s.t)).collect();
        bindings.sort_by_key(|b| b.binding);
        let (set_layout, layout, push) = self.layout(dev, &bindings)?;
        let mut infos = Vec::new();
        for s in stages {
            infos.push((stage_flags(s.stage), self.module(dev, s.key, s.stage, s.t)?));
        }
        let pc = self.vk_cache(dev);
        let pipeline = build(&dev.device, dev.depth_clip_control, pc, key, &infos, layout, vk::PipelineCreateFlags::empty())?;
        self.created(dev);
        Ok(Arc::new(Pipeline {
            pipeline,
            layout,
            set_layout,
            bindings,
            push,
            again: Again::of(dev, key, &infos),
            frag_set_layout: vk::DescriptorSetLayout::null(),
            linked: false,
        }))
    }

    pub fn destroy(&mut self, d: &ash::Device) {
        self.save(d);
        unsafe {
            if self.vk_cache != vk::PipelineCache::null() {
                d.destroy_pipeline_cache(self.vk_cache, None);
                self.vk_cache = vk::PipelineCache::null();
            }
            for p in self.pipelines.values().chain(self.compute.values().flatten()) {
                d.destroy_pipeline(p.pipeline, None);
            }
            for p in self.loops.drain().filter_map(|(_, v)| v) {
                d.destroy_pipeline(p, None);
            }
            for (p, _) in self.retired.drain(..) {
                d.destroy_pipeline(p, None);
            }
            for (s, l, _) in self.layouts.values() {
                d.destroy_pipeline_layout(*l, None);
                d.destroy_descriptor_set_layout(*s, None);
            }
            for m in self.modules.values() {
                d.destroy_shader_module(*m, None);
            }
        }
        self.destroy_libs(d);
        self.pipelines.clear();
        self.compute.clear();
        self.layouts.clear();
        self.modules.clear();
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_the_warm_list() {
        let key = Key {
            stages: vec!["vs_0123".into(), "ps_4567_v89ab".into()],
            attribs: vec![Attrib {
                location: 1,
                stream: 2,
                format: vk::Format::R32G32B32_SFLOAT,
                offset: 12,
            }],
            streams: vec![(0, false), (3, true)],
            colors: vec![vk::Format::B8G8R8A8_UNORM, vk::Format::UNDEFINED],
            depth: vk::Format::D24_UNORM_S8_UINT,
            stencil: vk::Format::D24_UNORM_S8_UINT,
            blends: vec![Blend {
                enable: true,
                src_rgb: 1,
                dst_rgb: 2,
                op_rgb: 3,
                src_a: 4,
                dst_a: 5,
                op_a: 6,
                mask: 15,
            }],
            logic_op: Some(3),
            polygon_mode: 0,
            topology_class: 2,
            depth_clamp: true,
            depth_minus_one: false,
            patch_points: 4,
            alpha_to_coverage: false,
        };
        let line = key.to_json().to_string();
        assert_eq!(Key::from_json(&serde_json::from_str(&line).unwrap()), Some(key.clone()));
        let none = Key { logic_op: None, ..key };
        assert_eq!(Key::from_json(&none.to_json()), Some(none));
    }

    fn test_key(n: u32) -> Key {
        Key {
            stages: vec![format!("vs_{n:04x}"), "ps_4567".into()],
            attribs: vec![],
            streams: vec![(0, false)],
            colors: vec![vk::Format::B8G8R8A8_UNORM],
            depth: vk::Format::UNDEFINED,
            stencil: vk::Format::UNDEFINED,
            blends: vec![],
            logic_op: None,
            polygon_mode: 0,
            topology_class: 2,
            depth_clamp: false,
            depth_minus_one: false,
            patch_points: 0,
            alpha_to_coverage: false,
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("swrc-pipeline-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_cache_is_written_only_when_its_data_changed() {
        let dir = scratch("vkcache");
        let path = dir.join("pipelines.vkcache");
        let data = vec![7u8; 100_000];
        // As read at start: the same data again is not written.
        std::fs::write(&path, &data).unwrap();
        let mut last = Some(data_id(&std::fs::read(&path).unwrap()));
        std::fs::remove_file(&path).unwrap();
        for _ in 0..200 {
            assert!(!write_if_changed(&path, &data, &mut last));
        }
        assert!(!path.exists());
        // New data: written once (whole, no temporary file left).
        let mut more = data.clone();
        more.extend_from_slice(b"one new pipeline");
        assert!(write_if_changed(&path, &more, &mut last));
        assert!(!write_if_changed(&path, &more, &mut last));
        assert_eq!(std::fs::read(&path).unwrap(), more);
        assert!(!path.with_extension("tmp").exists());
        // Same length, other bytes: written.
        more[0] = 8;
        assert!(write_if_changed(&path, &more, &mut last));
        assert_eq!(std::fs::read(&path).unwrap(), more);
        // Nothing known yet (no cache at start): written.
        assert!(write_if_changed(&path, &data, &mut None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn warm_passes_hold_periodic_saves_until_the_last_ends() {
        // (Other tests do not start warm-up passes.)
        assert!(!warming());
        warm_pass_begin();
        warm_pass_begin();
        assert!(warming());
        assert!(!warm_pass_end());
        assert!(warming());
        assert!(warm_pass_end());
        assert!(!warming());
    }

    #[test]
    fn the_warm_list_takes_a_key_once() {
        let dir = scratch("list");
        let path = dir.join("pipelines.list");
        let mut l = WarmList::open(&path);
        assert!(l.add(&test_key(1)));
        assert!(l.add(&test_key(2)));
        for _ in 0..50 {
            assert!(!l.add(&test_key(1)));
            assert!(!l.add(&test_key(2)));
        }
        assert!(l.add(&test_key(3)));
        drop(l);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 3);
        assert_eq!(keys_of(&text), [test_key(1), test_key(2), test_key(3)]);
        // Opened again: still known.
        let mut l = WarmList::open(&path);
        assert!(!l.add(&test_key(2)));
        drop(l);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_list_with_repeats_is_cleaned() {
        let dir = scratch("oldlist");
        let path = dir.join("pipelines.list");
        let line = |n| test_key(n).to_json().to_string();
        let mut old = String::new();
        for round in 0..6 {
            for n in 0..10 {
                if n % 3 == 0 || round == 0 {
                    old += &format!("{}\n", line(n));
                }
            }
        }
        old += "not a key\nnot a key\n\n";
        std::fs::write(&path, &old).unwrap();
        let mut l = WarmList::open(&path);
        let clean = std::fs::read_to_string(&path).unwrap();
        let want: String = (0..10).map(|n| format!("{}\n", line(n))).collect::<String>() + "not a key\n";
        assert_eq!(clean, want);
        assert!(!path.with_extension("list.tmp").exists());
        assert!(!l.add(&test_key(9)));
        assert!(l.add(&test_key(10)));
        drop(l);
        // A clean list is left as it is.
        let before = std::fs::read_to_string(&path).unwrap();
        drop(WarmList::open(&path));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert_eq!(keys_of(&before).len(), 11);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_target_is_new_for_its_first_frames() {
        let t = |addr: u64| (addr, 432, 110, 0x25, (0, 0));
        let mut r = RecentTargets::default();
        // Drawn every other frame (double buffered): new at first only.
        let new: Vec<bool> = (100..120).step_by(2).map(|f| r.bind(t(1), f)).collect();
        assert_eq!(new, [true, true, true, true, false, false, false, false, false, false]);
        // Another, and the same again after a pause, are new.
        assert!(r.bind(t(2), 118));
        assert!(!r.bind(t(1), 121));
        assert!(r.bind(t(1), 125));
        // Old ones are dropped when there are many.
        for a in 10..3000 {
            r.bind(t(a), 200 + a);
        }
        assert!(r.0.len() <= 1025);
    }

    #[test]
    fn multisampled_fetches_read_the_one_sample() {
        // Header, OpTypeInt %6 32 1, OpTypeImage %14 (2D, MS, sampled),
        // OpImageFetch %5 %163 %162 %160 Sample %161.
        let image = |ms| [(9 << 16) | 25, 14, 4, 1, 0, 0, ms, 1, 0];
        let head = [0x0723_0203, 0x10000, 0, 200, 0, (4 << 16) | 21, 6, 32, 1];
        let spirv = [&head[..], &image(1), &[(7 << 16) | 95, 5, 163, 162, 160, 0x40, 161]].concat();
        let constants = [(4 << 16) | 43, 6, 200, 0, (4 << 16) | 43, 6, 201, 1];
        let mut want = [&head[..], &constants, &image(0), &[(7 << 16) | 95, 5, 163, 162, 160, 2, 200]].concat();
        want[3] = 202;
        assert_eq!(super::single_sample(&spirv), Some(want));
        assert_eq!(super::single_sample(&[&head[..], &image(0)].concat()), None);
    }

    #[test]
    fn rebases_binding_decorations() {
        // Header (5 words), OpDecorate %7 Binding 2, OpDecorate %7 DescriptorSet 0.
        let spirv = [0x0723_0203, 0x10000, 0, 10, 0, (4 << 16) | 71, 7, 33, 2, (4 << 16) | 71, 7, 34, 0];
        let out = rebase_bindings(&spirv, 128);
        assert_eq!(out[8], 130);
        assert_eq!(out[12], 0);
        // OpMemberDecorate %41 0 BuiltIn Position gains an Invariant decoration, once.
        let spirv = [0x0723_0203, 0x10000, 0, 50, 0, (5 << 16) | 72, 41, 0, 11, 0, (5 << 16) | 72, 41, 1, 11, 1];
        let out = invariant_position(&spirv);
        assert_eq!(out[10..14], [(4 << 16) | 72, 41, 0, 18]);
        assert_eq!(out.len(), spirv.len() + 4);
        assert_eq!(invariant_position(&out), out);
        assert_eq!(texture_slot(8), 0);
        assert_eq!(texture_slot(14), 3);
        // Tomodachi Life's ground: c3 + 0x9FE0.
        assert_eq!(uniform_slot(3, 0x9FE0 / 4), Some(IN_UNIFORMS | 3 << 16 | 0x27F8));
        assert_eq!(uniform_slot(3, 0x4000), None);
        // Civilization VII: separate texture 3 (c2+0x180), sampler 8 (0x5a8).
        assert_eq!(texture_slot(274366560), SEPARATE | 8 << 8 | 3);
        // The sampler's word first: texture 16 (c2+0x1e8), sampler 0 (0x568).
        assert_eq!(texture_slot(270434650), SEPARATE | 16);
        assert_eq!(texture_slot(0x168 / 4 + 4), SEPARATE | 0xFF << 8 | 2);
    }
}
