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
    /// A combined texture: its NVN texture slot, whether it is a texel
    /// buffer, and its Ryujinx SamplerType (dimension, array, shadow bits).
    Texture { slot: u32, buffer: bool, ty: u32 },
    /// A storage image slot (the translator's texture slot: 32 + the NVN
    /// image slot), whether it is a texel buffer, and its SamplerType.
    Image { slot: u32, buffer: bool, ty: u32 },
    /// Transform feedback buffer n, written by an emulating vertex shader.
    Feedback(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Binding {
    pub binding: u32,
    pub stage: Stage,
    pub kind: Kind,
    pub count: u32,
}

impl Binding {
    pub fn descriptor_type(&self) -> vk::DescriptorType {
        match self.kind {
            Kind::Support | Kind::Uniform(_) => vk::DescriptorType::UNIFORM_BUFFER,
            Kind::Storage { .. } | Kind::Feedback(_) => vk::DescriptorType::STORAGE_BUFFER,
            Kind::Texture { buffer: false, .. } => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            Kind::Texture { buffer: true, .. } => vk::DescriptorType::UNIFORM_TEXEL_BUFFER,
            Kind::Image { buffer: false, .. } => vk::DescriptorType::STORAGE_IMAGE,
            Kind::Image { buffer: true, .. } => vk::DescriptorType::STORAGE_TEXEL_BUFFER,
        }
    }
}

/// Ryujinx's SamplerType: the low bits are the dimension (2 = buffer).
const SAMPLER_BUFFER: u32 = 2;
/// NVN's combined texture handles: driver bank (c2) word 8 + 2 * slot.
pub fn texture_slot(handle: i64) -> u32 {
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
    }];
    for b in &t.cbufs {
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Uniform(b.slot.max(0) as u32),
            count: 1,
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
        });
    }
    if t.tfe_base >= 0 {
        out.extend((0..4).map(|i| Binding {
            binding: base + t.tfe_base as u32 + i,
            stage,
            kind: Kind::Feedback(i),
            count: 1,
        }));
    }
    for b in &t.textures {
        let buffer = b.kind & 0xFF == SAMPLER_BUFFER;
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Texture {
                slot: texture_slot(b.slot),
                buffer,
                ty: b.kind,
            },
            count: b.count.max(1),
        });
    }
    for b in &t.images {
        let buffer = b.kind & 0xFF == SAMPLER_BUFFER;
        out.push(Binding {
            binding: base + b.binding,
            stage,
            kind: Kind::Image {
                slot: texture_slot(b.slot),
                buffer,
                ty: b.kind,
            },
            count: b.count.max(1),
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
    let text = std::fs::read_to_string(warm_list_path()).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter(|l| seen.insert(*l))
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter_map(|v| Key::from_json(&v))
        .collect()
}

/// Adds a new pipeline's key to the warm-up list.
fn remember(key: &Key) {
    static FILE: std::sync::Mutex<Option<std::fs::File>> = std::sync::Mutex::new(None);
    let mut f = FILE.lock().unwrap();
    if f.is_none() {
        let path = warm_list_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        *f = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    }
    if let Some(f) = f.as_mut() {
        use std::io::Write;
        let _ = writeln!(f, "{}", key.to_json());
    }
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
) -> Result<vk::Pipeline, String> {
    let infos: Vec<vk::PipelineShaderStageCreateInfo> = stages
        .iter()
        .map(|(f, m)| vk::PipelineShaderStageCreateInfo::default().stage(*f).module(*m).name(c"main"))
        .collect();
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
    let vertex = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&vb)
        .vertex_attribute_descriptions(&va);
    let topology = match key.topology_class {
        0 => vk::PrimitiveTopology::POINT_LIST,
        1 => vk::PrimitiveTopology::LINE_LIST,
        3 => vk::PrimitiveTopology::PATCH_LIST,
        _ => vk::PrimitiveTopology::TRIANGLE_LIST,
    };
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(topology);
    let tess = vk::PipelineTessellationStateCreateInfo::default().patch_control_points(key.patch_points.max(1));
    let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default().negative_one_to_one(key.depth_minus_one);
    let mut viewport = vk::PipelineViewportStateCreateInfo::default();
    if depth_clip_control {
        viewport = viewport.push_next(&mut clip);
    }
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::from_raw(key.polygon_mode))
        .depth_clamp_enable(key.depth_clamp)
        .line_width(1.0);
    let ms = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1)
        .alpha_to_coverage_enable(key.alpha_to_coverage);
    let ds = vk::PipelineDepthStencilStateCreateInfo::default();
    let attachments: Vec<vk::PipelineColorBlendAttachmentState> = (0..key.colors.len())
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
        .collect();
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
    Ok(pipeline)
}

pub struct Pipeline {
    pub pipeline: vk::Pipeline,
    pub layout: vk::PipelineLayout,
    pub set_layout: vk::DescriptorSetLayout,
    pub bindings: Vec<Binding>,
    /// The set layout is for push descriptors (see Device::push).
    pub push: bool,
}

/// The stages of one pipeline.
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
    failed: HashMap<Key, String>,
    /// Being compiled on a worker thread.
    building: std::collections::HashSet<Key>,
    /// The driver's pipeline cache, kept on disk between runs so pipelines
    /// built before need no driver compile (first-time stutter).
    vk_cache: vk::PipelineCache,
    /// Pipelines created since the cache was last saved.
    unsaved: u32,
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

/// Runs `job` on one of the pipeline workers (three).
fn background(job: Box<dyn FnOnce() + Send>) {
    type Tx = std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>;
    static TX: std::sync::OnceLock<std::sync::Mutex<Tx>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        for i in 0..3 {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("swrc-pipeline-{i}")).spawn(move || {
                loop {
                    let job = rx.lock().unwrap().recv();
                    match job {
                        Ok(j) => j(),
                        Err(_) => return,
                    }
                }
            });
        }
        std::sync::Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(job);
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
            failed: HashMap::new(),
            building: Default::default(),
            vk_cache: vk::PipelineCache::null(),
            unsaved: 0,
        }
    }

    /// The pipeline cache, loaded from disk on first use. Data from another
    /// driver or GPU is ignored by Vulkan (its header does not match).
    fn vk_cache(&mut self, dev: &Device) -> vk::PipelineCache {
        if self.vk_cache == vk::PipelineCache::null() && !crate::env_flag!("SWRC_NO_PIPELINE_CACHE") {
            let data = std::fs::read(vk_cache_path()).unwrap_or_default();
            let create = |d: &[u8]| unsafe { dev.device.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(d), None) };
            self.vk_cache = create(&data).or_else(|_| create(&[])).unwrap_or(vk::PipelineCache::null());
        }
        self.vk_cache
    }

    /// Counts a new pipeline; saves the cache every SAVE_EVERY of them.
    fn created(&mut self, dev: &Device) {
        self.unsaved += 1;
        if self.unsaved >= SAVE_EVERY {
            self.save_in_background(&dev.device);
        }
    }

    /// Writes the pipeline cache to disk on a thread of its own: the cache of
    /// a title with thousands of pipelines is tens of MB (Smash's 86 MB took
    /// ~200 ms to read out and write, a hitch every 16 new pipelines when it
    /// was done on the GPU thread). Skipped while the last save still runs
    /// (the count stays, so the next new pipeline tries again).
    fn save_in_background(&mut self, d: &ash::Device) {
        if self.vk_cache == vk::PipelineCache::null() || self.unsaved == 0 {
            return;
        }
        let mut saver = SAVER.lock().unwrap();
        if saver.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        self.unsaved = 0;
        // Pipeline caches are synchronized by the driver: reading one out
        // while workers create pipelines with it is allowed.
        let (d, cache) = (d.clone(), self.vk_cache);
        *saver = std::thread::Builder::new()
            .name("swrc-pipeline-save".into())
            .spawn(move || write_cache(&d, cache))
            .ok();
    }

    /// Writes the pipeline cache to disk now (after any save in progress).
    pub fn save(&mut self, d: &ash::Device) {
        if let Some(h) = SAVER.lock().unwrap().take() {
            let _ = h.join();
        }
        if self.vk_cache == vk::PipelineCache::null() || self.unsaved == 0 {
            return;
        }
        self.unsaved = 0;
        write_cache(d, self.vk_cache);
    }
}

/// The background pipeline-cache save in progress, if any.
static SAVER: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Reads the pipeline cache out and writes it (via a temporary file).
fn write_cache(d: &ash::Device, cache: vk::PipelineCache) {
    {
        let Ok(data) = (unsafe { d.get_pipeline_cache_data(cache) }) else {
            return;
        };
        let path = vk_cache_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, &data).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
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
        if let Some(p) = self.pipelines.get(key) {
            return Ok(p.clone());
        }
        self.collect(dev);
        if let Some(p) = self.pipelines.get(key) {
            return Ok(p.clone());
        }
        if let Some(e) = self.failed.get(key) {
            return Err(e.clone());
        }
        if self.building.contains(key) {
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
        if !crate::env_flag!("SWRC_SYNC_PIPELINES") && !draws_wait() {
            return self.build_in_background(dev, key, stages);
        }
        let r = self.create(dev, key, stages);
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
        background(Box::new(move || {
            let t = std::time::Instant::now();
            let r = build(&device, dcc, pc, &key, &modules, layout).map(|pipeline| Pipeline {
                pipeline,
                layout,
                set_layout,
                bindings,
                push,
            });
            CREATE_US.fetch_add(t.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
            CREATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            BUILT.lock().unwrap().push((key, r));
        }));
        Err(PENDING.into())
    }

    /// Takes in the pipelines the workers finished.
    fn collect(&mut self, dev: &Device) {
        let done = std::mem::take(&mut *BUILT.lock().unwrap());
        for (key, r) in done {
            self.building.remove(&key);
            match r {
                Ok(p) => {
                    remember(&key);
                    self.unsaved += 1;
                    self.pipelines.insert(key, Arc::new(p));
                }
                Err(e) => {
                    self.failed.insert(key, e);
                }
            }
        }
        if self.unsaved >= SAVE_EVERY {
            self.save_in_background(&dev.device);
        }
    }

    /// Builds a pipeline from the warm-up list ahead of its first draw (its
    /// driver code is normally in the on-disk cache already). False when it
    /// was there or could not be built.
    pub fn warm(&mut self, dev: &Device, key: &Key, stages: &[StageInput]) -> bool {
        if self.pipelines.contains_key(key) || self.failed.contains_key(key) {
            return false;
        }
        // Not counted towards saving the driver cache (it already has them).
        let unsaved = self.unsaved;
        self.unsaved = 0;
        let ok = match self.create_inner(dev, key, stages) {
            Ok(p) => {
                self.pipelines.insert(key.clone(), p);
                true
            }
            Err(_) => false,
        };
        self.unsaved = unsaved;
        ok
    }

    /// The compute pipeline of a translated compute stage.
    pub fn get_compute(&mut self, dev: &Device, s: &StageInput) -> Result<Arc<Pipeline>, String> {
        if let Some(p) = self.compute.get(s.key) {
            return p.clone();
        }
        let pc = self.vk_cache(dev);
        let r = (|| {
            let mut list = bindings(s.stage, s.t);
            list.sort_by_key(|b| b.binding);
            let (set_layout, layout, push) = self.layout(dev, &list)?;
            let m = self.module(dev, s.key, s.stage, s.t)?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(m)
                .name(c"main");
            let info = vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout);
            let pipeline =
                unsafe { dev.device.create_compute_pipelines(pc, &[info], None) }.map_err(|(_, e)| format!("vkCreateComputePipelines ({}): {e}", s.key))?[0];
            Ok(Arc::new(Pipeline {
                pipeline,
                layout,
                set_layout,
                bindings: list,
                push,
            }))
        })();
        if r.is_ok() {
            self.created(dev);
        }
        self.compute.insert(s.key.to_string(), r.clone());
        r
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
        let pipeline = build(&dev.device, dev.depth_clip_control, pc, key, &infos, layout)?;
        self.created(dev);
        Ok(Arc::new(Pipeline {
            pipeline,
            layout,
            set_layout,
            bindings,
            push,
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
            for (s, l, _) in self.layouts.values() {
                d.destroy_pipeline_layout(*l, None);
                d.destroy_descriptor_set_layout(*s, None);
            }
            for m in self.modules.values() {
                d.destroy_shader_module(*m, None);
            }
        }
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
    }
}
