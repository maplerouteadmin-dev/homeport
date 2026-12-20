//! Colour clears with a channel mask. NVN's ClearColor takes a mask of the
//! channels to clear; Vulkan's clears (vkCmdClearAttachments,
//! vkCmdClearColorImage) always clear all four. A masked clear is drawn
//! instead: a triangle over the scissor that writes the clear value through
//! a colour write mask of the channels asked for.
//!
//! Skyward Sword HD clears only the alpha of its finished picture before its
//! fog pass ORs the fog amount into it (logic op); clearing all channels
//! there left the picture black under the fog, and the scene came out as a
//! brown haze with dark silhouettes in front.

use super::Device;
use ash::vk;
use std::collections::HashMap;

/// What a pipeline is made for: the pass's attachment formats (a pipeline
/// must match them), the target cleared, the channels and whether the pass
/// has targets in the feedback loop layout.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Key {
    pub colors: Vec<vk::Format>,
    pub depth: vk::Format,
    pub stencil: vk::Format,
    pub index: u32,
    pub mask: u32,
    pub looped: bool,
}

pub struct MaskedClear {
    layout: vk::PipelineLayout,
    /// Shader modules by (target index, output kind: 0 float, 1 int, 2 uint).
    modules: HashMap<(u32, u8), vk::ShaderModule>,
    pipelines: HashMap<Key, vk::Pipeline>,
}

/// The output kind a target's format takes.
fn kind(f: vk::Format) -> u8 {
    let name = format!("{f:?}");
    if name.ends_with("_SINT") {
        1
    } else if name.ends_with("_UINT") {
        2
    } else {
        0
    }
}

/// The shader: a triangle over the whole target; the clear value's bits come
/// in push constants.
fn source(index: u32, kind: u8) -> String {
    let ty = ["f32", "i32", "u32"][kind as usize];
    format!(
        r#"
struct C {{ v: vec4<u32> }}
var<push_constant> c: C;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {{
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    return vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
}}

@fragment
fn fs() -> @location({index}) vec4<{ty}> {{
    return bitcast<vec4<{ty}>>(c.v);
}}
"#
    )
}

fn spirv(src: &str) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| e.emit_to_string(src))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::PUSH_CONSTANT)
        .validate(&module)
        .map_err(|e| format!("masked clear shader: {e:?}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None).map_err(|e| format!("masked clear shader: {e}"))
}

impl MaskedClear {
    pub fn new(dev: &Device) -> Result<MaskedClear, String> {
        let ranges = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::FRAGMENT).offset(0).size(16)];
        let layout = unsafe {
            dev.device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&ranges), None)
                .map_err(|e| format!("masked clear layout: {e}"))?
        };
        Ok(MaskedClear {
            layout,
            modules: HashMap::new(),
            pipelines: HashMap::new(),
        })
    }

    pub fn layout(&self) -> vk::PipelineLayout {
        self.layout
    }

    /// The pipeline for `key` (made the first time).
    pub fn pipeline(&mut self, dev: &Device, key: &Key) -> Result<vk::Pipeline, String> {
        if let Some(p) = self.pipelines.get(key) {
            return Ok(*p);
        }
        let format = *key.colors.get(key.index as usize).ok_or("masked clear: no such target")?;
        let mk = (key.index, kind(format));
        let module = match self.modules.get(&mk) {
            Some(m) => *m,
            None => {
                let words = spirv(&source(mk.0, mk.1))?;
                let m = unsafe {
                    dev.device
                        .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
                        .map_err(|e| format!("masked clear shader module: {e}"))?
                };
                self.modules.insert(mk, m);
                m
            }
        };
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(module)
                .name(c"vs"),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(module)
                .name(c"fs"),
        ];
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let ds = vk::PipelineDepthStencilStateCreateInfo::default();
        let attachments: Vec<vk::PipelineColorBlendAttachmentState> = (0..key.colors.len())
            .map(|i| {
                let mask = if i == key.index as usize { key.mask & 0xF } else { 0 };
                vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::from_raw(mask))
            })
            .collect();
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let mut rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&key.colors)
            .depth_attachment_format(key.depth)
            .stencil_attachment_format(key.stencil);
        let flags = if key.looped {
            vk::PipelineCreateFlags::COLOR_ATTACHMENT_FEEDBACK_LOOP_EXT
        } else {
            vk::PipelineCreateFlags::empty()
        };
        let info = vk::GraphicsPipelineCreateInfo::default()
            .flags(flags)
            .stages(&stages)
            .vertex_input_state(&vertex)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&ms)
            .depth_stencil_state(&ds)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .push_next(&mut rendering);
        let p = unsafe { dev.device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) }
            .map(|p| p[0])
            .map_err(|(_, e)| format!("masked clear pipeline: {e}"))?;
        self.pipelines.insert(key.clone(), p);
        Ok(p)
    }

    pub fn destroy(self, d: &ash::Device) {
        unsafe {
            for p in self.pipelines.into_values() {
                d.destroy_pipeline(p, None);
            }
            for m in self.modules.into_values() {
                d.destroy_shader_module(m, None);
            }
            d.destroy_pipeline_layout(self.layout, None);
        }
    }
}

/// Records the clear into `cb`, inside the pass: `extent` is the pass's,
/// `rect` the part cleared, `value` the clear value's bits.
pub fn record(d: &ash::Device, cb: vk::CommandBuffer, pipeline: vk::Pipeline, layout: vk::PipelineLayout, extent: vk::Extent2D, rect: vk::Rect2D, value: [u32; 4]) {
    let viewport = vk::Viewport {
        x: 0.0,
        y: 0.0,
        width: extent.width as f32,
        height: extent.height as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    };
    let bytes: Vec<u8> = value.iter().flat_map(|v| v.to_le_bytes()).collect();
    unsafe {
        d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, pipeline);
        d.cmd_set_viewport(cb, 0, &[viewport]);
        d.cmd_set_scissor(cb, 0, &[rect]);
        d.cmd_push_constants(cb, layout, vk::ShaderStageFlags::FRAGMENT, 0, &bytes);
        d.cmd_draw(cb, 3, 1, 0, 0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shaders_compile() {
        for index in [0, 3] {
            for kind in 0..3 {
                super::spirv(&super::source(index, kind)).unwrap();
            }
        }
    }

    #[test]
    fn output_kind_follows_format() {
        use ash::vk::Format as F;
        assert_eq!(super::kind(F::R8G8B8A8_UNORM), 0);
        assert_eq!(super::kind(F::R32G32B32A32_SFLOAT), 0);
        assert_eq!(super::kind(F::R32_SINT), 1);
        assert_eq!(super::kind(F::R16G16_UINT), 2);
    }
}
