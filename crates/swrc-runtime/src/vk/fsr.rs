//! FSR 1 (AMD FidelityFX Super Resolution 1, MIT licence), for showing a
//! frame larger than it was rendered: EASU (edge-adaptive spatial
//! upsampling) to the window's size, then RCAS (contrast-adaptive
//! sharpening). Two compute passes, written in WGSL after AMD's
//! ffx_fsr1.h and compiled to SPIR-V with naga on first use.

use super::Device;
use ash::vk;

const SHADER: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var dst: texture_storage_2d<rgba8unorm, write>;

// An sRGB source reads back linear: FSR works on the encoded values.
const SRGB: bool = false;

fn encode(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn load(c: vec2<i32>) -> vec3<f32> {
    let m = vec2<i32>(textureDimensions(src)) - vec2<i32>(1, 1);
    let v = textureLoad(src, clamp(c, vec2<i32>(0, 0), m), 0).rgb;
    if (SRGB) {
        return encode(v);
    }
    return v;
}

fn luma(c: vec3<f32>) -> f32 {
    return c.b * 0.5 + (c.r * 0.5 + c.g);
}

// Direction and length of the edge at one of the four nearest texels
// (a above, b left, c centre, d right, e below), weighted by w.
fn edge(w: f32, a: f32, b: f32, c: f32, d: f32, e: f32) -> vec3<f32> {
    let dirx = d - b;
    let mx = max(abs(d - c), abs(c - b));
    var lenx = 0.0;
    if (mx > 0.0) {
        lenx = clamp(abs(dirx) / mx, 0.0, 1.0);
    }
    let diry = e - a;
    let my = max(abs(e - c), abs(c - a));
    var leny = 0.0;
    if (my > 0.0) {
        leny = clamp(abs(diry) / my, 0.0, 1.0);
    }
    return vec3<f32>(dirx * w, diry * w, (lenx * lenx + leny * leny) * w);
}

// One tap of the Lanczos-2 approximation, stretched along the edge.
fn tap(off: vec2<f32>, dir: vec2<f32>, len2: vec2<f32>, lob: f32, clp: f32, c: vec3<f32>) -> vec4<f32> {
    var v = vec2<f32>(off.x * dir.x + off.y * dir.y, off.x * (-dir.y) + off.y * dir.x);
    v = v * len2;
    let d2 = min(v.x * v.x + v.y * v.y, clp);
    var wb = 0.4 * d2 - 1.0;
    var wa = lob * d2 - 1.0;
    wb = wb * wb;
    wa = wa * wa;
    wb = 1.5625 * wb - 0.5625;
    let w = wb * wa;
    return vec4<f32>(c * w, w);
}

@compute @workgroup_size(8, 8)
fn easu(@builtin(global_invocation_id) id: vec3<u32>) {
    let out_size = vec2<f32>(textureDimensions(dst));
    if (f32(id.x) >= out_size.x || f32(id.y) >= out_size.y) {
        return;
    }
    let scale = vec2<f32>(textureDimensions(src)) / out_size;
    var pp = (vec2<f32>(id.xy) + vec2<f32>(0.5, 0.5)) * scale - vec2<f32>(0.5, 0.5);
    let fp = floor(pp);
    pp = pp - fp;
    let o = vec2<i32>(fp);
    let b = load(o + vec2<i32>(0, -1));
    let c = load(o + vec2<i32>(1, -1));
    let e = load(o + vec2<i32>(-1, 0));
    let f = load(o);
    let g = load(o + vec2<i32>(1, 0));
    let h = load(o + vec2<i32>(2, 0));
    let i = load(o + vec2<i32>(-1, 1));
    let j = load(o + vec2<i32>(0, 1));
    let k = load(o + vec2<i32>(1, 1));
    let l = load(o + vec2<i32>(2, 1));
    let n = load(o + vec2<i32>(0, 2));
    let q = load(o + vec2<i32>(1, 2));
    let bl = luma(b);
    let cl = luma(c);
    let el = luma(e);
    let fl = luma(f);
    let gl = luma(g);
    let hl = luma(h);
    let il = luma(i);
    let jl = luma(j);
    let kl = luma(k);
    let ll = luma(l);
    let nl = luma(n);
    let ql = luma(q);
    let s = edge((1.0 - pp.x) * (1.0 - pp.y), bl, el, fl, gl, jl)
        + edge(pp.x * (1.0 - pp.y), cl, fl, gl, hl, kl)
        + edge((1.0 - pp.x) * pp.y, fl, il, jl, kl, nl)
        + edge(pp.x * pp.y, gl, jl, kl, ll, ql);
    var dir = s.xy;
    var len = s.z;
    let r2 = dir.x * dir.x + dir.y * dir.y;
    if (r2 < 1.0 / 32768.0) {
        dir = vec2<f32>(1.0, 0.0);
    } else {
        dir = dir * inverseSqrt(r2);
    }
    len = len * 0.5;
    len = len * len;
    let stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    let len2 = vec2<f32>(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    let lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    let clp = 1.0 / lob;
    var acc = tap(vec2<f32>(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    acc = acc + tap(vec2<f32>(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    acc = acc + tap(vec2<f32>(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    acc = acc + tap(vec2<f32>(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    acc = acc + tap(vec2<f32>(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    acc = acc + tap(vec2<f32>(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    acc = acc + tap(vec2<f32>(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    acc = acc + tap(vec2<f32>(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    acc = acc + tap(vec2<f32>(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    acc = acc + tap(vec2<f32>(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    acc = acc + tap(vec2<f32>(1.0, 2.0) - pp, dir, len2, lob, clp, q);
    acc = acc + tap(vec2<f32>(0.0, 2.0) - pp, dir, len2, lob, clp, n);
    // No ringing beyond the four nearest texels.
    let mn = min(min(f, g), min(j, k));
    let mx = max(max(f, g), max(j, k));
    let col = clamp(acc.rgb / acc.w, mn, mx);
    textureStore(dst, vec2<i32>(id.xy), vec4<f32>(col, 1.0));
}

@compute @workgroup_size(8, 8)
fn rcas(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<f32>(textureDimensions(dst));
    if (f32(id.x) >= size.x || f32(id.y) >= size.y) {
        return;
    }
    let p = vec2<i32>(id.xy);
    let b = load(p + vec2<i32>(0, -1));
    let d = load(p + vec2<i32>(-1, 0));
    let e = load(p);
    let f = load(p + vec2<i32>(1, 0));
    let h = load(p + vec2<i32>(0, 1));
    let mn4 = min(min(b, d), min(f, h));
    let mx4 = max(max(b, d), max(f, h));
    let hit_min = mn4 / max(4.0 * mx4, vec3<f32>(1e-5));
    let hit_max = (vec3<f32>(1.0) - mx4) / min(4.0 * mn4 - vec3<f32>(4.0), vec3<f32>(-1e-5));
    let lobe3 = max(-hit_min, hit_max);
    // Sharpness exp2(-0.2): FSR's usual setting.
    let lobe = max(-0.1875, min(max(lobe3.r, max(lobe3.g, lobe3.b)), 0.0)) * 0.87;
    let col = (lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0);
    textureStore(dst, p, vec4<f32>(col, 1.0));
}
"#;

/// WGSL -> SPIR-V words.
fn spirv(src: &str) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(src).map_err(|e| e.emit_to_string(src))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .map_err(|e| format!("FSR shader: {e:?}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None).map_err(|e| format!("FSR shader: {e}"))
}

struct Target {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    w: u32,
    h: u32,
}

pub struct Fsr {
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    easu: vk::Pipeline,
    /// EASU for an sRGB source.
    easu_srgb: vk::Pipeline,
    rcas: vk::Pipeline,
    /// EASU's output (RCAS's input) and RCAS's output.
    mid: Option<Target>,
    out: Option<Target>,
}

impl Fsr {
    /// Needs push descriptors (VK_KHR_push_descriptor).
    pub fn new(dev: &Device) -> Result<Fsr, String> {
        if dev.push.is_none() {
            return Err("FSR needs VK_KHR_push_descriptor".into());
        }
        let words = spirv(SHADER)?;
        let srgb_words = spirv(&SHADER.replace("const SRGB: bool = false;", "const SRGB: bool = true;"))?;
        let d = &dev.device;
        unsafe {
            let module = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
                .map_err(|e| format!("FSR shader module: {e}"))?;
            let srgb_module = d
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&srgb_words), None)
                .map_err(|e| format!("FSR shader module: {e}"))?;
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
                .map_err(|e| format!("FSR set layout: {e}"))?;
            let layouts = [set_layout];
            let layout = d
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&layouts), None)
                .map_err(|e| format!("FSR layout: {e}"))?;
            let make = |module: vk::ShaderModule, entry: &std::ffi::CStr| {
                let stage = vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::COMPUTE)
                    .module(module)
                    .name(entry);
                d.create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default().stage(stage).layout(layout)],
                    None,
                )
                .map(|p| p[0])
                .map_err(|(_, e)| format!("FSR pipeline: {e}"))
            };
            let easu = make(module, c"easu");
            let easu_srgb = make(srgb_module, c"easu");
            let rcas = make(module, c"rcas");
            d.destroy_shader_module(module, None);
            d.destroy_shader_module(srgb_module, None);
            Ok(Fsr {
                set_layout,
                layout,
                easu: easu?,
                easu_srgb: easu_srgb?,
                rcas: rcas?,
                mid: None,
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
                .map_err(|e| format!("FSR image: {e}"))?;
            let req = d.get_image_memory_requirements(image);
            let mt = dev
                .memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
                .ok_or("FSR: no device memory")?;
            super::room::check(req.size)?;
            let memory = d
                .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None)
                .map_err(|e| format!("FSR memory: {e}"))?;
            d.bind_image_memory(image, memory, 0).map_err(|e| format!("FSR bind: {e}"))?;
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
                .map_err(|e| format!("FSR view: {e}"))?;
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

    /// Records EASU from `src` (a 2D view, GENERAL layout; `srgb` if its
    /// format is) to a `w` x `h` image, then RCAS; returns the result
    /// image (GENERAL, RGBA8). Images of another size (the window was
    /// resized) are replaced once the GPU is idle.
    pub fn run(&mut self, dev: &Device, cb: vk::CommandBuffer, src: vk::ImageView, srgb: bool, w: u32, h: u32) -> Result<vk::Image, String> {
        let d = &dev.device;
        let push = dev.push.as_ref().unwrap();
        for slot in [&mut self.mid, &mut self.out] {
            if slot.as_ref().is_some_and(|t| (t.w, t.h) != (w, h)) {
                let old = slot.take().unwrap();
                unsafe {
                    let _ = d.device_wait_idle();
                }
                Self::destroy_target(d, old);
            }
            if slot.is_none() {
                *slot = Some(Self::target(dev, cb, w, h)?);
            }
        }
        let (mid, out) = (self.mid.as_ref().unwrap(), self.out.as_ref().unwrap());
        let groups = (w.div_ceil(8), h.div_ceil(8));
        let pass = |pipeline: vk::Pipeline, input: vk::ImageView, output: vk::ImageView| unsafe {
            let src_info = [vk::DescriptorImageInfo::default().image_view(input).image_layout(vk::ImageLayout::GENERAL)];
            let dst_info = [vk::DescriptorImageInfo::default().image_view(output).image_layout(vk::ImageLayout::GENERAL)];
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
            d.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipeline);
            push.cmd_push_descriptor_set(cb, vk::PipelineBindPoint::COMPUTE, self.layout, 0, &writes);
            d.cmd_dispatch(cb, groups.0, groups.1, 1);
            let b = [vk::MemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)];
            d.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&b));
        };
        pass(if srgb { self.easu_srgb } else { self.easu }, src, mid.view);
        pass(self.rcas, mid.view, out.view);
        Ok(out.image)
    }

    pub fn destroy(self, d: &ash::Device) {
        unsafe {
            d.destroy_pipeline(self.easu, None);
            d.destroy_pipeline(self.easu_srgb, None);
            d.destroy_pipeline(self.rcas, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
        }
        for t in [self.mid, self.out].into_iter().flatten() {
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
