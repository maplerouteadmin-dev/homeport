//! The Vulkan back end for NVN.
//!
//! NVN command buffers are replayed on Vulkan: render targets and textures
//! become Vulkan images, NVN programs become SPIR-V through `swrc_xlate`
//! (Ryujinx's shader translator), and draws become Vulkan draws. Vulkan is
//! loaded at run time from the GPU driver (vulkan-1.dll / libvulkan), so no
//! SDK is needed to build or run.

pub mod astc;
pub mod backend;
pub mod draw;
pub mod dump;
pub mod fsr;
pub mod fxaa;
pub mod gpuprof;
pub mod occlusion;
pub mod pipeline;
pub mod record;
pub mod shader;
pub mod target;

use ash::vk;
use std::ffi::{CStr, c_char};

static IMPORT_WRITTEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Where guest memory is copied to the GPU (AMD on Linux), the pools the
/// GPU writes are imported all the same (quirks.rs: Smash). Set before the
/// device is made.
pub fn set_import_written(on: bool) {
    IMPORT_WRITTEN.store(on, std::sync::atomic::Ordering::Relaxed);
}

fn import_written_wanted() -> bool {
    IMPORT_WRITTEN.load(std::sync::atomic::Ordering::Relaxed)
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

static SELF_READS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draws that sample a colour target they render into read a copy of it
/// made just before the draw. Read in place, the result is undefined: the
/// Steam Deck (a compressed target) shows garbage 4x4 and 8x8 tiles, NVIDIA
/// the picture. Per game (quirks.rs); SWRC_SELF_READS=1 turns it on for any
/// game, SWRC_NO_SELF_READS=1 off.
pub fn set_self_reads(on: bool) {
    SELF_READS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn self_reads() -> bool {
    (SELF_READS.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_SELF_READS")) && !crate::env_flag!("SWRC_NO_SELF_READS")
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
}

impl Device {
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
        if props.api_version < vk::API_VERSION_1_3 {
            return Err(format!(
                "{name} supports Vulkan {}.{}; 1.3 is needed",
                vk::api_version_major(props.api_version),
                vk::api_version_minor(props.api_version)
            ));
        }
        let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap_or_default();
        let has = |n: &CStr| extensions.iter().any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) } == n);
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
        let import_wanted = if crate::env_flag!("SWRC_HOST_IMPORT") {
            true
        } else {
            !amd_linux && !crate::env_flag!("SWRC_NO_HOST_IMPORT")
        };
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
        let index_u8 = has(c"VK_EXT_index_type_uint8");
        let interlock = has(c"VK_EXT_fragment_shader_interlock");
        let push = has(c"VK_KHR_push_descriptor") && !crate::env_flag!("SWRC_NO_PUSH");
        let mut enabled: Vec<*const c_char> = Vec::new();
        for (on, n) in [
            (depth_clip_control, c"VK_EXT_depth_clip_control"),
            (host_memory, c"VK_EXT_external_memory_host"),
            (index_u8, c"VK_EXT_index_type_uint8"),
            (interlock, c"VK_EXT_fragment_shader_interlock"),
            (push, c"VK_KHR_push_descriptor"),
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
        let device = unsafe { instance.create_device(physical, &info, None) }.map_err(|e| format!("vkCreateDevice on {name}: {e}"))?;
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let mut host_props = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
        let mut push_props = vk::PhysicalDevicePushDescriptorPropertiesKHR::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut host_props).push_next(&mut push_props);
        unsafe { instance.get_physical_device_properties2(physical, &mut props2) };
        let limits = props2.properties.limits;
        let host_pointer_align = host_props.min_imported_host_pointer_alignment.max(0x1000);
        let host_memory = host_memory.then(|| ash::ext::external_memory_host::Device::new(&instance, &device));
        let max_push = push_props.max_push_descriptors;
        let push = push.then(|| ash::khr::push_descriptor::Device::new(&instance, &device));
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
            host_pointer_align,
            index_u8,
            limits,
            push,
            max_push,
            anisotropy: core.sampler_anisotropy != 0,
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
            Err(e) => eprintln!("SKIPPED: {e}"),
        }
    }
}
