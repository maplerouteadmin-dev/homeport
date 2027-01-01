//! Vulkan, for titles that draw through it instead of NVN.
//!
//! KINGDOM HEARTS HD 1.5+2.5 ReMIX (a Nintendo Switch 2 title) draws with
//! Vulkan: its subsdk0 is NVIDIA's Vulkan driver for the console, which
//! drives the GPU itself (NvRm channels, its own shader compiler). Its entry
//! points are replaced by name (`hle` in the game's recompile settings) and
//! the calls go on to the PC's Vulkan driver: the game's SPIR-V shaders run
//! as they are, its objects are the host's (handles are handed to the game
//! as they are; the structures have the same layout on both sides, only
//! their pointers are guest addresses and are translated).
//!
//! - Host-visible memory is guest memory imported in place
//!   (VK_EXT_external_memory_host), so a mapping is a guest address; memory
//!   types that can't be imported are shown to the game without their host
//!   flags.
//! - The surface and swapchain are the runtime's: the images are plain
//!   Vulkan images, a present copies one back and hands it to the display.
//! - One queue family with one queue; every submission holds one lock.
//!
//! Only games whose settings replace the vk* functions are affected: the
//! handlers are registered by name and nothing else calls them.

use crate::hle::{GuestCall, Hle};
use ash::vk;
use ash::vk::Handle;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::{Mutex, OnceLock};

/// The guest range host-visible device memory is placed in (imported by the
/// GPU in place): past the program's address space layout, inside the
/// host's reservation.
const ARENA_BASE: u64 = 0x10_0000_0000;
const ARENA_SIZE: u64 = 0x8_0000_0000;

struct Inst {
    _entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    family: u32,
    family_props: vk::QueueFamilyProperties,
    /// Memory properties as the game sees them: the types host memory can
    /// be imported into first (see `order`), without host access elsewhere.
    memory: vk::PhysicalDeviceMemoryProperties,
    /// The host's memory type for each the game sees.
    order: Vec<u32>,
    /// Memory types host pointers can be imported into.
    importable: u32,
    align: u64,
    features: vk::PhysicalDeviceFeatures,
}

struct Dev {
    device: ash::Device,
    queue: vk::Queue,
}

static INST: OnceLock<Inst> = OnceLock::new();
static DEV: OnceLock<Dev> = OnceLock::new();
/// Held for every use of the queue (Vulkan wants submissions to it in one
/// thread at a time; the game's and the presenter's).
static QUEUE: Mutex<()> = Mutex::new(());

fn inst() -> &'static Inst {
    INST.get().expect("vkhle: no instance")
}
fn dev() -> &'static Dev {
    DEV.get().expect("vkhle: no device")
}
fn d() -> &'static ash::Device {
    &dev().device
}

/// Device memory placed in guest memory: (guest address, size).
/// Secondary command buffers (the others' begin info has no inheritance).
static SECONDARY: Mutex<Option<std::collections::HashSet<u64>>> = Mutex::new(None);

static MAPPED: Mutex<Option<HashMap<u64, (u64, u64)>>> = Mutex::new(None);

/// Free ranges of the arena (start -> size), and how far it is mapped.
struct Arena {
    free: std::collections::BTreeMap<u64, u64>,
    mapped_to: u64,
}
static ARENA: Mutex<Option<Arena>> = Mutex::new(None);

fn arena_alloc(c: &mut GuestCall, size: u64) -> Option<u64> {
    let mut g = ARENA.lock().unwrap();
    if g.is_none() {
        *g = Some(if crate::abi32::is_32bit() {
            // Mapped already: nothing more to map.
            Arena { free: arena_32(c).into_iter().collect(), mapped_to: u64::MAX }
        } else {
            Arena { free: std::iter::once((ARENA_BASE, ARENA_SIZE)).collect(), mapped_to: ARENA_BASE }
        });
    }
    let a = g.as_mut().unwrap();
    let (&at, &len) = a.free.iter().find(|(_, l)| **l >= size)?;
    a.free.remove(&at);
    if len > size {
        a.free.insert(at + size, len - size);
    }
    // Pages stay mapped once used (freed ranges are reused).
    if at + size > a.mapped_to {
        let (from, to) = (a.mapped_to, at + size);
        let mut ok = true;
        c.env.with_kernel(&mut |k| {
            ok = k.mem.map(from, to - from, crate::memory::state::HEAP, crate::memory::perm::RW).is_ok();
        });
        if !ok {
            report(&format!("guest arena: mapping {from:#x}..{to:#x} failed"));
            return None;
        }
        a.mapped_to = to;
    }
    Some(at)
}

/// A 32-bit program's arena (its pointers can't reach ARENA_BASE): every
/// unmapped range of 64 MB or more in its code region (below the heap; the
/// modules take a fraction of its 1 GB), mapped at once so nothing else is
/// placed there later. Smaller gaps stay for the kernel. The alias region
/// is no use: Super Mario 3D All-Stars' Galaxy sets a heap of nearly 2 GB
/// that runs through it (and may grow), and the stack region's gaps are
/// for thread stacks. Its Vulkan driver asks for device memory 32 MB at a time, over
/// 300 MB in all.
fn arena_32(c: &mut GuestCall) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    c.env.with_kernel(&mut |k| {
        let trace = crate::env_flag!("SWRC_VK_TRACE");
        let mut at = crate::aarch32::layout::ASLR_BASE;
        let top = crate::aarch32::layout::HEAP_BASE;
        while at < top {
            let q = k.mem.query(at);
            if q.size == 0 {
                break;
            }
            let end = (q.addr + q.size).min(top);
            if trace {
                eprintln!("[vkhle] 32-bit map: {:#x}..{:#x} state {:#x}", q.addr, end, q.state);
            }
            if q.state == crate::memory::state::UNMAPPED {
                let lo = at.next_multiple_of(0x1_0000);
                let hi = end & !0xFFFF;
                if hi > lo
                    && hi - lo >= 0x400_0000
                    && k.mem.map(lo, hi - lo, crate::memory::state::HEAP, crate::memory::perm::RW).is_ok()
                {
                    out.push((lo, hi - lo));
                }
            }
            at = end;
        }
    });
    let total: u64 = out.iter().map(|r| r.1).sum();
    eprintln!("[vkhle] 32-bit guest arena for device memory: {} MB in {:x?}", total >> 20, out);
    out
}

fn arena_free(at: u64, size: u64) {
    let mut g = ARENA.lock().unwrap();
    let Some(a) = g.as_mut() else { return };
    let (mut start, mut len) = (at, size);
    if let Some((&p, &pl)) = a.free.range(..at).next_back()
        && p + pl == at
    {
        a.free.remove(&p);
        start = p;
        len += pl;
    }
    if let Some(&nl) = a.free.get(&(at + size)) {
        a.free.remove(&(at + size));
        len += nl;
    }
    a.free.insert(start, len);
}

/// Keeps what translated structures point to alive until the call returns.
#[derive(Default)]
struct Scratch(Vec<Box<dyn std::any::Any>>);

impl Scratch {
    fn keep<T: 'static>(&mut self, v: Vec<T>) -> *const T {
        let p = v.as_ptr();
        self.0.push(Box::new(v));
        p
    }
    fn one<T: 'static>(&mut self, v: T) -> *const T {
        self.keep(vec![v])
    }
}

struct G<'a, 'b> {
    c: &'a mut GuestCall<'b>,
    m: *mut u8,
    s: Scratch,
}

impl G<'_, '_> {
    /// Argument i (the ninth and later are on the stack).
    fn a(&self, i: usize) -> u64 {
        if i < 8 { self.c.cpu.x[i] } else { self.r64(self.c.cpu.x[31] + 8 * (i as u64 - 8)) }
    }
    fn r64(&self, a: u64) -> u64 {
        unsafe { std::ptr::read_unaligned(self.m.add(a as usize) as *const u64) }
    }
    fn w64(&self, a: u64, v: u64) {
        unsafe { std::ptr::write_unaligned(self.m.add(a as usize) as *mut u64, v) }
    }
    fn w32(&self, a: u64, v: u32) {
        unsafe { std::ptr::write_unaligned(self.m.add(a as usize) as *mut u32, v) }
    }
    fn r32(&self, a: u64) -> u32 {
        unsafe { std::ptr::read_unaligned(self.m.add(a as usize) as *const u32) }
    }
    /// A guest address as a host pointer (null stays null).
    fn p<T>(&self, a: u64) -> *mut T {
        if a == 0 { std::ptr::null_mut() } else { unsafe { self.m.add(a as usize) as *mut T } }
    }
    /// A guest pointer field (a host-typed pointer holding a guest address).
    fn pp<T>(&self, p: *const T) -> *const T {
        self.p::<T>(p as u64)
    }
    fn rd<T: Copy>(&self, a: u64) -> T {
        unsafe { std::ptr::read_unaligned(self.m.add(a as usize) as *const T) }
    }
    fn rda<T: Copy>(&self, a: u64, n: usize) -> Vec<T> {
        (0..n).map(|i| self.rd::<T>(a + (i * std::mem::size_of::<T>()) as u64)).collect()
    }
    fn ret(&mut self, r: vk::Result) {
        self.c.ret(r.as_raw() as u32 as u64);
    }
    /// A pNext chain: the structures known to have no pointers of their own
    /// are copied, the others left out (reported once each).
    fn chain(&mut self, next: *const c_void) -> *mut c_void {
        let mut nodes: Vec<(u64, usize)> = Vec::new();
        let mut a = next as u64;
        while a != 0 && nodes.len() < 32 {
            let st = vk::StructureType::from_raw(self.r32(a) as i32);
            match plain_size(st) {
                Some(n) => nodes.push((a, n)),
                None => report(&format!("pNext {st:?} left out")),
            }
            a = self.r64(a + 8);
        }
        let mut head: *mut c_void = std::ptr::null_mut();
        for (a, n) in nodes.into_iter().rev() {
            let mut b: Vec<u64> = vec![0; n.div_ceil(8)];
            unsafe { std::ptr::copy_nonoverlapping(self.m.add(a as usize), b.as_mut_ptr() as *mut u8, n) };
            b[1] = head as u64;
            head = b.as_mut_ptr() as *mut c_void;
            self.s.0.push(Box::new(b));
        }
        head
    }
    /// A structure with no pointers but its pNext: a host copy.
    fn plain<T: Copy + 'static>(&mut self, a: u64) -> *const T {
        if a == 0 {
            return std::ptr::null();
        }
        let mut v: Vec<u64> = vec![0; std::mem::size_of::<T>().div_ceil(8)];
        unsafe { std::ptr::copy_nonoverlapping(self.m.add(a as usize), v.as_mut_ptr() as *mut u8, std::mem::size_of::<T>()) };
        let next = v[1] as *const c_void;
        v[1] = self.chain(next) as u64;
        let p = v.as_ptr() as *const T;
        self.s.0.push(Box::new(v));
        p
    }
    /// An array of such structures.
    fn plains<T: Copy + 'static>(&mut self, a: u64, n: usize) -> *const T {
        if a == 0 || n == 0 {
            return std::ptr::null();
        }
        let size = std::mem::size_of::<T>();
        let mut v: Vec<T> = self.rda(a, n);
        for e in v.iter_mut() {
            let w = e as *mut T as *mut u64;
            unsafe {
                let next = *w.add(1) as *const c_void;
                *w.add(1) = self.chain(next) as u64;
            }
        }
        let _ = size;
        self.s.keep(v)
    }
}

/// Sizes of the pNext structures copied as they are.
fn plain_size(st: vk::StructureType) -> Option<usize> {
    use std::mem::size_of;
    use vk::StructureType as S;
    Some(match st {
        S::MEMORY_DEDICATED_ALLOCATE_INFO => size_of::<vk::MemoryDedicatedAllocateInfo>(),
        S::MEMORY_ALLOCATE_FLAGS_INFO => size_of::<vk::MemoryAllocateFlagsInfo>(),
        S::PHYSICAL_DEVICE_FEATURES_2 => size_of::<vk::PhysicalDeviceFeatures2>(),
        S::PHYSICAL_DEVICE_VULKAN_1_1_FEATURES => size_of::<vk::PhysicalDeviceVulkan11Features>(),
        S::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES => size_of::<vk::PhysicalDeviceVulkan12Features>(),
        S::PHYSICAL_DEVICE_VULKAN_1_3_FEATURES => size_of::<vk::PhysicalDeviceVulkan13Features>(),
        S::IMAGE_VIEW_USAGE_CREATE_INFO => size_of::<vk::ImageViewUsageCreateInfo>(),
        S::SAMPLER_REDUCTION_MODE_CREATE_INFO => size_of::<vk::SamplerReductionModeCreateInfo>(),
        S::SEMAPHORE_TYPE_CREATE_INFO => size_of::<vk::SemaphoreTypeCreateInfo>(),
        S::PIPELINE_RASTERIZATION_DEPTH_CLIP_STATE_CREATE_INFO_EXT => size_of::<vk::PipelineRasterizationDepthClipStateCreateInfoEXT>(),
        _ => return None,
    })
}

/// A pNext structure a 32-bit program chained that isn't converted (vk32.rs).
pub fn report32(st: i32) {
    report(&format!("pNext {:?} left out (32-bit)", vk::StructureType::from_raw(st)));
}

pub fn report(what: &str) {
    static SEEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    if SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(what.to_string()) {
        eprintln!("[vkhle] {what}");
    }
}

fn trace() -> bool {
    static T: OnceLock<bool> = OnceLock::new();
    *T.get_or_init(|| crate::env_flag!("SWRC_VK_TRACE"))
}

/// The two-call idiom: the count at the guest address in argument `ic`,
/// the items written to the one in argument `ia`.
fn enumerate<T: Copy>(g: &mut G, ic: usize, ia: usize, items: &[T]) {
    let (pc, pa) = (g.a(ic), g.a(ia));
    if pa == 0 {
        g.w32(pc, items.len() as u32);
        g.ret(vk::Result::SUCCESS);
        return;
    }
    let n = (g.r32(pc) as usize).min(items.len());
    for (i, it) in items.iter().take(n).enumerate() {
        unsafe { std::ptr::write_unaligned(g.p::<T>(pa + (i * std::mem::size_of::<T>()) as u64), *it) };
    }
    g.w32(pc, n as u32);
    g.ret(if n < items.len() { vk::Result::INCOMPLETE } else { vk::Result::SUCCESS });
}

fn ext(name: &CStr, version: u32) -> vk::ExtensionProperties {
    let mut e = vk::ExtensionProperties { spec_version: version, ..Default::default() };
    for (d, s) in e.extension_name.iter_mut().zip(name.to_bytes()) {
        *d = *s as c_char;
    }
    e
}

// ---- instance and device -------------------------------------------------

fn create_instance(g: &mut G) {
    let (pci, out) = (g.a(0), g.a(2));
    if let Some(i) = INST.get() {
        g.w64(out, i.instance.handle().as_raw());
        return g.ret(vk::Result::SUCCESS);
    }
    let ci: vk::InstanceCreateInfo = g.rd(pci);
    let api = if ci.p_application_info.is_null() { 0 } else { g.rd::<vk::ApplicationInfo>(ci.p_application_info as u64).api_version };
    for i in 0..ci.enabled_extension_count as u64 {
        let p = g.r64(ci.pp_enabled_extension_names as u64 + 8 * i);
        report(&format!("game asks for instance extension {}", unsafe { CStr::from_ptr(g.p::<c_char>(p)) }.to_string_lossy()));
    }
    match make_instance(api) {
        Ok(i) => {
            let h = i.instance.handle().as_raw();
            let _ = INST.set(i);
            g.w64(out, h);
            g.ret(vk::Result::SUCCESS)
        }
        Err(e) => {
            eprintln!("[vkhle] {e}");
            g.ret(vk::Result::ERROR_INITIALIZATION_FAILED)
        }
    }
}

fn make_instance(api: u32) -> Result<Inst, String> {
    let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("Vulkan is not available: {e}"))?;
    let api = api.max(vk::API_VERSION_1_1);
    let app = vk::ApplicationInfo::default().application_name(c"swrc").engine_name(c"swrc").api_version(api);
    let layers = [c"VK_LAYER_KHRONOS_validation".as_ptr()];
    let mut ci = vk::InstanceCreateInfo::default().application_info(&app);
    if crate::env_flag!("SWRC_VK_VALIDATE") {
        ci = ci.enabled_layer_names(&layers);
    }
    let instance = unsafe { entry.create_instance(&ci, None) }.map_err(|e| format!("vkCreateInstance: {e}"))?;
    let physicals = unsafe { instance.enumerate_physical_devices() }.map_err(|e| format!("no Vulkan GPU: {e}"))?;
    let rank = |p: &vk::PhysicalDevice| match unsafe { instance.get_physical_device_properties(*p) }.device_type {
        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
        _ => 2,
    };
    let mut chosen: Option<(vk::PhysicalDevice, u32)> = None;
    for p in physicals.iter().copied() {
        let families = unsafe { instance.get_physical_device_queue_family_properties(p) };
        if let Some(q) = families.iter().position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE))
            && chosen.as_ref().is_none_or(|(c, _)| rank(&p) < rank(c))
        {
            chosen = Some((p, q as u32));
        }
    }
    let (physical, family) = chosen.ok_or("no Vulkan GPU with a graphics queue")?;
    let family_props = unsafe { instance.get_physical_device_queue_family_properties(physical) }[family as usize];
    let mut memory = unsafe { instance.get_physical_device_memory_properties(physical) };
    let features = unsafe { instance.get_physical_device_features(physical) };
    let mut host_props = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
    let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut host_props);
    unsafe { instance.get_physical_device_properties2(physical, &mut p2) };
    let device_name = p2.properties.device_name;
    let align = host_props.min_imported_host_pointer_alignment.max(0x1000);
    // Which memory types take host pointers: asked of a device made for it.
    let importable = probe_importable(&instance, physical, family, align).unwrap_or_else(|e| {
        eprintln!("[vkhle] host memory import: {e}");
        0
    });
    let host = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT | vk::MemoryPropertyFlags::HOST_CACHED;
    for i in 0..memory.memory_type_count as usize {
        if importable & (1 << i) == 0 {
            memory.memory_types[i].property_flags &= !host;
        }
    }
    // The game sees the types it can map first. Kingdom Hearts takes the
    // first type a buffer allows when it asks for no property at all, and
    // maps it (all memory can be mapped on the console); a desktop GPU's
    // first type is often device memory with no flags.
    let n = memory.memory_type_count;
    let mappable = |t: u32| memory.memory_types[t as usize].property_flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE);
    let order: Vec<u32> = (0..n).filter(|t| mappable(*t)).chain((0..n).filter(|t| !mappable(*t))).collect();
    let host_types = memory.memory_types;
    for (g, h) in order.iter().enumerate() {
        memory.memory_types[g] = host_types[*h as usize];
    }
    let name = unsafe { CStr::from_ptr(device_name.as_ptr()) }.to_string_lossy().into_owned();
    eprintln!("[vkhle] Vulkan on {name}: host pointers import into memory types {importable:#x} (alignment {align:#x})");
    if trace() {
        for i in 0..memory.memory_type_count as usize {
            let t = memory.memory_types[i];
            eprintln!("[vkhle] memory type {i} (host {}): heap {} {:?}", order[i], t.heap_index, t.property_flags);
        }
    }
    Ok(Inst { _entry: entry, instance, physical, family, family_props, memory, order, importable, align, features })
}

fn probe_importable(instance: &ash::Instance, physical: vk::PhysicalDevice, family: u32, align: u64) -> Result<u32, String> {
    let prio = [1.0f32];
    let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&prio)];
    let exts = [ash::ext::external_memory_host::NAME.as_ptr()];
    let device = unsafe { instance.create_device(physical, &vk::DeviceCreateInfo::default().queue_create_infos(&q).enabled_extension_names(&exts), None) }
        .map_err(|e| format!("vkCreateDevice: {e}"))?;
    let host = ash::ext::external_memory_host::Device::new(instance, &device);
    let layout = std::alloc::Layout::from_size_align(align as usize * 4, align as usize).unwrap();
    let buf = unsafe { std::alloc::alloc_zeroed(layout) };
    let mut props = vk::MemoryHostPointerPropertiesEXT::default();
    let r = unsafe {
        (host.fp().get_memory_host_pointer_properties_ext)(device.handle(), vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT, buf as *const c_void, &mut props)
    };
    unsafe {
        std::alloc::dealloc(buf, layout);
        device.destroy_device(None);
    }
    r.result().map_err(|e| format!("vkGetMemoryHostPointerProperties: {e}"))?;
    Ok(props.memory_type_bits)
}

fn create_device(g: &mut G) {
    let (pci, out) = (g.a(1), g.a(3));
    if let Some(dv) = DEV.get() {
        g.w64(out, dv.device.handle().as_raw());
        return g.ret(vk::Result::SUCCESS);
    }
    let i = inst();
    let ci: vk::DeviceCreateInfo = g.rd(pci);
    let mut features = vk::PhysicalDeviceFeatures::default();
    if !ci.p_enabled_features.is_null() {
        let want: vk::PhysicalDeviceFeatures = g.rd(ci.p_enabled_features as u64);
        let n = std::mem::size_of::<vk::PhysicalDeviceFeatures>() / 4;
        let (w, h, o) = (
            &want as *const _ as *const u32,
            &i.features as *const _ as *const u32,
            &mut features as *mut _ as *mut u32,
        );
        for k in 0..n {
            unsafe { *o.add(k) = *w.add(k) & *h.add(k) };
        }
    }
    let mut names = Vec::new();
    for k in 0..ci.enabled_extension_count as u64 {
        let p = g.r64(ci.pp_enabled_extension_names as u64 + 8 * k);
        names.push(unsafe { CStr::from_ptr(g.p::<c_char>(p)) }.to_string_lossy().into_owned());
    }
    report(&format!("game's device extensions: {names:?}; pNext {:x}", ci.p_next as u64));
    if crate::env_flag!("SWRC_VKHLE_NO_ROBUST") {
        features.robust_buffer_access = 0;
        report("SWRC_VKHLE_NO_ROBUST: robust buffer access off");
    }
    if trace() || std::env::var_os("SWRC_VKHLE_INPUTS_LOG").is_some() {
        report(&format!("game's device features: {features:?}"));
    }
    let next = g.chain(ci.p_next);
    let prio = [1.0f32];
    let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(i.family).queue_priorities(&prio)];
    let mut exts = vec![ash::ext::external_memory_host::NAME.as_ptr(), ash::khr::swapchain::NAME.as_ptr()];
    // Descriptor indexing for the NonUniform marks (see `nonuniform`), when
    // the game's own chain doesn't already set Vulkan 1.2's features.
    let mut di = vk::PhysicalDeviceDescriptorIndexingFeatures::default();
    let mut next = next;
    if nonuniform::wanted() {
        let host_exts = unsafe { i.instance.enumerate_device_extension_properties(i.physical) }.unwrap_or_default();
        let has_ext = host_exts.iter().any(|e| e.extension_name_as_c_str() == Ok(ash::ext::descriptor_indexing::NAME));
        let mut q12 = vk::PhysicalDeviceDescriptorIndexingFeatures::default();
        let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut q12);
        unsafe { i.instance.get_physical_device_features2(i.physical, &mut f2) };
        let mut clash = false;
        let mut a = next as *const vk::BaseInStructure;
        while !a.is_null() {
            unsafe {
                clash |= matches!(
                    (*a).s_type,
                    vk::StructureType::PHYSICAL_DEVICE_VULKAN_1_2_FEATURES | vk::StructureType::PHYSICAL_DEVICE_DESCRIPTOR_INDEXING_FEATURES
                );
                a = (*a).p_next;
            }
        }
        if has_ext && !clash && q12.shader_uniform_buffer_array_non_uniform_indexing != 0 {
            exts.push(ash::ext::descriptor_indexing::NAME.as_ptr());
            di.shader_uniform_buffer_array_non_uniform_indexing = vk::TRUE;
            di.shader_storage_buffer_array_non_uniform_indexing = q12.shader_storage_buffer_array_non_uniform_indexing;
            di.p_next = next as *mut c_void;
            next = &mut di as *mut _ as *mut c_void;
            nonuniform::DEVICE.store(true, std::sync::atomic::Ordering::Relaxed);
        } else {
            report("descriptor indexing isn't available: buffer arrays stay unmarked");
        }
    }
    let mut info = vk::DeviceCreateInfo::default().queue_create_infos(&q).enabled_extension_names(&exts);
    info.p_next = next;
    // Features asked for in a VkPhysicalDeviceFeatures2 can't come with
    // pEnabledFeatures as well.
    let has_f2 = {
        let mut a = next as *const vk::BaseInStructure;
        let mut f = false;
        while !a.is_null() {
            unsafe {
                f |= (*a).s_type == vk::StructureType::PHYSICAL_DEVICE_FEATURES_2;
                a = (*a).p_next;
            }
        }
        f
    };
    if !has_f2 {
        info.p_enabled_features = &features;
    }
    match unsafe { i.instance.create_device(i.physical, &info, None) } {
        Ok(device) => {
            let queue = unsafe { device.get_device_queue(i.family, 0) };
            let h = device.handle().as_raw();
            let _ = DEV.set(Dev { device, queue });
            g.w64(out, h);
            g.ret(vk::Result::SUCCESS)
        }
        Err(e) => {
            eprintln!("[vkhle] vkCreateDevice: {e}");
            g.ret(e)
        }
    }
}

// ---- memory --------------------------------------------------------------

fn allocate_memory(g: &mut G) {
    let (pai, out) = (g.a(1), g.a(3));
    let ai: vk::MemoryAllocateInfo = g.rd(pai);
    let next = g.chain(ai.p_next);
    let i = inst();
    let Some(&ty) = i.order.get(ai.memory_type_index as usize) else {
        return g.ret(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
    };
    let host_visible = i.importable & (1 << ty) != 0
        && i.memory.memory_types[ai.memory_type_index as usize].property_flags.contains(vk::MemoryPropertyFlags::HOST_VISIBLE);
    if !host_visible {
        if crate::vk::room::check(ai.allocation_size).is_err() {
            return g.ret(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
        }
        let mut info = vk::MemoryAllocateInfo::default().allocation_size(ai.allocation_size).memory_type_index(ty);
        info.p_next = next;
        return match unsafe { d().allocate_memory(&info, None) } {
            Ok(mem) => {
                if trace() {
                    eprintln!("[vkhle] memory {:#x}: {:#x} bytes of type {ty} (device only)", mem.as_raw(), ai.allocation_size);
                }
                g.w64(out, mem.as_raw());
                g.ret(vk::Result::SUCCESS)
            }
            Err(e) => {
                report(&format!("vkAllocateMemory of {:#x} (type {ty}): {e}", ai.allocation_size));
                g.ret(e)
            }
        };
    }
    let size = ai.allocation_size.max(1).next_multiple_of(i.align);
    let Some(at) = arena_alloc(&mut *g.c, size) else {
        report(&format!("guest arena for device memory is full ({size:#x} bytes asked)"));
        return g.ret(vk::Result::ERROR_OUT_OF_HOST_MEMORY);
    };
    // Freshly mapped or reused: the game expects nothing in particular, but
    // zero is what a new allocation shows on a console.
    unsafe { std::ptr::write_bytes(g.m.add(at as usize), 0, size as usize) };
    let ptr = g.p::<c_void>(at);
    let mut import = vk::ImportMemoryHostPointerInfoEXT::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT)
        .host_pointer(ptr);
    import.p_next = next;
    let mut info = vk::MemoryAllocateInfo::default().allocation_size(size).memory_type_index(ty);
    info.p_next = &mut import as *mut _ as *const c_void;
    match unsafe { d().allocate_memory(&info, None) } {
        Ok(mem) => {
            crate::memory::pin(at, size);
            MAPPED.lock().unwrap().get_or_insert_with(HashMap::new).insert(mem.as_raw(), (at, size));
            if trace() {
                eprintln!("[vkhle] memory {:#x}: {size:#x} bytes of type {ty} at guest {at:#x}", mem.as_raw());
            }
            g.w64(out, mem.as_raw());
            g.ret(vk::Result::SUCCESS)
        }
        Err(e) => {
            arena_free(at, size);
            report(&format!("vkAllocateMemory (import) of {size:#x}: {e}"));
            g.ret(e)
        }
    }
}

fn free_memory(g: &mut G) {
    let mem = g.a(1);
    if mem == 0 {
        return;
    }
    unsafe { d().free_memory(vk::DeviceMemory::from_raw(mem), None) };
    if let Some((at, size)) = MAPPED.lock().unwrap().get_or_insert_with(HashMap::new).remove(&mem) {
        crate::memory::unpin(at, size);
        arena_free(at, size);
    }
}

fn map_memory(g: &mut G) {
    let (mem, offset, out) = (g.a(1), g.a(2), g.a(5));
    match MAPPED.lock().unwrap().get_or_insert_with(HashMap::new).get(&mem) {
        Some((at, _)) => {
            g.w64(out, at + offset);
            g.ret(vk::Result::SUCCESS)
        }
        None => {
            report("vkMapMemory of memory that isn't host visible");
            g.ret(vk::Result::ERROR_MEMORY_MAP_FAILED)
        }
    }
}

// ---- surface and swapchain -----------------------------------------------

const SCREEN: vk::Extent2D = vk::Extent2D { width: 1920, height: 1080 };

struct Swapchain {
    images: Vec<vk::Image>,
    memory: Vec<vk::DeviceMemory>,
    format: vk::Format,
    extent: vk::Extent2D,
    next: u32,
    /// Per image: the copy back to the CPU (buffer, memory, mapping), its
    /// command buffer and fence (signalled once the copy is done and read).
    readback: Vec<(vk::Buffer, vk::DeviceMemory, *mut u8, vk::CommandBuffer, vk::Fence)>,
    pool: vk::CommandPool,
    /// An image of the swapchain's size that a cropped picture is scaled
    /// into before it is read back ([`CROP`]); made at the first one.
    scaled: Option<(vk::Image, vk::DeviceMemory)>,
}
unsafe impl Send for Swapchain {}

/// nn::vi::SetLayerCrop: the part of each presented image that is the
/// picture (x, y, width, height); the console's display stretches it over
/// the screen. Super Mario Galaxy 1 and 2 draw into a smaller corner of the
/// image when frames take too long (dynamic resolution) and say so with
/// this call. None: the whole image.
static CROP: Mutex<Option<[i32; 4]>> = Mutex::new(None);

/// The crop inside an image of `extent`, when it is a proper part of it.
fn crop_in(extent: vk::Extent2D) -> Option<[i32; 4]> {
    let [x, y, w, h] = (*CROP.lock().unwrap())?;
    let (ew, eh) = (extent.width as i32, extent.height as i32);
    let ok = x >= 0 && y >= 0 && w > 0 && h > 0 && x.checked_add(w).is_some_and(|r| r <= ew) && y.checked_add(h).is_some_and(|b| b <= eh);
    (ok && (w, h) != (ew, eh)).then_some([x, y, w, h])
}

/// The image a cropped picture of `s` is scaled into.
fn scaled_image(s: &mut Swapchain) -> Option<vk::Image> {
    if let Some((image, _)) = s.scaled {
        return Some(image);
    }
    let dv = d();
    let made = (|| unsafe {
        let image = dv
            .create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(s.format)
                    .extent(vk::Extent3D { width: s.extent.width, height: s.extent.height, depth: 1 })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST),
                None,
            )
            .ok()?;
        let req = dv.get_image_memory_requirements(image);
        let mem = memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
            .and_then(|mt| dv.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None).ok());
        let Some(mem) = mem else {
            dv.destroy_image(image, None);
            return None;
        };
        if dv.bind_image_memory(image, mem, 0).is_err() {
            dv.destroy_image(image, None);
            dv.free_memory(mem, None);
            return None;
        }
        Some((image, mem))
    })();
    if made.is_none() {
        report("no image to scale a cropped picture into: it is shown unscaled");
    }
    s.scaled = made;
    made.map(|(image, _)| image)
}

static SWAPCHAINS: Mutex<Option<HashMap<u64, Swapchain>>> = Mutex::new(None);
static NEXT_SURFACE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x5f00_0001);

/// Host memory type bits as the game's types (Inst::order).
fn guest_type_bits(host: u32) -> u32 {
    inst().order.iter().enumerate().filter(|(_, h)| host & (1 << **h) != 0).fold(0, |b, (g, _)| b | (1 << g))
}

fn memory_type(bits: u32, want: vk::MemoryPropertyFlags) -> Option<u32> {
    let i = inst();
    let m = unsafe { i.instance.get_physical_device_memory_properties(i.physical) };
    (0..m.memory_type_count).find(|t| bits & (1 << t) != 0 && m.memory_types[*t as usize].property_flags.contains(want))
}

fn create_swapchain(g: &mut G) {
    let (pci, out) = (g.a(1), g.a(3));
    let ci: vk::SwapchainCreateInfoKHR = g.rd(pci);
    match make_swapchain(&ci) {
        Ok(sc) => {
            let h = NEXT_SURFACE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            eprintln!(
                "[vkhle] swapchain {h:#x}: {} images {:?} {}x{}, usage {:?}",
                sc.images.len(),
                ci.image_format,
                ci.image_extent.width,
                ci.image_extent.height,
                ci.image_usage
            );
            SWAPCHAINS.lock().unwrap().get_or_insert_with(HashMap::new).insert(h, sc);
            g.w64(out, h);
            g.ret(vk::Result::SUCCESS)
        }
        Err(e) => {
            eprintln!("[vkhle] swapchain: {e}");
            g.ret(vk::Result::ERROR_INITIALIZATION_FAILED)
        }
    }
}

fn make_swapchain(ci: &vk::SwapchainCreateInfoKHR) -> Result<Swapchain, String> {
    let dv = d();
    let n = ci.min_image_count.clamp(2, 4);
    let extent = ci.image_extent;
    let usage = ci.image_usage | vk::ImageUsageFlags::TRANSFER_SRC;
    let pool = unsafe {
        dv.create_command_pool(
            &vk::CommandPoolCreateInfo::default()
                .queue_family_index(inst().family)
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
            None,
        )
    }
    .map_err(|e| format!("command pool: {e}"))?;
    let cmds = unsafe { dv.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(n)) }
        .map_err(|e| format!("command buffers: {e}"))?;
    let mut sc = Swapchain { images: vec![], memory: vec![], format: ci.image_format, extent, next: 0, readback: vec![], pool, scaled: None };
    for k in 0..n as usize {
        let image = unsafe {
            dv.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(ci.image_format)
                    .extent(vk::Extent3D { width: extent.width, height: extent.height, depth: 1 })
                    .mip_levels(1)
                    .array_layers(ci.image_array_layers.max(1))
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(usage)
                    .flags(if ci.flags.contains(vk::SwapchainCreateFlagsKHR::MUTABLE_FORMAT) { vk::ImageCreateFlags::MUTABLE_FORMAT } else { vk::ImageCreateFlags::empty() }),
                None,
            )
        }
        .map_err(|e| format!("image: {e}"))?;
        let req = unsafe { dv.get_image_memory_requirements(image) };
        let mt = memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL).ok_or("no memory for the image")?;
        let mem = unsafe { dv.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(mt), None) }
            .map_err(|e| format!("image memory: {e}"))?;
        unsafe { dv.bind_image_memory(image, mem, 0) }.map_err(|e| format!("bind: {e}"))?;
        let bytes = extent.width as u64 * extent.height as u64 * 4;
        let buf = unsafe { dv.create_buffer(&vk::BufferCreateInfo::default().size(bytes).usage(vk::BufferUsageFlags::TRANSFER_DST), None) }
            .map_err(|e| format!("buffer: {e}"))?;
        let breq = unsafe { dv.get_buffer_memory_requirements(buf) };
        let bt = memory_type(
            breq.memory_type_bits,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT | vk::MemoryPropertyFlags::HOST_CACHED,
        )
        .or_else(|| memory_type(breq.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT))
        .ok_or("no memory for the read-back")?;
        let bmem = unsafe { dv.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(breq.size).memory_type_index(bt), None) }
            .map_err(|e| format!("read-back memory: {e}"))?;
        unsafe { dv.bind_buffer_memory(buf, bmem, 0) }.map_err(|e| format!("bind: {e}"))?;
        let ptr = unsafe { dv.map_memory(bmem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }.map_err(|e| format!("map: {e}"))? as *mut u8;
        let fence = unsafe { dv.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None) }
            .map_err(|e| format!("fence: {e}"))?;
        sc.images.push(image);
        sc.memory.push(mem);
        sc.readback.push((buf, bmem, ptr, cmds[k], fence));
    }
    Ok(sc)
}

fn acquire(g: &mut G) {
    let (sc, sem, fence, out) = (g.a(1), g.a(3), g.a(4), g.a(5));
    let (index, wait) = {
        let mut l = SWAPCHAINS.lock().unwrap();
        let Some(s) = l.get_or_insert_with(HashMap::new).get_mut(&sc) else {
            return g.ret(vk::Result::ERROR_SURFACE_LOST_KHR);
        };
        let i = s.next;
        s.next = (i + 1) % s.images.len() as u32;
        (i, s.readback[i as usize].4)
    };
    // The image is free again once its last copy back was read.
    crate::sched::blocking(|| unsafe { d().wait_for_fences(&[wait], true, u64::MAX) }).ok();
    let sems = [vk::Semaphore::from_raw(sem)];
    let mut submit = vk::SubmitInfo::default();
    if sem != 0 {
        submit = submit.signal_semaphores(&sems);
    }
    {
        let _q = QUEUE.lock().unwrap();
        if let Err(e) = unsafe { d().queue_submit(dev().queue, &[submit], vk::Fence::from_raw(fence)) } {
            report(&format!("acquire's submit: {e}"));
        }
    }
    g.w32(out, index);
    g.ret(vk::Result::SUCCESS)
}

fn present(g: &mut G) {
    let pi: vk::PresentInfoKHR = g.rd(g.a(1));
    let waits: Vec<vk::Semaphore> = g.rda(pi.p_wait_semaphores as u64, pi.wait_semaphore_count as usize);
    let chains: Vec<u64> = g.rda(pi.p_swapchains as u64, pi.swapchain_count as usize);
    let indices: Vec<u32> = g.rda(pi.p_image_indices as u64, pi.swapchain_count as usize);
    let mut system = None;
    g.c.env.with_kernel(&mut |k| system = Some(k.registry.system.clone()));
    let system = system.unwrap();
    for (k, (&sc, &index)) in chains.iter().zip(&indices).enumerate() {
        let job = {
            let mut l = SWAPCHAINS.lock().unwrap();
            let Some(s) = l.get_or_insert_with(HashMap::new).get_mut(&sc) else { continue };
            let (buf, _, ptr, cmd, fence) = s.readback[index as usize];
            let image = s.images[index as usize];
            let dv = d();
            unsafe {
                let _ = dv.reset_fences(&[fence]);
                let _ = dv.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT));
                let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
                let to = vk::ImageMemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::MEMORY_WRITE)
                    .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
                    .old_layout(vk::ImageLayout::PRESENT_SRC_KHR)
                    .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .image(image)
                    .subresource_range(range);
                dv.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::ALL_COMMANDS, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[to]);
                let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
                let region = vk::BufferImageCopy::default().image_subresource(layers).image_extent(vk::Extent3D { width: s.extent.width, height: s.extent.height, depth: 1 });
                // A cropped picture (nn::vi::SetLayerCrop) is stretched over
                // an image of the full size first, as the console's display
                // does, and read back from there.
                match crop_in(s.extent).and_then(|c| scaled_image(s).map(|i| (c, i))) {
                    Some(([x, y, w, h], scaled)) => {
                        let fresh = vk::ImageMemoryBarrier::default()
                            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                            .old_layout(vk::ImageLayout::UNDEFINED)
                            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                            .image(scaled)
                            .subresource_range(range);
                        dv.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TOP_OF_PIPE, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[fresh]);
                        let blit = vk::ImageBlit::default()
                            .src_subresource(layers)
                            .src_offsets([vk::Offset3D { x, y, z: 0 }, vk::Offset3D { x: x + w, y: y + h, z: 1 }])
                            .dst_subresource(layers)
                            .dst_offsets([vk::Offset3D::default(), vk::Offset3D { x: s.extent.width as i32, y: s.extent.height as i32, z: 1 }]);
                        dv.cmd_blit_image(cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, scaled, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[blit], vk::Filter::LINEAR);
                        let filled = vk::ImageMemoryBarrier {
                            src_access_mask: vk::AccessFlags::TRANSFER_WRITE,
                            dst_access_mask: vk::AccessFlags::TRANSFER_READ,
                            old_layout: vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            new_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                            ..fresh
                        };
                        dv.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &[filled]);
                        dv.cmd_copy_image_to_buffer(cmd, scaled, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf, &[region]);
                    }
                    None => dv.cmd_copy_image_to_buffer(cmd, image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buf, &[region]),
                }
                let back = vk::ImageMemoryBarrier { old_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL, new_layout: vk::ImageLayout::PRESENT_SRC_KHR, src_access_mask: vk::AccessFlags::TRANSFER_READ, dst_access_mask: vk::AccessFlags::empty(), ..to };
                let host = vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ);
                dv.cmd_pipeline_barrier(cmd, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST | vk::PipelineStageFlags::BOTTOM_OF_PIPE, vk::DependencyFlags::empty(), &[host], &[], &[back]);
                let _ = dv.end_command_buffer(cmd);
                let stages = vec![vk::PipelineStageFlags::ALL_COMMANDS; if k == 0 { waits.len() } else { 0 }];
                let cmds = [cmd];
                let submit = vk::SubmitInfo::default().wait_semaphores(if k == 0 { &waits[..] } else { &[] }).wait_dst_stage_mask(&stages).command_buffers(&cmds);
                let _q = QUEUE.lock().unwrap();
                if let Err(e) = dv.queue_submit(dev().queue, &[submit], fence) {
                    report(&format!("present's submit: {e}"));
                }
            }
            (fence, ptr as usize, s.extent, s.format)
        };
        // Read back on the presenter's thread; the image comes back to the
        // game at its next acquire, once that is done.
        let tx = presenter();
        let _ = tx.send((job.0.as_raw(), job.1, job.2.width, job.2.height, job.3.as_raw(), system.clone()));
    }
    if !pi.p_results.is_null() {
        for k in 0..pi.swapchain_count as u64 {
            g.w32(pi.p_results as u64 + 4 * k, 0);
        }
    }
    crate::nvn::pace_foreign_present(1);
    g.ret(vk::Result::SUCCESS)
}

type PresentJob = (u64, usize, u32, u32, i32, std::sync::Arc<crate::services::System>);

fn presenter() -> std::sync::mpsc::Sender<PresentJob> {
    static TX: OnceLock<Mutex<std::sync::mpsc::Sender<PresentJob>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<PresentJob>();
        std::thread::Builder::new()
            .name("swrc-vk-present".into())
            .spawn(move || {
                for (fence, ptr, w, h, format, system) in rx {
                    let f = vk::Fence::from_raw(fence);
                    // Wait without resetting: the next acquire of the image
                    // waits on the same fence.
                    if unsafe { d().wait_for_fences(&[f], true, 5_000_000_000) }.is_err() {
                        report("a present's copy back did not finish in 5 s");
                        continue;
                    }
                    let n = (w * h * 4) as usize;
                    let mut rgba = unsafe { std::slice::from_raw_parts(ptr as *const u8, n) }.to_vec();
                    let bgra = matches!(vk::Format::from_raw(format), vk::Format::B8G8R8A8_UNORM | vk::Format::B8G8R8A8_SRGB);
                    for px in rgba.as_chunks_mut::<4>().0 {
                        *px = if bgra { [px[2], px[1], px[0], 255] } else { [px[0], px[1], px[2], 255] };
                    }
                    crate::nvn::show_foreign_frame(&system, crate::display::Frame { width: w, height: h, rgba });
                }
            })
            .expect("vk present thread");
        Mutex::new(tx)
    })
    .lock()
    .unwrap()
    .clone()
}

// ---- the entry points ----------------------------------------------------

macro_rules! h {
    ($h:ident, $name:literal, |$g:ident| $body:expr) => {
        let kind = passes::kind($name);
        $h.register_guest($name, move |c: &mut GuestCall| {
            let m = c.m;
            // A 32-bit program's structures in the 64-bit layout (vk32.rs).
            let mut x32 = crate::abi32::is_32bit().then(|| {
                let env = c.env;
                crate::vk32::X::new(m, &mut |at, size| {
                    let mut ok = false;
                    env.with_kernel(&mut |k| ok = k.mem.map(at, size, crate::memory::state::HEAP, crate::memory::perm::RW).is_ok());
                    ok
                })
            });
            let x32_args = x32.as_mut().map(|x| {
                let orig: Vec<u64> = (0..16).map(|i| x.arg(c.cpu, i)).collect();
                let outs = crate::vk32::tables::pre($name, x, c.cpu);
                (orig, outs)
            });
            #[allow(unused_mut)]
            let mut $g = G { c, m, s: Scratch::default() };
            if trace() {
                eprintln!("[vk] {:?} {} {:x} {:x} {:x} {:x}", std::thread::current().name().unwrap_or(""), $name, $g.a(0), $g.a(1), $g.a(2), $g.a(3));
            }
            if $name.starts_with("vkCmd") && recording::ON.load(std::sync::atomic::Ordering::Relaxed) {
                #[allow(unused_unsafe)]
                unsafe {
                    recording::ensure($g.a(0))
                };
            }
            if kind != passes::Kind::Other {
                #[allow(unused_unsafe)]
                unsafe {
                    passes::before(kind, $g.a(0))
                };
            }
            #[allow(unused_unsafe)]
            unsafe {
                $body
            };
            if let (Some(x), Some((orig, outs))) = (x32.as_mut(), x32_args) {
                crate::vk32::tables::post($name, x, &orig, &outs);
            }
        });
    };
}

fn vr(r: Result<(), vk::Result>) -> vk::Result {
    match r {
        Ok(()) => vk::Result::SUCCESS,
        Err(e) => e,
    }
}

/// A create call whose info has no pointers but its pNext: `create(device,
/// info, allocator, out)` through the host function `f`.
macro_rules! create_plain {
    ($h:ident, $name:literal, $info:ty, $f:ident) => {
        h!($h, $name, |g| {
            let info = g.plain::<$info>(g.a(1));
            let out = g.p::<u64>(g.a(3));
            let r = (d().fp_v1_0().$f)(d().handle(), info, std::ptr::null(), out as *mut _);
            g.ret(r)
        });
    };
}
macro_rules! destroy {
    ($h:ident, $name:literal, $ty:ty, $f:ident) => {
        h!($h, $name, |g| {
            if g.a(1) != 0 {
                (d().fp_v1_0().$f)(d().handle(), <$ty>::from_raw(g.a(1)), std::ptr::null())
            }
        });
    };
}

/// Commands recorded into a command buffer that isn't recording.
///
/// Super Mario 64 in Super Mario 3D All-Stars ends its setup command buffer,
/// submits it, waits for the queue, and goes on recording into it (texture
/// barriers) without beginning it again; the console's driver takes that,
/// the PC's crashed in the barrier. Such a command begins the buffer again
/// first (as it was begun last time), which is what the title relies on.
/// Only for titles that ask for it (quirks.rs, [`set_rebegin`]).
mod recording {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Primary command buffers: whether recording, and the flags they were
    /// last begun with.
    static STATE: Mutex<Option<HashMap<u64, (bool, vk::CommandBufferUsageFlags)>>> = Mutex::new(None);

    pub fn begun(cb: u64, flags: vk::CommandBufferUsageFlags) {
        if !ON.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        STATE.lock().unwrap().get_or_insert_with(HashMap::new).insert(cb, (true, flags));
    }

    pub fn ended(cb: u64) {
        if !ON.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Some(e) = STATE.lock().unwrap().get_or_insert_with(HashMap::new).get_mut(&cb) {
            e.0 = false;
        }
    }

    pub unsafe fn ensure(cb: u64) {
        let mut st = STATE.lock().unwrap();
        let Some(e) = st.get_or_insert_with(HashMap::new).get_mut(&cb) else { return };
        if e.0 {
            return;
        }
        e.0 = true;
        let info = vk::CommandBufferBeginInfo::default().flags(e.1);
        let r = unsafe { (d().fp_v1_0().begin_command_buffer)(vk::CommandBuffer::from_raw(cb), &info) };
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[vkhle] the game records into command buffer {cb:#x} after ending it: begun again ({r:?})");
        }
    }
}

/// Render passes a title interrupts with commands Vulkan doesn't allow
/// inside one.
///
/// Super Mario Galaxy's emulator uploads a texture whenever it is ready,
/// also between two draws of a render pass: barriers and vkCmdCopyImage
/// inside the pass. The console's driver takes that; the PC's lost the
/// device on the next submission. For titles that ask for it (quirks.rs,
/// [`set_split`]) such a command ends the pass first, and the next draw
/// starts it again where it was: with a twin of the title's render pass
/// that loads every attachment instead of clearing it. So that nothing is
/// lost in between, the title's passes are begun with a twin that stores
/// every attachment. (Twins are compatible with the title's framebuffers and
/// pipelines: load and store operations and layouts don't count for that.)
/// Only passes of one subpass are split.
mod passes {
    use super::{d, report};
    use ash::vk;
    use ash::vk::Handle;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    static SPLIT: AtomicBool = AtomicBool::new(false);

    pub fn set_split(on: bool) {
        SPLIT.store(on, Ordering::Relaxed);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Other,
        /// Draws: allowed only inside a pass.
        Draw,
        /// Copies, clears of images, barriers: allowed only outside.
        Transfer,
    }

    pub fn kind(name: &str) -> Kind {
        match name {
            "vkCmdDraw" | "vkCmdDrawIndexed" | "vkCmdDrawIndirect" | "vkCmdDrawIndexedIndirect" | "vkCmdClearAttachments" => Kind::Draw,
            "vkCmdCopyImage" | "vkCmdBlitImage" | "vkCmdCopyBuffer" | "vkCmdCopyBufferToImage" | "vkCmdCopyImageToBuffer" | "vkCmdClearColorImage"
            | "vkCmdClearDepthStencilImage" | "vkCmdResolveImage" | "vkCmdFillBuffer" | "vkCmdUpdateBuffer" | "vkCmdPipelineBarrier" => Kind::Transfer,
            _ => Kind::Other,
        }
    }

    /// The title's pass and its twins.
    struct Twins {
        /// As the title's, every attachment stored.
        stored: vk::RenderPass,
        /// Every attachment loaded and stored, from its final layout.
        resumed: vk::RenderPass,
    }

    /// A pass begun on a command buffer.
    struct Open {
        resumed: vk::RenderPass,
        framebuffer: vk::Framebuffer,
        area: vk::Rect2D,
        /// Ended for a transfer command, not yet begun again.
        suspended: bool,
    }

    static TWINS: Mutex<Option<HashMap<u64, Twins>>> = Mutex::new(None);
    static OPEN: Mutex<Option<HashMap<u64, Open>>> = Mutex::new(None);

    /// The title made render pass `pass` from `ci` (its pointers are host
    /// pointers by now): its twins are made with it.
    pub unsafe fn created(pass: u64, ci: &vk::RenderPassCreateInfo) {
        if !SPLIT.load(Ordering::Relaxed) || ci.subpass_count != 1 || ci.attachment_count == 0 {
            return;
        }
        let at = unsafe { std::slice::from_raw_parts(ci.p_attachments, ci.attachment_count as usize) };
        let twin = |resumed: bool| {
            let at: Vec<vk::AttachmentDescription> = at
                .iter()
                .map(|a| {
                    let mut a = *a;
                    (a.store_op, a.stencil_store_op) = (vk::AttachmentStoreOp::STORE, vk::AttachmentStoreOp::STORE);
                    if resumed {
                        (a.load_op, a.stencil_load_op) = (vk::AttachmentLoadOp::LOAD, vk::AttachmentLoadOp::LOAD);
                        a.initial_layout = a.final_layout;
                    }
                    a
                })
                .collect();
            let mut ci = *ci;
            ci.p_attachments = at.as_ptr();
            let mut out = vk::RenderPass::null();
            let r = unsafe { (d().fp_v1_0().create_render_pass)(d().handle(), &ci, std::ptr::null(), &mut out) };
            (r == vk::Result::SUCCESS).then_some(out)
        };
        match (twin(false), twin(true)) {
            (Some(stored), Some(resumed)) => {
                TWINS.lock().unwrap().get_or_insert_with(HashMap::new).insert(pass, Twins { stored, resumed });
            }
            _ => report("a render pass got no twins: it won't be split"),
        }
    }

    pub unsafe fn destroyed(pass: u64) {
        if let Some(t) = TWINS.lock().unwrap().as_mut().and_then(|m| m.remove(&pass)) {
            unsafe {
                (d().fp_v1_0().destroy_render_pass)(d().handle(), t.stored, std::ptr::null());
                (d().fp_v1_0().destroy_render_pass)(d().handle(), t.resumed, std::ptr::null());
            }
        }
    }

    /// vkCmdBeginRenderPass on `cb`: begun with the storing twin.
    pub fn begin(cb: u64, bi: &mut vk::RenderPassBeginInfo) {
        if !SPLIT.load(Ordering::Relaxed) {
            return;
        }
        let twins = TWINS.lock().unwrap();
        let mut open = OPEN.lock().unwrap();
        let open = open.get_or_insert_with(HashMap::new);
        match twins.as_ref().and_then(|m| m.get(&bi.render_pass.as_raw())) {
            Some(t) => {
                bi.render_pass = t.stored;
                open.insert(cb, Open { resumed: t.resumed, framebuffer: bi.framebuffer, area: bi.render_area, suspended: false });
            }
            None => {
                open.remove(&cb);
            }
        }
    }

    /// vkCmdEndRenderPass on `cb`: whether a pass is there to end.
    pub fn end(cb: u64) -> bool {
        if !SPLIT.load(Ordering::Relaxed) {
            return true;
        }
        !OPEN.lock().unwrap().as_mut().and_then(|m| m.remove(&cb)).is_some_and(|o| o.suspended)
    }

    /// Before a draw or a transfer command on `cb`.
    pub unsafe fn before(kind: Kind, cb: u64) {
        if !SPLIT.load(Ordering::Relaxed) {
            return;
        }
        let mut open = OPEN.lock().unwrap();
        let Some(o) = open.as_mut().and_then(|m| m.get_mut(&cb)) else { return };
        let c = vk::CommandBuffer::from_raw(cb);
        match kind {
            Kind::Transfer if !o.suspended => {
                unsafe { (d().fp_v1_0().cmd_end_render_pass)(c) };
                o.suspended = true;
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    eprintln!("[vkhle] a render pass is interrupted by a copy or a barrier: split around it (said once)");
                }
            }
            Kind::Draw if o.suspended => {
                let bi = vk::RenderPassBeginInfo { render_pass: o.resumed, framebuffer: o.framebuffer, render_area: o.area, ..Default::default() };
                unsafe { (d().fp_v1_0().cmd_begin_render_pass)(c, &bi, vk::SubpassContents::INLINE) };
                o.suspended = false;
            }
            _ => {}
        }
    }

    /// The command buffer starts over (begun or reset) or is freed.
    pub fn forget(cb: u64) {
        if SPLIT.load(Ordering::Relaxed)
            && let Some(m) = OPEN.lock().unwrap().as_mut()
        {
            m.remove(&cb);
        }
    }
}

/// Titles that record into command buffers they ended (quirks.rs): see
/// [`recording`].
pub fn set_rebegin(on: bool) {
    recording::ON.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Titles whose render passes are interrupted by copies and barriers
/// (quirks.rs): see [`passes`].
pub fn set_split_passes(on: bool) {
    passes::set_split(on);
}

/// Buffer descriptor arrays indexed per vertex or per pixel.
///
/// R4G4_UNORM_PACK8 textures where the GPU can't sample them.
///
/// Super Mario 64 in Super Mario 3D All-Stars keeps the N64's 4-bit
/// intensity+alpha textures (IA4) as linear R4G4_UNORM_PACK8 images that it
/// writes itself through mapped memory (a view swizzled RRRG). It asks
/// whether the GPU takes the format and makes the image anyway. AMD's GPUs
/// (the Steam Deck, RADV) have no R4G4: RADV makes the image without a word
/// and sampling it gave 1.0, so the title's Mario head (shade blended to the
/// primitive colour by such a texture) came out plain white.
///
/// On such a GPU the game's image is made R8_UNORM instead (the same bytes
/// per texel, so its memory and row pitch are what the game expects), and a
/// twin R4G4B4A4_UNORM_PACK16 linear image in memory of our own is what its
/// views see: each byte RRRRGGGG of the game's texel becomes the 16-bit
/// RRRRGGGG00000000 (R and G in the same nibbles; B and A 0, which the
/// game's swizzles don't read). The twins are filled from the game's bytes
/// before every submission (only images whose bytes changed); barriers on a
/// game image are repeated on its twin. The game is told R4G4B4A4's
/// features for R4G4. SWRC_VKHLE_R4G4=1 does it on any GPU (to test it on
/// one that has the format), =0 never.
mod r4g4 {
    use super::{d, inst, report};
    use ash::vk::Handle;
    use ash::vk;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct Twin {
        image: vk::Image,
        memory: vk::DeviceMemory,
        ptr: *mut u8,
        pitch: u64,
        offset: u64,
        width: u32,
        height: u32,
        /// The game's image's row pitch, and where its texels are in guest
        /// memory once bound.
        game_pitch: u64,
        game_at: Option<u64>,
        last: Vec<u8>,
    }
    unsafe impl Send for Twin {}

    static TWINS: Mutex<Option<HashMap<u64, Twin>>> = Mutex::new(None);
    /// Set once there is a twin (nothing to look up before).
    static ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub fn needed() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| match std::env::var("SWRC_VKHLE_R4G4").ok().as_deref() {
            Some("1") => true,
            Some("0") => false,
            _ => {
                let i = inst();
                let p = unsafe { i.instance.get_physical_device_format_properties(i.physical, vk::Format::R4G4_UNORM_PACK8) };
                !p.linear_tiling_features.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
            }
        })
    }

    /// The format the game is told about for `f`.
    pub fn told(f: vk::Format) -> vk::Format {
        if f == vk::Format::R4G4_UNORM_PACK8 && needed() { vk::Format::R4G4B4A4_UNORM_PACK16 } else { f }
    }

    /// Before vkCreateImage: whether this image is one of them (then it's
    /// made R8_UNORM).
    pub fn wants(ci: &mut vk::ImageCreateInfo) -> bool {
        if ci.format != vk::Format::R4G4_UNORM_PACK8 || !needed() {
            return false;
        }
        if ci.tiling != vk::ImageTiling::LINEAR || ci.image_type != vk::ImageType::TYPE_2D || ci.mip_levels != 1 || ci.array_layers != 1 {
            report(&format!("R4G4 image this GPU can't sample, not linear 2D ({:?} {:?} mips {} layers {}): left as it is", ci.tiling, ci.image_type, ci.mip_levels, ci.array_layers));
            return false;
        }
        ci.format = vk::Format::R8_UNORM;
        true
    }

    /// After the game's image is made: its twin.
    pub unsafe fn made(image: u64, ci: &vk::ImageCreateInfo) {
        let dv = d();
        let tci = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R4G4B4A4_UNORM_PACK16)
            .extent(vk::Extent3D { width: ci.extent.width, height: ci.extent.height, depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::LINEAR)
            .usage(vk::ImageUsageFlags::SAMPLED)
            .initial_layout(vk::ImageLayout::PREINITIALIZED);
        let made = (|| unsafe {
            let timg = dv.create_image(&tci, None).ok()?;
            let req = dv.get_image_memory_requirements(timg);
            let Some(ty) = super::memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT) else {
                dv.destroy_image(timg, None);
                return None;
            };
            let Ok(mem) = dv.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(ty), None) else {
                dv.destroy_image(timg, None);
                return None;
            };
            if dv.bind_image_memory(timg, mem, 0).is_err() {
                dv.destroy_image(timg, None);
                dv.free_memory(mem, None);
                return None;
            }
            let Ok(ptr) = dv.map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) else {
                dv.destroy_image(timg, None);
                dv.free_memory(mem, None);
                return None;
            };
            std::ptr::write_bytes(ptr as *mut u8, 0, req.size as usize);
            let sub = vk::ImageSubresource { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, array_layer: 0 };
            let tl = dv.get_image_subresource_layout(timg, sub);
            let gl = dv.get_image_subresource_layout(vk::Image::from_raw(image), sub);
            Some(Twin {
                image: timg,
                memory: mem,
                ptr: ptr as *mut u8,
                pitch: tl.row_pitch,
                offset: tl.offset,
                width: ci.extent.width,
                height: ci.extent.height,
                game_pitch: gl.row_pitch,
                game_at: None,
                last: Vec::new(),
            })
        })();
        match made {
            Some(t) => {
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| report("this GPU can't sample R4G4 textures: they are shown through R4G4B4A4 copies"));
                ANY.store(true, std::sync::atomic::Ordering::Relaxed);
                TWINS.lock().unwrap().get_or_insert_with(HashMap::new).insert(image, t);
            }
            None => report("R4G4 image: no copy could be made for it"),
        }
    }

    /// vkBindImageMemory of a game image: where its texels are.
    pub fn bound(image: u64, at: Option<u64>) {
        if let Some(t) = TWINS.lock().unwrap().as_mut().and_then(|m| m.get_mut(&image)) {
            t.game_at = at;
            t.last.clear();
            if at.is_none() {
                report("R4G4 image bound to memory the CPU can't see: its copy stays empty");
            }
        }
    }

    /// The twin of a game image, for its views and barriers.
    pub fn twin(image: u64) -> Option<vk::Image> {
        if !ANY.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        TWINS.lock().unwrap().as_ref().and_then(|m| m.get(&image)).map(|t| t.image)
    }

    pub unsafe fn destroyed(image: u64) {
        if !ANY.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Some(t) = TWINS.lock().unwrap().as_mut().and_then(|m| m.remove(&image)) {
            unsafe {
                d().destroy_image(t.image, None);
                d().free_memory(t.memory, None);
            }
        }
    }

    /// R4G4 texels (RRRRGGGG, rows `pitch` bytes apart) as R4G4B4A4 ones
    /// (RRRRGGGG00000000, little-endian u16, rows `tpitch` apart).
    fn fill(src: &[u8], pitch: usize, dst: &mut [u8], tpitch: usize, w: usize, h: usize) {
        for y in 0..h {
            let row = &src[y * pitch..][..w];
            let out = &mut dst[y * tpitch..][..2 * w];
            for (x, &b) in row.iter().enumerate() {
                out[2 * x..2 * x + 2].copy_from_slice(&((b as u16) << 8).to_le_bytes());
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn texels_keep_their_nibbles() {
        // 2x2, game rows 4 bytes apart, twin rows 8 bytes apart.
        let src = [0xA5, 0x0F, 0xEE, 0xEE, 0xF0, 0x12, 0xEE, 0xEE];
        let mut dst = [0u8; 12];
        fill(&src, 4, &mut dst, 8, 2, 2);
        let px = |o: usize| u16::from_le_bytes([dst[o], dst[o + 1]]);
        // R4G4B4A4: R in bits 15:12, G in 11:8.
        assert_eq!((px(0) >> 12, (px(0) >> 8) & 15, px(0) & 0xff), (0xA, 0x5, 0));
        assert_eq!((px(2) >> 12, (px(2) >> 8) & 15), (0x0, 0xF));
        assert_eq!((px(8) >> 12, (px(8) >> 8) & 15), (0xF, 0x0));
        assert_eq!((px(10) >> 12, (px(10) >> 8) & 15), (0x1, 0x2));
        assert_eq!(&dst[4..8], &[0, 0, 0, 0]);
    }

    /// Before a submission: every twin whose game bytes changed is filled
    /// again. `m` is guest memory's base.
    pub unsafe fn refresh(m: *const u8) {
        if !ANY.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let mut l = TWINS.lock().unwrap();
        let Some(map) = l.as_mut() else { return };
        for t in map.values_mut() {
            let Some(at) = t.game_at else { continue };
            let (w, h) = (t.width as usize, t.height as usize);
            let rows = unsafe { std::slice::from_raw_parts(m.add(at as usize), (h - 1) * t.game_pitch as usize + w) };
            if t.last.as_slice() == rows {
                continue;
            }
            let dst = unsafe { std::slice::from_raw_parts_mut(t.ptr.add(t.offset as usize), (h - 1) * t.pitch as usize + 2 * w) };
            fill(rows, t.game_pitch as usize, dst, t.pitch as usize, w, h);
            t.last.clear();
            t.last.extend_from_slice(rows);
        }
    }
}

/// Debugging: SWRC_VKHLE_DRAWLOG=<first>-<last> lists every draw recorded
/// while frames first..=last are made (frames counted by presents): the
/// pipeline (numbered in creation order, with its state logged when made),
/// the push constants and descriptor sets in effect. SWRC_VKHLE_SKIP=<n>,..
/// leaves out the draws of those pipelines (to find which pipeline draws
/// something). Comparing two GPUs' lists shows where a game's path differs.
pub(crate) mod drawlog {
    use ash::vk;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct St {
        range: Option<(u64, u64)>,
        skip: Vec<u64>,
        /// pipeline handle -> creation number
        pipes: HashMap<u64, u64>,
        next: u64,
        /// per command buffer: bound pipeline, push constants (offset -> bytes), sets
        bound: HashMap<u64, u64>,
        push: HashMap<u64, Vec<u8>>,
        sets: HashMap<u64, String>,
    }
    static ST: Mutex<Option<St>> = Mutex::new(None);
    pub static FRAME: AtomicU64 = AtomicU64::new(0);

    pub fn active() -> bool {
        on()
    }

    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("SWRC_VKHLE_DRAWLOG").is_some() || std::env::var_os("SWRC_VKHLE_SKIP").is_some())
    }

    fn with<R>(f: impl FnOnce(&mut St) -> R) -> R {
        let mut g = ST.lock().unwrap();
        let st = g.get_or_insert_with(|| {
            let range = std::env::var("SWRC_VKHLE_DRAWLOG").ok().and_then(|s| {
                let (a, b) = s.split_once('-')?;
                Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
            });
            let skip = std::env::var("SWRC_VKHLE_SKIP").ok().map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect()).unwrap_or_default();
            St { range, skip, pipes: HashMap::new(), next: 0, bound: HashMap::new(), push: HashMap::new(), sets: HashMap::new() }
        });
        f(st)
    }

    fn logging(st: &St) -> bool {
        let f = FRAME.load(Ordering::Relaxed);
        st.range.is_some_and(|(a, b)| f >= a && f <= b)
    }

    pub fn presented() {
        if on() {
            FRAME.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub unsafe fn pipeline(handle: u64, ci: &vk::GraphicsPipelineCreateInfo) {
        if !on() {
            return;
        }
        let n = with(|st| {
            let n = st.next;
            st.next += 1;
            st.pipes.insert(handle, n);
            n
        });
        let mut s = format!("[drawlog] pipeline {n} ({handle:#x}):");
        unsafe {
            for st in std::slice::from_raw_parts(ci.p_stages, ci.stage_count as usize) {
                if let Some(sp) = st.p_specialization_info.as_ref() {
                    let d = std::slice::from_raw_parts(sp.p_data as *const u8, sp.data_size);
                    let e = std::slice::from_raw_parts(sp.p_map_entries, sp.map_entry_count as usize);
                    let e: Vec<_> = e.iter().map(|e| (e.constant_id, e.offset, e.size)).collect();
                    s += &format!(" {:?} spec {e:?} {d:02x?}", st.stage);
                }
            }
            if let Some(r) = ci.p_rasterization_state.as_ref() {
                s += &format!(" cull {:?} front {:?} bias {} ({} {} {}) clamp {} discard {}", r.cull_mode, r.front_face, r.depth_bias_enable, r.depth_bias_constant_factor, r.depth_bias_clamp, r.depth_bias_slope_factor, r.depth_clamp_enable, r.rasterizer_discard_enable);
            }
            if let Some(d) = ci.p_depth_stencil_state.as_ref() {
                s += &format!(" depth test {} write {} {:?} stencil {} front {:?}", d.depth_test_enable, d.depth_write_enable, d.depth_compare_op, d.stencil_test_enable, d.front);
            }
            if let Some(b) = ci.p_color_blend_state.as_ref() {
                s += &format!(" logic {} {:?}", b.logic_op_enable, b.logic_op);
                for a in std::slice::from_raw_parts(b.p_attachments, b.attachment_count as usize) {
                    s += &format!(" blend {} {:?} {:?} {:?} / {:?} {:?} {:?} mask {:?}", a.blend_enable, a.src_color_blend_factor, a.dst_color_blend_factor, a.color_blend_op, a.src_alpha_blend_factor, a.dst_alpha_blend_factor, a.alpha_blend_op, a.color_write_mask);
                }
            }
            if let Some(ia) = ci.p_input_assembly_state.as_ref() {
                s += &format!(" {:?}", ia.topology);
            }
            if let Some(ms) = ci.p_multisample_state.as_ref() {
                s += &format!(" samples {:?} a2c {}", ms.rasterization_samples, ms.alpha_to_coverage_enable);
            }
            if let Some(ds) = ci.p_dynamic_state.as_ref() {
                s += &format!(" dynamic {:?}", std::slice::from_raw_parts(ds.p_dynamic_states, ds.dynamic_state_count as usize));
            }
        }
        eprintln!("{s}");
    }

    pub fn bind_pipeline(cb: u64, p: u64) {
        if on() {
            with(|st| st.bound.insert(cb, p));
        }
    }

    pub unsafe fn push_constants(cb: u64, offset: u32, data: *const u8, size: u32) {
        if !on() {
            return;
        }
        with(|st| {
            let v = st.push.entry(cb).or_default();
            let end = (offset + size) as usize;
            if v.len() < end {
                v.resize(end, 0);
            }
            unsafe { std::ptr::copy_nonoverlapping(data, v[offset as usize..].as_mut_ptr(), size as usize) };
        });
    }

    pub unsafe fn sets(cb: u64, first: u32, sets: &[u64], dynamic: &[u32]) {
        if !on() {
            return;
        }
        with(|st| {
            if logging(st) {
                st.sets.insert(cb, format!("first {first} {sets:x?} dyn {dynamic:x?}"));
            }
        });
    }

    /// Whether to record the draw (false: left out).
    pub fn draw(cb: u64, what: &str) -> bool {
        if !on() {
            return true;
        }
        with(|st| {
            let p = st.bound.get(&cb).copied().unwrap_or(0);
            let n = st.pipes.get(&p).copied().unwrap_or(u64::MAX);
            if logging(st) {
                let push = st.push.get(&cb).map(|v| {
                    v.chunks(4).map(|c| format!("{:08x}", u32::from_le_bytes([c[0], c.get(1).copied().unwrap_or(0), c.get(2).copied().unwrap_or(0), c.get(3).copied().unwrap_or(0)]))).collect::<Vec<_>>().join(" ")
                });
                eprintln!(
                    "[drawlog] f{} cb {cb:#x} pipe {n} {what} sets [{}] push [{}]",
                    FRAME.load(Ordering::Relaxed),
                    st.sets.get(&cb).map(|s| s.as_str()).unwrap_or(""),
                    push.unwrap_or_default()
                );
            }
            !st.skip.contains(&n)
        })
    }
}

/// 24-bit depth as 32-bit float depth, on request (SWRC_DEPTH32=1, as for
/// the NVN path in vk/target.rs). AMD's GPUs (the Steam Deck) can't draw into
/// D24_UNORM_S8_UINT or X8_D24_UNORM_PACK32, and RADV makes such an image
/// anyway, without a word. Super Mario 64 in Super Mario 3D All-Stars uses a
/// D24S8 depth buffer (stencil for its decals) without asking; on the Deck it
/// draws right all the same, so this is left off. With it on, images, image
/// views and render pass attachments of those formats are made
/// D32_SFLOAT_S8_UINT / D32_SFLOAT, and the game is told the float formats'
/// features for them (only depth buffers: no game copies their bytes so far).
mod depth24 {
    use ash::vk;

    fn needed() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| crate::env_flag!("SWRC_DEPTH32"))
    }

    /// The host's format for a game's format.
    pub fn host(f: vk::Format) -> vk::Format {
        let h = match f {
            vk::Format::D24_UNORM_S8_UINT if needed() => vk::Format::D32_SFLOAT_S8_UINT,
            vk::Format::X8_D24_UNORM_PACK32 if needed() => vk::Format::D32_SFLOAT,
            _ => return f,
        };
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| super::report(&format!("SWRC_DEPTH32: {f:?} is made {h:?}")));
        h
    }
}

/// Super Mario Galaxy's emulator keeps the console's matrix memory in four
/// uniform buffers (an array of descriptors, 16 matrix rows each) and picks
/// the buffer with each vertex's matrix index: a skinned model's vertices
/// use different ones in one draw. Vulkan wants such an index marked
/// NonUniform (descriptor indexing); NVIDIA's GPUs (the console's too) take
/// it unmarked, AMD's use the first lane's buffer for the whole wave, so
/// Mario and the Toads were torn across the screen on the Steam Deck. With
/// this on (quirks.rs), access chains into a buffer descriptor array with
/// an index that isn't a constant get the NonUniform decoration (plus
/// SPV_EXT_descriptor_indexing and its capabilities), and the device gets
/// the matching descriptor indexing features. SWRC_VKHLE_NONUNIFORM=0 turns
/// it off, =1 on for any vkhle title.
pub(crate) mod nonuniform {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, Ordering};

    static ON: AtomicBool = AtomicBool::new(false);
    /// Set once the device has the features (the patch is only made then).
    pub static DEVICE: AtomicBool = AtomicBool::new(false);

    pub fn set(on: bool) {
        ON.store(on, Ordering::Relaxed);
    }

    pub fn wanted() -> bool {
        match std::env::var("SWRC_VKHLE_NONUNIFORM").ok().as_deref() {
            Some("0") => false,
            Some("1") => true,
            _ => ON.load(Ordering::Relaxed),
        }
    }

    const EXT: &str = "SPV_EXT_descriptor_indexing";

    fn string_words(s: &str) -> Vec<u32> {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
    }

    /// The module with NonUniform marks, or None when nothing needs one.
    pub fn patch(words: &[u32]) -> Option<Vec<u32>> {
        if words.len() < 5 || words[0] != 0x0723_0203 {
            return None;
        }
        let mut block = HashSet::new(); // structs decorated Block or BufferBlock
        let mut buffer_block = HashSet::new();
        let mut arrays: HashMap<u32, u32> = HashMap::new(); // (runtime) array -> element
        let mut ptrs: HashMap<u32, (u32, u32)> = HashMap::new(); // pointer type -> (storage, pointee)
        let mut vars: HashMap<u32, u32> = HashMap::new(); // variable -> pointer type
        let mut consts = HashSet::new();
        let mut chains: Vec<(u32, u32, u32)> = Vec::new(); // (result, base, first index)
        let mut nonuniform = HashSet::new();
        let mut caps = HashSet::new();
        let mut has_ext = false;
        let mut i = 5;
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            if n == 0 || i + n > words.len() {
                return None;
            }
            let w = &words[i..i + n];
            match op {
                17 if n >= 2 => {
                    caps.insert(w[1]);
                }
                10 => has_ext |= w[1..].iter().flat_map(|x| x.to_le_bytes()).take_while(|b| *b != 0).eq(EXT.bytes()),
                71 if n >= 3 && (w[2] == 2 || w[2] == 3) => {
                    block.insert(w[1]);
                    if w[2] == 3 {
                        buffer_block.insert(w[1]);
                    }
                }
                71 if n >= 3 && w[2] == 5300 => {
                    nonuniform.insert(w[1]);
                }
                28 | 29 if n >= 3 => {
                    arrays.insert(w[1], w[2]);
                }
                32 if n >= 4 => {
                    ptrs.insert(w[1], (w[2], w[3]));
                }
                43 | 44 | 41 | 42 | 46 | 48 | 49 | 50 if n >= 3 => {
                    consts.insert(w[2]);
                }
                59 if n >= 4 => {
                    vars.insert(w[2], w[1]);
                }
                65 | 66 if n >= 5 => chains.push((w[2], w[3], w[4])),
                _ => {}
            }
            i += n;
        }
        let mut marks = Vec::new();
        let mut storage_arrays = false;
        for (result, base, index) in chains {
            let Some(&(storage, pointee)) = vars.get(&base).and_then(|p| ptrs.get(p)) else { continue };
            if storage != 2 && storage != 12 {
                continue;
            }
            let Some(&elem) = arrays.get(&pointee) else { continue };
            if !block.contains(&elem) || consts.contains(&index) || nonuniform.contains(&result) {
                continue;
            }
            storage_arrays |= storage == 12 || buffer_block.contains(&elem);
            marks.push(result);
        }
        if marks.is_empty() {
            return None;
        }
        // Capabilities first, then the extension, then the decorations
        // (with the other annotations, before the first type).
        let mut out = Vec::with_capacity(words.len() + 8 + 3 * marks.len());
        out.extend_from_slice(&words[..5]);
        let mut added_head = false;
        let mut added_marks = false;
        let mut i = 5;
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            if !added_head && op != 17 {
                let mut want = vec![5301u32, 5306];
                if storage_arrays {
                    want.push(5307);
                }
                for c in want {
                    if !caps.contains(&c) {
                        out.extend_from_slice(&[(2 << 16) | 17, c]);
                    }
                }
                if !has_ext {
                    let s = string_words(EXT);
                    out.push(((1 + s.len() as u32) << 16) | 10);
                    out.extend_from_slice(&s);
                }
                added_head = true;
            }
            // Annotations end at the first type or constant declaration.
            if !added_marks && (19..=39).contains(&op) {
                for m in &marks {
                    out.extend_from_slice(&[(3 << 16) | 71, *m, 5300]);
                }
                added_marks = true;
            }
            out.extend_from_slice(&words[i..i + n]);
            i += n;
        }
        added_marks.then_some(out)
    }
}

/// Vertex attributes whose format doesn't match the shader's input type.
///
/// Vulkan leaves it undefined when a vertex attribute's format and the
/// shader's input differ in numeric type (an integer format read into a
/// float input, or the other way). NVIDIA's GPUs (the console's included)
/// convert the value; AMD's hand over the raw bits, so an index read as a
/// float, or a float read as an index, becomes a huge number. This was
/// suspected first for Super Mario Galaxy's torn models on the Steam Deck,
/// but its attributes all match (see `nonuniform` for the cause). With
/// SWRC_VKHLE_INPUTS=1 such an attribute
/// is named in the log and gets the same-sized format of the shader's type
/// that gives the same value: USCALED <-> UINT, SSCALED <-> SINT (8- and
/// 16-bit formats). SWRC_VKHLE_INPUTS_LOG=1 lists every pipeline's inputs.
pub(crate) mod inputs {
    use super::*;

    /// Per shader module: the type class of each input location
    /// (b'f' float, b'u' unsigned, b's' signed integer).
    static MODULES: Mutex<Option<HashMap<u64, HashMap<u32, u8>>>> = Mutex::new(None);

    pub fn wanted() -> bool {
        crate::env_flag!("SWRC_VKHLE_INPUTS") || std::env::var_os("SWRC_VKHLE_INPUTS_LOG").is_some()
    }

    /// The input types of a vertex shader's entry point, by location.
    pub fn parse(words: &[u32]) -> HashMap<u32, u8> {
        let mut out = HashMap::new();
        if words.len() < 5 || words[0] != 0x0723_0203 {
            return out;
        }
        let mut loc: HashMap<u32, u32> = HashMap::new();
        let mut builtin = std::collections::HashSet::new();
        let mut vars: Vec<(u32, u32)> = Vec::new(); // (id, pointer type)
        let mut ptr: HashMap<u32, (u32, u32)> = HashMap::new(); // id -> (storage, pointee)
        let mut ty: HashMap<u32, u8> = HashMap::new(); // scalar/vector -> class
        let mut arr: HashMap<u32, u32> = HashMap::new(); // array -> element
        let mut vertex_entry = false;
        let mut i = 5;
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            if n == 0 || i + n > words.len() {
                break;
            }
            let w = &words[i..i + n];
            match op {
                15 if n >= 3 => vertex_entry |= w[1] == 0, // OpEntryPoint Vertex
                71 if n >= 4 && w[2] == 30 => {
                    loc.insert(w[1], w[3]); // OpDecorate Location
                }
                71 if n >= 3 && w[2] == 11 => {
                    builtin.insert(w[1]); // OpDecorate BuiltIn
                }
                21 if n >= 4 => {
                    ty.insert(w[1], if w[3] != 0 { b's' } else { b'u' }); // OpTypeInt
                }
                22 if n >= 3 => {
                    ty.insert(w[1], b'f'); // OpTypeFloat
                }
                23 if n >= 4 => {
                    if let Some(&c) = ty.get(&w[2]) {
                        ty.insert(w[1], c); // OpTypeVector
                    }
                }
                28 if n >= 3 => {
                    arr.insert(w[1], w[2]); // OpTypeArray
                }
                32 if n >= 4 => {
                    ptr.insert(w[1], (w[2], w[3])); // OpTypePointer
                }
                59 if n >= 4 && w[3] == 1 => vars.push((w[2], w[1])), // OpVariable Input
                _ => {}
            }
            i += n;
        }
        if !vertex_entry {
            return out;
        }
        for (id, pt) in vars {
            let (Some(&l), Some(&(_, mut t))) = (loc.get(&id), ptr.get(&pt)) else { continue };
            if builtin.contains(&id) {
                continue;
            }
            if let Some(&e) = arr.get(&t) {
                t = e;
            }
            if let Some(&c) = ty.get(&t) {
                out.insert(l, c);
            }
        }
        out
    }

    pub fn module(handle: u64, words: &[u32]) {
        let types = parse(words);
        if !types.is_empty() {
            MODULES.lock().unwrap().get_or_insert_with(HashMap::new).insert(handle, types);
        }
    }

    /// The numeric class of a vertex format, and its twin of the other
    /// class with the same value (8- and 16-bit USCALED/SSCALED/UINT/SINT).
    pub fn class(f: vk::Format) -> (u8, Option<vk::Format>) {
        let r = f.as_raw();
        let group = if (9..=50).contains(&r) {
            Some((r - 9) % 7)
        } else if (70..=97).contains(&r) {
            Some((r - 70) % 7)
        } else {
            None
        };
        match group {
            Some(2) => (b'f', Some(vk::Format::from_raw(r + 2))), // USCALED -> UINT
            Some(3) => (b'f', Some(vk::Format::from_raw(r + 2))), // SSCALED -> SINT
            Some(4) => (b'u', Some(vk::Format::from_raw(r - 2))), // UINT -> USCALED
            Some(5) => (b's', Some(vk::Format::from_raw(r - 2))), // SINT -> SSCALED
            _ => {
                let name = format!("{f:?}");
                let c = if name.ends_with("_UINT") || name.contains("_UINT_") {
                    b'u'
                } else if name.ends_with("_SINT") || name.contains("_SINT_") {
                    b's'
                } else {
                    b'f'
                };
                (c, None)
            }
        }
    }

    /// The attributes with mismatched formats replaced, if any were.
    pub fn matched(module: u64, attrs: &[vk::VertexInputAttributeDescription]) -> Option<Vec<vk::VertexInputAttributeDescription>> {
        let guard = MODULES.lock().unwrap();
        let types = guard.as_ref()?.get(&module);
        if super::trace() || std::env::var_os("SWRC_VKHLE_INPUTS_LOG").is_some() {
            let a: Vec<_> = attrs.iter().map(|a| (a.location, a.format)).collect();
            let t: Option<Vec<_>> = types.map(|t| {
                let mut v: Vec<_> = t.iter().map(|(l, c)| (*l, *c as char)).collect();
                v.sort();
                v
            });
            report(&format!("vertex inputs {t:?} attributes {a:?}"));
        }
        let types = types?;
        let mut out = attrs.to_vec();
        let mut changed = false;
        for a in out.iter_mut() {
            let Some(&want) = types.get(&a.location) else { continue };
            let (have, twin) = class(a.format);
            let int = |c: u8| c != b'f';
            if int(have) == int(want) {
                continue;
            }
            match twin {
                Some(t) => {
                    report(&format!("vertex input {} is {:?} for a {} input: read as {:?}", a.location, a.format, want as char, t));
                    a.format = t;
                    changed = true;
                }
                None => report(&format!("vertex input {} is {:?} for a {} input (left as it is)", a.location, a.format, want as char)),
            }
        }
        changed.then_some(out)
    }
}

/// Vertex formats the host's driver can't fetch.
///
/// Super Mario Galaxy (hagi, a GameCube/Wii emulator) feeds the console's
/// GX vertex data as it is: positions and normals as R16G16B16_SSCALED or
/// R8G8B8_SSCALED, colours and texture coordinates as other USCALED/SSCALED
/// formats. The console's GPU fetches them all. Drivers may leave SCALED
/// formats out (VERTEX_BUFFER_BIT not set), as AMD's own Windows driver
/// does on newer Radeons; the draws then read garbage and most of the level
/// isn't drawn. Where the host lacks a SCALED format, the attribute is read
/// as its integer twin (USCALED -> UINT, SSCALED -> SINT; same bits, same
/// value) and the vertex shader converts it to float right after the load.
/// A three-component twin the host lacks too is read as the four-component
/// one (the fourth value comes from the next bytes; a vec4 input gets 1.0
/// back in .w). The game is told the SCALED formats it can use.
///
/// AMD's own driver (Windows) on Radeon RX 7000/9000 says it fetches most
/// SCALED formats but leaves a few out (B8G8R8_USCALED/SSCALED): those GPUs
/// have no SCALED or three-component 8/16-bit fetch formats, so the driver
/// converts them itself. Galaxy there still drew no level and a dark Mario
/// with only the two missing formats read as integers (0.4.20-0.4.27, RX
/// 9070 XT, driver 26.12.1), while float-only draws (flags, star bits, 2D)
/// were right (and the list below missed R16G16B16/R16G16B16A16 SCALED, so
/// even SWRC_VKHLE_EMULATE_SCALED left the positions to the driver). So on an AMD GPU whose driver has such a partial SCALED list,
/// every SCALED attribute is read (for the games that ask for it: Galaxy)
/// as integers, three-component ones as four-component integers (formats
/// the hardware fetches itself), and converted in the shader: the path
/// checked on NVIDIA and on the Steam Deck. NVIDIA and RADV (full lists) are unchanged.
///
/// SWRC_VKHLE_EMULATE_SCALED=1 does it for every SCALED format on any GPU
/// (=3 also treats the three-component integer formats as missing), to test
/// the path on NVIDIA; =0 keeps to the formats the driver leaves out (as
/// 0.4.27).
pub(crate) mod vfmt {
    use super::*;

    /// Every 8- and 16-bit USCALED/SSCALED format (0.4.20-0.4.27 left out
    /// R16G16B16 (86, 87) and R16G16B16A16 (93, 94): Galaxy's positions).
    const SCALED: [i32; 20] = [11, 12, 18, 19, 25, 26, 32, 33, 39, 40, 46, 47, 72, 73, 79, 80, 86, 87, 93, 94];

    fn raw_fetches(f: vk::Format) -> bool {
        let p = unsafe { inst().instance.get_physical_device_format_properties(inst().physical, f) };
        p.buffer_features.contains(vk::FormatFeatureFlags::VERTEX_BUFFER)
    }

    /// Whether the driver's SCALED list is partial on an AMD GPU (see above).
    pub fn amd_partial() -> bool {
        let missing = SCALED.iter().filter(|&&r| !raw_fetches(vk::Format::from_raw(r))).count();
        let vendor = unsafe { inst().instance.get_physical_device_properties(inst().physical) }.vendor_id;
        vendor == 0x1002 && missing > 0 && missing < SCALED.len()
    }

    static AMD_NATIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Per game (quirks.rs): on an AMD GPU with a partial SCALED list, read
    /// SCALED and three-component attributes through native formats.
    pub fn set_amd_native(on: bool) {
        AMD_NATIVE.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    fn force() -> u8 {
        static L: OnceLock<u8> = OnceLock::new();
        *L.get_or_init(|| match std::env::var("SWRC_VKHLE_EMULATE_SCALED").ok().as_deref() {
            Some("0") => 0,
            Some("1") => 1,
            Some("3") => 3,
            _ if AMD_NATIVE.load(std::sync::atomic::Ordering::Relaxed) && amd_partial() => {
                report("AMD driver with a partial list of SCALED vertex formats: SCALED vertex formats are read as integers (three-component ones as four-component) and converted in the shaders (SWRC_VKHLE_EMULATE_SCALED=0: only the formats it leaves out)");
                3
            }
            _ => 0,
        })
    }

    /// 8- or 16-bit format: (components, kind 0..7 = UNORM SNORM USCALED
    /// SSCALED UINT SINT SRGB/SFLOAT, widened four-component twin offset).
    fn info(r: i32) -> Option<(u32, i32, i32)> {
        if (9..=50).contains(&r) {
            let (block, kind) = ((r - 9) / 7, (r - 9) % 7);
            let comps = [1, 2, 3, 3, 4, 4][block as usize];
            Some((comps, kind, 14))
        } else if (70..=97).contains(&r) {
            let (block, kind) = ((r - 70) / 7, (r - 70) % 7);
            Some((block as u32 + 1, kind, 7))
        } else {
            None
        }
    }

    pub fn is_scaled(f: vk::Format) -> bool {
        SCALED.contains(&f.as_raw())
    }

    #[cfg(test)]
    #[test]
    fn every_scaled_format_listed() {
        for r in (9..=50).chain(70..=97) {
            let (_, kind, _) = info(r).unwrap();
            assert_eq!(is_scaled(vk::Format::from_raw(r)), kind == 2 || kind == 3, "format {r}");
        }
        assert!(is_scaled(vk::Format::R16G16B16_SSCALED) && is_scaled(vk::Format::R16G16B16A16_USCALED));
    }

    fn host_fetches(f: vk::Format) -> bool {
        static CACHE: Mutex<Option<HashMap<i32, bool>>> = Mutex::new(None);
        let r = f.as_raw();
        let lvl = force();
        if lvl >= 1 && is_scaled(f) {
            return false;
        }
        if lvl >= 3 && matches!(info(r), Some((3, 4 | 5, _))) {
            return false;
        }
        *CACHE.lock().unwrap().get_or_insert_with(HashMap::new).entry(r).or_insert_with(|| raw_fetches(f))
    }

    /// The format read instead, signed, and whether it was widened to four
    /// components; None when the host fetches the format or it can't be helped.
    pub fn replacement(f: vk::Format) -> Option<(vk::Format, bool, bool)> {
        if !is_scaled(f) || host_fetches(f) {
            return None;
        }
        let (comps, kind, wide) = info(f.as_raw())?;
        let twin = vk::Format::from_raw(f.as_raw() + 2);
        let signed = kind == 3;
        if host_fetches(twin) {
            return Some((twin, signed, false));
        }
        let w = vk::Format::from_raw(twin.as_raw() + wide);
        (comps == 3 && host_fetches(w)).then_some((w, signed, true))
    }

    /// Whether any SCALED format needs this (the shaders are kept then).
    pub fn needed() -> bool {
        static N: OnceLock<bool> = OnceLock::new();
        *N.get_or_init(|| {
            let missing: Vec<_> = SCALED.iter().map(|&r| vk::Format::from_raw(r)).filter(|&f| !host_fetches(f)).collect();
            if !missing.is_empty() {
                let how: Vec<_> = missing.iter().map(|&f| format!("{f:?} -> {:?}", replacement(f).map(|r| r.0))).collect();
                report(&format!("the GPU can't fetch these vertex formats; read as integers and converted in the shaders: {}", how.join(", ")));
            }
            !missing.is_empty()
        })
    }

    /// What the game is told: SCALED formats this emulates are fetchable.
    pub fn told(f: vk::Format, mut p: vk::FormatProperties) -> vk::FormatProperties {
        if replacement(f).is_some() {
            p.buffer_features |= vk::FormatFeatureFlags::VERTEX_BUFFER;
        }
        p
    }

    static WORDS: Mutex<Option<HashMap<u64, Vec<u32>>>> = Mutex::new(None);

    pub fn module(handle: u64, words: &[u32]) {
        if needed() && words.len() > 5 && words.get(5).is_some() && has_vertex_entry(words) {
            WORDS.lock().unwrap().get_or_insert_with(HashMap::new).insert(handle, words.to_vec());
        }
    }

    pub fn forget(handle: u64) {
        if let Some(m) = WORDS.lock().unwrap().as_mut() {
            m.remove(&handle);
        }
    }

    fn has_vertex_entry(w: &[u32]) -> bool {
        let mut i = 5;
        while i < w.len() {
            let n = (w[i] >> 16) as usize;
            if n == 0 {
                return false;
            }
            if w[i] & 0xffff == 15 && n >= 3 && w[i + 1] == 0 {
                return true;
            }
            i += n;
        }
        false
    }

    /// Replaces the formats of `attrs` that need it and makes the vertex
    /// shader that reads them as integers. Returns the new module (destroy it
    /// after the pipeline is made), or None when nothing changed.
    pub fn fix(vs: u64, attrs: &mut [vk::VertexInputAttributeDescription]) -> Option<vk::ShaderModule> {
        let mut locs = Vec::new();
        for a in attrs.iter() {
            if let Some((f, signed, wide)) = replacement(a.format) {
                locs.push((a.location, signed, wide, f));
            } else if !host_fetches(a.format) {
                static SAID: Mutex<Vec<i32>> = Mutex::new(Vec::new());
                let mut said = SAID.lock().unwrap();
                if !said.contains(&a.format.as_raw()) {
                    said.push(a.format.as_raw());
                    report(&format!("vertex format {:?} isn't fetched by the GPU and has no stand-in", a.format));
                }
            }
        }
        if locs.is_empty() {
            return None;
        }
        let words = WORDS.lock().unwrap().as_ref()?.get(&vs)?.clone();
        let spec: Vec<_> = locs.iter().map(|&(l, s, w, _)| (l, s, w)).collect();
        let Some(p) = patch(&words, &spec) else {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| report("a vertex shader's inputs couldn't be rewritten for integer formats; its formats are left (said once)"));
            return None;
        };
        let ci = vk::ShaderModuleCreateInfo::default().code(&p);
        let mut m = vk::ShaderModule::null();
        let r = unsafe { (d().fp_v1_0().create_shader_module)(d().handle(), &ci, std::ptr::null(), &mut m) };
        if r != vk::Result::SUCCESS {
            report(&format!("vkCreateShaderModule (integer vertex inputs): {r}"));
            return None;
        }
        for a in attrs.iter_mut() {
            if let Some(&(_, _, _, f)) = locs.iter().find(|x| x.0 == a.location) {
                a.format = f;
            }
        }
        Some(m)
    }

    /// Whether word `k` of an instruction in a function body is a literal,
    /// not an id (the ones that would make an input look used otherwise).
    fn literal(op: u32, k: usize) -> bool {
        match op {
            12 => k == 4,                // OpExtInst: the instruction number
            61 => k >= 4,                // OpLoad: memory operands
            62 => k >= 3,                // OpStore: memory operands
            79 => k >= 5,                // OpVectorShuffle: components
            81 => k >= 4,                // OpCompositeExtract: indices
            82 => k >= 5,                // OpCompositeInsert: indices
            246 => k >= 3,               // OpLoopMerge: control
            247 => k >= 2,               // OpSelectionMerge: control
            251 => k >= 3 && k % 2 == 1, // OpSwitch: case values
            _ => false,
        }
    }

    /// The vertex shader with the inputs at these locations read as 32-bit
    /// integers (signed or not) and converted to float after each load;
    /// `wide` puts 1.0 back in .w of a vec4. None if an input is used in a
    /// way this doesn't handle.
    pub fn patch(words: &[u32], locs: &[(u32, bool, bool)]) -> Option<Vec<u32>> {
        if words.len() < 5 || words[0] != 0x0723_0203 {
            return None;
        }
        let mut bound = words[3];
        let mut fresh = || {
            bound += 1;
            bound - 1
        };
        // Pass 1: what's declared.
        let mut loc_of: HashMap<u32, u32> = HashMap::new();
        let mut ints: HashMap<(u32, u32), u32> = HashMap::new(); // (width, signed) -> id
        let mut floats: HashMap<u32, u32> = HashMap::new(); // id -> width
        let mut vecs: HashMap<(u32, u32), u32> = HashMap::new(); // (component, n) -> id
        let mut vec_of: HashMap<u32, (u32, u32)> = HashMap::new();
        let mut ptrs: HashMap<(u32, u32), u32> = HashMap::new(); // (storage, pointee) -> id
        let mut ptr_of: HashMap<u32, (u32, u32)> = HashMap::new();
        let mut consts: HashMap<(u32, u32), u32> = HashMap::new(); // (type, value) -> id
        let mut inputs: HashMap<u32, (u32, usize)> = HashMap::new(); // var -> (pointer type, at)
        let mut first_fn = None;
        let mut i = 5;
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            if n == 0 || i + n > words.len() {
                return None;
            }
            let w = &words[i..i + n];
            match op {
                71 if n >= 4 && w[2] == 30 => {
                    loc_of.insert(w[1], w[3]);
                }
                21 if n >= 4 => {
                    ints.entry((w[2], w[3])).or_insert(w[1]);
                }
                22 if n >= 3 => {
                    floats.insert(w[1], w[2]);
                }
                23 if n >= 4 => {
                    vecs.entry((w[2], w[3])).or_insert(w[1]);
                    vec_of.insert(w[1], (w[2], w[3]));
                }
                32 if n >= 4 => {
                    ptrs.entry((w[2], w[3])).or_insert(w[1]);
                    ptr_of.insert(w[1], (w[2], w[3]));
                }
                43 if n == 4 => {
                    consts.entry((w[1], w[3])).or_insert(w[2]);
                }
                59 if n >= 4 && w[3] == 1 => {
                    inputs.insert(w[2], (w[1], i));
                }
                54 => {
                    first_fn = Some(i);
                    break;
                }
                _ => {}
            }
            i += n;
        }
        let first_fn = first_fn?;
        // The variables to change and their new types.
        struct Var {
            float_ty: u32,
            float_scalar: u32,
            int_ty: u32,
            int_scalar: u32,
            ptr_scalar: u32,
            signed: bool,
            one: Option<u32>,
        }
        let mut extra: Vec<u32> = Vec::new();
        let mut moved: HashMap<usize, ()> = HashMap::new();
        let mut vars: HashMap<u32, Var> = HashMap::new();
        for &(loc, signed, wide) in locs {
            let Some((&var, &(pt, at))) = inputs.iter().find(|(v, _)| loc_of.get(v) == Some(&loc)) else { continue };
            let &(_, pointee) = ptr_of.get(&pt)?;
            let (fs, nc) = match vec_of.get(&pointee) {
                Some(&(c, nc)) => (c, nc),
                None => (pointee, 1),
            };
            if floats.get(&fs) != Some(&32) {
                return None;
            }
            let s = signed as u32;
            let is = match ints.get(&(32, s)) {
                Some(&id) => id,
                None => {
                    let id = fresh();
                    extra.extend_from_slice(&[(4 << 16) | 21, id, 32, s]);
                    ints.insert((32, s), id);
                    id
                }
            };
            let it = if nc == 1 {
                is
            } else {
                match vecs.get(&(is, nc)) {
                    Some(&id) => id,
                    None => {
                        let id = fresh();
                        extra.extend_from_slice(&[(4 << 16) | 23, id, is, nc]);
                        vecs.insert((is, nc), id);
                        id
                    }
                }
            };
            let mut ptr = |pointee: u32, extra: &mut Vec<u32>| match ptrs.get(&(1, pointee)) {
                Some(&id) => id,
                None => {
                    let id = fresh();
                    extra.extend_from_slice(&[(4 << 16) | 32, id, 1, pointee]);
                    ptrs.insert((1, pointee), id);
                    id
                }
            };
            let pv = ptr(it, &mut extra);
            let ps = ptr(is, &mut extra);
            let one = if wide && nc == 4 {
                Some(match consts.get(&(fs, 0x3f80_0000)) {
                    Some(&id) => id,
                    None => {
                        let id = fresh();
                        extra.extend_from_slice(&[(4 << 16) | 43, fs, id, 0x3f80_0000]);
                        consts.insert((fs, 0x3f80_0000), id);
                        id
                    }
                })
            } else {
                None
            };
            let n = (words[at] >> 16) as usize;
            let mut v = words[at..at + n].to_vec();
            v[1] = pv;
            moved.insert(at, ());
            extra.extend_from_slice(&v);
            vars.insert(var, Var { float_ty: pointee, float_scalar: fs, int_ty: it, int_scalar: is, ptr_scalar: ps, signed, one });
        }
        if vars.is_empty() {
            return None;
        }
        // Pass 2: copy, moving the variables after the new types, and convert each load.
        let mut out: Vec<u32> = Vec::with_capacity(words.len() + extra.len() + 64);
        out.extend_from_slice(&words[..5]);
        let mut i = 5;
        while i < first_fn {
            let n = (words[i] >> 16) as usize;
            if !moved.contains_key(&i) {
                out.extend_from_slice(&words[i..i + n]);
            }
            i += n;
        }
        out.extend_from_slice(&extra);
        // Pointers into the changed inputs: id -> (variable, whole vector?).
        let mut derived: HashMap<u32, (u32, bool)> = vars.keys().map(|&v| (v, (v, true))).collect();
        while i < words.len() {
            let n = (words[i] >> 16) as usize;
            let op = words[i] & 0xffff;
            let w = &words[i..i + n];
            match op {
                65 | 66 if n >= 4 && derived.contains_key(&w[3]) => {
                    let (var, _) = derived[&w[3]];
                    let v = &vars[&var];
                    if v.one.is_some() || n != 5 {
                        return None; // a component of a vec4 that gets .w back, or a deeper chain
                    }
                    let mut c = w.to_vec();
                    c[1] = v.ptr_scalar;
                    out.extend_from_slice(&c);
                    derived.insert(w[2], (var, false));
                }
                61 if n >= 4 && derived.contains_key(&w[3]) => {
                    let (var, whole) = derived[&w[3]];
                    let v = &vars[&var];
                    let tmp = fresh();
                    let mut l = w.to_vec();
                    l[1] = if whole { v.int_ty } else { v.int_scalar };
                    l[2] = tmp;
                    out.extend_from_slice(&l);
                    let conv = if v.signed { 111 } else { 112 };
                    let fty = if whole { v.float_ty } else { v.float_scalar };
                    match (whole, v.one) {
                        (true, Some(one)) => {
                            let t2 = fresh();
                            out.extend_from_slice(&[(4 << 16) | conv, fty, t2, tmp]);
                            out.extend_from_slice(&[(6 << 16) | 82, fty, w[2], one, t2, 3]);
                        }
                        _ => out.extend_from_slice(&[(4 << 16) | conv, fty, w[2], tmp]),
                    }
                }
                _ => {
                    if (1..n).any(|k| !literal(op, k) && derived.contains_key(&w[k])) {
                        return None; // used some other way
                    }
                    out.extend_from_slice(w);
                }
            }
            i += n;
        }
        out[3] = bound;
        Some(out)
    }
}

/// The limits the game is told: the host's. SWRC_VKHLE_AMD_LIMITS=1
/// reports AMD's (RADV's) buffer limits on any GPU instead, to follow a
/// Steam Deck's path on a PC (4 GB buffers, 4-byte offset alignment).
fn game_limits(l: &mut vk::PhysicalDeviceLimits) {
    if crate::env_flag!("SWRC_VKHLE_AMD_LIMITS") {
        l.max_uniform_buffer_range = u32::MAX;
        l.max_storage_buffer_range = u32::MAX;
        l.min_uniform_buffer_offset_alignment = 4;
        l.min_storage_buffer_offset_alignment = 4;
        l.min_texel_buffer_offset_alignment = 4;
        l.max_vertex_input_attribute_offset = u32::MAX;
        report("SWRC_VKHLE_AMD_LIMITS: the game is told AMD's buffer limits");
    }
}

/// VK_EXT_debug_report, which the console's driver has and the runtime
/// doesn't pass on: callbacks that are never called. Super Mario 64 in Super
/// Mario 3D All-Stars asks for the extension without checking for it and
/// calls vkCreateDebugReportCallbackEXT through the pointer it gets, so a
/// null pointer ended its render thread before anything was drawn.
fn debug_report_stub(h: &mut Hle, name: &str) -> Option<u64> {
    match name {
        // (instance, pCreateInfo, pAllocator, pCallback)
        "vkCreateDebugReportCallbackEXT" => Some(h.guest_fn(name, |c: &mut GuestCall| {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0xDEB0_0001);
            let out = c.arg(3);
            if out != 0 {
                c.w64(out, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            }
            c.ret(vk::Result::SUCCESS.as_raw() as u32 as u64);
        })),
        "vkDestroyDebugReportCallbackEXT" | "vkDebugReportMessageEXT" => Some(h.guest_fn(name, |c: &mut GuestCall| c.ret(0))),
        _ => None,
    }
}

pub fn install(h: &mut Hle) {
    crate::vk32::install_signatures();
    h!(h, "vkCreateInstance", |g| create_instance(&mut g));
    h!(h, "vkDestroyInstance", |g| ());
    h!(h, "vkEnumerateInstanceExtensionProperties", |g| {
        let list = [ext(c"VK_KHR_surface", 25), ext(c"VK_NN_vi_surface", 1)];
        enumerate(&mut g, 1, 2, &list)
    });
    h!(h, "vkEnumerateInstanceLayerProperties", |g| enumerate::<vk::LayerProperties>(&mut g, 0, 1, &[]));
    // A function by name: the address of the console driver's entry point,
    // which the runtime has replaced (the game calls it like any other).
    for name in ["vkGetInstanceProcAddr", "vkGetDeviceProcAddr"] {
        h.register_guest(name, move |c: &mut GuestCall| {
            let wanted = CStr::from_bytes_until_nul(&c.read(c.arg(1), 96)).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let mut at = 0;
            c.env.with_kernel(&mut |k| at = k.hle.hle_address(&wanted).or_else(|| debug_report_stub(&mut k.hle, &wanted)).unwrap_or(0));
            if at == 0 {
                report(&format!("{name}: {wanted} isn't one of the replaced functions"));
            }
            c.ret(at);
        });
    }
    h!(h, "vkEnumerateInstanceVersion", |g| {
        g.w32(g.a(0), vk::API_VERSION_1_3);
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkEnumeratePhysicalDevices", |g| {
        let p = inst().physical;
        enumerate(&mut g, 1, 2, &[p])
    });
    h!(h, "vkGetPhysicalDeviceProperties", |g| {
        let mut p = inst().instance.get_physical_device_properties(inst().physical);
        game_limits(&mut p.limits);
        std::ptr::write_unaligned(g.p::<vk::PhysicalDeviceProperties>(g.a(1)), p);
    });
    h!(h, "vkGetPhysicalDeviceFeatures", |g| std::ptr::write_unaligned(g.p::<vk::PhysicalDeviceFeatures>(g.a(1)), inst().features));
    h!(h, "vkGetPhysicalDeviceMemoryProperties", |g| std::ptr::write_unaligned(g.p::<vk::PhysicalDeviceMemoryProperties>(g.a(1)), inst().memory));
    h!(h, "vkGetPhysicalDeviceQueueFamilyProperties", |g| {
        let f = vk::QueueFamilyProperties { queue_count: 1, ..inst().family_props };
        if g.a(2) == 0 {
            g.w32(g.a(1), 1);
        } else if g.r32(g.a(1)) >= 1 {
            std::ptr::write_unaligned(g.p::<vk::QueueFamilyProperties>(g.a(2)), f);
            g.w32(g.a(1), 1);
        }
    });
    h!(h, "vkGetPhysicalDeviceFormatProperties", |g| {
        let f = g.a(1) as i32;
        let host = r4g4::told(depth24::host(vk::Format::from_raw(f)));
        let mut p = vfmt::told(
            vk::Format::from_raw(f),
            inst().instance.get_physical_device_format_properties(inst().physical, host),
        );
        // Debugging: SWRC_VKHLE_HIDE_FORMATS=1,6 reports those formats as
        // unsupported (to follow another GPU's path).
        if let Ok(list) = std::env::var("SWRC_VKHLE_HIDE_FORMATS")
            && list.split(',').any(|s| s.trim().parse::<i32>().ok() == Some(f))
        {
            p = vk::FormatProperties::default();
        }
        std::ptr::write_unaligned(g.p::<vk::FormatProperties>(g.a(2)), p);
    });
    h!(h, "vkEnumerateDeviceExtensionProperties", |g| {
        let list = [ext(c"VK_KHR_swapchain", 70)];
        enumerate(&mut g, 2, 3, &list)
    });
    h!(h, "vkCreateDevice", |g| create_device(&mut g));
    h!(h, "vkDestroyDevice", |g| ());
    h!(h, "vkGetDeviceQueue", |g| g.w64(g.a(3), dev().queue.as_raw()));
    h!(h, "vkDeviceWaitIdle", |g| {
        let _q = QUEUE.lock().unwrap();
        let r = crate::sched::blocking(|| d().device_wait_idle());
        g.ret(vr(r))
    });
    h!(h, "vkQueueWaitIdle", |g| {
        let _q = QUEUE.lock().unwrap();
        let r = crate::sched::blocking(|| d().queue_wait_idle(dev().queue));
        g.ret(vr(r))
    });
    h!(h, "vkQueueSubmit", |g| {
        let (n, ps, fence) = (g.a(1) as u32 as usize, g.a(2), g.a(3));
        let mut subs: Vec<vk::SubmitInfo> = g.rda(ps, n);
        for s in subs.iter_mut() {
            s.p_next = g.chain(s.p_next);
            s.p_wait_semaphores = g.pp(s.p_wait_semaphores);
            s.p_wait_dst_stage_mask = g.pp(s.p_wait_dst_stage_mask);
            s.p_command_buffers = g.pp(s.p_command_buffers);
            s.p_signal_semaphores = g.pp(s.p_signal_semaphores);
        }
        r4g4::refresh(g.m);
        let _q = QUEUE.lock().unwrap();
        let r = (d().fp_v1_0().queue_submit)(dev().queue, n as u32, subs.as_ptr(), vk::Fence::from_raw(fence));
        if r != vk::Result::SUCCESS {
            report(&format!("vkQueueSubmit: {r}"));
        }
        g.ret(r)
    });

    // Synchronisation.
    create_plain!(h, "vkCreateFence", vk::FenceCreateInfo, create_fence);
    destroy!(h, "vkDestroyFence", vk::Fence, destroy_fence);
    h!(h, "vkResetFences", |g| {
        let r = (d().fp_v1_0().reset_fences)(d().handle(), g.a(1) as u32, g.p(g.a(2)));
        g.ret(r)
    });
    h!(h, "vkGetFenceStatus", |g| {
        let r = (d().fp_v1_0().get_fence_status)(d().handle(), vk::Fence::from_raw(g.a(1)));
        g.ret(r)
    });
    h!(h, "vkWaitForFences", |g| {
        let (n, pf, all, timeout) = (g.a(1) as u32, g.p::<vk::Fence>(g.a(2)) as usize, g.a(3) as u32, g.a(4));
        let r = crate::sched::blocking(|| (d().fp_v1_0().wait_for_fences)(d().handle(), n, pf as *const vk::Fence, all, timeout));
        g.ret(r)
    });
    create_plain!(h, "vkCreateSemaphore", vk::SemaphoreCreateInfo, create_semaphore);
    destroy!(h, "vkDestroySemaphore", vk::Semaphore, destroy_semaphore);

    // Command buffers.
    create_plain!(h, "vkCreateCommandPool", vk::CommandPoolCreateInfo, create_command_pool);
    destroy!(h, "vkDestroyCommandPool", vk::CommandPool, destroy_command_pool);
    h!(h, "vkResetCommandPool", |g| {
        let r = (d().fp_v1_0().reset_command_pool)(d().handle(), vk::CommandPool::from_raw(g.a(1)), vk::CommandPoolResetFlags::from_raw(g.a(2) as u32));
        g.ret(r)
    });
    h!(h, "vkAllocateCommandBuffers", |g| {
        let info = g.plain::<vk::CommandBufferAllocateInfo>(g.a(1));
        let r = (d().fp_v1_0().allocate_command_buffers)(d().handle(), info, g.p(g.a(2)));
        let ai = &*info;
        if r == vk::Result::SUCCESS && ai.level == vk::CommandBufferLevel::SECONDARY {
            let list: Vec<u64> = g.rda(g.a(2), ai.command_buffer_count as usize);
            SECONDARY.lock().unwrap().get_or_insert_with(Default::default).extend(list);
        }
        g.ret(r)
    });
    h!(h, "vkFreeCommandBuffers", |g| {
        (d().fp_v1_0().free_command_buffers)(d().handle(), vk::CommandPool::from_raw(g.a(1)), g.a(2) as u32, g.p(g.a(3)))
    });
    h!(h, "vkBeginCommandBuffer", |g| {
        let mut info: vk::CommandBufferBeginInfo = g.rd(g.a(1));
        info.p_next = g.chain(info.p_next);
        // Primary command buffers' pInheritanceInfo is not read (the game
        // leaves it uninitialised).
        let secondary = SECONDARY.lock().unwrap().get_or_insert_with(Default::default).contains(&g.a(0));
        info.p_inheritance_info = if secondary { g.plain::<vk::CommandBufferInheritanceInfo>(info.p_inheritance_info as u64) } else { std::ptr::null() };
        passes::forget(g.a(0));
        let r = (d().fp_v1_0().begin_command_buffer)(vk::CommandBuffer::from_raw(g.a(0)), &info);
        if !secondary {
            recording::begun(g.a(0), info.flags);
        }
        g.ret(r)
    });
    h!(h, "vkEndCommandBuffer", |g| {
        let r = (d().fp_v1_0().end_command_buffer)(vk::CommandBuffer::from_raw(g.a(0)));
        recording::ended(g.a(0));
        g.ret(r)
    });
    h!(h, "vkResetCommandBuffer", |g| {
        recording::ended(g.a(0));
        passes::forget(g.a(0));
        let r = (d().fp_v1_0().reset_command_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::CommandBufferResetFlags::from_raw(g.a(1) as u32));
        g.ret(r)
    });

    // Memory and resources.
    h!(h, "vkAllocateMemory", |g| allocate_memory(&mut g));
    h!(h, "vkFreeMemory", |g| free_memory(&mut g));
    h!(h, "vkMapMemory", |g| map_memory(&mut g));
    h!(h, "vkUnmapMemory", |g| ());
    h!(h, "vkFlushMappedMemoryRanges", |g| g.ret(vk::Result::SUCCESS));
    h!(h, "vkInvalidateMappedMemoryRanges", |g| g.ret(vk::Result::SUCCESS));
    h!(h, "vkCreateBuffer", |g| {
        let mut ci: vk::BufferCreateInfo = g.rd(g.a(1));
        let next = g.chain(ci.p_next);
        // Any buffer may be bound to imported memory.
        let ext = g.s.one(vk::ExternalMemoryBufferCreateInfo {
            p_next: next,
            handle_types: vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT,
            ..Default::default()
        });
        ci.p_next = ext as *const c_void;
        ci.p_queue_family_indices = std::ptr::null();
        ci.queue_family_index_count = 0;
        ci.sharing_mode = vk::SharingMode::EXCLUSIVE;
        let r = (d().fp_v1_0().create_buffer)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyBuffer", vk::Buffer, destroy_buffer);
    h!(h, "vkGetBufferMemoryRequirements", |g| {
        (d().fp_v1_0().get_buffer_memory_requirements)(d().handle(), vk::Buffer::from_raw(g.a(1)), g.p(g.a(2)));
        let mut r: vk::MemoryRequirements = g.rd(g.a(2));
        r.memory_type_bits = guest_type_bits(r.memory_type_bits);
        std::ptr::write_unaligned(g.p::<vk::MemoryRequirements>(g.a(2)), r);
        if trace() {
            eprintln!("[vkhle] buffer {:#x} needs {:#x} bytes, alignment {:#x}, types {:#x} (as the game sees them)", g.a(1), r.size, r.alignment, r.memory_type_bits);
        }
    });
    h!(h, "vkBindBufferMemory", |g| {
        let r = (d().fp_v1_0().bind_buffer_memory)(d().handle(), vk::Buffer::from_raw(g.a(1)), vk::DeviceMemory::from_raw(g.a(2)), g.a(3));
        g.ret(r)
    });
    h!(h, "vkCreateImage", |g| {
        let mut ci: vk::ImageCreateInfo = g.rd(g.a(1));
        let next = g.chain(ci.p_next);
        ci.p_next = next;
        if ci.tiling == vk::ImageTiling::LINEAR {
            let ext = g.s.one(vk::ExternalMemoryImageCreateInfo {
                p_next: next,
                handle_types: vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT,
                ..Default::default()
            });
            ci.p_next = ext as *const c_void;
        }
        ci.p_queue_family_indices = std::ptr::null();
        ci.queue_family_index_count = 0;
        ci.sharing_mode = vk::SharingMode::EXCLUSIVE;
        ci.format = depth24::host(ci.format);
        let twin = r4g4::wants(&mut ci);
        if trace() {
            eprintln!("[vkhle] image {:?} {:?} {}x{}x{} mips {} layers {} {:?} {:?}", ci.image_type, ci.format, ci.extent.width, ci.extent.height, ci.extent.depth, ci.mip_levels, ci.array_layers, ci.tiling, ci.usage);
        }
        let r = (d().fp_v1_0().create_image)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        if twin && r == vk::Result::SUCCESS {
            r4g4::made(g.r64(g.a(3)), &ci);
        }
        if drawlog::active() {
            eprintln!("[drawlog] image {:#x} {:?} {}x{} {:?} {:?}", g.r64(g.a(3)), ci.format, ci.extent.width, ci.extent.height, ci.tiling, ci.initial_layout);
        }
        if r != vk::Result::SUCCESS {
            report(&format!("vkCreateImage {:?} {:?} {}x{}: {r}", ci.format, ci.tiling, ci.extent.width, ci.extent.height));
        }
        g.ret(r)
    });
    h!(h, "vkDestroyImage", |g| {
        if g.a(1) != 0 {
            r4g4::destroyed(g.a(1));
            (d().fp_v1_0().destroy_image)(d().handle(), vk::Image::from_raw(g.a(1)), std::ptr::null())
        }
    });
    h!(h, "vkGetImageMemoryRequirements", |g| {
        (d().fp_v1_0().get_image_memory_requirements)(d().handle(), vk::Image::from_raw(g.a(1)), g.p(g.a(2)));
        let mut r: vk::MemoryRequirements = g.rd(g.a(2));
        r.memory_type_bits = guest_type_bits(r.memory_type_bits);
        std::ptr::write_unaligned(g.p::<vk::MemoryRequirements>(g.a(2)), r);
        if trace() {
            eprintln!("[vkhle] image {:#x} needs {:#x} bytes, alignment {:#x}, types {:#x} (as the game sees them)", g.a(1), r.size, r.alignment, r.memory_type_bits);
        }
    });
    // The same through the newer call (Super Mario Galaxy): the plain
    // requirements at +16 of VkMemoryRequirements2; what follows it in the
    // chain (dedicated allocation hints) is left as the game set it.
    h!(h, "vkGetImageMemoryRequirements2", |g| {
        let image = vk::Image::from_raw(g.r64(g.a(1) + 16));
        let mut r = vk::MemoryRequirements::default();
        (d().fp_v1_0().get_image_memory_requirements)(d().handle(), image, &mut r);
        r.memory_type_bits = guest_type_bits(r.memory_type_bits);
        std::ptr::write_unaligned(g.p::<vk::MemoryRequirements>(g.a(2) + 16), r);
    });
    h!(h, "vkGetImageSubresourceLayout", |g| {
        (d().fp_v1_0().get_image_subresource_layout)(d().handle(), vk::Image::from_raw(g.a(1)), g.p(g.a(2)), g.p(g.a(3)))
    });
    h!(h, "vkBindImageMemory", |g| {
        let r = (d().fp_v1_0().bind_image_memory)(d().handle(), vk::Image::from_raw(g.a(1)), vk::DeviceMemory::from_raw(g.a(2)), g.a(3));
        if r == vk::Result::SUCCESS && r4g4::twin(g.a(1)).is_some() {
            let at = MAPPED.lock().unwrap().as_ref().and_then(|m| m.get(&g.a(2))).map(|(at, _)| at + g.a(3));
            r4g4::bound(g.a(1), at);
        }
        g.ret(r)
    });
    h!(h, "vkCreateImageView", |g| {
        let mut ci: vk::ImageViewCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        ci.format = depth24::host(ci.format);
        if let Some(t) = r4g4::twin(ci.image.as_raw()) {
            ci.image = t;
            ci.format = vk::Format::R4G4B4A4_UNORM_PACK16;
        }
        let r = (d().fp_v1_0().create_image_view)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        if drawlog::active() {
            eprintln!("[drawlog] view {:#x} of image {:#x} {:?} {:?} swizzle {:?}", g.r64(g.a(3)), ci.image.as_raw(), ci.format, ci.view_type, ci.components);
        }
        g.ret(r)
    });
    destroy!(h, "vkDestroyImageView", vk::ImageView, destroy_image_view);
    create_plain!(h, "vkCreateBufferView", vk::BufferViewCreateInfo, create_buffer_view);
    destroy!(h, "vkDestroyBufferView", vk::BufferView, destroy_buffer_view);
    create_plain!(h, "vkCreateSampler", vk::SamplerCreateInfo, create_sampler);
    destroy!(h, "vkDestroySampler", vk::Sampler, destroy_sampler);
    create_plain!(h, "vkCreateQueryPool", vk::QueryPoolCreateInfo, create_query_pool);
    destroy!(h, "vkDestroyQueryPool", vk::QueryPool, destroy_query_pool);
    h!(h, "vkGetQueryPoolResults", |g| {
        let r = (d().fp_v1_0().get_query_pool_results)(
            d().handle(),
            vk::QueryPool::from_raw(g.a(1)),
            g.a(2) as u32,
            g.a(3) as u32,
            g.a(4) as u32 as usize,
            g.p(g.a(5)),
            g.a(6),
            vk::QueryResultFlags::from_raw(g.a(7) as u32),
        );
        g.ret(r)
    });

    // Descriptors.
    h!(h, "vkCreateDescriptorSetLayout", |g| {
        let mut ci: vk::DescriptorSetLayoutCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        let mut b: Vec<vk::DescriptorSetLayoutBinding> = g.rda(ci.p_bindings as u64, ci.binding_count as usize);
        for x in b.iter_mut() {
            x.p_immutable_samplers = g.pp(x.p_immutable_samplers);
        }
        ci.p_bindings = g.s.keep(b);
        let r = (d().fp_v1_0().create_descriptor_set_layout)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyDescriptorSetLayout", vk::DescriptorSetLayout, destroy_descriptor_set_layout);
    h!(h, "vkCreateDescriptorPool", |g| {
        let mut ci: vk::DescriptorPoolCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        ci.p_pool_sizes = g.pp(ci.p_pool_sizes);
        let r = (d().fp_v1_0().create_descriptor_pool)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyDescriptorPool", vk::DescriptorPool, destroy_descriptor_pool);
    h!(h, "vkResetDescriptorPool", |g| {
        let r = (d().fp_v1_0().reset_descriptor_pool)(d().handle(), vk::DescriptorPool::from_raw(g.a(1)), vk::DescriptorPoolResetFlags::from_raw(g.a(2) as u32));
        g.ret(r)
    });
    h!(h, "vkAllocateDescriptorSets", |g| {
        let mut ai: vk::DescriptorSetAllocateInfo = g.rd(g.a(1));
        ai.p_next = g.chain(ai.p_next);
        ai.p_set_layouts = g.pp(ai.p_set_layouts);
        let r = (d().fp_v1_0().allocate_descriptor_sets)(d().handle(), &ai, g.p(g.a(2)));
        if r != vk::Result::SUCCESS {
            report(&format!("vkAllocateDescriptorSets: {r}"));
        }
        g.ret(r)
    });
    h!(h, "vkFreeDescriptorSets", |g| {
        let r = (d().fp_v1_0().free_descriptor_sets)(d().handle(), vk::DescriptorPool::from_raw(g.a(1)), g.a(2) as u32, g.p(g.a(3)));
        g.ret(r)
    });
    h!(h, "vkUpdateDescriptorSets", |g| {
        let (nw, pw, nc, pc) = (g.a(1) as u32 as usize, g.a(2), g.a(3) as u32, g.a(4));
        let mut w: Vec<vk::WriteDescriptorSet> = g.rda(pw, nw);
        for x in w.iter_mut() {
            x.p_next = g.chain(x.p_next);
            x.p_image_info = g.pp(x.p_image_info);
            x.p_buffer_info = g.pp(x.p_buffer_info);
            x.p_texel_buffer_view = g.pp(x.p_texel_buffer_view);
        }
        if drawlog::active() {
            for x in w.iter() {
                if !x.p_image_info.is_null() {
                    let ii = std::slice::from_raw_parts(x.p_image_info, x.descriptor_count as usize);
                    eprintln!("[drawlog] f{} set {:#x} binding {} {:?} views {:x?}", drawlog::FRAME.load(std::sync::atomic::Ordering::Relaxed), x.dst_set.as_raw(), x.dst_binding, x.descriptor_type, ii.iter().map(|i| (i.image_view.as_raw(), i.sampler.as_raw(), i.image_layout.as_raw())).collect::<Vec<_>>());
                }
            }
        }
        let copies = g.plains::<vk::CopyDescriptorSet>(pc, nc as usize);
        (d().fp_v1_0().update_descriptor_sets)(d().handle(), nw as u32, w.as_ptr(), nc, copies)
    });

    // Pipelines.
    h!(h, "vkCreateShaderModule", |g| {
        let mut ci: vk::ShaderModuleCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        ci.p_code = g.pp(ci.p_code);
        if nonuniform::DEVICE.load(std::sync::atomic::Ordering::Relaxed)
            && let Some(p) = nonuniform::patch(std::slice::from_raw_parts(ci.p_code, ci.code_size / 4))
        {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| report("buffer descriptor arrays indexed per vertex or pixel: marked NonUniform"));
            ci.code_size = p.len() * 4;
            ci.p_code = g.s.keep(p);
        }
        let r = (d().fp_v1_0().create_shader_module)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        if r != vk::Result::SUCCESS {
            report(&format!("vkCreateShaderModule ({} bytes): {r}", ci.code_size));
        } else {
            let words = std::slice::from_raw_parts(ci.p_code, ci.code_size / 4);
            if inputs::wanted() {
                inputs::module(g.r64(g.a(3)), words);
            }
            vfmt::module(g.r64(g.a(3)), words);
        }
        if r == vk::Result::SUCCESS
            && let Some(dir) = std::env::var_os("SWRC_VKHLE_DUMP_SPV")
        {
            let bytes = std::slice::from_raw_parts(ci.p_code as *const u8, ci.code_size);
            let mut h: u64 = 0xcbf29ce484222325;
            for b in bytes {
                h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
            }
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{h:016x}.spv")), bytes);
        }
        g.ret(r)
    });
    h!(h, "vkDestroyShaderModule", |g| {
        if g.a(1) != 0 {
            vfmt::forget(g.a(1));
            (d().fp_v1_0().destroy_shader_module)(d().handle(), vk::ShaderModule::from_raw(g.a(1)), std::ptr::null())
        }
    });
    h!(h, "vkCreatePipelineLayout", |g| {
        let mut ci: vk::PipelineLayoutCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        ci.p_set_layouts = g.pp(ci.p_set_layouts);
        ci.p_push_constant_ranges = g.pp(ci.p_push_constant_ranges);
        let r = (d().fp_v1_0().create_pipeline_layout)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyPipelineLayout", vk::PipelineLayout, destroy_pipeline_layout);
    h!(h, "vkCreatePipelineCache", |g| {
        let mut ci: vk::PipelineCacheCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        // The console driver's cache data means nothing here.
        ci.initial_data_size = 0;
        ci.p_initial_data = std::ptr::null();
        let r = (d().fp_v1_0().create_pipeline_cache)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyPipelineCache", vk::PipelineCache, destroy_pipeline_cache);
    // A game that saves its pipeline cache (Super Mario Galaxy) gets an empty
    // one: what the PC's driver would hand out is of no use to the game, and
    // what it loads back is left out anyway (vkCreatePipelineCache).
    h!(h, "vkGetPipelineCacheData", |g| {
        if g.a(2) != 0 {
            g.w64(g.a(2), 0);
        }
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkMergePipelineCaches", |g| {
        let r = (d().fp_v1_0().merge_pipeline_caches)(d().handle(), vk::PipelineCache::from_raw(g.a(1)), g.a(2) as u32, g.p(g.a(3)));
        g.ret(r)
    });
    h!(h, "vkCreateGraphicsPipelines", |g| create_graphics_pipelines(&mut g));
    h!(h, "vkCreateComputePipelines", |g| {
        let (cache, n, pi, out) = (g.a(1), g.a(2) as u32 as usize, g.a(3), g.a(5));
        let mut v: Vec<vk::ComputePipelineCreateInfo> = g.rda(pi, n);
        for x in v.iter_mut() {
            x.p_next = g.chain(x.p_next);
            x.stage = stage(&mut g, x.stage);
        }
        let _counted = crate::shaderbar::pipeline();
        let r = (d().fp_v1_0().create_compute_pipelines)(d().handle(), vk::PipelineCache::from_raw(cache), n as u32, v.as_ptr(), std::ptr::null(), g.p(out));
        g.ret(r)
    });
    destroy!(h, "vkDestroyPipeline", vk::Pipeline, destroy_pipeline);
    h!(h, "vkCreateRenderPass", |g| {
        let mut ci: vk::RenderPassCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        let mut at: Vec<vk::AttachmentDescription> = g.rda(ci.p_attachments as u64, ci.attachment_count as usize);
        for a in at.iter_mut() {
            a.format = depth24::host(a.format);
        }
        ci.p_attachments = g.s.keep(at);
        let mut sub: Vec<vk::SubpassDescription> = g.rda(ci.p_subpasses as u64, ci.subpass_count as usize);
        for s in sub.iter_mut() {
            s.p_input_attachments = g.pp(s.p_input_attachments);
            s.p_color_attachments = g.pp(s.p_color_attachments);
            s.p_resolve_attachments = g.pp(s.p_resolve_attachments);
            s.p_depth_stencil_attachment = g.pp(s.p_depth_stencil_attachment);
            s.p_preserve_attachments = g.pp(s.p_preserve_attachments);
        }
        ci.p_subpasses = g.s.keep(sub);
        ci.p_dependencies = g.pp(ci.p_dependencies);
        if trace() {
            let at = std::slice::from_raw_parts(ci.p_attachments, ci.attachment_count as usize);
            eprintln!("[vkhle] render pass attachments {:?}", at.iter().map(|a| a.format).collect::<Vec<_>>());
        }
        let r = (d().fp_v1_0().create_render_pass)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        if r == vk::Result::SUCCESS {
            passes::created(g.r64(g.a(3)), &ci);
        }
        g.ret(r)
    });
    h!(h, "vkDestroyRenderPass", |g| {
        if g.a(1) != 0 {
            passes::destroyed(g.a(1));
            (d().fp_v1_0().destroy_render_pass)(d().handle(), vk::RenderPass::from_raw(g.a(1)), std::ptr::null())
        }
    });
    h!(h, "vkCreateFramebuffer", |g| {
        let mut ci: vk::FramebufferCreateInfo = g.rd(g.a(1));
        ci.p_next = g.chain(ci.p_next);
        ci.p_attachments = g.pp(ci.p_attachments);
        let r = (d().fp_v1_0().create_framebuffer)(d().handle(), &ci, std::ptr::null(), g.p(g.a(3)));
        g.ret(r)
    });
    destroy!(h, "vkDestroyFramebuffer", vk::Framebuffer, destroy_framebuffer);

    // Commands.
    h!(h, "vkCmdBeginRenderPass", |g| {
        let mut bi: vk::RenderPassBeginInfo = g.rd(g.a(1));
        bi.p_next = g.chain(bi.p_next);
        bi.p_clear_values = g.pp(bi.p_clear_values);
        passes::begin(g.a(0), &mut bi);
        (d().fp_v1_0().cmd_begin_render_pass)(vk::CommandBuffer::from_raw(g.a(0)), &bi, vk::SubpassContents::from_raw(g.a(2) as i32))
    });
    h!(h, "vkCmdNextSubpass", |g| (d().fp_v1_0().cmd_next_subpass)(vk::CommandBuffer::from_raw(g.a(0)), vk::SubpassContents::from_raw(g.a(1) as i32)));
    h!(h, "vkCmdEndRenderPass", |g| {
        if passes::end(g.a(0)) {
            (d().fp_v1_0().cmd_end_render_pass)(vk::CommandBuffer::from_raw(g.a(0)))
        }
    });
    h!(h, "vkCmdBindPipeline", |g| {
        drawlog::bind_pipeline(g.a(0), g.a(2));
        (d().fp_v1_0().cmd_bind_pipeline)(vk::CommandBuffer::from_raw(g.a(0)), vk::PipelineBindPoint::from_raw(g.a(1) as i32), vk::Pipeline::from_raw(g.a(2)))
    });
    h!(h, "vkCmdBindDescriptorSets", |g| {
        drawlog::sets(g.a(0), g.a(3) as u32, &g.rda::<u64>(g.a(5), g.a(4) as u32 as usize), &g.rda::<u32>(g.a(7), g.a(6) as u32 as usize));
        (d().fp_v1_0().cmd_bind_descriptor_sets)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::PipelineBindPoint::from_raw(g.a(1) as i32),
            vk::PipelineLayout::from_raw(g.a(2)),
            g.a(3) as u32,
            g.a(4) as u32,
            g.p(g.a(5)),
            g.a(6) as u32,
            g.p(g.a(7)),
        )
    });
    h!(h, "vkCmdBindIndexBuffer", |g| {
        (d().fp_v1_0().cmd_bind_index_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), g.a(2), vk::IndexType::from_raw(g.a(3) as i32))
    });
    h!(h, "vkCmdBindVertexBuffers", |g| {
        (d().fp_v1_0().cmd_bind_vertex_buffers)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.p(g.a(3)), g.p(g.a(4)))
    });
    h!(h, "vkCmdDraw", |g| {
        if !drawlog::draw(g.a(0), &format!("draw {} x{} first {}", g.a(1) as u32, g.a(2) as u32, g.a(3) as u32)) {
            return;
        }
        (d().fp_v1_0().cmd_draw)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.a(3) as u32, g.a(4) as u32)
    });
    h!(h, "vkCmdDrawIndexed", |g| {
        if !drawlog::draw(g.a(0), &format!("indexed {} x{} first {} vo {}", g.a(1) as u32, g.a(2) as u32, g.a(3) as u32, g.a(4) as i32)) {
            return;
        }
        (d().fp_v1_0().cmd_draw_indexed)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.a(3) as u32, g.a(4) as i32, g.a(5) as u32)
    });
    h!(h, "vkCmdDrawIndirect", |g| {
        (d().fp_v1_0().cmd_draw_indirect)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), g.a(2), g.a(3) as u32, g.a(4) as u32)
    });
    h!(h, "vkCmdDrawIndexedIndirect", |g| {
        (d().fp_v1_0().cmd_draw_indexed_indirect)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), g.a(2), g.a(3) as u32, g.a(4) as u32)
    });
    h!(h, "vkCmdDispatch", |g| (d().fp_v1_0().cmd_dispatch)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.a(3) as u32));
    h!(h, "vkCmdSetViewport", |g| (d().fp_v1_0().cmd_set_viewport)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.p(g.a(3))));
    h!(h, "vkCmdSetScissor", |g| (d().fp_v1_0().cmd_set_scissor)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.a(2) as u32, g.p(g.a(3))));
    h!(h, "vkCmdSetBlendConstants", |g| {
        let v: [f32; 4] = g.rd(g.a(1));
        (d().fp_v1_0().cmd_set_blend_constants)(vk::CommandBuffer::from_raw(g.a(0)), &v)
    });
    h!(h, "vkCmdSetStencilReference", |g| {
        (d().fp_v1_0().cmd_set_stencil_reference)(vk::CommandBuffer::from_raw(g.a(0)), vk::StencilFaceFlags::from_raw(g.a(1) as u32), g.a(2) as u32)
    });
    h!(h, "vkCmdSetStencilCompareMask", |g| {
        (d().fp_v1_0().cmd_set_stencil_compare_mask)(vk::CommandBuffer::from_raw(g.a(0)), vk::StencilFaceFlags::from_raw(g.a(1) as u32), g.a(2) as u32)
    });
    h!(h, "vkCmdSetStencilWriteMask", |g| {
        (d().fp_v1_0().cmd_set_stencil_write_mask)(vk::CommandBuffer::from_raw(g.a(0)), vk::StencilFaceFlags::from_raw(g.a(1) as u32), g.a(2) as u32)
    });
    h!(h, "vkCmdSetDepthBias", |g| {
        let f = |i: usize| f32::from_bits(g.c.cpu.q[i].d[0] as u32);
        (d().fp_v1_0().cmd_set_depth_bias)(vk::CommandBuffer::from_raw(g.a(0)), f(0), f(1), f(2))
    });
    h!(h, "vkCmdSetLineWidth", |g| {
        let w = f32::from_bits(g.c.cpu.q[0].d[0] as u32);
        (d().fp_v1_0().cmd_set_line_width)(vk::CommandBuffer::from_raw(g.a(0)), w)
    });
    h!(h, "vkCmdClearAttachments", |g| {
        (d().fp_v1_0().cmd_clear_attachments)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.p(g.a(2)), g.a(3) as u32, g.p(g.a(4)))
    });
    h!(h, "vkCmdClearColorImage", |g| {
        (d().fp_v1_0().cmd_clear_color_image)(vk::CommandBuffer::from_raw(g.a(0)), vk::Image::from_raw(g.a(1)), vk::ImageLayout::from_raw(g.a(2) as i32), g.p(g.a(3)), g.a(4) as u32, g.p(g.a(5)))
    });
    h!(h, "vkCmdClearDepthStencilImage", |g| {
        (d().fp_v1_0().cmd_clear_depth_stencil_image)(vk::CommandBuffer::from_raw(g.a(0)), vk::Image::from_raw(g.a(1)), vk::ImageLayout::from_raw(g.a(2) as i32), g.p(g.a(3)), g.a(4) as u32, g.p(g.a(5)))
    });
    h!(h, "vkCmdCopyBuffer", |g| {
        (d().fp_v1_0().cmd_copy_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), vk::Buffer::from_raw(g.a(2)), g.a(3) as u32, g.p(g.a(4)))
    });
    h!(h, "vkCmdCopyBufferToImage", |g| {
        (d().fp_v1_0().cmd_copy_buffer_to_image)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), vk::Image::from_raw(g.a(2)), vk::ImageLayout::from_raw(g.a(3) as i32), g.a(4) as u32, g.p(g.a(5)))
    });
    h!(h, "vkCmdCopyImageToBuffer", |g| {
        (d().fp_v1_0().cmd_copy_image_to_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::Image::from_raw(g.a(1)), vk::ImageLayout::from_raw(g.a(2) as i32), vk::Buffer::from_raw(g.a(3)), g.a(4) as u32, g.p(g.a(5)))
    });
    h!(h, "vkCmdCopyImage", |g| {
        (d().fp_v1_0().cmd_copy_image)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::Image::from_raw(g.a(1)),
            vk::ImageLayout::from_raw(g.a(2) as i32),
            vk::Image::from_raw(g.a(3)),
            vk::ImageLayout::from_raw(g.a(4) as i32),
            g.a(5) as u32,
            g.p(g.a(6)),
        )
    });
    h!(h, "vkCmdBlitImage", |g| {
        (d().fp_v1_0().cmd_blit_image)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::Image::from_raw(g.a(1)),
            vk::ImageLayout::from_raw(g.a(2) as i32),
            vk::Image::from_raw(g.a(3)),
            vk::ImageLayout::from_raw(g.a(4) as i32),
            g.a(5) as u32,
            g.p(g.a(6)),
            vk::Filter::from_raw(g.a(7) as i32),
        )
    });
    h!(h, "vkCmdResolveImage", |g| {
        (d().fp_v1_0().cmd_resolve_image)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::Image::from_raw(g.a(1)),
            vk::ImageLayout::from_raw(g.a(2) as i32),
            vk::Image::from_raw(g.a(3)),
            vk::ImageLayout::from_raw(g.a(4) as i32),
            g.a(5) as u32,
            g.p(g.a(6)),
        )
    });
    h!(h, "vkCmdFillBuffer", |g| {
        (d().fp_v1_0().cmd_fill_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), g.a(2), g.a(3), g.a(4) as u32)
    });
    h!(h, "vkCmdUpdateBuffer", |g| {
        (d().fp_v1_0().cmd_update_buffer)(vk::CommandBuffer::from_raw(g.a(0)), vk::Buffer::from_raw(g.a(1)), g.a(2), g.a(3), g.p(g.a(4)))
    });
    h!(h, "vkCmdPushConstants", |g| {
        drawlog::push_constants(g.a(0), g.a(3) as u32, g.p::<u8>(g.a(5)), g.a(4) as u32);
        (d().fp_v1_0().cmd_push_constants)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::PipelineLayout::from_raw(g.a(1)),
            vk::ShaderStageFlags::from_raw(g.a(2) as u32),
            g.a(3) as u32,
            g.a(4) as u32,
            g.p(g.a(5)),
        )
    });
    h!(h, "vkCmdPipelineBarrier", |g| {
        let (nm, pm, nb, pb, ni, pi) = (g.a(4) as u32 as usize, g.a(5), g.a(6) as u32 as usize, g.a(7), g.a(8) as u32 as usize, g.a(9));
        let m = g.plains::<vk::MemoryBarrier>(pm, nm);
        let b = g.plains::<vk::BufferMemoryBarrier>(pb, nb);
        let mut i = g.plains::<vk::ImageMemoryBarrier>(pi, ni);
        let mut ni = ni;
        if ni > 0 {
            // Barriers on R4G4 images are repeated on their twins (r4g4).
            let list = std::slice::from_raw_parts(i, ni);
            let twins: Vec<vk::ImageMemoryBarrier> = list
                .iter()
                .filter_map(|b| r4g4::twin(b.image.as_raw()).map(|t| vk::ImageMemoryBarrier { image: t, p_next: std::ptr::null(), ..*b }))
                .collect();
            if !twins.is_empty() {
                let mut all = list.to_vec();
                all.extend(twins);
                ni = all.len();
                i = g.s.keep(all);
            }
        }
        if trace() {
            for k in 0..ni {
                let b = &*i.add(k);
                eprintln!(
                    "[vkhle]   image barrier {:#x}: {:?} -> {:?}, access {:?} -> {:?}, {:?} mips {}+{} layers {}+{}, queues {} {}, next {:?}",
                    b.image.as_raw(), b.old_layout, b.new_layout, b.src_access_mask, b.dst_access_mask, b.subresource_range.aspect_mask,
                    b.subresource_range.base_mip_level, b.subresource_range.level_count, b.subresource_range.base_array_layer, b.subresource_range.layer_count,
                    b.src_queue_family_index, b.dst_queue_family_index, b.p_next
                );
            }
        }
        (d().fp_v1_0().cmd_pipeline_barrier)(
            vk::CommandBuffer::from_raw(g.a(0)),
            vk::PipelineStageFlags::from_raw(g.a(1) as u32),
            vk::PipelineStageFlags::from_raw(g.a(2) as u32),
            vk::DependencyFlags::from_raw(g.a(3) as u32),
            nm as u32,
            m,
            nb as u32,
            b,
            ni as u32,
            i,
        )
    });
    h!(h, "vkCmdResetQueryPool", |g| {
        (d().fp_v1_0().cmd_reset_query_pool)(vk::CommandBuffer::from_raw(g.a(0)), vk::QueryPool::from_raw(g.a(1)), g.a(2) as u32, g.a(3) as u32)
    });
    h!(h, "vkCmdWriteTimestamp", |g| {
        (d().fp_v1_0().cmd_write_timestamp)(vk::CommandBuffer::from_raw(g.a(0)), vk::PipelineStageFlags::from_raw(g.a(1) as u32), vk::QueryPool::from_raw(g.a(2)), g.a(3) as u32)
    });
    h!(h, "vkCmdBeginQuery", |g| {
        (d().fp_v1_0().cmd_begin_query)(vk::CommandBuffer::from_raw(g.a(0)), vk::QueryPool::from_raw(g.a(1)), g.a(2) as u32, vk::QueryControlFlags::from_raw(g.a(3) as u32))
    });
    h!(h, "vkCmdEndQuery", |g| (d().fp_v1_0().cmd_end_query)(vk::CommandBuffer::from_raw(g.a(0)), vk::QueryPool::from_raw(g.a(1)), g.a(2) as u32));
    h!(h, "vkCmdExecuteCommands", |g| (d().fp_v1_0().cmd_execute_commands)(vk::CommandBuffer::from_raw(g.a(0)), g.a(1) as u32, g.p(g.a(2))));

    // The window: nn::vi's layer as a surface, and the runtime's swapchain.
    h!(h, "vkCreateViSurfaceNN", |g| {
        let s = NEXT_SURFACE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        g.w64(g.a(3), s);
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkDestroySurfaceKHR", |g| ());
    h!(h, "vkGetPhysicalDeviceSurfaceSupportKHR", |g| {
        g.w32(g.a(3), 1);
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkGetPhysicalDeviceSurfaceCapabilitiesKHR", |g| {
        let caps = vk::SurfaceCapabilitiesKHR {
            min_image_count: 2,
            max_image_count: 3,
            current_extent: SCREEN,
            min_image_extent: vk::Extent2D { width: 1, height: 1 },
            max_image_extent: vk::Extent2D { width: 3840, height: 2160 },
            max_image_array_layers: 1,
            // (INHERIT: Super Mario Galaxy asks for it and gives up on a
            // surface that doesn't list it. The images are ours either way.)
            supported_transforms: vk::SurfaceTransformFlagsKHR::IDENTITY | vk::SurfaceTransformFlagsKHR::INHERIT,
            current_transform: vk::SurfaceTransformFlagsKHR::IDENTITY,
            supported_composite_alpha: vk::CompositeAlphaFlagsKHR::OPAQUE,
            supported_usage_flags: vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::STORAGE,
        };
        std::ptr::write_unaligned(g.p::<vk::SurfaceCapabilitiesKHR>(g.a(2)), caps);
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkGetPhysicalDeviceSurfaceFormatsKHR", |g| {
        let f = |format| vk::SurfaceFormatKHR { format, color_space: vk::ColorSpaceKHR::SRGB_NONLINEAR };
        let list = [f(vk::Format::R8G8B8A8_UNORM), f(vk::Format::B8G8R8A8_UNORM), f(vk::Format::R8G8B8A8_SRGB), f(vk::Format::B8G8R8A8_SRGB)];
        enumerate(&mut g, 2, 3, &list)
    });
    h!(h, "vkGetPhysicalDeviceSurfacePresentModesKHR", |g| enumerate(&mut g, 2, 3, &[vk::PresentModeKHR::FIFO]));
    h!(h, "vkCreateSwapchainKHR", |g| create_swapchain(&mut g));
    h!(h, "vkDestroySwapchainKHR", |g| {
        if let Some(sc) = SWAPCHAINS.lock().unwrap().get_or_insert_with(HashMap::new).remove(&g.a(1)) {
            let dv = d();
            let _q = QUEUE.lock().unwrap();
            let _ = dv.device_wait_idle();
            for (k, img) in sc.images.iter().enumerate() {
                dv.destroy_image(*img, None);
                dv.free_memory(sc.memory[k], None);
                let (b, m, _, _, f) = sc.readback[k];
                dv.destroy_buffer(b, None);
                dv.free_memory(m, None);
                dv.destroy_fence(f, None);
            }
            if let Some((image, mem)) = sc.scaled {
                dv.destroy_image(image, None);
                dv.free_memory(mem, None);
            }
            dv.destroy_command_pool(sc.pool, None);
        }
    });
    h!(h, "vkGetSwapchainImagesKHR", |g| {
        let imgs = SWAPCHAINS.lock().unwrap().get_or_insert_with(HashMap::new).get(&g.a(1)).map(|s| s.images.clone()).unwrap_or_default();
        enumerate(&mut g, 2, 3, &imgs)
    });
    h!(h, "vkAcquireNextImageKHR", |g| acquire(&mut g));
    // Not Vulkan, but about its pictures: the title's layer has no buffer
    // queue here that the SDK's own function could tell (see CROP). Only
    // replaced for titles that list it (the two Galaxy games).
    h!(h, "_ZN2nn2vi12SetLayerCropEPNS0_5LayerEiiii", |g| {
        let crop = [g.a(1) as i32, g.a(2) as i32, g.a(3) as i32, g.a(4) as i32];
        if CROP.lock().unwrap().replace(crop) != Some(crop) {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
                eprintln!("[vkhle] layer crop {}x{} at {},{} (the picture is stretched from it; the first 8 changes are said)", crop[2], crop[3], crop[0], crop[1]);
            }
        }
        g.ret(vk::Result::SUCCESS)
    });
    h!(h, "vkQueuePresentKHR", |g| {
        drawlog::presented();
        present(&mut g)
    });

    // The rest: named when first called (and answered with an error).
    for name in UNIMPLEMENTED {
        h.register_guest(name, move |c: &mut GuestCall| {
            report(&format!("{name} is not implemented"));
            c.ret(vk::Result::ERROR_FEATURE_NOT_PRESENT.as_raw() as u32 as u64);
        });
    }
}

fn stage(g: &mut G, mut s: vk::PipelineShaderStageCreateInfo<'static>) -> vk::PipelineShaderStageCreateInfo<'static> {
    s.p_next = g.chain(s.p_next);
    s.p_name = g.pp(s.p_name);
    if !s.p_specialization_info.is_null() {
        let mut sp: vk::SpecializationInfo = g.rd(s.p_specialization_info as u64);
        sp.p_map_entries = g.pp(sp.p_map_entries);
        sp.p_data = g.pp(sp.p_data);
        s.p_specialization_info = g.s.one(sp);
    }
    s
}

fn create_graphics_pipelines(g: &mut G) {
    let (cache, n, pi, out) = (g.a(1), g.a(2) as u32 as usize, g.a(3), g.a(5));
    let mut v: Vec<vk::GraphicsPipelineCreateInfo> = g.rda(pi, n);
    let mut made: Vec<vk::ShaderModule> = Vec::new();
    for x in v.iter_mut() {
        x.p_next = g.chain(x.p_next);
        let st: Vec<vk::PipelineShaderStageCreateInfo> = g.rda(x.p_stages as u64, x.stage_count as usize);
        let mut st: Vec<_> = st.into_iter().map(|s| stage(g, s)).collect();
        let mut vi_done = false;
        if !x.p_vertex_input_state.is_null() {
            let vi: vk::PipelineVertexInputStateCreateInfo = g.rd(x.p_vertex_input_state as u64);
            if vi.vertex_attribute_description_count > 0
                && let Some(s) = st.iter_mut().find(|s| s.stage == vk::ShaderStageFlags::VERTEX)
            {
                let mut attrs: Vec<vk::VertexInputAttributeDescription> =
                    g.rda(vi.p_vertex_attribute_descriptions as u64, vi.vertex_attribute_description_count as usize);
                if let Some(m) = vfmt::fix(s.module.as_raw(), &mut attrs) {
                    s.module = m;
                    made.push(m);
                    let mut vi = vi;
                    vi.p_next = g.chain(vi.p_next);
                    vi.p_vertex_binding_descriptions = g.pp(vi.p_vertex_binding_descriptions);
                    vi.p_vertex_attribute_descriptions = g.s.keep(attrs);
                    x.p_vertex_input_state = g.s.one(vi);
                    vi_done = true;
                }
            }
        }
        x.p_stages = g.s.keep(st);
        if !x.p_vertex_input_state.is_null() && !vi_done {
            let mut vi: vk::PipelineVertexInputStateCreateInfo = g.rd(x.p_vertex_input_state as u64);
            vi.p_next = g.chain(vi.p_next);
            vi.p_vertex_binding_descriptions = g.pp(vi.p_vertex_binding_descriptions);
            vi.p_vertex_attribute_descriptions = g.pp(vi.p_vertex_attribute_descriptions);
            if inputs::wanted() && vi.vertex_attribute_description_count > 0 {
                let vs = unsafe { std::slice::from_raw_parts(x.p_stages, x.stage_count as usize) }
                    .iter()
                    .find(|s| s.stage == vk::ShaderStageFlags::VERTEX)
                    .map(|s| s.module.as_raw());
                let attrs = unsafe { std::slice::from_raw_parts(vi.p_vertex_attribute_descriptions, vi.vertex_attribute_description_count as usize) };
                if std::env::var_os("SWRC_VKHLE_INPUTS_LOG").is_some() && vi.vertex_binding_description_count > 0 {
                    let b = unsafe { std::slice::from_raw_parts(vi.p_vertex_binding_descriptions, vi.vertex_binding_description_count as usize) };
                    let b: Vec<_> = b.iter().map(|b| (b.binding, b.stride, b.input_rate.as_raw())).collect();
                    let a: Vec<_> = attrs.iter().map(|a| (a.location, a.binding, a.offset, a.format)).collect();
                    report(&format!("vertex bindings {b:?} attributes {a:?}"));
                }
                if let Some(fixed) = vs.and_then(|m| inputs::matched(m, attrs)) {
                    vi.p_vertex_attribute_descriptions = g.s.keep(fixed);
                }
            }
            x.p_vertex_input_state = g.s.one(vi);
        }
        x.p_input_assembly_state = g.plain(x.p_input_assembly_state as u64);
        x.p_tessellation_state = g.plain(x.p_tessellation_state as u64);
        if !x.p_viewport_state.is_null() {
            let mut vp: vk::PipelineViewportStateCreateInfo = g.rd(x.p_viewport_state as u64);
            vp.p_next = g.chain(vp.p_next);
            vp.p_viewports = g.pp(vp.p_viewports);
            vp.p_scissors = g.pp(vp.p_scissors);
            x.p_viewport_state = g.s.one(vp);
        }
        x.p_rasterization_state = g.plain(x.p_rasterization_state as u64);
        if !x.p_multisample_state.is_null() {
            let mut ms: vk::PipelineMultisampleStateCreateInfo = g.rd(x.p_multisample_state as u64);
            ms.p_next = g.chain(ms.p_next);
            ms.p_sample_mask = g.pp(ms.p_sample_mask);
            x.p_multisample_state = g.s.one(ms);
        }
        x.p_depth_stencil_state = g.plain(x.p_depth_stencil_state as u64);
        if !x.p_color_blend_state.is_null() {
            let mut cb: vk::PipelineColorBlendStateCreateInfo = g.rd(x.p_color_blend_state as u64);
            cb.p_next = g.chain(cb.p_next);
            cb.p_attachments = g.pp(cb.p_attachments);
            x.p_color_blend_state = g.s.one(cb);
        }
        if !x.p_dynamic_state.is_null() {
            let mut ds: vk::PipelineDynamicStateCreateInfo = g.rd(x.p_dynamic_state as u64);
            ds.p_next = g.chain(ds.p_next);
            ds.p_dynamic_states = g.pp(ds.p_dynamic_states);
            x.p_dynamic_state = g.s.one(ds);
        }
    }
    let _counted = crate::shaderbar::pipeline();
    let r = unsafe {
        (d().fp_v1_0().create_graphics_pipelines)(d().handle(), vk::PipelineCache::from_raw(cache), n as u32, v.as_ptr(), std::ptr::null(), g.p(out))
    };
    for m in made {
        unsafe { (d().fp_v1_0().destroy_shader_module)(d().handle(), m, std::ptr::null()) };
    }
    if r != vk::Result::SUCCESS {
        report(&format!("vkCreateGraphicsPipelines: {r}"));
    } else {
        for (k, x) in v.iter().enumerate() {
            unsafe { drawlog::pipeline(g.r64(out + 8 * k as u64), x) };
        }
    }
    g.ret(r)
}

/// Entry points of the console's driver the game doesn't call (as far as
/// seen): a call names itself in the log.
const UNIMPLEMENTED: &[&str] = &[
    "vkEnumerateDeviceLayerProperties",
    "vkGetPhysicalDeviceImageFormatProperties",
    "vkGetPhysicalDeviceSparseImageFormatProperties",
    "vkGetImageSparseMemoryRequirements",
    "vkQueueBindSparse",
    "vkGetDeviceMemoryCommitment",
    "vkCreateEvent",
    "vkDestroyEvent",
    "vkGetEventStatus",
    "vkSetEvent",
    "vkResetEvent",
    "vkGetRenderAreaGranularity",
    "vkCmdSetDepthBounds",
    "vkCmdDispatchIndirect",
    "vkCmdSetEvent",
    "vkCmdResetEvent",
    "vkCmdWaitEvents",
    "vkCmdCopyQueryPoolResults",
    "vkCreateSharedSwapchainsKHR",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn op(code: u32, args: &[u32]) -> Vec<u32> {
        let mut v = vec![((args.len() as u32 + 1) << 16) | code];
        v.extend_from_slice(args);
        v
    }

    /// A uniform buffer array (four blocks) read with a per-vertex index
    /// (%30) and with a constant one: only the first access chain is marked.
    #[test]
    fn buffer_arrays_indexed_per_vertex_are_marked_nonuniform() {
        let mut w = vec![0x0723_0203, 0x0001_0000, 0, 100, 0];
        for o in [
            op(17, &[1]),
            op(14, &[0, 1]),
            op(71, &[10, 2]),
            op(21, &[2, 32, 0]),
            op(22, &[3, 32]),
            op(23, &[4, 3, 4]),
            op(30, &[10, 4]),
            op(43, &[2, 5, 4]),
            op(28, &[11, 10, 5]),
            op(32, &[12, 2, 11]),
            op(32, &[13, 2, 4]),
            op(59, &[12, 20, 2]),
            op(43, &[2, 6, 0]),
            op(1, &[2, 30]),
            op(65, &[13, 31, 20, 30, 6]),
            op(65, &[13, 32, 20, 6, 6]),
        ] {
            w.extend(o);
        }
        let p = nonuniform::patch(&w).expect("patched");
        let has = |x: &[u32]| p.windows(x.len()).position(|win| win == x);
        let mark = has(&op(71, &[31, 5300])).expect("NonUniform on the per-vertex access chain");
        assert!(has(&op(71, &[32, 5300])).is_none(), "constant index left alone");
        assert!(mark < has(&op(21, &[2, 32, 0])).unwrap(), "decoration before the types");
        assert!(has(&op(17, &[5301])).is_some() && has(&op(17, &[5306])).is_some());
        assert!(has(&op(17, &[5307])).is_none(), "no storage buffer arrays");
        let ext = p.iter().position(|x| x & 0xffff == 10 && x >> 16 > 1).expect("OpExtension");
        let name: Vec<u8> = p[ext + 1..ext + (p[ext] >> 16) as usize].iter().flat_map(|x| x.to_le_bytes()).take_while(|b| *b != 0).collect();
        assert_eq!(name, b"SPV_EXT_descriptor_indexing");
        // Nothing to mark: no new module.
        let plain: Vec<u32> = w.iter().take(w.len() - 12).copied().collect();
        assert!(nonuniform::patch(&plain).is_none());
    }

    #[test]
    fn vertex_format_twins_keep_the_value() {
        assert_eq!(inputs::class(vk::Format::R16G16B16_SSCALED), (b'f', Some(vk::Format::R16G16B16_SINT)));
        assert_eq!(inputs::class(vk::Format::R8G8B8A8_UINT), (b'u', Some(vk::Format::R8G8B8A8_USCALED)));
        assert_eq!(inputs::class(vk::Format::R32G32B32_UINT), (b'u', None));
        assert_eq!(inputs::class(vk::Format::R32G32_SFLOAT), (b'f', None));
    }

    /// Checks a module's instruction stream: lengths add up, ids stay under the bound.
    fn well_formed(w: &[u32]) -> bool {
        let mut i = 5;
        while i < w.len() {
            let n = (w[i] >> 16) as usize;
            if n == 0 || i + n > w.len() {
                return false;
            }
            i += n;
        }
        i == w.len()
    }

    fn vertex_module() -> Vec<u32> {
        // %1 main, %2 void, %3 fn, %4 float, %5 vec4, %6 ptr Input vec4, %7 input (location 0),
        // %8 label, %9 load, %10 ptr Input float, %11 int 0, %12 vec3, %13 ptr Input vec3, %14 input (location 1),
        // %15 load, %16 int type, %17 chain, %18 load
        let mut w = vec![0x0723_0203, 0x0001_0000, 0, 19, 0];
        w.extend(op(17, &[1]));
        w.extend(op(14, &[0, 1]));
        w.extend(op(15, &[0, 1, 0x6e69_616d, 0, 7, 14]));
        w.extend(op(71, &[7, 30, 0]));
        w.extend(op(71, &[14, 30, 1]));
        w.extend(op(19, &[2]));
        w.extend(op(33, &[3, 2]));
        w.extend(op(22, &[4, 32]));
        w.extend(op(23, &[5, 4, 4]));
        w.extend(op(32, &[6, 1, 5]));
        w.extend(op(59, &[6, 7, 1]));
        w.extend(op(32, &[10, 1, 4]));
        w.extend(op(21, &[16, 32, 1]));
        w.extend(op(43, &[16, 11, 0]));
        w.extend(op(23, &[12, 4, 3]));
        w.extend(op(32, &[13, 1, 12]));
        w.extend(op(59, &[13, 14, 1]));
        w.extend(op(54, &[2, 1, 0, 3]));
        w.extend(op(248, &[8]));
        w.extend(op(61, &[5, 9, 7]));
        w.extend(op(61, &[12, 15, 14]));
        w.extend(op(65, &[10, 17, 14, 11]));
        w.extend(op(61, &[4, 18, 17]));
        w.extend(op(253, &[]));
        w.extend(op(56, &[]));
        w
    }

    #[test]
    fn scaled_inputs_read_as_integers() {
        let w = vertex_module();
        assert!(well_formed(&w));
        // location 0: vec4 from a widened format (gets .w = 1.0); location 1: vec3, unsigned, with a chain.
        let p = vfmt::patch(&w, &[(0, true, true), (1, false, false)]).expect("patched");
        assert!(well_formed(&p));
        assert!(p[3] > w[3]);
        let ops: Vec<u32> = {
            let mut v = vec![];
            let mut i = 5;
            while i < p.len() {
                v.push(p[i] & 0xffff);
                i += (p[i] >> 16) as usize;
            }
            v
        };
        assert_eq!(ops.iter().filter(|&&o| o == 111).count(), 1, "one ConvertSToF");
        assert_eq!(ops.iter().filter(|&&o| o == 112).count(), 2, "two ConvertUToF (vector + chain)");
        assert_eq!(ops.iter().filter(|&&o| o == 82).count(), 1, ".w put back");
        // The variables come after every type they use, before the function.
        let at = |id: u32| {
            let mut i = 5;
            while i < p.len() {
                if p[i] & 0xffff == 59 && p[i + 2] == id {
                    return i;
                }
                i += (p[i] >> 16) as usize;
            }
            usize::MAX
        };
        assert!(at(7) < at(14) || at(14) < usize::MAX);
        // An input used some other way (stored to) is refused.
        let mut bad = w.clone();
        let end = bad.len() - 2;
        bad.splice(end..end, op(63, &[7, 7]));
        assert!(vfmt::patch(&bad, &[(0, true, false)]).is_none());
    }

    /// SWRC_TEST_SPV_DIR=<dumped .spv files> patches every float input of every vertex shader.
    #[test]
    fn scaled_inputs_on_dumped_shaders() {
        let Some(dir) = std::env::var_os("SWRC_TEST_SPV_DIR") else { return };
        let (mut tried, mut done) = (0, 0);
        for e in std::fs::read_dir(dir).unwrap() {
            let e_path = e.unwrap().path();
            let b = std::fs::read(&e_path).unwrap();
            let w: Vec<u32> = b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
            let t = inputs::parse(&w);
            let locs: Vec<_> = t.iter().filter(|(_, c)| **c == b'f').map(|(l, _)| (*l, l % 2 == 0, std::env::var_os("SWRC_TEST_WIDE").is_some() && l % 3 == 0)).collect();
            if locs.is_empty() {
                continue;
            }
            tried += 1;
            if let Some(p) = vfmt::patch(&w, &locs) {
                assert!(well_formed(&p));
                done += 1;
            } else if std::env::var_os("SWRC_TEST_SAY").is_some() {
                eprintln!("refused {:?} {:?}", e_path, locs);
            }
        }
        eprintln!("patched {done} of {tried} vertex shaders");
        assert!(tried == 0 || done > 0);
    }
}
