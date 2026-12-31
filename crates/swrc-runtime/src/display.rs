//! Frames queued by the guest: block-linear decoding, 60 Hz pacing, the latest
//! frame (for tests and screenshots) and an optional host window.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const WIDTH: u32 = 1280;
pub const HEIGHT: u32 = 720;
const FRAME_TIME: Duration = Duration::from_nanos(16_666_667);

/// An RGBA8 image, row-major, `width * height * 4` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * self.width + x) * 4) as usize;
        self.rgba[o..o + 4].try_into().unwrap()
    }

    /// Writes a 32-bit BMP (no external image crates needed).
    pub fn write_bmp(&self, path: &std::path::Path) -> std::io::Result<()> {
        let (w, h) = (self.width, self.height);
        let data_len = w * h * 4;
        let mut out = Vec::with_capacity(54 + data_len as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54 + data_len).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(-(h as i32)).to_le_bytes()); // top-down
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&[0u8; 24]);
        for px in self.rgba.as_chunks::<4>().0 {
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        std::fs::write(path, out)
    }
}

/// Pixel formats a guest buffer can use (Android PIXEL_FORMAT_* values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8888,
    Rgbx8888,
    Rgb565,
    Bgra8888,
    Other(u32),
}

impl PixelFormat {
    pub fn from_android(v: u32) -> Self {
        match v {
            1 => PixelFormat::Rgba8888,
            2 => PixelFormat::Rgbx8888,
            4 => PixelFormat::Rgb565,
            5 => PixelFormat::Bgra8888,
            o => PixelFormat::Other(o),
        }
    }
    pub fn bytes_per_pixel(self) -> u32 {
        match self {
            PixelFormat::Rgb565 => 2,
            _ => 4,
        }
    }
}

/// Description of one guest surface (a configured buffer-queue slot).
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub format: PixelFormat,
    pub block_linear: bool,
    pub block_height_log2: u32,
}

impl Surface {
    /// Bytes the guest buffer spans.
    pub fn byte_size(&self) -> usize {
        let bh = 8u32 << self.block_height_log2;
        let rows = if self.block_linear { self.height.div_ceil(bh) * bh } else { self.height };
        (self.pitch * rows) as usize
    }
}

/// Converts a block-linear (16Bx2 sector order) image to linear rows of `pitch` bytes.
/// This is the inverse of libnx's `_convertToBlocklinear`.
pub fn deswizzle(src: &[u8], pitch: u32, height: u32, block_height_log2: u32) -> Vec<u8> {
    let pitch = pitch as usize;
    let height = height as usize;
    let gobs_per_block = 1usize << block_height_log2;
    let block_px = 8usize << block_height_log2;
    let width_blocks = pitch / 64;
    let height_blocks = height.div_ceil(block_px);
    let mut out = vec![0u8; pitch * height];
    let mut gob = 0usize;
    for block_y in 0..height_blocks {
        for block_x in 0..width_blocks {
            for gob_y in 0..gobs_per_block {
                let x = block_x * 64;
                let y = block_y * block_px + gob_y * 8;
                let base = gob * 512;
                gob += 1;
                if y >= height || base + 512 > src.len() {
                    continue;
                }
                for i in 0..32usize {
                    let yy = ((i >> 1) & 6) | (i & 1);
                    let xx = ((i << 3) & 0x10) | ((i << 1) & 0x20);
                    if y + yy >= height {
                        continue;
                    }
                    let d = (y + yy) * pitch + x + xx;
                    out[d..d + 16].copy_from_slice(&src[base + i * 16..base + i * 16 + 16]);
                }
            }
        }
    }
    out
}

/// Builds an RGBA frame from guest surface bytes.
pub fn decode(surface: &Surface, bytes: &[u8]) -> Frame {
    let linear = if surface.block_linear {
        deswizzle(bytes, surface.pitch, surface.height, surface.block_height_log2)
    } else {
        bytes.to_vec()
    };
    let (w, h) = (surface.width, surface.height);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let bpp = surface.format.bytes_per_pixel() as usize;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let s = y * surface.pitch as usize + x * bpp;
            let d = (y * w as usize + x) * 4;
            let Some(p) = linear.get(s..s + bpp) else { continue };
            let px = match surface.format {
                PixelFormat::Rgba8888 => [p[0], p[1], p[2], p[3]],
                PixelFormat::Rgbx8888 => [p[0], p[1], p[2], 255],
                PixelFormat::Bgra8888 => [p[2], p[1], p[0], p[3]],
                PixelFormat::Rgb565 => {
                    let v = u16::from_le_bytes([p[0], p[1]]);
                    let r = ((v >> 11) & 0x1f) as u8;
                    let g = ((v >> 5) & 0x3f) as u8;
                    let b = (v & 0x1f) as u8;
                    [(r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2), 255]
                }
                PixelFormat::Other(_) => [p[0], p[1], p[2], 255],
            };
            rgba[d..d + 4].copy_from_slice(&px);
        }
    }
    Frame { width: w, height: h, rgba }
}

thread_local! {
    static PACE_UNTIL: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// Sleeps until the frame presented by this thread is due (60 Hz pacing).
pub fn wait_for_pacing() {
    if let Some(t) = PACE_UNTIL.with(|p| p.take()) {
        let now = Instant::now();
        if t > now {
            std::thread::sleep(t - now);
        }
    }
}

#[derive(Default)]
pub struct Display {
    pub frames: AtomicU64,
    last: Mutex<Option<Arc<Frame>>>,
    last_present: Mutex<Option<Instant>>,
    window: Mutex<Option<SyncSender<Arc<Frame>>>>,
    /// Pace presents to 60 Hz (off for tests).
    pub pace: AtomicBool,
    /// Vertical blanks per present (the title's present interval; 0 = 1).
    pub interval: std::sync::atomic::AtomicU32,
}

impl Display {
    pub fn new() -> Self {
        let d = Display::default();
        // Titles presenting through NVN are paced at their present call
        // (nvn::cmd::pace); the display paces the others.
        d.pace.store(std::env::var_os("SWRC_UNPACED").is_none(), Ordering::Relaxed);
        d
    }

    /// Records a frame. Pacing to 60 Hz happens in [`wait_for_pacing`], which
    /// the host calls after releasing the kernel lock.
    pub fn present(&self, frame: Frame) {
        if self.pace.load(Ordering::Relaxed) {
            let mut last = self.last_present.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let blanks = self.interval.load(Ordering::Relaxed).clamp(1, 4);
            let due = last.map(|t| t + FRAME_TIME * blanks).filter(|d| *d > now).unwrap_or(now);
            *last = Some(due);
            PACE_UNTIL.with(|p| p.set(Some(due)));
        }
        self.frames.fetch_add(1, Ordering::Relaxed);
        // One frame, shared with the window: a copy for it was 15 MB
        // allocated and written per frame at 1440p, on the game's side.
        let frame = Arc::new(frame);
        crate::latency::tag(Arc::as_ptr(&frame) as usize, crate::input::presented());
        let window = self.window.lock().unwrap_or_else(|e| e.into_inner());
        crate::session::frame(window.is_some());
        if let Some(tx) = window.as_ref() {
            // Bounded (a frame is 8 MB at 1080p): while the window thread is
            // behind, new frames are dropped (it shows the newest anyway)
            // instead of piling up in memory.
            let _ = tx.try_send(frame.clone());
        }
        drop(window);
        let old = self.last.lock().unwrap_or_else(|e| e.into_inner()).replace(frame);
        // Not held by the window (or there is none): its buffer for the next
        // frame read back from the GPU (nvn::cmd::frame_in_rows).
        if let Some(f) = old.and_then(|o| Arc::try_unwrap(o).ok()) {
            crate::vk::backend::Backend::recycle_rows(f.rgba);
        }
    }

    pub fn last_frame(&self) -> Option<Frame> {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner()).clone();
        last.map(|f| Frame::clone(&f))
    }

    /// Routes future frames to a receiver (the window thread).
    pub fn subscribe(&self) -> Receiver<Arc<Frame>> {
        let (tx, rx) = sync_channel(3);
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        rx
    }

    pub fn unsubscribe(&self) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// A host window showing guest frames. Closing it calls `on_close` once.
pub struct Window {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// A System to follow from now on (see `rebind`).
    rebind: Arc<std::sync::Mutex<Option<Arc<crate::services::System>>>>,
}

impl Window {
    /// Opens a window for `sys`'s display. Keyboard input drives player 1's
    /// controller; closing the window asks the program to exit.
    pub fn open(sys: Arc<crate::services::System>, title: &str) -> Window {
        let rx = sys.display.subscribe();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let title = title.to_string();
        let rebind: Arc<std::sync::Mutex<Option<Arc<crate::services::System>>>> = Default::default();
        let rebind2 = rebind.clone();
        let thread = std::thread::spawn(move || run_window(&title, rx, stop2, sys, rebind2));
        Window {
            stop,
            thread: Some(thread),
            rebind,
        }
    }

    /// Shows `sys` (its frames, input and exit) from now on: the window
    /// opened before the game was set up (to choose a save) and setting up
    /// replaces the System.
    pub fn rebind(&self, sys: Arc<crate::services::System>) {
        *self.rebind.lock().unwrap() = Some(sys);
    }
    pub fn close(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

use crate::input::PadSample;

/// Maps held keys to a controller sample, by the keyboard bindings.
pub fn keyboard_state(win: &minifb::Window, kb: &crate::devices::KeyboardSettings) -> PadSample {
    use crate::devices::KeyAction as A;
    use crate::input::STICK_MAX;
    let down = |a: A| kb.key(a).is_some_and(|k| win.is_key_down(k));
    let buttons = A::ALL.iter().filter_map(|a| a.button().filter(|_| down(*a))).fold(0, |acc, bit| acc | bit);
    let axis = |neg, pos| match (down(neg), down(pos)) {
        (true, false) => -STICK_MAX,
        (false, true) => STICK_MAX,
        _ => 0,
    };
    (
        buttons,
        (axis(A::LeftStickLeft, A::LeftStickRight), axis(A::LeftStickDown, A::LeftStickUp)),
        (axis(A::RightStickLeft, A::RightStickRight), axis(A::RightStickDown, A::RightStickUp)),
    )
}

/// Converts a gamepad axis value (-1.0..=1.0) to a hid stick value with a deadzone.
pub fn stick_axis(v: f32) -> i32 {
    const DEADZONE: f32 = 0.15;
    if v.abs() < DEADZONE {
        return 0;
    }
    let scaled = (v.abs() - DEADZONE) / (1.0 - DEADZONE) * v.signum();
    (scaled.clamp(-1.0, 1.0) * crate::input::STICK_MAX as f32).round() as i32
}

/// The window's icon (an .ico; Windows), set before the window opens.
static ICON: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn set_icon(path: std::path::PathBuf) {
    *ICON.lock().unwrap() = Some(path);
}

/// The game's icon on the window and its taskbar button (Windows; minifb's
/// own set_icon passes a freed path).
#[cfg(windows)]
fn apply_icon(win: &minifb::Window) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_LOADFROMFILE, LoadImageW, SendMessageW, WM_SETICON};
    let Some(p) = ICON.lock().unwrap().clone() else { return };
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let hwnd = win.get_window_handle() as windows_sys::Win32::Foundation::HWND;
    for (kind, size) in [(ICON_BIG, 48), (ICON_SMALL, 16)] {
        let icon = unsafe { LoadImageW(std::ptr::null_mut(), wide.as_ptr(), IMAGE_ICON, size, size, LR_LOADFROMFILE) };
        if !icon.is_null() {
            unsafe { SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize) };
        }
    }
}

#[cfg(not(windows))]
fn apply_icon(_win: &minifb::Window) {}

/// Stack for threads started without their own size (Rust's default is
/// 2 MB). Graphics drivers compile shaders on whichever thread creates a
/// pipeline or records and submits work (pipeline workers, the GPU queue and
/// record threads, warm passes, presentation), and some (Intel HD) need more
/// than 2 MB there and crash. Only address space is reserved; pages are
/// committed as they are used.
pub const THREAD_STACK: usize = 8 << 20;

/// Makes every thread this process starts without an explicit stack size get
/// at least [`THREAD_STACK`] (std reads RUST_MIN_STACK once, at the first
/// spawn). A larger RUST_MIN_STACK already set is kept. Call first thing in
/// `main`, before any thread starts (see `prefer_x11`).
pub fn big_thread_stacks() {
    let set = std::env::var("RUST_MIN_STACK").ok().and_then(|v| v.trim().parse::<usize>().ok());
    if set.is_none_or(|s| s < THREAD_STACK) {
        // SAFETY: called before other threads exist (see above).
        unsafe { std::env::set_var("RUST_MIN_STACK", THREAD_STACK.to_string()) };
    }
}

/// Linux: games open their window on X11 (XWayland on a Wayland desktop,
/// and in a Steam Deck's Game Mode when gamescope also offers Wayland): minifb
/// picks Wayland whenever WAYLAND_DISPLAY or WAYLAND_SOCKET is set, and its
/// Wayland window has no Vulkan presentation, full screen or mouse look and
/// stopped games at once with a crash (Homeport 0.3.0 on a Steam Deck). So
/// both Wayland variables are taken out of this process's environment when
/// an X display is there too. SWRC_WAYLAND keeps them (minifb's Wayland
/// window, for testing).
///
/// Call first thing in `main`, before any thread starts: changing the
/// environment is not safe while other threads may read it.
pub fn prefer_x11() {
    #[cfg(target_os = "linux")]
    {
        let x11 = std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty());
        if x11 && std::env::var_os("SWRC_WAYLAND").is_none() {
            // SAFETY: called before other threads exist (see above).
            unsafe {
                std::env::remove_var("WAYLAND_DISPLAY");
                std::env::remove_var("WAYLAND_SOCKET");
            }
        }
    }
}

/// Brings the game's window to the front with the keyboard focus, so a
/// controller works at once (Windows hands controller input only to the
/// window in front). Started from Homeport the window can open behind it;
/// Windows lets a program take the front only right after input, so this
/// sends a lone Alt press first, the way winit's focus_window does.
#[cfg(windows)]
fn bring_to_front(win: &minifb::Window) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_MENU};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::{BringWindowToTop, GetForegroundWindow, SetForegroundWindow};
    let hwnd = win.get_window_handle() as windows_sys::Win32::Foundation::HWND;
    unsafe {
        // In front is not enough: controllers (Windows.Gaming.Input) only
        // reach a window that is also active with the keyboard focus, which
        // a window put in front by another program may not get until it is
        // clicked or the mouse moves over it.
        if GetForegroundWindow() == hwnd {
            SetActiveWindow(hwnd);
            SetFocus(hwnd);
            return;
        }
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
        SetForegroundWindow(hwnd);
        BringWindowToTop(hwnd);
        SetActiveWindow(hwnd);
        SetFocus(hwnd);
    }
}

#[cfg(not(windows))]
fn bring_to_front(_win: &minifb::Window) {}

/// Full screen as a borderless window over the whole monitor (Windows), or
/// the window manager's full screen (Linux, X11). A Steam Deck's Game
/// Mode shows games full screen already.
/// Windows: full screen is a borderless window covering the monitor the
/// window is on; switching makes a new window (changing the style of
/// minifb's window left it drawing at its old size).
#[cfg(windows)]
mod fullscreen {
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    };

    pub struct Saved;

    /// The monitor (x, y, w, h) `win` is on, or the main one.
    fn monitor(win: Option<&minifb::Window>) -> Option<(isize, isize, usize, usize)> {
        unsafe {
            let mon = match win {
                Some(w) => MonitorFromWindow(w.get_window_handle() as HWND, MONITOR_DEFAULTTONEAREST),
                None => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
            };
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut mi) == 0 {
                return None;
            }
            let r = mi.rcMonitor;
            Some((r.left as isize, r.top as isize, (r.right - r.left) as usize, (r.bottom - r.top) as usize))
        }
    }

    /// A window for the game: full screen (borderless, the monitor's size
    /// and place) or a normal one.
    pub fn make(title: &str, full: bool, near: Option<&minifb::Window>) -> Result<minifb::Window, minifb::Error> {
        // SWRC_WINDOW_SIZE=<w>x<h> (measuring): a borderless window of that
        // size at the main screen's corner, whatever the screen's size (what
        // a 1440p screen costs, measured on a 1080p one).
        let asked = crate::envs::var("SWRC_WINDOW_SIZE").and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((0isize, 0isize, w.parse::<usize>().ok()?, h.parse::<usize>().ok()?))
        });
        if let Some((x, y, w, h)) = asked.or_else(|| if full { monitor(near) } else { None }) {
            let opts = minifb::WindowOptions {
                none: true,
                borderless: true,
                title: false,
                resize: false,
                ..Default::default()
            };
            let mut win = minifb::Window::new(title, w, h, opts)?;
            win.set_position(x, y);
            return Ok(win);
        }
        let opts = minifb::WindowOptions {
            resize: true,
            ..Default::default()
        };
        minifb::Window::new(title, super::WIDTH as usize, super::HEIGHT as usize, opts)
    }
}

#[cfg(target_os = "linux")]
mod fullscreen {
    use x11_dl::xlib;

    pub struct Saved;

    /// The game's window, on X11 (see `prefer_x11`): Vulkan presentation,
    /// full screen and mouse look are X11 only, and minifb's Wayland window
    /// stopped games at once (a host crash at address 0, Steam Deck). With
    /// SWRC_WAYLAND a Wayland window is accepted anyway.
    pub fn make(title: &str, _full: bool, _near: Option<&minifb::Window>) -> Result<minifb::Window, minifb::Error> {
        use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        let wayland_ok = crate::envs::flag("SWRC_WAYLAND");
        if !wayland_ok && std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
            return Err(minifb::Error::WindowCreate(
                "no X11 display (DISPLAY is not set). Homeport needs X11 or XWayland: \
                 on a Wayland desktop, turn on or install XWayland"
                    .into(),
            ));
        }
        let opts = minifb::WindowOptions {
            resize: true,
            ..Default::default()
        };
        let win = minifb::Window::new(title, super::WIDTH as usize, super::HEIGHT as usize, opts)?;
        let x11 = matches!(win.display_handle().map(|h| h.as_raw()), Ok(RawDisplayHandle::Xlib(_)));
        if !x11 && !wayland_ok {
            return Err(minifb::Error::WindowCreate("the window opened on Wayland, not X11 (WAYLAND_DISPLAY is set)".into()));
        }
        Ok(win)
    }

    /// Asks the window manager (EWMH _NET_WM_STATE_FULLSCREEN).
    pub fn set(win: &minifb::Window, on: bool, saved: &mut Option<Saved>) {
        if on == saved.is_some() {
            return;
        }
        let Ok(x) = xlib::Xlib::open() else { return };
        unsafe {
            let d = (x.XOpenDisplay)(std::ptr::null());
            if d.is_null() {
                return;
            }
            let state = (x.XInternAtom)(d, c"_NET_WM_STATE".as_ptr(), 0);
            let full = (x.XInternAtom)(d, c"_NET_WM_STATE_FULLSCREEN".as_ptr(), 0);
            let mut ev: xlib::XEvent = std::mem::zeroed();
            ev.client_message.type_ = xlib::ClientMessage;
            ev.client_message.window = win.get_window_handle() as xlib::Window;
            ev.client_message.message_type = state;
            ev.client_message.format = 32;
            ev.client_message.data.set_long(0, on as i64);
            ev.client_message.data.set_long(1, full as i64);
            let root = (x.XDefaultRootWindow)(d);
            (x.XSendEvent)(d, root, 0, xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask, &mut ev);
            (x.XFlush)(d);
            (x.XCloseDisplay)(d);
        }
        *saved = on.then_some(Saved);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod fullscreen {
    pub struct Saved;
    pub fn make(title: &str, _full: bool, _near: Option<&minifb::Window>) -> Result<minifb::Window, minifb::Error> {
        let opts = minifb::WindowOptions {
            resize: true,
            ..Default::default()
        };
        minifb::Window::new(title, super::WIDTH as usize, super::HEIGHT as usize, opts)
    }
    pub fn set(_win: &minifb::Window, _on: bool, _saved: &mut Option<Saved>) {}
}

/// Where the game's last picture goes when it's closed (the save's picture;
/// set by the host).
static EXIT_SHOT: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn set_exit_shot(path: std::path::PathBuf) {
    *EXIT_SHOT.lock().unwrap() = Some(path);
}

/// The window was closed (or Quit game, or a stop request from outside: see
/// stop_signal): the game is asked to exit, and
/// stopped after five seconds if it hasn't (games keep running otherwise,
/// with their sound); its last picture is kept first.
pub fn quit(sys: &Arc<crate::services::System>) {
    sys.request_exit();
    let sys = sys.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        // Not in the middle of a save (the console too gives a game that
        // holds its exit back 15 seconds).
        crate::saveinfo::finish(Duration::from_secs(10));
        if let (Some(path), Some(f)) = (EXIT_SHOT.lock().unwrap().clone(), sys.display.last_frame()) {
            let _ = f.write_bmp(&path);
        }
        eprintln!("swrc: the game didn't exit by itself; stopping it");
        crate::host::exit_process(0);
    });
}

/// Whether the start-up picture stays up (shown since `t`, with nothing
/// but black from the game): for as long as the game has drawn nothing at
/// all (`drew`: when its first frame came), and then until three minutes
/// after that frame, or after the start last did something (the shader
/// step moved, the game read its files), whichever is latest. A black
/// screen of the game's own after that is its own.
fn still_loading(t: Instant, drew: Option<Instant>) -> bool {
    let Some(drew) = drew else { return true };
    let from = crate::startup::last_active().map_or(drew, |m| m.max(drew)).max(t);
    from.elapsed() < Duration::from_secs(180)
}

fn draw_loading(base: &mut [u32], w: usize, h: usize, title: &str, t: Instant) {
    let (line, fraction, first_play) = crate::startup::screen(t);
    crate::menu_ui::draw_loading(base, w, h, title, &line, fraction, first_play, t.elapsed().as_secs_f32());
    window_shot(base, w, h);
}

/// SWRC_WINDOW_SHOTS=<seconds>: the start-up picture as the window shows
/// it, every that many seconds, in window_shots/ (named by the ms since
/// the start), for tests of what players see before the first picture.
fn window_shot(base: &[u32], w: usize, h: usize) {
    static EVERY: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    static LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
    let Some(every) = *EVERY.get_or_init(|| crate::envs::var("SWRC_WINDOW_SHOTS").and_then(|v| v.parse().ok())) else { return };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|l| l.elapsed().as_secs_f32() < every) || base.len() != w * h {
        return;
    }
    *last = Some(Instant::now());
    let rgba: Vec<u8> = base.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
    let frame = Frame { width: w as u32, height: h as u32, rgba };
    let _ = std::fs::create_dir_all("window_shots");
    let _ = frame.write_bmp(std::path::Path::new(&format!("window_shots/{:07}.bmp", crate::startup::elapsed().as_millis())));
}

/// A frame as the window composes pictures (0x00RRGGBB).
fn to_base(frame: &Frame, base: &mut Vec<u32>) {
    base.resize(frame.width as usize * frame.height as usize, 0);
    for (d, p) in base.iter_mut().zip(frame.rgba.as_chunks::<4>().0) {
        *d = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32;
    }
}

/// `base` made from the newest frame, if it isn't yet (`ok`): frames go to
/// the screen as they came while nothing is drawn over them, and are only
/// converted for what needs the window's own form (menus, the pictures kept
/// for saves, screenshots, drawing without Vulkan). Returns the time taken.
fn ensure_base(base: &mut Vec<u32>, ok: &mut bool, cur: Option<&Frame>) -> Duration {
    if std::mem::replace(ok, true) {
        return Duration::ZERO;
    }
    let t0 = Instant::now();
    if let Some(f) = cur {
        to_base(f, base);
    }
    t0.elapsed()
}

fn run_window(
    title: &str,
    rx: Receiver<Arc<Frame>>,
    stop: Arc<AtomicBool>,
    sys: Arc<crate::services::System>,
    rebind: Arc<std::sync::Mutex<Option<Arc<crate::services::System>>>>,
) {
    let (mut rx, mut sys) = (rx, sys);
    // The settings (full screen or not) before the window.
    let mut devices = crate::devices::Devices::new(crate::devices::InputSettings::default_path());
    let mut win = match fullscreen::make(title, crate::graphics::fullscreen(), None) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("swrc: could not open a window: {e}");
            // Linux: without a window the game cannot be played; stop with
            // that message rather than run on unseen.
            #[cfg(target_os = "linux")]
            crate::host::exit_process(1);
            #[cfg(not(target_os = "linux"))]
            return;
        }
    };
    apply_icon(&win);
    bring_to_front(&win);
    crate::startup::reach(swrc_profiles::gamestats::StartStage::Window);
    // Frames presented with Vulkan (see present.rs); drawn with X11 or GDI
    // when that is not available.
    #[cfg(any(target_os = "linux", windows))]
    let mut screen = crate::present::Screen::new(&win);
    let mut full: Option<fullscreen::Saved> = (cfg!(windows) && crate::graphics::fullscreen()).then_some(fullscreen::Saved);
    // The title shows the figures (Performance > Stats: Title bar).
    let mut titled = false;
    // In-game saves seen, and when the last one's picture was taken.
    let mut saves_seen = crate::saveinfo::saves();
    let mut recent: std::collections::VecDeque<Frame> = Default::default();
    let mut recent_at = None;
    let mut last_save_shot: Option<Instant> = None;
    let mut buf = vec![0u32; (WIDTH * HEIGHT) as usize];
    let (mut w, mut h) = (WIDTH as usize, HEIGHT as usize);
    devices.attach(&mut win);
    // Games can now ask the player for text in this window.
    crate::swkbd::set_window_open(true);
    struct Closed;
    impl Drop for Closed {
        fn drop(&mut self) {
            crate::swkbd::set_window_open(false);
        }
    }
    let _closed = Closed;
    crate::vsync::start();
    // SWRC_FRAMETIMES: how evenly frames reach the screen.
    let log_shown = crate::env_flag!("SWRC_FRAMETIMES");
    let mut draw_us: Vec<u32> = Vec::new();
    let mut resample_us: Vec<u32> = Vec::new();
    let mut convert_us: Vec<u32> = Vec::new();
    let mut vulkan_shown = 0u32;
    // SWRC_REPORT_AFTER=<seconds>: marks a problem by itself that long
    // after the window opens (testing Report a problem here unattended).
    let mut marked_until: Option<std::time::Instant> = None;
    let mut report_after = crate::envs::var("SWRC_REPORT_AFTER")
        .and_then(|v| v.parse::<u64>().ok())
        .map(|s| std::time::Instant::now() + std::time::Duration::from_secs(s));
    let opened = Instant::now();
    let ab_every = crate::envs::var("SWRC_PRESENT_AB").and_then(|v| v.parse::<f32>().ok()).map(Duration::from_secs_f32);
    let (mut ab_since, mut ab_gdi) = (Instant::now(), false);
    let mut switch_at: Vec<f32> = crate::envs::var("SWRC_FULLSCREEN_AFTER").map(|v| v.split(',').filter_map(|s| s.trim().parse().ok()).collect()).unwrap_or_default();
    let mut shown_at: Option<Instant> = None;
    let mut shown_gaps: Vec<u32> = Vec::new();
    let mut base = buf.clone();
    let mut scaled: Vec<u32> = Vec::new();
    let mut fitted: Vec<u32> = Vec::new();
    // Performance figures in the title bar.
    let mut stats = crate::stats::Stats::new();
    let mut pending: std::collections::VecDeque<Arc<Frame>> = std::collections::VecDeque::new();
    // The game's newest frame; whether `base` holds the picture (else only
    // `cur` does: see `ensure_base`); whether the picture is `cur` as it
    // came (not the start-up picture).
    let mut cur: Option<Arc<Frame>> = None;
    let mut base_ok = true;
    let mut plain = false;
    let mut next_vb: Option<u64> = None;
    let mut overlay_was = false;
    // The "Building shaders" strip: shown on the last picture drawn, and
    // when it was last drawn without a new frame (the game held up).
    let mut bar_was = false;
    let mut bar_drawn = Instant::now();
    let mut modes_seen = crate::graphics::mode_changes();
    let mut last_size = (0usize, 0usize);
    // Until the game shows a picture that is not all black, a start-up
    // picture instead (`menu_ui::draw_loading`), redrawn a few times a
    // second; given up after three minutes of black.
    let mut loading: Option<Instant> = Some(Instant::now());
    let mut loading_drawn: Option<Instant> = None;
    // When the game's first frame came (black or not).
    let mut drew: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        // Time this turn spent converting a frame to the window's form.
        let mut converting = Duration::ZERO;
        if let Some(n) = rebind.lock().unwrap().take() {
            rx = n.display.subscribe();
            sys = n;
            // The game starts now (after Choose a save): its picture again.
            loading = Some(Instant::now());
            drew = None;
        }
        if !win.is_open() || devices.take_quit() {
            quit(&sys);
            break;
        }
        devices.frame(&mut win, &sys.input);
        // Docked/handheld changed: wake the game to read its messages.
        let modes = crate::graphics::mode_changes();
        if modes != modes_seen {
            modes_seen = modes;
            sys.applet_event.signal();
        }
        // Right after a refresh: frames are composed on the next one.
        // Without a refresh clock (Linux, a Steam Deck; SWRC_NO_VSYNC): as
        // soon as a frame comes (or 16 ms, for input and the menus). A
        // fixed 16 ms sleep plus the drawing came to more than a 60 fps
        // frame: frames were dropped (on a Steam Deck about one in four),
        // and each picture of a 30 fps scene stayed on screen for a
        // different time (jerky cutscenes).
        // Meanwhile input is polled every few milliseconds (poll_input;
        // SWRC_INPUT_POLL_MS=<ms>, 0: only once a turn, as before).
        let poll = input_poll();
        if crate::vsync::running() {
            let next = crate::vsync::count() + 1;
            match poll {
                Some(p) => {
                    while !crate::vsync::wait_until_for(next, p) {
                        devices.poll_input(&mut win, &sys.input);
                    }
                }
                None => crate::vsync::wait_until(next),
            }
        } else {
            let until = Instant::now() + Duration::from_millis(16);
            loop {
                let left = until.saturating_duration_since(Instant::now());
                match rx.recv_timeout(poll.map_or(left, |p| p.min(left))) {
                    Ok(f) => {
                        stats.frame();
                        pending.push_back(f);
                        break;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if poll.is_some() && !left.is_zero() => {
                        devices.poll_input(&mut win, &sys.input);
                    }
                    Err(_) => break,
                }
            }
        }
        // Frames that arrived, oldest first (at most two waiting: a backlog
        // is dropped to stay current).
        while let Ok(f) = rx.try_recv() {
            stats.frame();
            pending.push_back(f);
            if pending.len() > 2 {
                pending.pop_front();
            }
        }
        // Paced by refreshes: a frame every `per` refreshes, so each stays on
        // screen equally long however long it took to render (render time
        // varies by more than a refresh at 144-180 Hz, which showed frames
        // for 4 refreshes, then 7). Otherwise the newest frame at once.
        let per = crate::vsync::FRAME_REFRESHES.load(Ordering::Relaxed);
        let now_vb = crate::vsync::count();
        let due = match (per, next_vb) {
            (0, _) | (_, None) => true,
            (_, Some(v)) => now_vb >= v,
        };
        let mut redraw = false;
        if due && let Some(mut frame) = pending.pop_front() {
            if per == 0 {
                while let Some(f) = pending.pop_front() {
                    frame = f;
                }
            }
            // Behind by more than a frame: restart the cadence from now.
            next_vb = Some(match next_vb {
                Some(v) if per != 0 && now_vb < v + per => v + per,
                _ => now_vb + per.max(1),
            });
            {
                let now = Instant::now();
                if let Some(t) = shown_at {
                    let gap = now.duration_since(t).as_micros() as u32;
                    crate::stats::record_shown(gap);
                    if log_shown {
                        shown_gaps.push(gap);
                    }
                }
                shown_at = Some(now);
                if shown_gaps.len() >= 300 {
                    // SWRC_FRAMETIMES=2: each gap too, in milliseconds.
                    if crate::envs::var("SWRC_FRAMETIMES").is_some_and(|v| v == "2") {
                        let list: Vec<String> = shown_gaps.iter().map(|u| format!("{:.1}", *u as f64 / 1000.0)).collect();
                        eprintln!("[shown] each: {}", list.join(" "));
                    }
                    shown_gaps.sort_unstable();
                    let q = |f: f64| shown_gaps[((shown_gaps.len() - 1) as f64 * f) as usize] as f64 / 1000.0;
                    eprintln!(
                        "[shown] 300 frames: p5 {:.1} ms, median {:.1}, p95 {:.1}, max {:.1}",
                        q(0.05),
                        q(0.5),
                        q(0.95),
                        q(1.0)
                    );
                    shown_gaps.clear();
                }
            }
            w = frame.width as usize;
            h = frame.height as usize;
            base_ok = false;
            plain = true;
            if let Some(t) = loading {
                drew.get_or_insert_with(Instant::now);
                let black = frame.rgba.as_chunks::<4>().0.iter().step_by(31).all(|p| p[0] < 8 && p[1] < 8 && p[2] < 8);
                if black && still_loading(t, drew) {
                    converting += ensure_base(&mut base, &mut base_ok, Some(&frame));
                    plain = false;
                    draw_loading(&mut base, w, h, title, t);
                    loading_drawn = Some(Instant::now());
                } else {
                    loading = None;
                    crate::session::first_picture(t.elapsed());
                }
            }
            if crate::latency::on() {
                let n = crate::latency::frame_of(Arc::as_ptr(&frame) as usize);
                crate::latency::mark("pick", n, format_args!("vb {now_vb} waiting {}", pending.len()));
            }
            // The frame before, shown and let go: its buffer for the next
            // frame read back from the GPU (nvn::cmd::frame_in_rows).
            if let Some(old) = cur.replace(frame)
                && let Ok(f) = Arc::try_unwrap(old)
            {
                crate::vk::backend::Backend::recycle_rows(f.rgba);
            }
            redraw = true;
        }
        // No picture from the game yet: the start-up picture, its dots moving.
        if !redraw
            && let Some(t) = loading
            && loading_drawn.is_none_or(|d| d.elapsed() >= Duration::from_millis(250))
            && still_loading(t, drew)
        {
            base.resize(w * h, 0);
            base_ok = true;
            plain = false;
            draw_loading(&mut base, w, h, title, t);
            loading_drawn = Some(Instant::now());
            redraw = true;
        }
        // A small picture a second, the last eight: games save on a black
        // or "Saving..." screen, and the save should show the game.
        if redraw && loading.is_none() && w > 0 && recent_at.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(1)) {
            converting += ensure_base(&mut base, &mut base_ok, cur.as_deref());
        }
        if redraw && loading.is_none() && w > 0 && base.len() == w * h && recent_at.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(1)) {
            recent_at = Some(Instant::now());
            if recent.len() == 8 {
                recent.pop_front();
            }
            recent.push_back(crate::saveinfo::small(&base, w, h));
        }
        // The game saved: its picture and time go with the save (written
        // off this thread; saves a few seconds apart are one save).
        let saves_now = crate::saveinfo::saves();
        if saves_now != saves_seen {
            converting += ensure_base(&mut base, &mut base_ok, cur.as_deref());
        }
        if saves_now != saves_seen && w > 0 && h > 0 && base.len() == w * h && last_save_shot.is_none_or(|t: Instant| t.elapsed() > Duration::from_secs(5)) {
            saves_seen = saves_now;
            last_save_shot = Some(Instant::now());
            recent.push_back(crate::saveinfo::small(&base, w, h));
            let shots: Vec<Frame> = recent.drain(..).collect();
            std::thread::spawn(move || {
                if let Some(frame) = crate::saveinfo::liveliest(&shots) {
                    crate::saveinfo::record(frame);
                }
            });
        } else if saves_now != saves_seen && last_save_shot.is_some_and(|t| t.elapsed() <= Duration::from_secs(5)) {
            saves_seen = saves_now;
        }
        if stats.tick() {
            // The game's name; the figures are on F1 > Performance
            // (SWRC_TITLE_STATS=1 puts them in the title too).
            if crate::graphics::stats_mode() == 1 {
                win.set_title(&format!("{title}   |   {}", stats.text));
                titled = true;
            } else if titled {
                win.set_title(title);
                titled = false;
            }
            crate::stats::set_summary(&stats.text);
        }
        // F9: Report a problem here, without opening the menu.
        if win.is_key_pressed(minifb::Key::F9, minifb::KeyRepeat::No) {
            devices.problem_requested = true;
        }
        // F11, or F1 > Graphics > Display.
        if win.is_key_pressed(minifb::Key::F11, minifb::KeyRepeat::No) {
            devices.toggle_fullscreen();
        }
        // SWRC_FULLSCREEN_AFTER=<seconds>[,<seconds>...] (testing): switched
        // by itself that long after the window opened, as F11 does.
        if switch_at.first().is_some_and(|s| opened.elapsed() >= Duration::from_secs_f32(*s)) {
            switch_at.remove(0);
            devices.toggle_fullscreen();
        }
        // Windows: Vulkan presentation was lost for good. Nothing drawn with
        // GDI shows on a window that had a swapchain, so GDI gets a new one.
        #[cfg(windows)]
        let lost = screen.needs_new_window();
        #[cfg(not(windows))]
        let lost = false;
        // SWRC_PRESENT_AB=<seconds> (measuring, Windows): Vulkan and GDI in
        // turns of that length, each on a new window, in one run (speeds of
        // two runs differ by more than the two ways do when the PC is busy).
        let mut turn = false;
        if cfg!(windows) && ab_every.is_some_and(|d| ab_since.elapsed() >= d) {
            ab_since = Instant::now();
            ab_gdi = !ab_gdi;
            turn = true;
            eprintln!("[window] A/B: {} from now", if ab_gdi { "GDI" } else { "Vulkan" });
        }
        if crate::graphics::fullscreen() != full.is_some() || lost || turn {
            let on = crate::graphics::fullscreen();
            #[cfg(windows)]
            {
                // The swapchain goes before its window does.
                screen = crate::present::Screen::none();
                match fullscreen::make(title, on, Some(&win)) {
                    Ok(mut w) => {
                        apply_icon(&w);
                        bring_to_front(&w);
                        devices.attach(&mut w);
                        win = w;
                        full = on.then_some(fullscreen::Saved);
                        last_size = (0, 0);
                    }
                    Err(e) => {
                        eprintln!("swrc: could not switch full screen: {e}");
                        full = on.then_some(fullscreen::Saved);
                    }
                }
                if lost {
                    eprintln!("[window] a new window, drawn with GDI");
                } else if !ab_gdi {
                    screen = crate::present::Screen::new(&win);
                }
            }
            #[cfg(not(windows))]
            fullscreen::set(&win, on, &mut full);
        }
        // Redrawn only when there is something new: scaling 1440p every
        // refresh (180 a second) took CPU time from the title's threads.
        let (ww, wh) = win.get_size();
        if crate::env_flag!("SWRC_SIZELOG") && (ww, wh) != last_size {
            eprintln!("[window] size {ww}x{wh}, picture {w}x{h}, full screen {}", full.is_some());
        }
        let overlay = devices.overlay_open();
        // Not over the start-up picture or the menu.
        let bar = if loading.is_none() && cur.is_some() && !devices.panel_open() { crate::shaderbar::view() } else { None };
        // While the game shows no new frame (held up by the work), the last
        // one again with the strip as it changes, ~15 times a second.
        let bar_stall = (bar.is_some() || bar_was)
            && shown_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(100))
            && bar_drawn.elapsed() >= Duration::from_millis(66);
        if !(redraw || overlay || overlay_was || bar_stall || (ww, wh) != last_size) {
            // Still pumps the window's messages (input, resizing, closing).
            win.update();
            continue;
        }
        overlay_was = overlay;
        bar_was = bar.is_some();
        bar_drawn = Instant::now();
        last_size = (ww, wh);
        let draw_t0 = Instant::now();
        // Scale to the window ourselves: Windows' own stretch (GDI
        // StretchDIBits in its default mode) ANDs the pixels it drops, which
        // put magenta and dark speckle along every brightness edge.
        if (ww, wh) == (w, h) {
            crate::graphics::set_shown_size(w, h);
        }
        // Nothing of the window's own to draw over the game's frame: it goes
        // to the GPU as it came (one copy; the rest of this is for menus,
        // messages, screenshots and drawing without Vulkan).
        #[cfg(any(target_os = "linux", windows))]
        let vulkan = screen.ready();
        #[cfg(not(any(target_os = "linux", windows)))]
        let vulkan = false;
        let composed = !plain
            || overlay
            || (bar.is_some() && !vulkan)
            || devices.screenshot_requested
            || devices.problem_requested
            || report_after.is_some()
            || marked_until.is_some()
            || (crate::graphics::stats_mode() == 2 && !(vulkan && bar.is_none() && stats_as_patch()));
        #[cfg(any(target_os = "linux", windows))]
        if !composed
            && screen.ready()
            && let Some(f) = cur.as_ref()
            && {
                // The strip, or the figures (Stats: On screen): only their
                // own few pixels are drawn here.
                let patch = if crate::graphics::stats_mode() == 2 {
                    crate::menu_ui::stats_patch(&f.rgba, w, h, &stats.text)
                } else {
                    bar.filter(|_| f.rgba.len() >= w * h * 4).map(|v| crate::shaderbar::patch_for_rgba(&f.rgba, w, h, &v))
                };
                let patch = patch.as_ref().map(|(x, y, pw, ph, px)| crate::present::Patch { x: *x, y: *y, w: *pw, h: *ph, px });
                screen.present(&win, crate::present::Pixels::Rgba(&f.rgba), patch, w, h, crate::graphics::stretch())
            }
        {
            if crate::latency::on() {
                let n = cur.as_ref().map(|f| crate::latency::frame_of(Arc::as_ptr(f) as usize)).unwrap_or(0);
                let wt = *crate::latency::PRESENT_WAITS.lock().unwrap();
                crate::latency::mark("shown", n, format_args!("vb {} waits {} {} {}", crate::vsync::count(), wt.0, wt.1, wt.2));
            }
            win.update();
            if log_shown {
                vulkan_shown += 1;
                convert_us.push(converting.as_micros() as u32);
                draw_us.push((draw_t0.elapsed() + converting).as_micros() as u32);
                log_drawing(&mut draw_us, &mut resample_us, &mut convert_us, &mut vulkan_shown, (w, h), (ww, wh));
            }
            continue;
        }
        converting += ensure_base(&mut base, &mut base_ok, cur.as_deref());
        buf.clear();
        buf.extend_from_slice(&base);
        // F1 > Debug > Save a screenshot: the game's picture, without the menu.
        if std::mem::take(&mut devices.screenshot_requested) {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let rgba: Vec<u8> = base.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            let frame = Frame {
                width: w as u32,
                height: h as u32,
                rgba,
            };
            let _ = std::fs::create_dir_all("screenshots");
            let path = std::path::PathBuf::from(format!("screenshots/swrc_{stamp}.bmp"));
            devices.debug_note = match frame.write_bmp(&path) {
                Ok(()) => format!("Saved {}", std::fs::canonicalize(&path).unwrap_or(path).display()),
                Err(e) => format!("Could not save the screenshot: {e}"),
            };
        }
        // Game > Report a problem here: this moment, kept for Homeport's
        // Report a problem (the picture without the menu, the figures and
        // settings, a copy of the save as it is now), and a line in the log
        // so the report shows where in the run it was.
        if report_after.is_some_and(|t| std::time::Instant::now() >= t) {
            report_after = None;
            devices.problem_requested = true;
        }
        if std::mem::take(&mut devices.problem_requested) {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let dir = std::path::PathBuf::from(format!("problem_reports/{stamp}"));
            let rgba: Vec<u8> = base.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            let frame = Frame {
                width: w as u32,
                height: h as u32,
                rgba,
            };
            let kept = std::fs::create_dir_all(&dir)
                .and_then(|_| frame.write_bmp(&dir.join("screenshot.bmp")))
                .and_then(|_| std::fs::write(dir.join("diagnostics.txt"), crate::devices::diagnostics_text(&devices.settings)));
            let save = crate::services::save_root().map(|s| copy_tree(s, &dir.join("save"), 256 << 20));
            devices.game_note = match kept {
                Ok(()) => {
                    eprintln!(
                        "[report] problem marked by the player: {} (save copy: {})",
                        dir.display(),
                        match save {
                            Some(Ok(n)) => format!("{n} bytes"),
                            Some(Err(ref e)) => format!("failed, {e}"),
                            None => "none".to_string(),
                        }
                    );
                    "Problem marked. Report it from Homeport when you've finished playing.".to_string()
                }
                Err(e) => format!("Could not mark the problem: {e}"),
            };
            // Said on the picture for a few seconds: play goes on.
            marked_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(4));
        }
        if marked_until.is_some_and(|t| std::time::Instant::now() < t) && !devices.overlay_open() {
            crate::menu_ui::draw_stats(&mut buf, w, h, &devices.game_note);
        } else {
            marked_until = None;
        }
        // Performance > Stats: On screen.
        if crate::graphics::stats_mode() == 2 && !devices.overlay_open() {
            crate::menu_ui::draw_stats(&mut buf, w, h, &stats.text);
        }
        if let Some(v) = bar
            && buf.len() >= w * h
        {
            crate::shaderbar::draw_on(&mut buf, w, h, &v);
        }
        devices.draw_overlay(&mut buf, w, h);
        #[cfg(any(target_os = "linux", windows))]
        let presented = screen.present(&win, crate::present::Pixels::Xrgb(&buf), None, w, h, crate::graphics::stretch());
        #[cfg(any(target_os = "linux", windows))]
        if presented {
            if crate::latency::on() {
                let n = cur.as_ref().map(|f| crate::latency::frame_of(Arc::as_ptr(f) as usize)).unwrap_or(0);
                let wt = *crate::latency::PRESENT_WAITS.lock().unwrap();
                crate::latency::mark("shown", n, format_args!("vb {} waits {} {} {} composed", crate::vsync::count(), wt.0, wt.1, wt.2));
            }
            win.update();
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        let presented = false;
        let r = if presented {
            Ok(())
        } else if (ww, wh) != (w, h) && ww > 0 && wh > 0 {
            let (fx, fy, fw, fh) = if crate::graphics::stretch() {
                (0, 0, ww, wh)
            } else {
                crate::graphics::fit(w, h, ww, wh)
            };
            crate::graphics::set_shown_size(fw, fh);
            let rs_t0 = Instant::now();
            if (fw, fh) == (ww, wh) {
                resample(&buf, w, h, &mut scaled, ww, wh);
            } else {
                // Kept in shape: the picture in the middle, black bars.
                resample(&buf, w, h, &mut fitted, fw, fh);
                scaled.clear();
                scaled.resize(ww * wh, 0);
                for (row, src) in fitted.chunks_exact(fw).enumerate() {
                    let at = (fy + row) * ww + fx;
                    scaled[at..at + fw].copy_from_slice(src);
                }
            }
            if log_shown {
                resample_us.push(rs_t0.elapsed().as_micros() as u32);
            }
            win.update_with_buffer(&scaled, ww, wh)
        } else {
            win.update_with_buffer(&buf, w, h)
        };
        // SWRC_FRAMETIMES: how long the window takes to draw a picture.
        if log_shown {
            vulkan_shown += presented as u32;
            convert_us.push(converting.as_micros() as u32);
            draw_us.push((draw_t0.elapsed() + converting).as_micros() as u32);
            log_drawing(&mut draw_us, &mut resample_us, &mut convert_us, &mut vulkan_shown, (w, h), (ww, wh));
        }
        if r.is_err() {
            break;
        }
    }
}

/// Stats: On screen drawn as a patch over the frame as it came (else the
/// whole frame is composed on the CPU, as before: SWRC_STATS_COMPOSED=1).
fn stats_as_patch() -> bool {
    !crate::env_flag!("SWRC_STATS_COMPOSED")
}

/// How often input is polled between the window's turns (None: only at
/// each turn). SWRC_INPUT_POLL_MS=<ms> (0: off); 2 ms by default.
fn input_poll() -> Option<Duration> {
    static P: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let ms = *P.get_or_init(|| crate::envs::var("SWRC_INPUT_POLL_MS").and_then(|v| v.parse().ok()).unwrap_or(2));
    (ms > 0).then(|| Duration::from_millis(ms))
}

/// SWRC_FRAMETIMES: every 300 pictures, how long the window thread took to
/// draw one (converting the game's frame included), and how many of them
/// went through Vulkan.
fn log_drawing(draw_us: &mut Vec<u32>, resample_us: &mut Vec<u32>, convert_us: &mut Vec<u32>, vulkan: &mut u32, (w, h): (usize, usize), (ww, wh): (usize, usize)) {
    if draw_us.len() < 300 {
        return;
    }
    let total: u64 = draw_us.iter().map(|&v| v as u64).sum();
    draw_us.sort_unstable();
    let q = |f: f64| draw_us[((draw_us.len() - 1) as f64 * f) as usize] as f64 / 1000.0;
    resample_us.sort_unstable();
    let r = resample_us.get(resample_us.len() / 2).map_or(0.0, |&v| v as f64 / 1000.0);
    convert_us.sort_unstable();
    let c = convert_us.get(convert_us.len() / 2).map_or(0.0, |&v| v as f64 / 1000.0);
    eprintln!(
        "[window] drawing {w}x{h} into {ww}x{wh}: median {:.1} ms (converting {c:.1}, scaling {r:.1}), mean {:.2}, p95 {:.1}, max {:.1}; {} of {} with Vulkan",
        q(0.5),
        total as f64 / draw_us.len() as f64 / 1000.0,
        q(0.95),
        q(1.0),
        *vulkan,
        draw_us.len()
    );
    draw_us.clear();
    resample_us.clear();
    convert_us.clear();
    *vulkan = 0;
}

/// Taps for one axis: for each output position, the first source index and
/// its weights (fixed point, summing to 1 << 14). Shrinking averages the
/// source pixels under the output pixel's footprint (area filter);
/// enlarging interpolates linearly.
fn taps(src: usize, dst: usize) -> Vec<(usize, Vec<u32>)> {
    let f = src as f32 / dst as f32;
    (0..dst)
        .map(|o| {
            let mut w: Vec<(usize, f32)> = Vec::new();
            if f > 1.0 {
                let (a, b) = (o as f32 * f, (o + 1) as f32 * f);
                let mut i = a.floor() as usize;
                while (i as f32) < b && i < src {
                    let cover = (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
                    w.push((i, cover));
                    i += 1;
                }
            } else {
                let c = ((o as f32 + 0.5) * f - 0.5).clamp(0.0, (src - 1) as f32);
                let i = c as usize;
                let t = c - i as f32;
                w.push((i, 1.0 - t));
                if i + 1 < src {
                    w.push((i + 1, t));
                }
            }
            let total: f32 = w.iter().map(|x| x.1).sum::<f32>().max(1e-6);
            let first = w[0].0;
            let mut q: Vec<u32> = w.iter().map(|x| (x.1 / total * 16384.0).round() as u32).collect();
            let sum: u32 = q.iter().sum();
            // Rounding error goes to the largest tap, so flat colours stay exact.
            let big = (0..q.len()).max_by_key(|&k| q[k]).unwrap();
            q[big] = (q[big] + 16384).wrapping_sub(sum);
            (first, q)
        })
        .collect()
}

/// One axis's taps, flat: output `o` reads `n[o]` source pixels from
/// `first[o]`, weighted by `w[o * stride..]`.
struct Axis {
    first: Vec<usize>,
    n: Vec<usize>,
    w: Vec<u32>,
    stride: usize,
}

impl Axis {
    fn new(src: usize, dst: usize) -> Axis {
        let t = taps(src, dst);
        let stride = t.iter().map(|x| x.1.len()).max().unwrap_or(1).max(1);
        let mut w = vec![0u32; stride * t.len()];
        for (o, (_, q)) in t.iter().enumerate() {
            w[o * stride..o * stride + q.len()].copy_from_slice(q);
        }
        Axis {
            first: t.iter().map(|x| x.0).collect(),
            n: t.iter().map(|x| x.1.len()).collect(),
            w,
            stride,
        }
    }
    fn of(&self, o: usize) -> (usize, &[u32]) {
        (self.first[o], &self.w[o * self.stride..o * self.stride + self.n[o]])
    }
}

/// What scaling keeps from one picture to the next of the same sizes: the
/// taps, and the image between the two passes. Made again for every
/// picture (37 MB allocated and zeroed for 2133x1200 into 2560x1440), the
/// window thread took 15-18 ms to scale one while a game ran: more than a
/// 60 fps frame, so a 180 Hz screen showed only 45 of a game's 60 frames a
/// second (Metroid Dread's movies, 30 pictures a second, stuttered).
struct Scaler {
    sizes: (usize, usize, usize, usize),
    x: Axis,
    y: Axis,
    mid: Vec<[u32; 3]>,
}

thread_local! {
    static SCALER: std::cell::RefCell<Option<Scaler>> = const { std::cell::RefCell::new(None) };
}

/// Scales a 0RGB image to `dw` x `dh` (separable area / linear filter).
fn resample(src: &[u32], sw: usize, sh: usize, dst: &mut Vec<u32>, dw: usize, dh: usize) {
    dst.resize(dw * dh, 0);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    SCALER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let sizes = (sw, sh, dw, dh);
        if cell.as_ref().is_none_or(|s| s.sizes != sizes) {
            *cell = Some(Scaler {
                sizes,
                x: Axis::new(sw, dw),
                y: Axis::new(sh, dh),
                mid: Vec::new(),
            });
        }
        let s = cell.as_mut().unwrap();
        scale_with(s, src, dst);
    });
}

/// One source row scaled across: `dw` pixels, 3 channels in 8.14 fixed point.
fn scale_row(tx: &Axis, row: &[u32], out: &mut [[u32; 3]]) {
    if tx.stride == 2 {
        // Enlarging: two pixels each (one at the edge).
        for (o, px) in out.iter_mut().enumerate() {
            let (first, n) = (tx.first[o], tx.n[o]);
            let (w0, w1) = (tx.w[2 * o], tx.w[2 * o + 1]);
            let p0 = row[first];
            let p1 = if n == 2 { row[first + 1] } else { 0 };
            *px = [
                (p0 >> 16 & 0xFF) * w0 + (p1 >> 16 & 0xFF) * w1,
                (p0 >> 8 & 0xFF) * w0 + (p1 >> 8 & 0xFF) * w1,
                (p0 & 0xFF) * w0 + (p1 & 0xFF) * w1,
            ];
        }
        return;
    }
    for (o, px) in out.iter_mut().enumerate() {
        let (first, w) = tx.of(o);
        let mut a = [0u32; 3];
        for (&p, &wt) in row[first..first + w.len()].iter().zip(w) {
            a[0] += (p >> 16 & 0xFF) * wt;
            a[1] += (p >> 8 & 0xFF) * wt;
            a[2] += (p & 0xFF) * wt;
        }
        *px = a;
    }
}

fn scale_with(s: &mut Scaler, src: &[u32], dst: &mut [u32]) {
    let (sw, sh, dw, dh) = s.sizes;
    let (tx, ty) = (&s.x, &s.y);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    let px = |v: u64| ((v + (1 << 27)) >> 28).min(255) as u32;
    if ty.stride == 2 {
        // Enlarging: each band of output rows scales the two source rows
        // each needs as it goes, kept in two rows of its own (in cache)
        // rather than a whole image between the passes.
        let rows = dh.div_ceil(threads);
        std::thread::scope(|sc| {
            for (k, chunk) in dst.chunks_mut(rows * dw).enumerate() {
                sc.spawn(move || {
                    let mut have = [usize::MAX; 2];
                    let mut buf = [vec![[0u32; 3]; dw], vec![[0u32; 3]; dw]];
                    for (r, out) in chunk.chunks_mut(dw).enumerate() {
                        let (first, w) = ty.of(k * rows + r);
                        // The row after is the next output row's first.
                        if have[0] != first && have[1] == first {
                            buf.swap(0, 1);
                            have.swap(0, 1);
                        }
                        for (i, y) in [first, (first + 1).min(sh - 1)].into_iter().enumerate() {
                            if have[i] != y {
                                scale_row(tx, &src[y * sw..][..sw], &mut buf[i]);
                                have[i] = y;
                            }
                        }
                        let (w0, w1) = (w[0] as u64, w.get(1).map_or(0, |&v| v as u64));
                        for ((o, a), b) in out.iter_mut().zip(&buf[0]).zip(&buf[1]) {
                            let c = |i: usize| px(a[i] as u64 * w0 + b[i] as u64 * w1);
                            *o = c(0) << 16 | c(1) << 8 | c(2);
                        }
                    }
                });
            }
        });
        return;
    }
    // Horizontal pass: sh rows of dw pixels.
    if s.mid.len() != dw * sh {
        s.mid = vec![[0u32; 3]; dw * sh];
    }
    let rows = sh.div_ceil(threads);
    std::thread::scope(|sc| {
        for (k, chunk) in s.mid.chunks_mut(rows * dw).enumerate() {
            sc.spawn(move || {
                for (r, out) in chunk.chunks_mut(dw).enumerate() {
                    scale_row(tx, &src[(k * rows + r) * sw..][..sw], out);
                }
            });
        }
    });
    // Vertical pass.
    let mid = &s.mid;
    let rows = dh.div_ceil(threads);
    std::thread::scope(|sc| {
        for (k, chunk) in dst.chunks_mut(rows * dw).enumerate() {
            sc.spawn(move || {
                for (r, out) in chunk.chunks_mut(dw).enumerate() {
                    let (first, w) = ty.of(k * rows + r);
                    for (x, o) in out.iter_mut().enumerate() {
                        let mut a = [0u64; 3];
                        for (i, &wt) in w.iter().enumerate() {
                            let m = mid[(first + i) * dw + x];
                            for c in 0..3 {
                                a[c] += m[c] as u64 * wt as u64;
                            }
                        }
                        *o = px(a[0]) << 16 | px(a[1]) << 8 | px(a[2]);
                    }
                }
            });
        }
    });
}

/// Copies a folder (a save: small files) into `to`, at most `limit` bytes;
/// returns how many were copied.
fn copy_tree(from: &std::path::Path, to: &std::path::Path, limit: u64) -> std::io::Result<u64> {
    let mut total = 0;
    let mut todo = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((src, dst)) = todo.pop() {
        std::fs::create_dir_all(&dst)?;
        for e in std::fs::read_dir(&src)? {
            let e = e?;
            let (s, d) = (e.path(), dst.join(e.file_name()));
            if e.file_type()?.is_dir() {
                todo.push((s, d));
            } else {
                total += std::fs::copy(&s, &d)?;
                if total > limit {
                    return Err(std::io::Error::other("the save is larger than a report can carry"));
                }
            }
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    /// The scaling as it was (each picture from scratch), to compare with.
    fn resample_reference(src: &[u32], sw: usize, sh: usize, dst: &mut Vec<u32>, dw: usize, dh: usize) {
        dst.resize(dw * dh, 0);
        if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
            return;
        }
        let (tx, ty) = (taps(sw, dw), taps(sh, dh));
        // Horizontal pass: sh rows of dw pixels, 3 channels in 8.14 fixed point.
        let mut mid = vec![[0u32; 3]; dw * sh];
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        let rows = sh.div_ceil(threads);
        std::thread::scope(|sc| {
            for (k, chunk) in mid.chunks_mut(rows * dw).enumerate() {
                let tx = &tx;
                sc.spawn(move || {
                    for (r, out) in chunk.chunks_mut(dw).enumerate() {
                        let row = &src[(k * rows + r) * sw..][..sw];
                        for (o, (first, w)) in out.iter_mut().zip(tx) {
                            let mut a = [0u32; 3];
                            for (i, &wt) in w.iter().enumerate() {
                                let p = row[first + i];
                                a[0] += (p >> 16 & 0xFF) * wt;
                                a[1] += (p >> 8 & 0xFF) * wt;
                                a[2] += (p & 0xFF) * wt;
                            }
                            *o = a;
                        }
                    }
                });
            }
        });
        // Vertical pass.
        let rows = dh.div_ceil(threads);
        std::thread::scope(|sc| {
            for (k, chunk) in dst.chunks_mut(rows * dw).enumerate() {
                let (ty, mid) = (&ty, &mid);
                sc.spawn(move || {
                    for (r, out) in chunk.chunks_mut(dw).enumerate() {
                        let (first, w) = &ty[k * rows + r];
                        for (x, o) in out.iter_mut().enumerate() {
                            let mut a = [0u64; 3];
                            for (i, &wt) in w.iter().enumerate() {
                                let m = mid[(first + i) * dw + x];
                                for c in 0..3 {
                                    a[c] += m[c] as u64 * wt as u64;
                                }
                            }
                            let px = |v: u64| ((v + (1 << 27)) >> 28).min(255) as u32;
                            *o = px(a[0]) << 16 | px(a[1]) << 8 | px(a[2]);
                        }
                    }
                });
            }
        });
    }

    use super::*;

    #[test]
    fn resample_matches_the_reference() {
        let mut seed = 12345u32;
        for &(sw, sh, dw, dh) in &[(2133, 1200, 2560, 1440), (1920, 1080, 1264, 704), (1280, 720, 1281, 1440), (64, 48, 64, 48)] {
            let src: Vec<u32> = (0..sw * sh)
                .map(|_| {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    seed >> 8
                })
                .collect();
            let (mut a, mut b) = (Vec::new(), Vec::new());
            resample(&src, sw, sh, &mut a, dw, dh);
            resample(&src, sw, sh, &mut a, dw, dh);
            resample_reference(&src, sw, sh, &mut b, dw, dh);
            assert!(a == b, "{sw}x{sh} -> {dw}x{dh}");
        }
    }

    /// cargo test --release -p swrc-runtime resample_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn resample_speed() {
        for (sw, sh, dw, dh) in [(2133, 1200, 2560, 1440), (2133, 1200, 3840, 2160), (1280, 720, 3840, 2160)] {
            let src = vec![0x00_40_80_C0u32; sw * sh];
            let (mut a, mut b) = (Vec::new(), Vec::new());
            let t = std::time::Instant::now();
            for _ in 0..30 {
                resample_reference(&src, sw, sh, &mut b, dw, dh);
            }
            let old = t.elapsed() / 30;
            let t = std::time::Instant::now();
            for _ in 0..30 {
                resample(&src, sw, sh, &mut a, dw, dh);
            }
            eprintln!("{sw}x{sh} -> {dw}x{dh}: before {old:?}, now {:?}", t.elapsed() / 30);
        }
    }

    #[test]
    fn resample_keeps_flat_colours() {
        let src = vec![0x00_80_7F_81u32; 1920 * 1080];
        let mut dst = Vec::new();
        resample(&src, 1920, 1080, &mut dst, 1264, 704);
        assert!(dst.iter().all(|&p| p == 0x00_80_7F_81));
    }

    /// Mirror of libnx's _convertToBlocklinear, to check our inverse against.
    fn swizzle(lin: &[u8], pitch: usize, height: usize, bhl2: u32) -> Vec<u8> {
        let block_px = 8usize << bhl2;
        let hb = height.div_ceil(block_px);
        let mut out = vec![0u8; pitch * hb * block_px];
        let mut o = 0;
        for by in 0..hb {
            for bx in 0..pitch / 64 {
                for gy in 0..(1usize << bhl2) {
                    let (x, y) = (bx * 64, by * block_px + gy * 8);
                    if y < height {
                        for i in 0..32usize {
                            let yy = ((i >> 1) & 6) | (i & 1);
                            let xx = ((i << 3) & 0x10) | ((i << 1) & 0x20);
                            let s = (y + yy) * pitch + x + xx;
                            if y + yy < height {
                                out[o + i * 16..o + i * 16 + 16].copy_from_slice(&lin[s..s + 16]);
                            }
                        }
                    }
                    o += 512;
                }
            }
        }
        out
    }

    #[test]
    fn deswizzle_inverts_libnx_swizzle() {
        let (pitch, height) = (256usize, 200usize);
        let lin: Vec<u8> = (0..pitch * height).map(|i| (i * 7 + i / 251) as u8).collect();
        let sw = swizzle(&lin, pitch, height, 4);
        assert_eq!(deswizzle(&sw, pitch as u32, height as u32, 4), lin);
    }

    #[test]
    fn stick_deadzone_and_range() {
        assert_eq!(stick_axis(0.1), 0);
        assert_eq!(stick_axis(-0.14), 0);
        assert_eq!(stick_axis(1.0), crate::input::STICK_MAX);
        assert_eq!(stick_axis(-1.0), -crate::input::STICK_MAX);
        let half = stick_axis(0.575);
        assert!((half - crate::input::STICK_MAX / 2).abs() <= 1, "{half}");
    }

    #[test]
    fn decode_formats() {
        let s = Surface {
            width: 2,
            height: 1,
            pitch: 8,
            format: PixelFormat::Bgra8888,
            block_linear: false,
            block_height_log2: 0,
        };
        let f = decode(&s, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(f.pixel(0, 0), [3, 2, 1, 4]);
        assert_eq!(f.pixel(1, 0), [7, 6, 5, 8]);
    }
}
