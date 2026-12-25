//! Fast approximate anti-aliasing for presented frames. This is a compact
//! implementation of the public FXAA quality algorithm: contrast detection
//! finds edge pixels, then samples along the edge to smooth the stair-step.
//! The WGSL compute shader is compiled to SPIR-V with naga on first use.

use super::Device;
use ash::vk;

const SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba8unorm, write>;

// An sRGB source reads back linear: FXAA works on the encoded values.
const SRGB: bool = false;

fn encode(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn load(c: vec2<i32>) -> vec4<f32> {
    let m = vec2<i32>(textureDimensions(src)) - vec2<i32>(1, 1);
    var v = textureLoad(src, clamp(c, vec2<i32>(0, 0), m), 0);
    if (SRGB) {
        v = vec4<f32>(encode(v.rgb), v.a);
    }
    return v;
}

// Bilinear sample at a position in pixel coordinates (pixel centres are
// integer + 0.5), so the quality search can follow a sub-pixel edge.
fn sample_bilinear(p: vec2<f32>) -> vec4<f32> {
    let q = p - vec2<f32>(0.5, 0.5);
    let b = vec2<i32>(floor(q));
    let f = fract(q);
    let a = mix(load(b), load(b + vec2<i32>(1, 0)), f.x);
    let c = mix(load(b + vec2<i32>(0, 1)), load(b + vec2<i32>(1, 1)), f.x);
    return mix(a, c, f.y);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

@compute @workgroup_size(8, 8)
fn fxaa(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<u32>(textureDimensions(dst));
    if (id.x >= size.x || id.y >= size.y) {
        return;
    }
    let p = vec2<i32>(id.xy);
    let centre = load(p);
    let nw = luma(load(p + vec2<i32>(-1, -1)).rgb);
    let ne = luma(load(p + vec2<i32>(1, -1)).rgb);
    let sw = luma(load(p + vec2<i32>(-1, 1)).rgb);
    let se = luma(load(p + vec2<i32>(1, 1)).rgb);
    let m = luma(centre.rgb);
    let lo = min(m, min(min(nw, ne), min(sw, se)));
    let hi = max(m, max(max(nw, ne), max(sw, se)));

    // Skip flat areas. The absolute threshold avoids amplifying noise in
    // shadows; the relative threshold preserves low-contrast detail.
    if (hi - lo < max(1.0 / 16.0, hi * 1.0 / 8.0)) {
        textureStore(dst, p, centre);
        return;
    }

    var dir = vec2<f32>(-((nw + ne) - (sw + se)), (nw + sw) - (ne + se));
    let reduce = max((nw + ne + sw + se) * (0.25 * 1.0 / 8.0), 1.0 / 128.0);
    let scale = 1.0 / (min(abs(dir.x), abs(dir.y)) + reduce);
    dir = clamp(dir * scale, vec2<f32>(-8.0), vec2<f32>(8.0));

    let pos = vec2<f32>(id.xy) + vec2<f32>(0.5, 0.5);
    let a = 0.5 * (
        sample_bilinear(pos + dir * (1.0 / 3.0 - 0.5)).rgb
        + sample_bilinear(pos + dir * (2.0 / 3.0 - 0.5)).rgb
    );
    let b = a * 0.5 + 0.25 * (
        sample_bilinear(pos + dir * -0.5).rgb
        + sample_bilinear(pos + dir * 0.5).rgb
    );
    let bl = luma(b);
    let colour = select(b, a, bl < lo || bl > hi);
    textureStore(dst, p, vec4<f32>(colour, centre.a));
}
"#;

/// WGSL -> SPIR-V words.
fn spirv(src: &str) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| e.emit_to_string(src))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .map_err(|e| format!("FXAA shader: {e:?}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None).map_err(|e| format!("FXAA shader: {e}"))
}

struct Target {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    w: u32,
    h: u32,
}

pub struct Fxaa {
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    /// Pipeline for an sRGB source.
    pipeline_srgb: vk::Pipeline,
    out: Option<Target>,
}

impl Fxaa {
    /// Needs push descriptors (VK_KHR_push_descriptor).
    pub fn new(dev: &Device) -> Result<Fxaa, String> {
        if dev.push.is_none() {
            return Err("FXAA needs VK_KHR_push_descriptor".into());
        }
        let words = spirv(SHADER)?;
        let srgb_words = spirv(&SHADER.replace("const SRGB: bool = false;", "const SRGB: bool = true;"))?;
        let d = &dev.device;
        unsafe {
            let module = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
                .map_err(|e| format!("FXAA shader module: {e}"))?;
            let srgb_module = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&srgb_words), None)
                .map_err(|e| format!("FXAA shader module: {e}"))?;
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE),
            ];
            let set_layout = d
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default()
                        .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
                        .bindings(&bindings),
                    None,
                )
                .map_err(|e| format!("FXAA set layout: {e}"))?;
            let layouts = [set_layout];
            let layout = d
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)
                .map_err(|e| format!("FXAA layout: {e}"))?;
            let make = |module: vk::ShaderModule| {
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(module)
                    .name(c"fxaa");
                d.create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)],
                    None,
                )
                .map(|p| p[0])
                .map_err(|(_, e)| format!("FXAA pipeline: {e}"))
            };
            let pipeline = make(module);
            let pipeline_srgb = make(srgb_module);
            d.destroy_shader_module(module, None);
            d.destroy_shader_module(srgb_module, None);
            Ok(Fxaa {
                set_layout,
                layout,
                pipeline: pipeline?,
                pipeline_srgb: pipeline_srgb?,
                out: None,
            })
        }
    }

    fn target(dev: &Device, cb: vk::CommandBuffer, w: u32, h: u32) -> Result<Target, String> {
        let d = &dev.device;
        unsafe {
            let image = d
                .create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(vk::Format::R8G8B8A8_UNORM)
                        .extent(vk::Extent3D { width: w, height: h, depth: 1 })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC),
                    None,
                )
                .map_err(|e| format!("FXAA image: {e}"))?;
            let req = d.get_image_memory_requirements(image);
            let mt = dev
                .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                .ok_or("FXAA: no device memory")?;
            super::room::check(req.size)?;
            let memory = d
                .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None)
                .map_err(|e| format!("FXAA memory: {e}"))?;
            d.bind_image_memory(image, memory, 0).map_err(|e| format!("FXAA bind: {e}"))?;
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let view = d
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(vk::Format::R8G8B8A8_UNORM)
                        .subresource_range(range),
                    None,
                )
                .map_err(|e| format!("FXAA view: {e}"))?;
            let barrier = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::GENERAL)
                .image(image)
                .subresource_range(range)];
            d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().image_memory_barriers(&barrier));
            Ok(Target { image, memory, view, w, h })
        }
    }

    fn destroy_target(d: &ash::Device, t: Target) {
        unsafe {
            d.destroy_image_view(t.view, None);
            d.destroy_image(t.image, None);
            d.free_memory(t.memory, None);
        }
    }

    /// Records FXAA from `src` (a 2D view, GENERAL layout; `srgb` if its
    /// format is) to a same-size RGBA8 image. Returns its image and view.
    pub fn run(&mut self, dev: &Device, cb: vk::CommandBuffer, src: vk::ImageView, srgb: bool, w: u32, h: u32) -> Result<(vk::Image, vk::ImageView), String> {
        let d = &dev.device;
        if self.out.as_ref().is_some_and(|t| (t.w, t.h) != (w, h)) {
            let old = self.out.take().unwrap();
            unsafe {
                let _ = d.device_wait_idle();
            }
            Self::destroy_target(d, old);
        }
        if self.out.is_none() {
            self.out = Some(Self::target(dev, cb, w, h)?);
        }
        let out = self.out.as_ref().unwrap();
        unsafe {
            let src_info = [vk::DescriptorImageInfo::default().image_view(src).image_layout(vk::ImageLayout::GENERAL)];
            let dst_info = [vk::DescriptorImageInfo::default().image_view(out.view).image_layout(vk::ImageLayout::GENERAL)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&src_info),
                vk::WriteDescriptorSet::default()
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&dst_info),
            ];
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, if srgb { self.pipeline_srgb } else { self.pipeline });
            dev.push
                .as_ref()
                .unwrap()
                .cmd_push_descriptor_set(cb, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &writes);
            d.cmd_dispatch(cb, w.div_ceil(8), h.div_ceil(8), 1);
            let b = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
            d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b));
        }
        Ok((out.image, out.view))
    }

    pub fn destroy(self, d: &ash::Device) {
        unsafe {
            d.destroy_pipeline(self.pipeline, None);
            d.destroy_pipeline(self.pipeline_srgb, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
        if let Some(t) = self.out {
            Self::destroy_target(d, t);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shaders_compile() {
        let words = super::spirv(super::SHADER).unwrap();
        assert_eq!(words[0], 0x0723_0203);
        super::spirv(&super::SHADER.replace("const SRGB: bool = false;", "const SRGB: bool = true;")).unwrap();
    }
}
