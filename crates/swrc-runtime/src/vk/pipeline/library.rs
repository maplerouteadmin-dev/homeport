//! Pipelines linked from libraries (VK_EXT_graphics_pipeline_library), the
//! way DXVK does it: each translated stage is compiled by itself, ahead of
//! its first draw, as a pre-rasterization or fragment shader library; the
//! vertex input and fragment output parts are small libraries made when
//! first needed. A new pipeline key is then linked from the four without
//! link-time optimisation, which takes a fraction of a millisecond, and drawn
//! with on that frame; the optimised pipeline is built in the background as
//! before and takes its place when ready (`Cache::collect`).
//!
//! Stages compiled by themselves cannot know which others they will meet, so
//! the linked pipelines use a layout of two independent sets
//! (VK_PIPELINE_LAYOUT_CREATE_INDEPENDENT_SETS_BIT_EXT): set 0 the
//! pre-rasterization stages' bindings, set 1 the fragment stage's (its
//! module is decorated for set 1). Their descriptors are written to
//! allocated sets, not pushed (one pushed set a layout); they are only drawn
//! with until the optimised pipeline is there, which keeps the one pushed set.

use super::{Attrib, Binding, Blend, Cache, Key, Pipeline, StageInput, stage_flags, with_warp32};
use crate::vk::Device;
use crate::vk::shader::{Stage, Translated};
use ash::vk;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The first binding of the fragment stage (`super::STAGE_BINDINGS` * its
/// index): from here on a linked pipeline's bindings are in set 1.
pub const FRAGMENT_BASE: u32 = super::STAGE_BINDINGS * 4;

/// The dynamic states of `super::DYNAMIC`, by the library part they belong to.
pub const DYNAMIC_VERTEX_INPUT: [vk::DynamicState; 3] = [
    vk::DynamicState::PRIMITIVE_TOPOLOGY,
    vk::DynamicState::PRIMITIVE_RESTART_ENABLE,
    vk::DynamicState::VERTEX_INPUT_BINDING_STRIDE,
];
pub const DYNAMIC_PRE_RASTER: [vk::DynamicState; 7] = [
    vk::DynamicState::VIEWPORT_WITH_COUNT,
    vk::DynamicState::SCISSOR_WITH_COUNT,
    vk::DynamicState::CULL_MODE,
    vk::DynamicState::FRONT_FACE,
    vk::DynamicState::DEPTH_BIAS_ENABLE,
    vk::DynamicState::DEPTH_BIAS,
    vk::DynamicState::RASTERIZER_DISCARD_ENABLE,
];
pub const DYNAMIC_FRAGMENT: [vk::DynamicState; 10] = [
    vk::DynamicState::DEPTH_TEST_ENABLE,
    vk::DynamicState::DEPTH_WRITE_ENABLE,
    vk::DynamicState::DEPTH_COMPARE_OP,
    vk::DynamicState::DEPTH_BOUNDS_TEST_ENABLE,
    vk::DynamicState::STENCIL_TEST_ENABLE,
    vk::DynamicState::STENCIL_OP,
    vk::DynamicState::DEPTH_BOUNDS,
    vk::DynamicState::STENCIL_COMPARE_MASK,
    vk::DynamicState::STENCIL_WRITE_MASK,
    vk::DynamicState::STENCIL_REFERENCE,
];
pub const DYNAMIC_OUTPUT: [vk::DynamicState; 1] = [vk::DynamicState::BLEND_CONSTANTS];

/// Sets the DescriptorSet decoration of every resource to `set`.
pub fn with_set(spirv: &[u32], set: u32) -> Vec<u32> {
    const OP_DECORATE: u32 = 71;
    const DESCRIPTOR_SET: u32 = 34;
    let mut out = spirv.to_vec();
    let mut i = 5;
    while i < out.len() {
        let (op, n) = (out[i] & 0xFFFF, (out[i] >> 16) as usize);
        if n == 0 {
            break;
        }
        if op == OP_DECORATE && n >= 4 && out[i + 2] == DESCRIPTOR_SET {
            out[i + 3] = set;
        }
        i += n;
    }
    out
}

/// What a pre-rasterization library is made from: its stages and the
/// rasterization state that is not dynamic.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PreRasterKey {
    pub stages: Vec<String>,
    pub polygon_mode: i32,
    pub depth_clamp: bool,
    pub depth_minus_one: bool,
    /// Patch control points, with tessellation.
    pub patch: Option<u32>,
}

impl PreRasterKey {
    fn of(key: &Key, stages: &[StageInput]) -> PreRasterKey {
        PreRasterKey {
            stages: stages.iter().filter(|s| s.stage != Stage::Fragment).map(|s| s.key.to_string()).collect(),
            polygon_mode: key.polygon_mode,
            depth_clamp: key.depth_clamp,
            depth_minus_one: key.depth_minus_one,
            patch: (key.topology_class == 3).then_some(key.patch_points.max(1)),
        }
    }

    /// A vertex shader by itself, with the state most draws have (filled
    /// polygons, no depth clamp): what is compiled ahead of the first draw.
    pub fn vertex(stage: &str, depth_minus_one: bool) -> PreRasterKey {
        PreRasterKey {
            stages: vec![stage.to_string()],
            polygon_mode: vk::PolygonMode::FILL.as_raw(),
            depth_clamp: false,
            depth_minus_one,
            patch: None,
        }
    }
}

type VertexKey = (Vec<Attrib>, Vec<(u32, bool)>, u32);
type OutputKey = (Vec<vk::Format>, vk::Format, vk::Format, Vec<Blend>, Option<u32>, bool);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LibId {
    Pre(PreRasterKey),
    /// The fragment stage's key ("": none).
    Frag(String),
}

enum Lib {
    Building,
    Ready(vk::Pipeline),
    Failed,
}

/// The libraries made so far, and the layouts for them.
#[derive(Default)]
pub struct Libraries {
    sets: HashMap<Vec<Binding>, vk::DescriptorSetLayout>,
    layouts: HashMap<(vk::DescriptorSetLayout, vk::DescriptorSetLayout), vk::PipelineLayout>,
    /// Fragment modules decorated for set 1, by stage key.
    frag_modules: HashMap<String, vk::ShaderModule>,
    vertex: HashMap<VertexKey, vk::Pipeline>,
    output: HashMap<OutputKey, vk::Pipeline>,
    shaders: HashMap<LibId, Lib>,
    /// Keys whose libraries could not all be made: not linked again.
    unlinkable: std::collections::HashSet<Key>,
}

/// Shader libraries finished on worker threads, for `Cache::collect`.
static LIBS_BUILT: Mutex<Vec<(LibId, Result<vk::Pipeline, String>)>> = Mutex::new(Vec::new());

/// For SWRC_SLOWFRAMES: pipelines linked and the time it took on the GPU
/// thread (microseconds, with any interface libraries made for them);
/// shader libraries compiled and their time on the workers.
pub static LINKED: AtomicU64 = AtomicU64::new(0);
pub static LINK_US: AtomicU64 = AtomicU64::new(0);
pub static LIBS: AtomicU64 = AtomicU64::new(0);
pub static LIB_US: AtomicU64 = AtomicU64::new(0);
/// Time draws that must not be skipped waited for shader libraries
/// (compiling them on the GPU thread, or for the worker that had them).
pub static LIB_WAIT_US: AtomicU64 = AtomicU64::new(0);

/// A shader library's inputs, to be compiled off the GPU thread (or on it,
/// for a draw that waits).
pub struct LibJob {
    id: LibId,
    device: ash::Device,
    dcc: bool,
    pc: vk::PipelineCache,
    modules: Vec<(vk::ShaderStageFlags, vk::ShaderModule)>,
    layout: vk::PipelineLayout,
}

impl LibJob {
    /// The driver's compile; the result goes to the next `Cache::collect`.
    pub fn build(self) {
        let t = std::time::Instant::now();
        let r = match &self.id {
            LibId::Pre(k) => build_pre_raster(&self.device, self.dcc, self.pc, k, &self.modules, self.layout),
            LibId::Frag(_) => build_fragment(&self.device, self.pc, &self.modules, self.layout),
        };
        LIB_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
        LIBS.fetch_add(1, Ordering::Relaxed);
        LIBS_BUILT.lock().unwrap().push((self.id, r));
    }
}

fn create(device: &ash::Device, pc: vk::PipelineCache, info: vk::GraphicsPipelineCreateInfo, what: &str) -> Result<vk::Pipeline, String> {
    unsafe { device.create_graphics_pipelines(pc, &[info], None) }
        .map(|p| p[0])
        .map_err(|(_, e)| format!("vkCreateGraphicsPipelines ({what}): {e}"))
}

fn build_pre_raster(
    device: &ash::Device,
    dcc: bool,
    pc: vk::PipelineCache,
    k: &PreRasterKey,
    stages: &[(vk::ShaderStageFlags, vk::ShaderModule)],
    layout: vk::PipelineLayout,
) -> Result<vk::Pipeline, String> {
    let warp = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(32);
    let infos: Vec<vk::PipelineShaderStageCreateInfo> = stages
        .iter()
        .map(|(f, m)| with_warp32(vk::PipelineShaderStageCreateInfo::default().stage(*f).module(*m).name(c"main"), &warp))
        .collect();
    let tess = vk::PipelineTessellationStateCreateInfo::default().patch_control_points(k.patch.unwrap_or(1));
    let mut clip = vk::PipelineViewportDepthClipControlCreateInfoEXT::default().negative_one_to_one(k.depth_minus_one);
    let mut viewport = vk::PipelineViewportStateCreateInfo::default();
    if dcc {
        viewport = viewport.push_next(&mut clip);
    }
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::from_raw(k.polygon_mode))
        .depth_clamp_enable(k.depth_clamp)
        .line_width(1.0);
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&DYNAMIC_PRE_RASTER);
    let mut rendering = vk::PipelineRenderingCreateInfo::default();
    let mut lib = vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(vk::GraphicsPipelineLibraryFlagsEXT::PRE_RASTERIZATION_SHADERS);
    let mut info = vk::GraphicsPipelineCreateInfo::default()
        .flags(vk::PipelineCreateFlags::LIBRARY_KHR)
        .stages(&infos)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering)
        .push_next(&mut lib);
    if k.patch.is_some() {
        info = info.tessellation_state(&tess);
    }
    create(device, pc, info, &k.stages.join(" + "))
}

fn build_fragment(
    device: &ash::Device,
    pc: vk::PipelineCache,
    stages: &[(vk::ShaderStageFlags, vk::ShaderModule)],
    layout: vk::PipelineLayout,
) -> Result<vk::Pipeline, String> {
    let warp = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(32);
    let infos: Vec<vk::PipelineShaderStageCreateInfo> = stages
        .iter()
        .map(|(f, m)| with_warp32(vk::PipelineShaderStageCreateInfo::default().stage(*f).module(*m).name(c"main"), &warp))
        .collect();
    let ds = vk::PipelineDepthStencilStateCreateInfo::default();
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&DYNAMIC_FRAGMENT);
    let mut rendering = vk::PipelineRenderingCreateInfo::default();
    let mut lib = vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_SHADER);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .flags(vk::PipelineCreateFlags::LIBRARY_KHR)
        .stages(&infos)
        .depth_stencil_state(&ds)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering)
        .push_next(&mut lib);
    create(device, pc, info, "fragment library")
}

fn build_vertex_input(device: &ash::Device, pc: vk::PipelineCache, key: &Key) -> Result<vk::Pipeline, String> {
    let (vb, va) = super::vertex_descriptions(key);
    let vertex = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&vb)
        .vertex_attribute_descriptions(&va);
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(super::topology(key));
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&DYNAMIC_VERTEX_INPUT);
    let mut lib = vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(vk::GraphicsPipelineLibraryFlagsEXT::VERTEX_INPUT_INTERFACE);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .flags(vk::PipelineCreateFlags::LIBRARY_KHR)
        .vertex_input_state(&vertex)
        .input_assembly_state(&assembly)
        .dynamic_state(&dynamic)
        .push_next(&mut lib);
    create(device, pc, info, "vertex input library")
}

fn build_output(device: &ash::Device, pc: vk::PipelineCache, key: &Key) -> Result<vk::Pipeline, String> {
    let attachments = super::blend_attachments(key);
    let mut blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
    if let Some(op) = key.logic_op {
        blend = blend.logic_op_enable(true).logic_op(vk::LogicOp::from_raw(op as i32));
    }
    let ms = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1)
        .alpha_to_coverage_enable(key.alpha_to_coverage);
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&DYNAMIC_OUTPUT);
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&key.colors)
        .depth_attachment_format(key.depth)
        .stencil_attachment_format(key.stencil);
    let mut lib = vk::GraphicsPipelineLibraryCreateInfoEXT::default().flags(vk::GraphicsPipelineLibraryFlagsEXT::FRAGMENT_OUTPUT_INTERFACE);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .flags(vk::PipelineCreateFlags::LIBRARY_KHR)
        .color_blend_state(&blend)
        .multisample_state(&ms)
        .dynamic_state(&dynamic)
        .push_next(&mut rendering)
        .push_next(&mut lib);
    create(device, pc, info, "fragment output library")
}

fn sorted_bindings<'a>(stages: impl Iterator<Item = (Stage, &'a Translated)>) -> Vec<Binding> {
    let mut list: Vec<Binding> = stages.flat_map(|(s, t)| super::bindings(s, t)).collect();
    list.sort_by_key(|b| b.binding);
    list
}

impl Cache {
    /// A set layout for linked pipelines (never pushed).
    fn lib_set(&mut self, dev: &Device, bindings: &[Binding]) -> Result<vk::DescriptorSetLayout, String> {
        if let Some(s) = self.libs.sets.get(bindings) {
            return Ok(*s);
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
        let s = unsafe { dev.device.create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&list), None) }
            .map_err(|e| format!("vkCreateDescriptorSetLayout: {e}"))?;
        self.libs.sets.insert(bindings.to_vec(), s);
        Ok(s)
    }

    /// The layout of independent sets (set 0: pre-rasterization, set 1:
    /// fragment; null where a library has none of the other's).
    fn lib_layout(&mut self, dev: &Device, s0: vk::DescriptorSetLayout, s1: vk::DescriptorSetLayout) -> Result<vk::PipelineLayout, String> {
        if let Some(l) = self.libs.layouts.get(&(s0, s1)) {
            return Ok(*l);
        }
        let all = [s0, s1];
        let n = all.iter().rposition(|s| *s != vk::DescriptorSetLayout::null()).map_or(0, |i| i + 1);
        let l = unsafe {
            dev.device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .flags(vk::PipelineLayoutCreateFlags::INDEPENDENT_SETS_EXT)
                    .set_layouts(&all[..n]),
                None,
            )
        }
        .map_err(|e| format!("vkCreatePipelineLayout: {e}"))?;
        self.libs.layouts.insert((s0, s1), l);
        Ok(l)
    }

    fn frag_module(&mut self, dev: &Device, key: &str, t: &Translated) -> Result<vk::ShaderModule, String> {
        if let Some(m) = self.libs.frag_modules.get(key) {
            return Ok(*m);
        }
        let mut code = with_set(&super::rebase_bindings(&t.spirv, FRAGMENT_BASE), 1);
        if let Some(plain) = super::single_sample(&code) {
            code = plain;
        }
        let m = unsafe { dev.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None) }
            .map_err(|e| format!("vkCreateShaderModule {key}: {e}"))?;
        self.libs.frag_modules.insert(key.to_string(), m);
        Ok(m)
    }

    /// Gets a shader library ready to be compiled: its modules and layout
    /// are made here (GPU lock held), the compile is `LibJob::build`. None
    /// when it is there, being made, failed, or cannot be made.
    pub fn lib_prepare(&mut self, dev: &Device, id: &LibId, stages: &[(Stage, &str, &Translated)]) -> Option<LibJob> {
        if self.libs.shaders.contains_key(id) {
            return None;
        }
        let r = (|| {
            let set = self.lib_set(dev, &sorted_bindings(stages.iter().map(|(s, _, t)| (*s, *t))))?;
            let mut modules = Vec::new();
            let layout = match id {
                LibId::Pre(_) => {
                    for (s, k, t) in stages {
                        modules.push((stage_flags(*s), self.module(dev, k, *s, t)?));
                    }
                    self.lib_layout(dev, set, vk::DescriptorSetLayout::null())?
                }
                LibId::Frag(_) => {
                    for (_, k, t) in stages {
                        modules.push((vk::ShaderStageFlags::FRAGMENT, self.frag_module(dev, k, t)?));
                    }
                    if stages.is_empty() {
                        self.lib_layout(dev, vk::DescriptorSetLayout::null(), vk::DescriptorSetLayout::null())?
                    } else {
                        self.lib_layout(dev, vk::DescriptorSetLayout::null(), set)?
                    }
                }
            };
            Ok::<_, String>((modules, layout))
        })();
        let (modules, layout) = match r {
            Ok(x) => x,
            Err(e) => {
                eprintln!("[vk] no pipeline library: {e}");
                self.libs.shaders.insert(id.clone(), Lib::Failed);
                return None;
            }
        };
        self.libs.shaders.insert(id.clone(), Lib::Building);
        Some(LibJob {
            id: id.clone(),
            device: dev.device.clone(),
            dcc: dev.depth_clip_control,
            pc: self.vk_cache(dev),
            modules,
            layout,
        })
    }

    /// Takes in the shader libraries the workers finished.
    pub(super) fn collect_libs(&mut self) {
        for (id, r) in std::mem::take(&mut *LIBS_BUILT.lock().unwrap()) {
            let lib = match r {
                // (In the driver's pipeline cache too: saved with it.)
                Ok(p) => {
                    self.unsaved += 1;
                    Lib::Ready(p)
                }
                Err(e) => {
                    eprintln!("[vk] {e}: its pipelines wait for the optimised build");
                    Lib::Failed
                }
            };
            self.libs.shaders.insert(id, lib);
        }
    }

    /// A shader library: Ok(None) while it is compiled (started here if it
    /// is new), Err when it cannot be made. `wait`: compiled here, or waited
    /// for if a worker has it, for a draw that must not be skipped.
    fn shader_lib(&mut self, dev: &Device, id: LibId, stages: &[(Stage, &str, &Translated)], wait: bool) -> Result<Option<vk::Pipeline>, ()> {
        match self.libs.shaders.get(&id) {
            Some(Lib::Ready(p)) => return Ok(Some(*p)),
            Some(Lib::Failed) => return Err(()),
            Some(Lib::Building) if !wait => return Ok(None),
            Some(Lib::Building) => {}
            None => {
                let Some(job) = self.lib_prepare(dev, &id, stages) else { return Err(()) };
                if !wait {
                    let mut counted = crate::shaderbar::pipeline_queued();
                    super::background_first(Box::new(move || {
                        crate::shaderbar::begin(&mut counted);
                        job.build()
                    }));
                    return Ok(None);
                }
                let counted = crate::shaderbar::pipeline();
                job.build();
                drop(counted);
            }
        }
        let t = std::time::Instant::now();
        loop {
            self.collect_libs();
            match self.libs.shaders.get(&id) {
                Some(Lib::Ready(p)) => {
                    LIB_WAIT_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
                    return Ok(Some(*p));
                }
                Some(Lib::Building) if t.elapsed().as_secs() < 10 => std::thread::sleep(std::time::Duration::from_micros(200)),
                _ => return Err(()),
            }
        }
    }

    /// The pipeline for `key` linked from libraries (the interface ones
    /// made now if new), or None while its shader libraries compile (they
    /// are started here) or when it cannot be linked. Kept until the
    /// optimised pipeline replaces it.
    pub(super) fn link(&mut self, dev: &Device, key: &Key, stages: &[StageInput], wait: bool) -> Option<std::sync::Arc<Pipeline>> {
        if !dev.gpl || self.libs.unlinkable.contains(key) {
            return None;
        }
        self.collect_libs();
        let pre: Vec<(Stage, &str, &Translated)> = stages.iter().filter(|s| s.stage != Stage::Fragment).map(|s| (s.stage, s.key, s.t)).collect();
        let frag: Vec<(Stage, &str, &Translated)> = stages.iter().filter(|s| s.stage == Stage::Fragment).map(|s| (s.stage, s.key, s.t)).collect();
        if pre.is_empty() {
            self.libs.unlinkable.insert(key.clone());
            return None;
        }
        let pre_lib = self.shader_lib(dev, LibId::Pre(PreRasterKey::of(key, stages)), &pre, wait);
        let frag_lib = self.shader_lib(dev, LibId::Frag(frag.first().map_or(String::new(), |s| s.1.to_string())), &frag, wait);
        let (pre_lib, frag_lib) = match (pre_lib, frag_lib) {
            (Ok(Some(p)), Ok(Some(f))) => (p, f),
            (Err(()), _) | (_, Err(())) => {
                self.libs.unlinkable.insert(key.clone());
                return None;
            }
            _ => return None,
        };
        let t = std::time::Instant::now();
        let r = (|| {
            let pc = self.vk_cache(dev);
            let vkey: VertexKey = (key.attribs.clone(), key.streams.clone(), key.topology_class);
            let vi = match self.libs.vertex.get(&vkey) {
                Some(p) => *p,
                None => {
                    let p = build_vertex_input(&dev.device, pc, key)?;
                    self.libs.vertex.insert(vkey, p);
                    p
                }
            };
            let okey: OutputKey = (key.colors.clone(), key.depth, key.stencil, key.blends.clone(), key.logic_op, key.alpha_to_coverage);
            let fo = match self.libs.output.get(&okey) {
                Some(p) => *p,
                None => {
                    let p = build_output(&dev.device, pc, key)?;
                    self.libs.output.insert(okey, p);
                    p
                }
            };
            let pre_bindings = sorted_bindings(pre.iter().map(|(s, _, t)| (*s, *t)));
            let frag_bindings = sorted_bindings(frag.iter().map(|(s, _, t)| (*s, *t)));
            let s0 = self.lib_set(dev, &pre_bindings)?;
            let s1 = if frag.is_empty() { vk::DescriptorSetLayout::null() } else { self.lib_set(dev, &frag_bindings)? };
            let layout = self.lib_layout(dev, s0, s1)?;
            let libs = [vi, pre_lib, frag_lib, fo];
            let mut li = vk::PipelineLibraryCreateInfoKHR::default().libraries(&libs);
            let info = vk::GraphicsPipelineCreateInfo::default().layout(layout).push_next(&mut li);
            let pipeline = create(&dev.device, vk::PipelineCache::null(), info, &key.stages.join(" + "))?;
            let mut bindings = pre_bindings;
            bindings.extend(frag_bindings);
            Ok::<_, String>(Pipeline {
                pipeline,
                layout,
                set_layout: s0,
                frag_set_layout: s1,
                bindings,
                push: false,
                again: None,
                linked: true,
            })
        })();
        LINK_US.fetch_add(t.elapsed().as_micros() as u64, Ordering::Relaxed);
        match r {
            Ok(p) => {
                LINKED.fetch_add(1, Ordering::Relaxed);
                let p = std::sync::Arc::new(p);
                self.pipelines.insert(key.clone(), p.clone());
                Some(p)
            }
            Err(e) => {
                eprintln!("[vk] not linked: {e}");
                self.libs.unlinkable.insert(key.clone());
                None
            }
        }
    }

    pub(super) fn destroy_libs(&mut self, d: &ash::Device) {
        let l = std::mem::take(&mut self.libs);
        unsafe {
            for p in l.vertex.into_values().chain(l.output.into_values()) {
                d.destroy_pipeline(p, None);
            }
            for lib in l.shaders.into_values() {
                if let Lib::Ready(p) = lib {
                    d.destroy_pipeline(p, None);
                }
            }
            for x in l.layouts.into_values() {
                d.destroy_pipeline_layout(x, None);
            }
            for s in l.sets.into_values() {
                d.destroy_descriptor_set_layout(s, None);
            }
            for m in l.frag_modules.into_values() {
                d.destroy_shader_module(m, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_parts_take_every_dynamic_state_once() {
        let mut parts: Vec<i32> = DYNAMIC_VERTEX_INPUT
            .iter()
            .chain(&DYNAMIC_PRE_RASTER)
            .chain(&DYNAMIC_FRAGMENT)
            .chain(&DYNAMIC_OUTPUT)
            .map(|d| d.as_raw())
            .collect();
        let mut all: Vec<i32> = super::super::DYNAMIC.iter().map(|d| d.as_raw()).collect();
        parts.sort();
        all.sort();
        assert_eq!(parts, all);
    }

    #[test]
    fn moves_resources_to_another_set() {
        // OpDecorate %7 Binding 2, OpDecorate %7 DescriptorSet 0.
        let spirv = [0x0723_0203, 0x10000, 0, 10, 0, (4 << 16) | 71, 7, 33, 2, (4 << 16) | 71, 7, 34, 0];
        let out = with_set(&spirv, 1);
        assert_eq!(out[8], 2);
        assert_eq!(out[12], 1);
    }
}
