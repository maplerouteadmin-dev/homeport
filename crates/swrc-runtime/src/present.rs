//! The game's picture shown through a Vulkan swapchain on its window, as
//! games present. The frame is copied to a staging buffer, blitted onto the
//! swapchain image (scaled to fit, black bars) and presented; the window
//! system scales that to the display.
//!
//! Linux (X11): drawn with X11 (XPutImage) instead, a Steam Deck's Game Mode
//! showed the window's contents at two thirds of their size in a corner; a
//! Vulkan-presented window of the same size filled the screen.
//!
//! Windows: drawn with GDI instead, the window thread converted, copied
//! and blitted every frame on the CPU (three passes over 15 MB for a 1440p
//! picture, 60 times a second, beside a game whose own threads are at
//! their limit). Here it is one copy, and the scaling is the GPU's.
//! SWRC_PRESENT=gdi: the old way.
#![cfg(any(target_os = "linux", windows))]

#[cfg(windows)]
use ash::khr::win32_surface;
#[cfg(target_os = "linux")]
use ash::khr::xlib_surface;
use ash::khr::{surface, swapchain};
use ash::vk;
#[cfg(target_os = "linux")]
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::time::{Duration, Instant};

/// What the window is drawn with otherwise (the messages name it).
const OLD_WAY: &str = if cfg!(windows) { "GDI" } else { "X11" };

/// A frame's pixels: as the window composes them (0x00RRGGBB, with its menus
/// drawn in), or as the game's frame came (R, G, B, A bytes), which needs no
/// conversion on the way.
#[derive(Clone, Copy)]
pub enum Pixels<'a> {
    Xrgb(&'a [u32]),
    Rgba(&'a [u8]),
}

/// A small piece drawn over the frame on its way (the "Building shaders"
/// strip): at (x, y), `w` x `h` pixels of 0x00RRGGBB. Only these pixels are
/// converted; the frame itself still goes as one copy.
#[derive(Clone, Copy)]
pub struct Patch<'a> {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub px: &'a [u32],
}

impl Pixels<'_> {
    /// Whether there are `n` pixels.
    fn holds(&self, n: usize) -> bool {
        match self {
            Pixels::Xrgb(b) => b.len() >= n,
            Pixels::Rgba(b) => b.len() >= n * 4,
        }
    }
}

pub struct Presenter {
    _entry: ash::Entry,
    instance: ash::Instance,
    surface_fn: surface::Instance,
    surface: vk::SurfaceKHR,
    physical: vk::PhysicalDevice,
    device: ash::Device,
    queue: vk::Queue,
    family: u32,
    memory: vk::PhysicalDeviceMemoryProperties,
    swapchain_fn: swapchain::Device,
    swapchain: vk::SwapchainKHR,
    images: Vec<vk::Image>,
    /// Signalled when the blit to the image of that index is done (waited on
    /// by its presentation).
    done: Vec<vk::Semaphore>,
    extent: vk::Extent2D,
    format: vk::Format,
    mode: vk::PresentModeKHR,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
    fence: vk::Fence,
    acquired: vk::Semaphore,
    /// The frame, as the CPU wrote it (host visible, mapped).
    staging: vk::Buffer,
    staging_memory: vk::DeviceMemory,
    staging_ptr: *mut u8,
    staging_size: usize,
    /// The frame on the GPU, the blit's source.
    source: vk::Image,
    source_memory: vk::DeviceMemory,
    source_size: (u32, u32),
    /// Whether the swapchain must be made again before the next frame.
    stale: bool,
    /// Windows: the swapchain is told never to take the screen for itself
    /// (VK_EXT_full_screen_exclusive: a borderless window over the whole
    /// screen is otherwise the driver's to switch, and loses the screen
    /// with an error when another window comes to the front).
    #[cfg(windows)]
    never_exclusive: bool,
    /// Whether a swapchain was ever made on the window (Windows shows
    /// nothing drawn with GDI on it afterwards).
    attached: bool,
}

unsafe impl Send for Presenter {}

/// How long a frame waits for the window system to take it (it may not while
/// the Steam menu covers the game or a Steam Deck wakes): then it is left
/// out and the window goes on.
const TIMEOUT: u64 = 250_000_000;

/// When presentation that failed is set up again.
#[derive(Default)]
struct Retry {
    tries: u32,
    at: Option<Instant>,
    /// When it was last set up.
    made: Option<Instant>,
}

impl Retry {
    const MOST: u32 = 10;

    /// It failed: again at once the first time, then after 1, 2, 4... 32
    /// seconds, ten times in all. (Counted anew after 10 seconds without.)
    fn failed(&mut self, now: Instant) {
        if self.made.take().is_some_and(|m| now.saturating_duration_since(m) >= Duration::from_secs(10)) {
            self.tries = 0;
        }
        self.at = match self.tries {
            0 => Some(now),
            n if n < Self::MOST => Some(now + Duration::from_secs(1 << (n - 1).min(5))),
            _ => None,
        };
        self.tries += 1;
    }

    /// Whether to set it up now.
    fn due(&mut self, now: Instant) -> bool {
        self.at.is_some_and(|t| now >= t) && self.at.take().is_some()
    }
}

/// The window's Vulkan presentation, set up again when it fails. (It was given
/// up for good after one frame that took over a second: in a Steam Deck's Game
/// Mode the picture is then small, in a corner, until the game is restarted.)
pub struct Screen {
    presenter: Option<Presenter>,
    retry: Retry,
    /// A swapchain was made on the window at some time.
    attached: bool,
}

impl Screen {
    /// Without Vulkan here, or with a window it can't present to, it is not
    /// tried again.
    pub fn new(win: &minifb::Window) -> Screen {
        // SWRC_PRESENT=gdi (or x11): the old way, from the start.
        if crate::envs::var("SWRC_PRESENT").is_some_and(|v| v.eq_ignore_ascii_case("gdi") || v.eq_ignore_ascii_case("x11")) {
            eprintln!("[window] drawing with {OLD_WAY} (SWRC_PRESENT)");
            return Screen::none();
        }
        let presenter = Presenter::new(win)
            .inspect(|p| eprintln!("[window] Vulkan presentation: {}", p.describe()))
            .inspect_err(|e| eprintln!("[window] Vulkan presentation unavailable ({e}); drawing with {OLD_WAY}"))
            .ok();
        let made = presenter.is_some().then(Instant::now);
        let attached = presenter.as_ref().is_some_and(|p| p.attached);
        Screen { presenter, retry: Retry { made, ..Default::default() }, attached }
    }

    /// No Vulkan presentation, and none tried: everything is drawn the old
    /// way. (Also what a window about to be replaced is left with: its
    /// swapchain must go before the window does.)
    pub fn none() -> Screen {
        Screen { presenter: None, retry: Retry::default(), attached: false }
    }

    /// Whether frames go through Vulkan now (not while it is being set up
    /// again).
    pub fn ready(&self) -> bool {
        self.presenter.is_some()
    }

    /// Vulkan presentation was given up for good on a window that had a
    /// swapchain: Windows shows nothing drawn with GDI on such a window, so
    /// it needs a new one.
    pub fn needs_new_window(&self) -> bool {
        cfg!(windows) && self.attached && self.presenter.is_none() && self.retry.at.is_none()
    }

    /// Shows a frame as `Presenter::present` does. False: draw it the old way.
    pub fn present(&mut self, win: &minifb::Window, buf: Pixels, patch: Option<Patch>, w: usize, h: usize, stretch: bool) -> bool {
        loop {
            if self.presenter.is_none() {
                if !self.retry.due(Instant::now()) {
                    return false;
                }
                match Presenter::new(win) {
                    Ok(p) => {
                        eprintln!("[window] Vulkan presentation set up again");
                        self.attached |= p.attached;
                        self.presenter = Some(p);
                        self.retry.made = Some(Instant::now());
                    }
                    Err(e) => return self.failed(&e),
                }
            }
            let Some(p) = self.presenter.as_mut() else { return false };
            // SWRC_PRESENT_FAIL_EVERY=N (testing): every Nth frame fails.
            static FAIL: std::sync::LazyLock<u64> =
                std::sync::LazyLock::new(|| crate::envs::var("SWRC_PRESENT_FAIL_EVERY").and_then(|v| v.parse().ok()).unwrap_or(0));
            static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let n = FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            // SWRC_PRESENT_LOSE_AT=N (testing): lost for good at frame N.
            static LOSE: std::sync::LazyLock<u64> =
                std::sync::LazyLock::new(|| crate::envs::var("SWRC_PRESENT_LOSE_AT").and_then(|v| v.parse().ok()).unwrap_or(0));
            if n == *LOSE {
                self.retry.made = None;
                self.retry.tries = Retry::MOST;
                return self.failed("SWRC_PRESENT_LOSE_AT");
            }
            let r = if *FAIL > 0 && n.is_multiple_of(*FAIL) {
                Err("SWRC_PRESENT_FAIL_EVERY".to_string())
            } else {
                p.present(buf, patch, w, h, stretch)
            };
            match r {
                Ok(shown) => {
                    if let Some((fw, fh)) = shown {
                        crate::graphics::set_shown_size(fw, fh);
                    }
                    return true;
                }
                Err(e) => {
                    self.failed(&e);
                }
            }
        }
    }

    fn failed(&mut self, e: &str) -> bool {
        // (Gone before another is made for the window.)
        self.presenter = None;
        self.retry.failed(Instant::now());
        eprintln!(
            "[window] Vulkan presentation failed ({e}); {}",
            if self.retry.at.is_some() { "to be set up again".to_string() } else { format!("drawing with {OLD_WAY}") }
        );
        false
    }
}

impl Presenter {
    /// A presenter on `win` (X11, or a Windows window). Err: no Vulkan, or
    /// no presentable queue.
    pub fn new(win: &minifb::Window) -> Result<Presenter, String> {
        #[cfg(target_os = "linux")]
        let (dpy, wh) = {
            let RawDisplayHandle::Xlib(dh) = win.display_handle().map_err(|e| format!("{e}"))?.as_raw() else {
                return Err("not an X11 window".into());
            };
            let RawWindowHandle::Xlib(wh) = win.window_handle().map_err(|e| format!("{e}"))?.as_raw() else {
                return Err("not an X11 window".into());
            };
            (dh.display.ok_or("no X display")?.as_ptr(), wh)
        };
        let entry = unsafe { ash::Entry::load() }.map_err(|e| format!("Vulkan is not available: {e}"))?;
        let app = vk::ApplicationInfo::default()
            .application_name(c"swrc")
            .engine_name(c"swrc")
            .api_version(vk::API_VERSION_1_1);
        #[cfg(target_os = "linux")]
        let exts = vec![surface::NAME.as_ptr(), xlib_surface::NAME.as_ptr()];
        #[cfg(windows)]
        let mut exts = vec![surface::NAME.as_ptr(), win32_surface::NAME.as_ptr()];
        // Windows: needed to keep the swapchain from taking the screen.
        #[cfg(windows)]
        let caps2 = unsafe { entry.enumerate_instance_extension_properties(None) }
            .unwrap_or_default()
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::khr::get_surface_capabilities2::NAME));
        #[cfg(windows)]
        if caps2 {
            exts.push(ash::khr::get_surface_capabilities2::NAME.as_ptr());
        }
        let instance = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&exts), None) }
            .map_err(|e| format!("vkCreateInstance: {e}"))?;
        let surface_fn = surface::Instance::new(&entry, &instance);
        #[cfg(target_os = "linux")]
        let made = unsafe {
            xlib_surface::Instance::new(&entry, &instance)
                .create_xlib_surface(&vk::XlibSurfaceCreateInfoKHR::default().dpy(dpy as *mut _).window(wh.window), None)
        }
        .map_err(|e| format!("vkCreateXlibSurfaceKHR: {e}"));
        #[cfg(windows)]
        let made = unsafe {
            let module = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
            win32_surface::Instance::new(&entry, &instance).create_win32_surface(
                &vk::Win32SurfaceCreateInfoKHR::default().hinstance(module as vk::HINSTANCE).hwnd(win.get_window_handle() as vk::HWND),
                None,
            )
        }
        .map_err(|e| format!("vkCreateWin32SurfaceKHR: {e}"));
        let surface = match made {
            Ok(s) => s,
            Err(e) => {
                unsafe { instance.destroy_instance(None) };
                return Err(e);
            }
        };
        // The first GPU with a graphics queue that can present to the window.
        let physicals = unsafe { instance.enumerate_physical_devices() }.map_err(|e| format!("no Vulkan GPU: {e}"))?;
        let mut chosen = None;
        'gpus: for p in physicals {
            let families = unsafe { instance.get_physical_device_queue_family_properties(p) };
            for (i, f) in families.iter().enumerate() {
                let present = unsafe { surface_fn.get_physical_device_surface_support(p, i as u32, surface) }.unwrap_or(false);
                if f.queue_flags.contains(vk::QueueFlags::GRAPHICS) && present {
                    chosen = Some((p, i as u32));
                    break 'gpus;
                }
            }
        }
        let Some((physical, family)) = chosen else {
            unsafe {
                surface_fn.destroy_surface(surface, None);
                instance.destroy_instance(None);
            }
            return Err("no GPU can present to the window".into());
        };
        let priorities = [1.0f32];
        let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&priorities)];
        #[cfg(target_os = "linux")]
        let dev_exts = vec![swapchain::NAME.as_ptr()];
        #[cfg(windows)]
        let mut dev_exts = vec![swapchain::NAME.as_ptr()];
        #[cfg(windows)]
        let never_exclusive = caps2
            && unsafe { instance.enumerate_device_extension_properties(physical) }
                .unwrap_or_default()
                .iter()
                .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::full_screen_exclusive::NAME));
        #[cfg(windows)]
        if never_exclusive {
            dev_exts.push(ash::ext::full_screen_exclusive::NAME.as_ptr());
        }
        let device = match unsafe {
            instance.create_device(physical, &vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&dev_exts), None)
        } {
            Ok(d) => d,
            Err(e) => {
                unsafe {
                    surface_fn.destroy_surface(surface, None);
                    instance.destroy_instance(None);
                }
                return Err(format!("vkCreateDevice: {e}"));
            }
        };
        let queue = unsafe { device.get_device_queue(family, 0) };
        let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
        let swapchain_fn = swapchain::Device::new(&instance, &device);
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )
        }
        .map_err(|e| format!("vkCreateCommandPool: {e}"))?;
        let cmd = unsafe {
            device.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1))
        }
        .map_err(|e| format!("vkAllocateCommandBuffers: {e}"))?[0];
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None) }.map_err(|e| format!("vkCreateFence: {e}"))?;
        let acquired = unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }.map_err(|e| format!("vkCreateSemaphore: {e}"))?;
        let mut p = Presenter {
            _entry: entry,
            instance,
            surface_fn,
            surface,
            physical,
            device,
            queue,
            family,
            memory,
            swapchain_fn,
            swapchain: vk::SwapchainKHR::null(),
            images: Vec::new(),
            done: Vec::new(),
            extent: vk::Extent2D::default(),
            format: vk::Format::B8G8R8A8_UNORM,
            mode: vk::PresentModeKHR::FIFO,
            pool,
            cmd,
            fence,
            acquired,
            staging: vk::Buffer::null(),
            staging_memory: vk::DeviceMemory::null(),
            staging_ptr: std::ptr::null_mut(),
            staging_size: 0,
            source: vk::Image::null(),
            source_memory: vk::DeviceMemory::null(),
            source_size: (0, 0),
            stale: false,
            #[cfg(windows)]
            never_exclusive,
            attached: false,
        };
        // (What was made so far goes with `p` when this fails.)
        p.make_swapchain()?;
        Ok(p)
    }

    /// The GPU and how frames reach the screen, for the log.
    fn describe(&self) -> String {
        let props = unsafe { self.instance.get_physical_device_properties(self.physical) };
        let name = props.device_name_as_c_str().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // (Driver version as the driver packs it: AMD and Intel like
        // Vulkan's own, NVIDIA 10.8.8.6 bits.)
        let d = props.driver_version;
        let driver = if props.vendor_id == 0x10de {
            format!("{}.{}.{}", d >> 22, (d >> 14) & 0xff, (d >> 6) & 0xff)
        } else {
            format!("{}.{}.{}", vk::api_version_major(d), vk::api_version_minor(d), vk::api_version_patch(d))
        };
        format!(
            "{name} (vendor {:04x}, driver {driver}), {}x{}, {:?}, {} images, {:?}",
            props.vendor_id,
            self.extent.width,
            self.extent.height,
            self.format,
            self.images.len(),
            self.mode
        )
    }

    fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Result<u32, String> {
        (0..self.memory.memory_type_count)
            .find(|&i| bits & (1 << i) != 0 && self.memory.memory_types[i as usize].property_flags.contains(flags))
            .ok_or_else(|| "no suitable memory type".to_string())
    }

    /// (Re)creates the swapchain at the window's current size.
    fn make_swapchain(&mut self) -> Result<(), String> {
        unsafe { self.device.device_wait_idle() }.map_err(|e| format!("vkDeviceWaitIdle: {e}"))?;
        let caps = unsafe { self.surface_fn.get_physical_device_surface_capabilities(self.physical, self.surface) }
            .map_err(|e| format!("surface capabilities: {e}"))?;
        let formats = unsafe { self.surface_fn.get_physical_device_surface_formats(self.physical, self.surface) }.map_err(|e| format!("surface formats: {e}"))?;
        let format = formats
            .iter()
            .find(|f| f.format == vk::Format::B8G8R8A8_UNORM)
            .or_else(|| formats.iter().find(|f| f.format == vk::Format::R8G8B8A8_UNORM))
            .or(formats.first())
            .copied()
            .ok_or("no surface format")?;
        let modes = unsafe { self.surface_fn.get_physical_device_surface_present_modes(self.physical, self.surface) }.unwrap_or_default();
        // Our own pacing (the display thread waits for refreshes): a mode
        // that never blocks, else the window system's (FIFO, always there).
        // Windows: never IMMEDIATE, which tears on a window that covers the
        // screen; frames are shown right after a refresh, at most one per
        // refresh, so FIFO doesn't hold the window thread up either.
        let wanted: &[vk::PresentModeKHR] = if cfg!(windows) {
            &[vk::PresentModeKHR::MAILBOX, vk::PresentModeKHR::FIFO]
        } else {
            &[vk::PresentModeKHR::MAILBOX, vk::PresentModeKHR::IMMEDIATE, vk::PresentModeKHR::FIFO]
        };
        // SWRC_PRESENT_MODE=fifo (testing): as on a GPU without MAILBOX.
        let fifo = crate::envs::var("SWRC_PRESENT_MODE").is_some_and(|v| v.eq_ignore_ascii_case("fifo"));
        let mode = wanted.iter().copied().find(|m| modes.contains(m) && !fifo).unwrap_or(vk::PresentModeKHR::FIFO);
        let mut extent = caps.current_extent;
        if extent.width == u32::MAX {
            extent = vk::Extent2D {
                width: super::display::WIDTH.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
                height: super::display::HEIGHT.clamp(caps.min_image_extent.height, caps.max_image_extent.height),
            };
        }
        if extent.width == 0 || extent.height == 0 {
            // Minimised: nothing to show yet.
            self.stale = true;
            return Ok(());
        }
        let mut count = caps.min_image_count + 1;
        if caps.max_image_count > 0 {
            count = count.min(caps.max_image_count);
        }
        let old = self.swapchain;
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::TRANSFER_DST)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(if caps.supported_transforms.contains(vk::SurfaceTransformFlagsKHR::IDENTITY) {
                vk::SurfaceTransformFlagsKHR::IDENTITY
            } else {
                caps.current_transform
            })
            .composite_alpha(if caps.supported_composite_alpha.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) {
                vk::CompositeAlphaFlagsKHR::OPAQUE
            } else {
                vk::CompositeAlphaFlagsKHR::INHERIT
            })
            .present_mode(mode)
            .clipped(true)
            .old_swapchain(old);
        #[cfg(windows)]
        let mut exclusive = vk::SurfaceFullScreenExclusiveInfoEXT::default().full_screen_exclusive(vk::FullScreenExclusiveEXT::DISALLOWED);
        #[cfg(windows)]
        let info = if self.never_exclusive { info.push_next(&mut exclusive) } else { info };
        let made = unsafe { self.swapchain_fn.create_swapchain(&info, None) };
        // (The old one is retired by the attempt, made or not.)
        if old != vk::SwapchainKHR::null() {
            unsafe { self.swapchain_fn.destroy_swapchain(old, None) };
            self.swapchain = vk::SwapchainKHR::null();
        }
        let swapchain = made.map_err(|e| format!("vkCreateSwapchainKHR: {e}"))?;
        self.attached = true;
        self.mode = mode;
        for s in self.done.drain(..) {
            unsafe { self.device.destroy_semaphore(s, None) };
        }
        self.swapchain = swapchain;
        self.images = unsafe { self.swapchain_fn.get_swapchain_images(swapchain) }.map_err(|e| format!("vkGetSwapchainImagesKHR: {e}"))?;
        for _ in 0..self.images.len() {
            let s = unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }.map_err(|e| format!("vkCreateSemaphore: {e}"))?;
            self.done.push(s);
        }
        self.extent = extent;
        self.format = format.format;
        self.stale = false;
        Ok(())
    }

    /// The staging buffer and source image for a `w` x `h` frame.
    fn make_source(&mut self, w: u32, h: u32) -> Result<(), String> {
        unsafe { self.device.device_wait_idle() }.map_err(|e| format!("vkDeviceWaitIdle: {e}"))?;
        self.free_source();
        let size = w as usize * h as usize * 4;
        let dev = &self.device;
        let staging = unsafe { dev.create_buffer(&vk::BufferCreateInfo::default().size(size as u64).usage(vk::BufferUsageFlags::TRANSFER_SRC), None) }
            .map_err(|e| format!("vkCreateBuffer: {e}"))?;
        let req = unsafe { dev.get_buffer_memory_requirements(staging) };
        let t = self.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?;
        let staging_memory = unsafe { dev.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(t), None) }
            .map_err(|e| format!("vkAllocateMemory (staging): {e}"))?;
        unsafe { dev.bind_buffer_memory(staging, staging_memory, 0) }.map_err(|e| format!("vkBindBufferMemory: {e}"))?;
        let ptr = unsafe { dev.map_memory(staging_memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) }.map_err(|e| format!("vkMapMemory: {e}"))? as *mut u8;
        let image = unsafe {
            dev.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    // (The game's frames as they come; the window's own
                    // pixels are turned into this on the way in: making
                    // another store when a menu opened took 60 ms.)
                    .format(vk::Format::R8G8B8A8_UNORM)
                    .extent(vk::Extent3D { width: w, height: h, depth: 1 })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST)
                    .initial_layout(vk::ImageLayout::UNDEFINED),
                None,
            )
        }
        .map_err(|e| format!("vkCreateImage: {e}"))?;
        let req = unsafe { dev.get_image_memory_requirements(image) };
        let t = self.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL).or_else(|_| self.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::empty()))?;
        let source_memory = unsafe { dev.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(req.size).memory_type_index(t), None) }
            .map_err(|e| format!("vkAllocateMemory (frame): {e}"))?;
        unsafe { dev.bind_image_memory(image, source_memory, 0) }.map_err(|e| format!("vkBindImageMemory: {e}"))?;
        self.staging = staging;
        self.staging_memory = staging_memory;
        self.staging_ptr = ptr;
        self.staging_size = size;
        self.source = image;
        self.source_memory = source_memory;
        self.source_size = (w, h);
        Ok(())
    }

    fn free_source(&mut self) {
        let dev = &self.device;
        unsafe {
            if self.source != vk::Image::null() {
                dev.destroy_image(self.source, None);
                dev.free_memory(self.source_memory, None);
            }
            if self.staging != vk::Buffer::null() {
                dev.unmap_memory(self.staging_memory);
                dev.destroy_buffer(self.staging, None);
                dev.free_memory(self.staging_memory, None);
            }
        }
        self.source = vk::Image::null();
        self.staging = vk::Buffer::null();
        self.staging_ptr = std::ptr::null_mut();
        self.source_size = (0, 0);
    }

    /// Shows a `w` x `h` frame. Returns the size the
    /// picture is shown at (the window's, or fitted inside it). Ok(None):
    /// the window could not take a frame this time (resized, minimised, busy).
    pub fn present(&mut self, buf: Pixels, patch: Option<Patch>, w: usize, h: usize, stretch: bool) -> Result<Option<(usize, usize)>, String> {
        if w == 0 || h == 0 || !buf.holds(w * h) {
            return Ok(None);
        }
        if self.stale {
            self.make_swapchain()?;
            if self.stale {
                return Ok(None);
            }
        }
        let dev = self.device.clone();
        let t_fence = Instant::now();
        match unsafe { dev.wait_for_fences(&[self.fence], true, TIMEOUT) } {
            Ok(()) => {}
            Err(vk::Result::TIMEOUT) => return Ok(None),
            Err(e) => return Err(format!("vkWaitForFences: {e}")),
        }
        if self.source_size != (w as u32, h as u32) {
            let t0 = Instant::now();
            self.make_source(w as u32, h as u32)?;
            if crate::env_flag!("SWRC_FRAMETIMES") {
                eprintln!("[window] frame store for {w}x{h} made in {:.1} ms", t0.elapsed().as_secs_f64() * 1e3);
            }
        }
        let t_copy = Instant::now();
        // The frame into the staging buffer (the swapchain shows it opaque,
        // whatever its alpha).
        unsafe {
            match buf {
                Pixels::Xrgb(buf) => {
                    // 0x00RRGGBB to R, G, B, A bytes.
                    let dst = self.staging_ptr as *mut u32;
                    for (i, p) in buf[..w * h].iter().enumerate() {
                        dst.add(i).write_unaligned(0xff00_0000 | (p & 0xff00) | ((p >> 16) & 0xff) | ((p & 0xff) << 16));
                    }
                }
                Pixels::Rgba(buf) => std::ptr::copy_nonoverlapping(buf.as_ptr(), self.staging_ptr, w * h * 4),
            }
            if let Some(p) = patch
                && p.x + p.w <= w
                && p.y + p.h <= h
                && p.px.len() >= p.w * p.h
            {
                let dst = self.staging_ptr as *mut u32;
                for row in 0..p.h {
                    for (i, q) in p.px[row * p.w..(row + 1) * p.w].iter().enumerate() {
                        let at = (p.y + row) * w + p.x + i;
                        dst.add(at).write_unaligned(0xff00_0000 | (q & 0xff00) | ((q >> 16) & 0xff) | ((q & 0xff) << 16));
                    }
                }
            }
        }
        let t_acquire = Instant::now();
        let (index, suboptimal) = match unsafe { self.swapchain_fn.acquire_next_image(self.swapchain, TIMEOUT, self.acquired, vk::Fence::null()) } {
            Ok(r) => r,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.stale = true;
                return Ok(None);
            }
            // (Nothing was acquired: the next frame asks again.)
            Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(None),
            Err(e) => return Err(format!("vkAcquireNextImageKHR: {e}")),
        };
        if crate::latency::on() {
            *crate::latency::PRESENT_WAITS.lock().unwrap() =
                ((t_copy - t_fence).as_micros() as u64, t_acquire.elapsed().as_micros() as u64, (t_acquire - t_copy).as_micros() as u64);
        }
        let target = self.images[index as usize];
        let (ew, eh) = (self.extent.width as usize, self.extent.height as usize);
        let (fx, fy, fw, fh) = if stretch { (0, 0, ew, eh) } else { crate::graphics::fit(w, h, ew, eh) };
        unsafe { dev.reset_fences(&[self.fence]) }.map_err(|e| format!("vkResetFences: {e}"))?;
        unsafe {
            dev.begin_command_buffer(self.cmd, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))
                .map_err(|e| format!("vkBeginCommandBuffer: {e}"))?;
            let range = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
            let barrier = |image: vk::Image, from: vk::ImageLayout, to: vk::ImageLayout, src: vk::AccessFlags, dst: vk::AccessFlags| {
                vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(from)
                    .new_layout(to)
                    .src_access_mask(src)
                    .dst_access_mask(dst)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .subresource_range(range)
            };
            // From TRANSFER, the stage the acquire semaphore is waited at:
            // from TOP_OF_PIPE the swapchain image's layout change wasn't
            // ordered after that wait, and could run while the window system
            // still read the image (AMD's Windows driver resets the image's
            // compression data in that change: black and coloured blocks).
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[
                    barrier(self.source, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE),
                    barrier(target, vk::ImageLayout::UNDEFINED, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::AccessFlags::empty(), vk::AccessFlags::TRANSFER_WRITE),
                ],
            );
            let copy = vk::BufferImageCopy::default()
                .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
                .image_extent(vk::Extent3D { width: w as u32, height: h as u32, depth: 1 });
            dev.cmd_copy_buffer_to_image(self.cmd, self.staging, self.source, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[copy]);
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    self.source,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    vk::AccessFlags::TRANSFER_WRITE,
                    vk::AccessFlags::TRANSFER_READ,
                )],
            );
            if (fw, fh) != (ew, eh) {
                dev.cmd_clear_color_image(self.cmd, target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] }, &[range]);
                // The clear done before the picture is blitted over it. Without
                // this the two may run at once: NVIDIA happened to keep them in
                // order; on AMD (Windows, ROG Ally) parts of the clear, a fast
                // clear of the image's compression data, landed after the blit:
                // a fixed black blocky region and coloured block noise.
                dev.cmd_pipeline_barrier(
                    self.cmd,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier(
                        target,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::AccessFlags::TRANSFER_WRITE,
                        vk::AccessFlags::TRANSFER_WRITE,
                    )],
                );
            }
            let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
            let blit = vk::ImageBlit::default()
                .src_subresource(layers)
                .src_offsets([vk::Offset3D { x: 0, y: 0, z: 0 }, vk::Offset3D { x: w as i32, y: h as i32, z: 1 }])
                .dst_subresource(layers)
                .dst_offsets([
                    vk::Offset3D { x: fx as i32, y: fy as i32, z: 0 },
                    vk::Offset3D { x: (fx + fw) as i32, y: (fy + fh) as i32, z: 1 },
                ]);
            let filter = if (fw, fh) == (w, h) { vk::Filter::NEAREST } else { vk::Filter::LINEAR };
            dev.cmd_blit_image(self.cmd, self.source, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, &[blit], filter);
            dev.cmd_pipeline_barrier(
                self.cmd,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(target, vk::ImageLayout::TRANSFER_DST_OPTIMAL, vk::ImageLayout::PRESENT_SRC_KHR, vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::empty())],
            );
            dev.end_command_buffer(self.cmd).map_err(|e| format!("vkEndCommandBuffer: {e}"))?;
        }
        let done = self.done[index as usize];
        let waits = [self.acquired];
        let stages = [vk::PipelineStageFlags::TRANSFER];
        let cmds = [self.cmd];
        let signals = [done];
        let submit = vk::SubmitInfo::default().wait_semaphores(&waits).wait_dst_stage_mask(&stages).command_buffers(&cmds).signal_semaphores(&signals);
        unsafe { dev.queue_submit(self.queue, &[submit], self.fence) }.map_err(|e| format!("vkQueueSubmit: {e}"))?;
        let swapchains = [self.swapchain];
        let indices = [index];
        let present = vk::PresentInfoKHR::default().wait_semaphores(&signals).swapchains(&swapchains).image_indices(&indices);
        match unsafe { self.swapchain_fn.queue_present(self.queue, &present) } {
            Ok(false) if !suboptimal => {}
            Ok(_) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.stale = true,
            Err(e) => return Err(format!("vkQueuePresentKHR: {e}")),
        }
        Ok(Some((fw, fh)))
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.free_source();
            for s in self.done.drain(..) {
                self.device.destroy_semaphore(s, None);
            }
            self.device.destroy_semaphore(self.acquired, None);
            self.device.destroy_fence(self.fence, None);
            self.device.destroy_command_pool(self.pool, None);
            if self.swapchain != vk::SwapchainKHR::null() {
                self.swapchain_fn.destroy_swapchain(self.swapchain, None);
            }
            self.device.destroy_device(None);
            self.surface_fn.destroy_surface(self.surface, None);
            self.instance.destroy_instance(None);
        }
        let _ = self.family;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_presentation_is_set_up_again() {
        let s = Duration::from_secs;
        let t = Instant::now();
        let mut r = Retry { made: Some(t), ..Default::default() };
        assert!(!r.due(t));
        // Once, at once.
        r.failed(t + s(60));
        assert!(r.due(t + s(60)) && !r.due(t + s(60)));
        r.made = Some(t + s(60));
        // Again soon after: later and later, then no more.
        let (mut now, mut waits) = (t + s(61), Vec::new());
        loop {
            r.failed(now);
            let Some(at) = r.at else { break };
            waits.push((at - now).as_secs());
            assert!(!r.due(now) && r.due(at));
            now = at;
            r.made = Some(now);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 32, 32, 32]);
        // Unless it has worked for a while.
        r.made = Some(now);
        r.failed(now + s(10));
        assert!(r.due(now + s(10)));
    }
}
