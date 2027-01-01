//! NVN, the Switch's graphics API, implemented natively.
//!
//! Every retail title draws through NVN. A program gets NVN's functions from
//! `nvnBootstrapLoader(name)` and `nvnDeviceGetProcAddress(device, name)`;
//! here both hand out host functions (see `hle`), so the title's calls run
//! native code instead of the NVN driver in its SDK, and no GPU driver or
//! command stream is emulated underneath. One implementation serves every
//! title.
//!
//! Objects keep their state inside the memory the title reserves for them
//! (NVN's object sizes), so titles may copy them by value.
//!
//! Procs without an implementation yet stop the program with their name when
//! first called, which lists exactly what a title needs. With `--lenient`
//! they log their name once and return 0 instead (a survey of what a title
//! calls).

mod cmd;
pub use cmd::OpData;
pub(crate) use cmd::crop_frame;
pub use cmd::set_pace_at_acquire;
pub use cmd::set_exact_conditions;
pub use cmd::{download_image, download_image_late, land_linear_targets, occlusion_on, set_called_lists_stay, set_command_fences, set_command_memory_wraps, set_stale_lists, set_count_small_blocks, set_texture_copies_to_memory, set_zero_layer_views_whole, set_linear_read_back, set_occlusion, set_whole_window};
pub use draw::set_sampler_snapshot;
pub use draw::{exact_depth_equal, follow_depth_direction, set_capture_runs};
pub use cmd::{track, DELTA_AT, after_unlock, prebuild, PREBUILD_JOURNAL, pace_foreign_present, show_foreign_frame, last_job, texture_info, write_texture_rows};
mod draw;
pub use draw::set_missing_input_w_one;
pub use draw::list_variants;
pub mod layout;
pub mod objects;
mod opkind;
pub mod sig32;
mod state;

use crate::hle::{Call, Handler, Hle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The device's window origin is upper left (NVN's default is lower left).
pub static ORIGIN_UPPER_LEFT: AtomicBool = AtomicBool::new(false);
/// Front faces taken the other way round from what draw::draw works out
/// (per game, quirks.rs; SWRC_FLIPFRONT=1 flips them in any game).
/// Xenoblade Chronicles 2 (upper-left origin) needs it: its light-probe
/// volumes mark the stencil with their back faces and then light through
/// their front faces; with the faces swapped no pixel passed both, and its
/// whole 3D world was black but for rim light.
pub static FLIP_FRONT: AtomicBool = AtomicBool::new(false);
/// Virtual memory pools get memory of their own at initialisation (per
/// game, quirks.rs; SWRC_VIRTUAL_OWN=1 in any game), for games that map
/// physical pages into them piece by piece (sparse textures): without it
/// such a pool had no memory and its textures pointed at address 0.
pub static VIRTUAL_OWN_MEMORY: AtomicBool = AtomicBool::new(false);

pub fn virtual_own_memory() -> bool {
    VIRTUAL_OWN_MEMORY.load(Ordering::Relaxed) || crate::env_flag!("SWRC_VIRTUAL_OWN")
}
/// Whether viewports and scissors are flipped vertically. They are not:
/// with NVN's lower-left origin, clip-space bottom and window y = 0 land on
/// memory row 0 (OpenGL's layout), which is Vulkan's native mapping; only the
/// window texture is shown flipped (row 0 is the bottom of the screen).
/// Flipping here made every full-screen pass sample its source upside down.
/// SWRC_FLIP_Y=1 restores the flip (debugging).
pub fn flip_y() -> bool {
    static V: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| crate::envs::var("SWRC_FLIP_Y").is_some_and(|v| v == "1"));
    *V
}

/// The device's clip-space depth is [0, 1] (NVN's default is [-1, 1]).
pub static DEPTH_ZERO_TO_ONE: AtomicBool = AtomicBool::new(false);

/// Tegra X1 device properties (NVNdeviceInfo order), as NVN reports them.
/// Index 0/1 are the API version the title checks against its headers.
/// The NVN API version games are told (device info 0 and 1): each SDK's
/// driver reports its own and some games refuse another major version
/// (Animal Crossing 1.0.0, SDK 9.3.1, wants 53 and minor >= 312 and skips
/// its graphics set-up otherwise; Wonder, SDK 16.2, wants 55 >= 15; Shield,
/// SDK 7.3.2, doesn't check). Set at load from the game's SDK version
/// (set_api_version_for_sdk); SWRC_NVN_VERSION=53.313 overrides it.
static API_VERSION: std::sync::Mutex<(i32, i32)> = std::sync::Mutex::new((55, 15));

/// Chooses the NVN API version for a game built with NintendoSDK `major.minor`.
pub fn set_api_version_for_sdk(sdk: Option<(u32, u32)>) {
    let forced = crate::envs::var("SWRC_NVN_VERSION").and_then(|v| {
        let (a, b) = v.split_once('.')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    let (version, why) = match (forced, sdk) {
        (Some(v), _) => (v, "SWRC_NVN_VERSION".to_string()),
        // Breath of the Wild 1.0.0 (SDK 0.12) wants 52 and minor >= 32.
        (None, Some((0, n))) => ((52, 32), format!("NintendoSDK 0.{n}")),
        (None, Some((m, n))) if m < 15 => ((53, 313), format!("NintendoSDK {m}.{n}")),
        (None, Some((m, n))) => ((55, 15), format!("NintendoSDK {m}.{n}")),
        (None, None) => ((55, 15), "SDK version not found".to_string()),
    };
    *API_VERSION.lock().unwrap() = version;
    eprintln!("[nvn] API version {}.{} ({why})", version.0, version.1);
}

/// Device properties a game is told instead of DEVICE_INFO's (quirks.rs),
/// and SWRC_NVN_INFO=<index>=<value>,... (hex index, decimal value) for
/// trying others.
static INFO_OVERRIDES: std::sync::Mutex<Vec<(usize, i32)>> = std::sync::Mutex::new(Vec::new());

pub fn set_device_info_override(index: usize, value: i32) {
    INFO_OVERRIDES.lock().unwrap().push((index, value));
}

fn info_override(index: usize) -> Option<i32> {
    static ENV: std::sync::LazyLock<Vec<(usize, i32)>> = std::sync::LazyLock::new(|| {
        crate::envs::var("SWRC_NVN_INFO")
            .unwrap_or_default()
            .split(',')
            .filter_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                Some((usize::from_str_radix(k.trim().trim_start_matches("0x"), 16).ok()?, v.trim().parse().ok()?))
            })
            .collect()
    });
    let pick = |list: &[(usize, i32)]| list.iter().rev().find(|(i, _)| *i == index).map(|(_, v)| *v);
    pick(&ENV).or_else(|| pick(&INFO_OVERRIDES.lock().unwrap()))
}

/// A game whose SDK's driver reported another version than its SDK number
/// suggests (quirks.rs); SWRC_NVN_VERSION still wins.
pub fn set_api_version_for_game(version: (i32, i32), game: &str) {
    if crate::envs::var("SWRC_NVN_VERSION").is_some() {
        return;
    }
    *API_VERSION.lock().unwrap() = version;
    eprintln!("[nvn] API version {}.{} ({game})", version.0, version.1);
}

const DEVICE_INFO: [i32; 0x60] = [
    55, 15, 14, 65536, 256, 8, 16, 4, 16, 32, 16, 4, 4, 4, 16, 32, // 0x00
    32, 256, 256, 4, 8, 512, 256, 2, 256, 4096, 131072, 16, 1536, 1024, 64, 1536, // 0x10
    65535, 65535, 65535, 8, 1048576, 4096, 16, 4096, 1, 1, 1, 262144, 15, 2048, 1, 1, // 0x20
    14, 5, 1, 8, 8, 4, 32, 128, 32, 128, 65536, 1, 4, 16384, 134217728, 2048, // 0x30
    16384, 16384, 1, 1, 1, 1, 5, 1, 1, 1, 1, 1, 1, 16, 1024, 32, // 0x40
    4096, 65536, 65536, 256, 16384, 262144, 4096, 1, 4, 2, 0, 4096, 16384, 4096, 128, 4096, // 0x50
];

const DEVICE_MAGIC: u32 = u32::from_le_bytes(*b"NVdv");

/// nvnDeviceGetInteger's answer for property `what` (None: unknown).
fn device_integer(what: usize) -> Option<i32> {
    if what <= 1 {
        let (major, minor) = *API_VERSION.lock().unwrap();
        return Some(if what == 0 { major } else { minor });
    }
    // Three more properties follow the table in API 55 (values as
    // Project Dodo read them from the SDK 16.2 driver).
    if let Some(v) = info_override(what) {
        return Some(v);
    }
    match what {
        0x60 => Some(0xFFFF),
        0x61 => Some(1),
        0x62 => Some(0),
        // Six more by SDK 20.5, whose driver answers so (FireRed and
        // LeafGreen's emulator reads every property at its start).
        0x63 | 0x67 => Some(256),
        0x64 => Some(16),
        0x65 | 0x66 => Some(65535),
        0x68 => Some(16383),
        _ => DEVICE_INFO.get(what).copied(),
    }
}

fn wr32(c: &mut Call, addr: u64, v: u32) {
    let _ = c.k.mem.write(addr, &v.to_le_bytes());
}
fn rd32(c: &Call, addr: u64) -> u32 {
    c.k.mem.read_u32(addr).unwrap_or(0)
}
fn zero(c: &mut Call, addr: u64, len: usize) {
    let _ = c.k.mem.write(addr, &vec![0u8; len]);
}

/// The guest pointer stored at `a` (a 32-bit program's are 4 bytes; the
/// 64-bit read is exactly the old one).
pub(crate) fn read_ptr(c: &(impl crate::hle::CallArgs + ?Sized), a: u64) -> u64 {
    read_ptr_in(crate::abi32::is_32bit(), c, a)
}

/// Entry `i` of a guest array of pointers (`const NVNtexture *const *`).
pub(crate) fn ptr_at(c: &(impl crate::hle::CallArgs + ?Sized), list: u64, i: u64) -> u64 {
    ptr_at_in(crate::abi32::is_32bit(), c, list, i)
}

fn read_ptr_in(a32: bool, c: &(impl crate::hle::CallArgs + ?Sized), a: u64) -> u64 {
    if a32 {
        let b = c.read_vec(a, 4);
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64
    } else {
        c.r64(a)
    }
}

fn ptr_at_in(a32: bool, c: &(impl crate::hle::CallArgs + ?Sized), list: u64, i: u64) -> u64 {
    read_ptr_in(a32, c, list + if a32 { 4 } else { 8 } * i)
}

/// Copies `n` entries of the guest pointer array at `list` to `dst` as
/// 8-byte entries (the runtime's own tables keep 64-bit pointers).
pub(crate) fn copy_ptr_list(c: &mut Call, dst: u64, list: u64, n: u64) {
    copy_ptr_list_in(crate::abi32::is_32bit(), c, dst, list, n)
}

fn copy_ptr_list_in(a32: bool, c: &mut Call, dst: u64, list: u64, n: u64) {
    if !a32 {
        return c.copy(dst, list, 8 * n as usize);
    }
    for i in 0..n {
        let p = if list == 0 { 0 } else { ptr_at_in(true, &*c, list, i) };
        c.w64(dst + 8 * i, p);
    }
}

/// 32-bit programs: the signature of every proc with a 64-bit or double
/// argument goes to the call ABI (abi32) unless it has one already.
fn note_signature(name: &str) {
    if crate::abi32::is_32bit()
        && crate::abi32::signature(name).is_none()
        && let Some(s) = sig32::abi_args(name)
    {
        crate::abi32::set_signature(name, &s);
    }
}

/// The procs implemented so far.
fn implemented(name: &str) -> Option<Handler> {
    let h: Handler = match name {
        "nvnBootstrapLoader" => Arc::new(bootstrap),
        // nvnDeviceGetProcAddress(device, name)
        "nvnDeviceGetProcAddress" => Arc::new(|c: &mut Call| {
            let name = c.cstr(c.arg(1));
            let addr = proc_address(&mut c.k.hle, &name);
            c.ret(addr);
        }),
        // Device builder: { flags }, all the oldest NVN writes of one (see
        // objects::BUILDER_WRITES).
        "nvnDeviceBuilderSetDefaults" => Arc::new(|c: &mut Call| wr32(c, c.arg(0), 0)),
        "nvnDeviceBuilderSetFlags" => Arc::new(|c: &mut Call| wr32(c, c.arg(0), c.arg(1) as u32)),
        "nvnDeviceBuilderGetFlags" => Arc::new(|c: &mut Call| {
            let v = rd32(c, c.arg(0));
            c.ret(v as u64)
        }),
        // Device: { magic, flags }
        "nvnDeviceInitialize" => Arc::new(|c: &mut Call| {
            let (dev, builder) = (c.arg(0), c.arg(1));
            let flags = rd32(c, builder);
            zero(c, dev, 0x40);
            wr32(c, dev, DEVICE_MAGIC);
            wr32(c, dev + 4, flags);
            c.ret(1);
        }),
        "nvnDeviceFinalize" => Arc::new(|c: &mut Call| wr32(c, c.arg(0), 0)),
        // Window origin (+8: 0 lower left, the default, 1 upper left) and depth
        // mode (+0xC: 0 near at -W, the default, 1 near at zero).
        "nvnDeviceSetWindowOriginMode" => Arc::new(|c: &mut Call| {
            let mode = c.arg(1) as u32;
            wr32(c, c.arg(0) + 8, mode);
            ORIGIN_UPPER_LEFT.store(mode == 1, Ordering::Relaxed);
            if c.k.hle.first_report(&format!("origin:{mode}")) {
                c.k.log_line(format!("[nvn] window origin: {}", if mode == 1 { "upper left" } else { "lower left" }));
            }
        }),
        "nvnDeviceGetWindowOriginMode" => Arc::new(|c: &mut Call| {
            let v = rd32(c, c.arg(0) + 8);
            c.ret(v as u64)
        }),
        "nvnDeviceSetDepthMode" => Arc::new(|c: &mut Call| {
            let mode = c.arg(1) as u32;
            wr32(c, c.arg(0) + 0xC, mode);
            DEPTH_ZERO_TO_ONE.store(mode == 1, Ordering::Relaxed);
            if c.k.hle.first_report(&format!("depthmode:{mode}")) {
                c.k.log_line(format!("[nvn] depth mode: {}", if mode == 1 { "near at 0" } else { "near at -w" }));
            }
        }),
        "nvnDeviceGetDepthMode" => Arc::new(|c: &mut Call| {
            let v = rd32(c, c.arg(0) + 0xC);
            c.ret(v as u64)
        }),
        // nvnDeviceGetInteger(device, info, int *out)
        "nvnDeviceGetInteger" => Arc::new(|c: &mut Call| {
            let what = c.arg(1) as usize;
            match device_integer(what) {
                Some(v) => wr32(c, c.arg(2), v as u32),
                None => c.fatal(format!("NVN device property 0x{what:x} is unknown")),
            }
        }),
        // nvnDeviceGetTimestampInNanoseconds(device, const NVNcounterData*):
        // our counter reports already hold nanoseconds ({value, timestamp}).
        "nvnDeviceGetTimestampInNanoseconds" => Arc::new(|c: &mut Call| {
            let p = c.arg(1);
            let ns = if p == 0 { 0 } else { c.k.mem.read_u64(p + 8).unwrap_or(0) };
            c.ret(ns)
        }),
        // Fast-clear registration is a hint: "not registered" keeps the normal clear.
        "nvnDeviceRegisterFastClearColor" | "nvnDeviceRegisterFastClearColori" | "nvnDeviceRegisterFastClearColorui" | "nvnDeviceRegisterFastClearDepth" => {
            Arc::new(|c: &mut Call| c.ret(0))
        }
        // Handles: a texture id (20 bits) with the sampler id above it.
        "nvnDeviceGetTextureHandle" => Arc::new(|c: &mut Call| {
            let (t, s) = (c.arg(1) & 0xF_FFFF, c.arg(2) & 0xFFF);
            c.ret(t | s << 20)
        }),
        "nvnDeviceGetTexelFetchHandle" | "nvnDeviceGetImageHandle" | "nvnDeviceGetSeparateTextureHandle" => Arc::new(|c: &mut Call| c.ret(c.arg(1) & 0xF_FFFF)),
        "nvnDeviceGetSeparateSamplerHandle" => Arc::new(|c: &mut Call| c.ret((c.arg(1) & 0xFFF) << 20)),
        _ => return objects::handler(name).or_else(|| state::handler(name)).or_else(|| cmd::handler(name)),
    };
    Some(h)
}

/// Lock-free versions of the hottest trivial procs (see hle::FastFn); each
/// matches its locked handler exactly.
pub fn fast_handler(name: &str) -> Option<crate::hle::FastFn> {
    use crate::hle::guest::{r32, r64, w32, w64};
    use objects::buf;
    let f: fn(&mut crate::cpu::Cpu, *mut u8) = match name {
        "nvnBufferMap" | "nvnBufferGetAddress" => |c, m| c.x[0] = r64(m, c.x[0] + buf::BASE).wrapping_add(r64(m, c.x[0] + buf::OFF)),
        "nvnBufferGetSize" => |c, m| c.x[0] = r64(m, c.x[0] + buf::SIZE),
        "nvnBufferGetMemoryPool" => |c, m| c.x[0] = r64(m, c.x[0] + buf::POOL),
        "nvnBufferGetMemoryOffset" => |c, m| c.x[0] = r64(m, c.x[0] + buf::OFF),
        "nvnDeviceGetTextureHandle" => |c, _| c.x[0] = (c.x[1] & 0xF_FFFF) | (c.x[2] & 0xFFF) << 20,
        "nvnDeviceGetTexelFetchHandle" | "nvnDeviceGetImageHandle" | "nvnDeviceGetSeparateTextureHandle" => |c, _| c.x[0] = c.x[1] & 0xF_FFFF,
        "nvnDeviceGetSeparateSamplerHandle" => |c, _| c.x[0] = (c.x[1] & 0xFFF) << 20,
        "nvnVertexStreamStateSetDefaults" => |c, m| w64(m, c.x[0], 0),
        "nvnVertexStreamStateSetStride" => |c, m| w32(m, c.x[0], c.x[1] as u32),
        "nvnVertexStreamStateGetStride" => |c, m| c.x[0] = r32(m, c.x[0]) as u64,
        "nvnVertexStreamStateSetDivisor" => |c, m| w32(m, c.x[0] + 4, c.x[1] as u32),
        "nvnVertexStreamStateGetDivisor" => |c, m| c.x[0] = r32(m, c.x[0] + 4) as u64,
        "nvnVertexAttribStateSetDefaults" => |c, m| w32(m, c.x[0], 0),
        "nvnDeviceFinalizeCommandHandle" => |_, _| {},
        // (An unknown property stops the game: the locked handler's.)
        "nvnDeviceGetInteger" if !crate::abi32::is_32bit() => |c, m| match device_integer(c.x[1] as usize) {
            Some(v) => w32(m, c.x[2], v as u32),
            None => crate::hle::decline_fast(),
        },
        _ => return state::fast_handler(name).or_else(|| objects::fast_handler(name)).or_else(|| cmd::fast_handler(name)),
    };
    Some(Box::new(f))
}

/// The guest address of proc `name` (a host function).
pub fn proc_address(hle: &mut Hle, name: &str) -> u64 {
    if name.is_empty() {
        return 0;
    }
    note_signature(name);
    hle.host_fn(&format!("nvn:{name}"), || {
        // SWRC_NVNCALLS=1: every NVN call with its first four arguments and
        // the caller (finding which call a title's start-up trips on).
        // SWRC_NVNCALLS=<text>: only calls whose name contains it.
        if crate::env_flag!("SWRC_NVNCALLS")
            && crate::envs::var("SWRC_NVNCALLS").is_none_or(|f| f == "1" || name.contains(f))
            && let Some(inner) = implemented(name)
        {
            let name = name.to_string();
            return Arc::new(move |c: &mut Call| {
                eprintln!("[nvncall] {name}({:x}, {:x}, {:x}, {:x})", c.arg(0), c.arg(1), c.arg(2), c.arg(3));
                let poll = crate::envs::var("SWRC_POLL").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                let before = poll.and_then(|a| c.k.mem.read_u64(a).ok());
                let r = inner(c);
                if let Some(a) = poll
                    && let after = c.k.mem.read_u64(a).ok()
                    && after != before
                {
                    eprintln!("[nvncall] {name} changed 0x{a:x}: {before:x?} -> {after:x?}");
                }
                r
            });
        }
        implemented(name).unwrap_or_else(|| {
            let name = name.to_string();
            Arc::new(move |c: &mut Call| {
                if c.k.lenient {
                    if c.k.hle.first_report(&name) {
                        c.k.log_line(format!("[nvn] {name} is not implemented (returning 0)"));
                    }
                    c.ret(0);
                } else {
                    c.fatal(format!("NVN {name} is not implemented yet"));
                }
            })
        })
    })
}

/// nvnBootstrapLoader(name): the entry point a title calls first.
fn bootstrap(c: &mut Call) {
    let name = c.cstr(c.arg(0));
    if c.k.trace_ipc {
        c.k.log_line(format!("[nvn] bootstrap {name}"));
    }
    let addr = proc_address(&mut c.k.hle, &name);
    c.ret(addr);
}

pub fn install(hle: &mut Hle) {
    hle.register("nvnBootstrapLoader", bootstrap);
}

/// The title renders with an upper-left window origin (else lower left).
pub fn origin_upper_left() -> bool {
    ORIGIN_UPPER_LEFT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Frames presented so far.
pub fn presents() -> u64 {
    cmd::PRESENTS.load(std::sync::atomic::Ordering::Relaxed)
}
