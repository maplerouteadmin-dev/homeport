//! The system block at the top of prepare.log (swrc_profiles::sysinfo):
//! the graphics cards as Vulkan lists them (looked up once, in the
//! background, when Homeport starts) and the C compiler (looked up again
//! after each Prepare, which may have set one up).

use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::time::Duration;
use swrc_profiles::sysinfo::{self, Gpu, GpuKind};

#[derive(Default)]
struct Known {
    gpus: Option<Vec<Gpu>>,
    compiler: Option<String>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known { gpus: None, compiler: None });
static CHANGED: Condvar = Condvar::new();

/// Starts looking (at Homeport's start; once).
pub fn warm() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new().name("sysblock-gpus".into()).spawn(|| {
            let gpus = gpus();
            KNOWN.lock().unwrap_or_else(|e| e.into_inner()).gpus = Some(gpus);
            CHANGED.notify_all();
        });
        compiler_changed();
    });
}

/// Looks the compiler up again (after a Prepare).
pub fn compiler_changed() {
    let _ = std::thread::Builder::new().name("sysblock-compiler".into()).spawn(|| {
        let c = sysinfo::tilde(&swrc_recomp::compile::compiler_summary());
        KNOWN.lock().unwrap_or_else(|e| e.into_inner()).compiler = Some(c);
        CHANGED.notify_all();
    });
}

/// The cards through wgpu's Vulkan, as the game sees them (Windows: the
/// window draws with wgpu there; on Linux eframe is built without it).
#[cfg(windows)]
fn gpus() -> Vec<Gpu> {
    use eframe::wgpu;
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor { backends: wgpu::Backends::VULKAN, ..Default::default() });
    let mut out: Vec<Gpu> = instance
        .enumerate_adapters(wgpu::Backends::VULKAN)
        .iter()
        .map(|a| {
            let i = a.get_info();
            let kind = match i.device_type {
                wgpu::DeviceType::DiscreteGpu => GpuKind::Discrete,
                wgpu::DeviceType::IntegratedGpu => GpuKind::Integrated,
                _ => GpuKind::Other,
            };
            Gpu { name: i.name, driver: format!("{} {}", i.driver, i.driver_info).trim().to_string(), kind, used: false }
        })
        .collect();
    sysinfo::mark_used(&mut out);
    out
}


/// The cards through Vulkan (ash), as the game sees them.
#[cfg(not(windows))]
fn gpus() -> Vec<Gpu> {
    use ash::vk;
    use std::ffi::CStr;
    let Ok(entry) = (unsafe { ash::Entry::load() }) else { return Vec::new() };
    let app = vk::ApplicationInfo::default().application_name(c"homeport").api_version(vk::API_VERSION_1_2);
    let Ok(instance) = (unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) }) else {
        return Vec::new();
    };
    let mut out: Vec<Gpu> = Vec::new();
    for p in unsafe { instance.enumerate_physical_devices() }.unwrap_or_default() {
        let base = unsafe { instance.get_physical_device_properties(p) };
        let mut d = vk::PhysicalDeviceDriverProperties::default();
        let props = if base.api_version >= vk::API_VERSION_1_2 {
            let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut d);
            unsafe { instance.get_physical_device_properties2(p, &mut p2) };
            p2.properties
        } else {
            base
        };
        let text = |c: &[std::ffi::c_char]| unsafe { CStr::from_ptr(c.as_ptr()) }.to_string_lossy().trim().to_string();
        let kind = match props.device_type {
            vk::PhysicalDeviceType::DISCRETE_GPU => GpuKind::Discrete,
            vk::PhysicalDeviceType::INTEGRATED_GPU => GpuKind::Integrated,
            _ => GpuKind::Other,
        };
        let v = props.driver_version;
        let numbers = format!("{}.{}.{}", vk::api_version_major(v), vk::api_version_minor(v), vk::api_version_patch(v));
        let (name, info) = (text(&d.driver_name), text(&d.driver_info));
        let driver = match (name.is_empty(), info.is_empty()) {
            (false, false) if info.contains(|c: char| c.is_ascii_digit()) => format!("{name} {info}"),
            (false, _) => format!("{name} {numbers}"),
            _ => numbers,
        };
        out.push(Gpu { name: text(&props.device_name), driver, kind, used: false });
    }
    unsafe { instance.destroy_instance(None) };
    sysinfo::mark_used(&mut out);
    out
}

/// The card games use and its driver (name, driver), once looked up;
/// never waits.
pub fn used_gpu() -> Option<(String, String)> {
    let k = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let gpus = k.gpus.as_ref()?;
    gpus.iter().find(|g| g.used).map(|g| (g.name.clone(), g.driver.clone()))
}

/// The block for a Prepare of the game in `folder`. Waits (a few seconds
/// at most) for what is still being looked up.
pub fn block(folder: &Path) -> String {
    warm();
    let mut f = sysinfo::here(crate::updater::VERSION, Some(folder));
    let mut k = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let until = std::time::Instant::now() + Duration::from_secs(4);
    while k.gpus.is_none() || k.compiler.is_none() {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        k = CHANGED.wait_timeout(k, left).unwrap_or_else(|e| e.into_inner()).0;
    }
    f.gpus = k.gpus.clone().unwrap_or_else(|| vec![Gpu { name: "still being looked up".into(), ..Default::default() }]);
    f.compiler = k.compiler.clone().unwrap_or_else(|| "still being checked".into());
    sysinfo::block(&f)
}
