//! Real motion sensors, for titles that aim a pointer by turning the
//! controller (quirks.rs: `input::star_pointer`, the Super Mario Galaxy
//! games). Started only for them.
//!
//! Sources, read on threads of their own:
//! - the Steam Deck's built-in controls (Linux): its hidraw device, read
//!   beside Steam (Steam Input hides the sensor from games; every reader of
//!   a hidraw device gets each report);
//! - a controller with a motion sensor through SDL 3's gamepad sensors
//!   (DualShock 4, DualSense, Switch Pro Controller, Joy-Con ...), with SDL
//!   loaded at run time: SDL3.dll next to swrc.exe or on the search path,
//!   libSDL3.so.0 on Linux;
//! - SWRC_FAKE_GYRO="start-end:x,y,z;..." (frames, turns per second about
//!   the controller's axes) or "@<file>" (its first line "x,y,z") for tests.
//!
//! Everything is in the Switch's controller frame: x right, y forward (the
//! top edge), z up out of the face; turns per second; gravity in G as the
//! sensor reports it (lying flat: z = -1).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct State {
    /// Turned about the controller's axes since the last `take`, in turns.
    turned: [f32; 3],
    /// The newest gravity sample.
    gravity: Option<[f32; 3]>,
    /// What the samples come from (for the log).
    source: Option<String>,
}

static STATE: Mutex<State> = Mutex::new(State {
    turned: [0.0; 3],
    gravity: None,
    source: None,
});
/// Milliseconds since `EPOCH` of the newest sample (0: none yet).
static LAST_MS: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Pointer turns from the mouse or the touch screen: [about x, about the
/// world's up], in turns.
static MOUSE: Mutex<[f32; 2]> = Mutex::new([0.0; 2]);

fn now_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Adds a sample: `rate` in turns per second over `dt`.
fn feed(source: &str, rate: [f32; 3], dt: f32, gravity: Option<[f32; 3]>) {
    let dt = dt.clamp(0.0, 0.05);
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if s.source.as_deref() != Some(source) {
        eprintln!("[gyro] motion sensor: {source}");
        s.source = Some(source.to_string());
    }
    for (t, r) in s.turned.iter_mut().zip(rate) {
        *t += r * dt;
    }
    if gravity.is_some() {
        s.gravity = gravity;
    }
    LAST_MS.store(now_ms(), Ordering::Relaxed);
}

/// Whether a motion sensor sent samples in the last second.
pub fn active() -> bool {
    let last = LAST_MS.load(Ordering::Relaxed);
    last != 0 && now_ms().saturating_sub(last) < 1000
}

/// What the sensor samples come from, while one is active.
pub fn source() -> Option<String> {
    if !active() {
        return None;
    }
    STATE.lock().unwrap_or_else(|e| e.into_inner()).source.clone()
}

/// The turn since the last call and the newest gravity, while a sensor is
/// active.
pub fn take() -> Option<([f32; 3], Option<[f32; 3]>)> {
    if !active() {
        return None;
    }
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let t = std::mem::take(&mut s.turned);
    Some((t, s.gravity))
}

/// The mouse or a finger moved the pointer: `pitch` about the controller's
/// x axis (up positive), `yaw` about the world's up (left positive), turns.
pub fn add_mouse(pitch: f32, yaw: f32) {
    let mut m = MOUSE.lock().unwrap_or_else(|e| e.into_inner());
    m[0] += pitch;
    m[1] += yaw;
}

pub fn take_mouse() -> [f32; 2] {
    std::mem::take(&mut *MOUSE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The buttons and sticks of the controller whose sensor SDL reads, as
/// SDL reads them. Turning its sensor on changes how some controllers
/// report: a DualSense or DualShock 4 over Bluetooth switches to its full
/// reports (the only ones with motion data), and Windows' own reading of
/// the pad (gilrs, devices.rs) then sees no more input until the
/// controller is switched off. devices.rs takes this pad's state from here
/// instead while it is fresh.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SdlPad {
    pub vendor: u16,
    pub product: u16,
    /// SDL_GamepadButton order: south, east, west, north, back, guide,
    /// start, left stick, right stick, left shoulder, right shoulder,
    /// d-pad up, down, left, right.
    pub buttons: [bool; 15],
    /// Left x, left y, right x, right y (up and right positive, -1..1),
    /// left trigger, right trigger (0..1).
    pub axes: [f32; 6],
}

static PAD: Mutex<Option<(SdlPad, u64)>> = Mutex::new(None);

fn set_pad(pad: Option<SdlPad>) {
    *PAD.lock().unwrap_or_else(|e| e.into_inner()) = pad.map(|p| (p, now_ms()));
}

/// The state of the controller SDL reads with `vendor`:`product`, if it
/// was read in the last half second.
pub fn sdl_pad(vendor: u16, product: u16) -> Option<SdlPad> {
    let g = PAD.lock().unwrap_or_else(|e| e.into_inner());
    let (p, at) = (*g)?;
    (p.vendor == vendor && p.product == product && now_ms().saturating_sub(at) < 500).then_some(p)
}

/// Starts the sensor threads (once).
pub fn start() {
    if STARTED.swap(true, Ordering::Relaxed) || crate::env_flag!("SWRC_NO_GYRO") {
        return;
    }
    if let Some(script) = crate::envs::var("SWRC_FAKE_GYRO") {
        let file = script.strip_prefix('@').map(str::to_string);
        let script = parse_fake(&script);
        let _ = std::thread::Builder::new().name("swrc-gyro-fake".into()).spawn(move || fake(script, file));
        return;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::thread::Builder::new().name("swrc-gyro-deck".into()).spawn(deck::run);
    }
    let _ = std::thread::Builder::new().name("swrc-gyro-sdl".into()).spawn(sdl::run);
}

type FakeStep = (u64, u64, [f32; 3]);

fn parse_fake(text: &str) -> Vec<FakeStep> {
    text.split(';')
        .filter_map(|part| {
            let (range, rate) = part.trim().split_once(':')?;
            let (a, b) = range.split_once('-')?;
            let v: Vec<f32> = rate.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            if v.len() != 3 {
                return None;
            }
            Some((a.trim().parse().ok()?, b.trim().parse().ok()?, [v[0], v[1], v[2]]))
        })
        .collect()
}

/// Samples only inside the script's steps (the sensor is away between
/// them). "@<file>": the file's first line "x,y,z" instead, read again and
/// again (empty: away), to steer a running test.
fn fake(script: Vec<FakeStep>, file: Option<String>) {
    let mut last = Instant::now();
    let mut live: Option<[f32; 3]> = None;
    let mut read_at = Instant::now() - Duration::from_secs(1);
    loop {
        std::thread::sleep(Duration::from_millis(4));
        let dt = last.elapsed().as_secs_f32();
        last = Instant::now();
        let rate = if let Some(f) = &file {
            if read_at.elapsed() >= Duration::from_millis(50) {
                read_at = Instant::now();
                let text = std::fs::read_to_string(f).unwrap_or_default();
                live = parse_fake(&format!("0-{}:{}", u64::MAX, text.lines().next().unwrap_or(""))).first().map(|s| s.2);
            }
            live
        } else {
            let frame = crate::input::presented();
            script.iter().find(|s| frame >= s.0 && frame < s.1).map(|s| s.2)
        };
        if let Some(rate) = rate {
            // Held upright in front of the player, as a handheld console.
            feed("SWRC_FAKE_GYRO", rate, dt, Some([0.0, -1.0, 0.0]));
        }
    }
}

/// SDL's axis values (y down positive) to -1..1 with up positive, and
/// triggers to 0..1.
pub fn sdl_axes(raw: [i16; 6]) -> [f32; 6] {
    let f = |v: i16| (v as f32 / 32767.0).clamp(-1.0, 1.0);
    [f(raw[0]), -f(raw[1]), f(raw[2]), -f(raw[3]), f(raw[4]).max(0.0), f(raw[5]).max(0.0)]
}

/// SDL's frame (x right, y up out of the face, z toward the player; rad/s,
/// m/s^2, gravity as a reaction) to the Switch's.
pub fn from_sdl(gyro: [f32; 3], accel: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    const TAU: f32 = std::f32::consts::TAU;
    const G: f32 = 9.80665;
    (
        [gyro[0] / TAU, -gyro[2] / TAU, gyro[1] / TAU],
        [-accel[0] / G, accel[2] / G, -accel[1] / G],
    )
}

/// One Steam Deck controls report (64 bytes, type 9): turn rate and gravity
/// in the Switch's frame, which is the Deck's own (SDL's
/// SDL_hidapi_steamdeck.c: gyro +-2000 degrees a second, accel +-2 G).
pub fn parse_deck(report: &[u8]) -> Option<([f32; 3], [f32; 3])> {
    if report.len() < 36 || report[2] != 0x09 {
        return None;
    }
    let i = |o: usize| i16::from_le_bytes([report[o], report[o + 1]]) as f32;
    let rate = |v: f32| v / 32768.0 * 2000.0 / 360.0;
    let acc = |v: f32| -v / 16384.0;
    Some(([rate(i(30)), rate(i(32)), rate(i(34))], [acc(i(24)), acc(i(26)), acc(i(28))]))
}

#[cfg(target_os = "linux")]
mod deck {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    /// The Deck's controls: Valve 28de:1205; of its hidraw interfaces the one
    /// that sends type 9 reports.
    fn open() -> Option<std::fs::File> {
        let dir = std::fs::read_dir("/sys/class/hidraw").ok()?;
        for e in dir.flatten() {
            let uevent = std::fs::read_to_string(e.path().join("device/uevent")).unwrap_or_default();
            if !uevent.to_ascii_uppercase().contains("HID_ID=0003:000028DE:00001205") {
                continue;
            }
            let Ok(mut f) = std::fs::File::open(std::path::Path::new("/dev").join(e.file_name())) else { continue };
            let until = Instant::now() + Duration::from_millis(400);
            while Instant::now() < until {
                let mut p = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                if unsafe { libc::poll(&mut p, 1, 100) } <= 0 {
                    continue;
                }
                let mut buf = [0u8; 64];
                if let Ok(n) = f.read(&mut buf)
                    && super::parse_deck(&buf[..n]).is_some()
                {
                    return Some(f);
                }
            }
        }
        None
    }

    pub fn run() {
        let Some(mut f) = open() else { return };
        let mut last = Instant::now();
        let mut buf = [0u8; 64];
        let mut errors = 0;
        loop {
            match f.read(&mut buf) {
                Ok(n) => {
                    let dt = last.elapsed().as_secs_f32();
                    last = Instant::now();
                    if let Some((rate, g)) = super::parse_deck(&buf[..n]) {
                        super::feed("Steam Deck controls", rate, dt, Some(g));
                    }
                }
                Err(e) => {
                    errors += 1;
                    if errors > 50 {
                        eprintln!("[gyro] Steam Deck controls: read failed ({e}), sensor off");
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

mod sdl {
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::time::{Duration, Instant};

    const INIT_GAMEPAD: u32 = 0x2000;
    const SENSOR_ACCEL: c_int = 1;
    const SENSOR_GYRO: c_int = 2;

    struct Api {
        _lib: libloading::Library,
        update: unsafe extern "C" fn(),
        gamepads: unsafe extern "C" fn(*mut c_int) -> *mut u32,
        free: unsafe extern "C" fn(*mut c_void),
        open: unsafe extern "C" fn(u32) -> *mut c_void,
        close: unsafe extern "C" fn(*mut c_void),
        has_sensor: unsafe extern "C" fn(*mut c_void, c_int) -> bool,
        enable: unsafe extern "C" fn(*mut c_void, c_int, bool) -> bool,
        data: unsafe extern "C" fn(*mut c_void, c_int, *mut f32, c_int) -> bool,
        name: unsafe extern "C" fn(*mut c_void) -> *const c_char,
        button: unsafe extern "C" fn(*mut c_void, c_int) -> bool,
        axis: unsafe extern "C" fn(*mut c_void, c_int) -> i16,
        vendor: unsafe extern "C" fn(*mut c_void) -> u16,
        product: unsafe extern "C" fn(*mut c_void) -> u16,
        connection: unsafe extern "C" fn(*mut c_void) -> c_int,
    }

    fn candidates() -> Vec<std::path::PathBuf> {
        let mut v = Vec::new();
        let file = if cfg!(windows) { "SDL3.dll" } else { "libSDL3.so.0" };
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            v.push(dir.join(file));
        }
        v.push(file.into());
        v
    }

    unsafe fn load() -> Option<Api> {
        let lib = candidates().into_iter().find_map(|p| unsafe { libloading::Library::new(&p) }.ok())?;
        unsafe {
            let version: libloading::Symbol<unsafe extern "C" fn() -> c_int> = lib.get(b"SDL_GetVersion\0").ok()?;
            let v = version();
            if v < 3_002_000 {
                eprintln!("[gyro] SDL {v} is older than 3.2: no controller motion sensors");
                return None;
            }
            let hint: libloading::Symbol<unsafe extern "C" fn(*const c_char, *const c_char) -> bool> = lib.get(b"SDL_SetHint\0").ok()?;
            // No window of SDL's own; Steam's controllers stay Steam's (SDL
            // would take the Deck's controls out of Steam's lizard mode).
            // A DualSense or DualShock 4 over Bluetooth sends motion data
            // only in its full reports, and SDL's switch to them is one
            // way: Windows' own reading of the pad (Homeport's menus, the
            // game's buttons through gilrs) then sees nothing until the
            // controller is switched off and on. So no Bluetooth sensor
            // for them unless SWRC_BT_GYRO=1 (then devices.rs reads the
            // pad through SDL while the game runs); over USB the reports
            // stay the same and the sensor works.
            let bt_gyro = crate::env_flag!("SWRC_BT_GYRO");
            let enhanced = if bt_gyro { c"auto" } else { c"0" };
            eprintln!(
                "[gyro] PlayStation controllers over Bluetooth: motion sensor {}",
                if bt_gyro { "on (SWRC_BT_GYRO=1; the pad stays in its full report mode until switched off)" } else { "off (their report mode is left alone; USB ones have it; SWRC_BT_GYRO=1: on)" }
            );
            for (k, val) in [
                (c"SDL_JOYSTICK_ENHANCED_REPORTS", enhanced),
                (c"SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", c"1"),
                (c"SDL_JOYSTICK_HIDAPI_STEAMDECK", c"0"),
                (c"SDL_JOYSTICK_HIDAPI_STEAM", c"0"),
                (c"SDL_JOYSTICK_HIDAPI_STEAM_HORI", c"0"),
            ] {
                hint(k.as_ptr(), val.as_ptr());
            }
            let init: libloading::Symbol<unsafe extern "C" fn(u32) -> bool> = lib.get(b"SDL_Init\0").ok()?;
            if !init(INIT_GAMEPAD) {
                eprintln!("[gyro] SDL_Init failed: no controller motion sensors");
                return None;
            }
            macro_rules! f {
                ($n:literal) => {
                    *lib.get(concat!($n, "\0").as_bytes()).ok()?
                };
            }
            Some(Api {
                update: f!("SDL_UpdateGamepads"),
                gamepads: f!("SDL_GetGamepads"),
                free: f!("SDL_free"),
                open: f!("SDL_OpenGamepad"),
                close: f!("SDL_CloseGamepad"),
                has_sensor: f!("SDL_GamepadHasSensor"),
                enable: f!("SDL_SetGamepadSensorEnabled"),
                data: f!("SDL_GetGamepadSensorData"),
                name: f!("SDL_GetGamepadName"),
                button: f!("SDL_GetGamepadButton"),
                axis: f!("SDL_GetGamepadAxis"),
                vendor: f!("SDL_GetGamepadVendor"),
                product: f!("SDL_GetGamepadProduct"),
                connection: f!("SDL_GetGamepadConnectionState"),
                _lib: lib,
            })
        }
    }

    pub fn run() {
        let Some(api) = (unsafe { load() }) else { return };
        eprintln!("[gyro] SDL 3 loaded: controllers with a motion sensor aim the pointer");
        let mut seen: Vec<u32> = Vec::new();
        let mut pad: Option<(*mut c_void, String, u16, u16)> = None;
        let mut scan = Instant::now() - Duration::from_secs(10);
        let mut last = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(4));
            unsafe { (api.update)() };
            if pad.is_none() && scan.elapsed() >= Duration::from_secs(2) {
                scan = Instant::now();
                let mut n: c_int = 0;
                let ids = unsafe { (api.gamepads)(&mut n) };
                if !ids.is_null() {
                    let list: Vec<u32> = unsafe { std::slice::from_raw_parts(ids, n.max(0) as usize) }.to_vec();
                    unsafe { (api.free)(ids.cast()) };
                    for id in list {
                        if seen.contains(&id) {
                            continue;
                        }
                        seen.push(id);
                        let g = unsafe { (api.open)(id) };
                        if g.is_null() {
                            continue;
                        }
                        let name = unsafe {
                            let p = (api.name)(g);
                            if p.is_null() { "controller".to_string() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                        };
                        let gyro = unsafe { (api.has_sensor)(g, SENSOR_GYRO) };
                        let (vendor, product) = unsafe { ((api.vendor)(g), (api.product)(g)) };
                        let link = match unsafe { (api.connection)(g) } {
                            1 => "wired",
                            2 => "wireless",
                            _ => "connection unknown",
                        };
                        eprintln!(
                            "[gyro] SDL controller \"{name}\" ({vendor:04x}:{product:04x}, {link}): motion sensor {}",
                            if gyro { "yes" } else { "no" }
                        );
                        if gyro && unsafe { (api.enable)(g, SENSOR_GYRO, true) } {
                            unsafe { (api.enable)(g, SENSOR_ACCEL, true) };
                            eprintln!(
                                "[gyro] SDL controller \"{name}\": its buttons and sticks are read through SDL too (with its sensor on, a Bluetooth DualSense or DualShock 4 stops reporting to Windows' own controller reading)"
                            );
                            pad = Some((g, name, vendor, product));
                            break;
                        }
                        unsafe { (api.close)(g) };
                    }
                }
            }
            let dt = last.elapsed().as_secs_f32();
            last = Instant::now();
            if let Some((g, name, vendor, product)) = &pad {
                let (mut gy, mut ac) = ([0f32; 3], [0f32; 3]);
                if !unsafe { (api.data)(*g, SENSOR_GYRO, gy.as_mut_ptr(), 3) } {
                    // Unplugged: look again.
                    unsafe { (api.close)(*g) };
                    pad = None;
                    seen.clear();
                    super::set_pad(None);
                    continue;
                }
                let buttons = std::array::from_fn(|i| unsafe { (api.button)(*g, i as c_int) });
                let raw: [i16; 6] = std::array::from_fn(|i| unsafe { (api.axis)(*g, i as c_int) });
                super::set_pad(Some(super::SdlPad { vendor: *vendor, product: *product, buttons, axes: super::sdl_axes(raw) }));
                let has_accel = unsafe { (api.data)(*g, SENSOR_ACCEL, ac.as_mut_ptr(), 3) };
                let (rate, grav) = super::from_sdl(gy, ac);
                super::feed(&format!("SDL controller \"{name}\""), rate, dt, has_accel.then_some(grav));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deck_report_lying_flat() {
        // A report taken from a Deck lying still on a table.
        let hex = "01000940ec684d0000000000000000000000000000000000550004ff1241000000000000e26d2dff27ffa24100000000e2028afce5fffdf7000000000e00feff";
        let b: Vec<u8> = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let (rate, g) = parse_deck(&b).unwrap();
        assert_eq!(rate, [0.0; 3]);
        assert!((g[2] + 1.0).abs() < 0.03, "{g:?}");
        assert!(g[0].abs() < 0.03 && g[1].abs() < 0.03);
        assert!(parse_deck(&b[..20]).is_none());
    }

    #[test]
    fn sdl_frame() {
        // Lying flat, face up: SDL's y is up, reaction +g.
        let (_, g) = from_sdl([0.0; 3], [0.0, 9.80665, 0.0]);
        assert!((g[2] + 1.0).abs() < 1e-5 && g[0].abs() < 1e-6 && g[1].abs() < 1e-6);
        // Turning left about the up axis: SDL +y, the Switch's +z.
        let (r, _) = from_sdl([0.0, std::f32::consts::TAU, 0.0], [0.0; 3]);
        assert!((r[2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn sdl_axes_up_is_positive() {
        let a = sdl_axes([32767, -32768, -32768, 32767, 32767, 0]);
        assert_eq!(a, [1.0, 1.0, -1.0, -1.0, 1.0, 0.0]);
    }

    #[test]
    fn fake_script() {
        assert_eq!(parse_fake("10-20:0,0,-0.1; 30-40:0.1,0,0"), vec![(10, 20, [0.0, 0.0, -0.1]), (30, 40, [0.1, 0.0, 0.0])]);
    }
}
