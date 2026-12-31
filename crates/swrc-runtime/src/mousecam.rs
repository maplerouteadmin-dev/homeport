//! A mouse camera without the right stick's top speed, for games whose
//! camera input the runtime can answer (hook sites, swrc-recomp hooks.rs).
//!
//! Breath of the Wild 1.9.0: every camera (CameraChase, the bow's
//! CameraAiming, CameraHorse...) reads the right stick through one function,
//! which writes two floats (x right, y up: a dead-zoned, squared tilt kept in
//! the unit circle) and turns by them x its speeds x the frame's length. The
//! mouse made that stick before, so even at the top sensitivity the camera
//! turned at most a full tilt's 85 degrees a second. While the mouse is
//! captured and moves, the runtime answers that function itself: the mouse's
//! motion in the frame, in degrees, over what a full tilt turns in that
//! frame, unclamped and linear. The chase-like cameras square the vertical
//! part once more; their site gives the mouse's part through unsquared.
//! Reading and numbers from Savage Wind (github.com/Revivedx/SavageWindRecomp,
//! runtime/hle/input.c rt_cam_stick, tools/patches.py _cam_stick, _cam_pitch;
//! MIT License): CameraChase turns 1.6 x 1.78 degrees a 30th of a second at
//! full horizontal tilt, 2.089 degrees vertically for 1 unsquared.
//! The game's Camera X-axis / Y-axis options (Inverted) turn the stick
//! around in the cameras' controller, which the mouse's input skips: two
//! sites tell the runtime the flags it read, and the mouse turns around the
//! same way (Savage Wind's rt_cam_reverse).
//! Where no camera reads it (the map, menus) the mouse stays the right stick
//! (devices.rs). SWRC_NO_MOUSE_CAMERA=1: always the stick.

use crate::hle::{GuestCall, Hle};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

/// Degrees a full horizontal tilt turns CameraChase in a 30th of a second.
const DEG_PER_TILT: f32 = 1.6 * YAW_PER_PITCH;
/// The cameras turn the horizontal part this much faster than the vertical.
const YAW_PER_PITCH: f32 = 1.78;
/// CameraChase's vertical turn for 1, unsquared, over its horizontal one.
const PITCH_LINEAR: f32 = DEG_PER_TILT / (2.0892 * YAW_PER_PITCH);
/// The bow's camera (CameraAiming) turns by no less than about this input:
/// smaller motion is added up until it reaches it (slow fine aiming).
const AIM_MIN_INPUT: f32 = 0.08;
/// Degrees per window pixel at mouse sensitivity 1 (devices.rs). The old
/// stick reached full tilt at about 1500 px/s, 85 degrees a second: this
/// keeps slow moves about as they were.
pub const DEG_PER_PX: f32 = 0.06;

struct State {
    /// Mouse motion since the frame's input was taken, degrees (x right, y down).
    pending: (f32, f32),
    /// The presented frame the input was taken at and when.
    frame: u64,
    at: Option<std::time::Instant>,
    /// This frame's camera input from the mouse, if it moved.
    input: Option<(f32, f32)>,
    /// The bow camera's motion held back (AIM_MIN_INPUT).
    aim: (f32, f32),
    /// CameraAiming's return address after its camera input (0: unknown).
    aim_lr: Option<u64>,
}

static STATE: Mutex<State> = Mutex::new(State { pending: (0.0, 0.0), frame: u64::MAX, at: None, input: None, aim: (0.0, 0.0), aim_lr: None });
/// Milliseconds (since EPOCH) of the last camera read through the site.
static READ_MS: AtomicU64 = AtomicU64::new(0);
/// The mouse gives this frame's camera input (for the pitch sites).
static MOUSE_NOW: AtomicBool = AtomicBool::new(false);
static LOGGED: AtomicBool = AtomicBool::new(false);
/// The game's Camera X-axis (bit 0) / Y-axis (bit 1) options: Inverted.
static REVERSE: AtomicU8 = AtomicU8::new(0);
/// The options read so far (same bits).
static KNOWN: AtomicU8 = AtomicU8::new(0);

/// The mouse's input turned around for the game's invert options.
fn reversed((x, y): (f32, f32), rev: u8) -> (f32, f32) {
    (if rev & 1 != 0 { -x } else { x }, if rev & 2 != 0 { -y } else { y })
}

fn now_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1
}

fn off() -> bool {
    crate::env_flag!("SWRC_NO_MOUSE_CAMERA")
}

/// A camera read its input through a site in the last quarter second: the
/// mouse's motion belongs to it (add), not to the right stick.
pub fn reading() -> bool {
    let t = READ_MS.load(Ordering::Relaxed);
    !off() && t != 0 && now_ms().saturating_sub(t) < 250
}

/// Captured mouse motion, in degrees (x right, y down).
pub fn add(dx: f32, dy: f32) {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.pending.0 += dx;
    s.pending.1 += dy;
}

/// SWRC_MOUSE_CAMERA_TEST="<x deg>,<y deg>:<from>-<to>": that much mouse
/// motion each presented frame in that range (headless tests).
fn test_motion(frame: u64) -> Option<(f32, f32)> {
    static T: std::sync::OnceLock<Option<(f32, f32, u64, u64)>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        let v = crate::envs::var("SWRC_MOUSE_CAMERA_TEST")?;
        let (d, r) = v.split_once(':')?;
        let (x, y) = d.split_once(',').unwrap_or((d, "0"));
        let (a, b) = r.split_once('-')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?, a.trim().parse().ok()?, b.trim().parse().ok()?))
    });
    t.and_then(|(x, y, a, b)| (frame >= a && frame < b).then_some((x, y)))
}

/// The frame's camera input from the mouse: taken once a presented frame,
/// as the game's cameras may read it several times in one.
fn frame_input(s: &mut State) -> Option<(f32, f32)> {
    let frame = crate::input::presented();
    if s.frame != frame {
        let now = std::time::Instant::now();
        // The frame's length in 30ths of a second, as the cameras scale
        // their turn by it.
        let ratio = s.at.map_or(1.0, |t| (now - t).as_secs_f32() * 30.0).clamp(0.25, 4.0);
        s.frame = frame;
        s.at = Some(now);
        let (mut dx, mut dy) = std::mem::take(&mut s.pending);
        if let Some((x, y)) = test_motion(frame) {
            (dx, dy) = (dx + x, dy + y);
        }
        s.input = (dx != 0.0 || dy != 0.0).then(|| {
            let k = 1.0 / (DEG_PER_TILT * if test_motion(frame).is_some() { 1.0 } else { ratio });
            (dx * k, -dy * k * YAW_PER_PITCH)
        });
    }
    s.input
}

/// The camera's stick input (x0: two floats out; x30: the caller).
fn cam_stick(c: &mut GuestCall) {
    if off() {
        c.decline();
        return;
    }
    READ_MS.store(now_ms(), Ordering::Relaxed);
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((mut vx, mut vy)) = frame_input(&mut s) else {
        s.aim = (0.0, 0.0);
        MOUSE_NOW.store(false, Ordering::Relaxed);
        c.decline();
        return;
    };
    MOUSE_NOW.store(true, Ordering::Relaxed);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        c.env.with_kernel(&mut |k| k.log_line("[mousecam] the mouse turns the camera directly (no stick top speed; SWRC_NO_MOUSE_CAMERA=1: off)".to_string()));
    }
    let aim_lr = *s.aim_lr.get_or_insert_with(|| {
        let mut at = 0;
        c.env.with_kernel(&mut |k| at = k.hle.hle_address("data:botw:aim_cam_lr").unwrap_or(0));
        // ldr s0, [sp, #0x50]; fcmp s0, #0.0 there, or it isn't the one.
        if at != 0 && c.r32(at) == 0xbd4053e0 && c.r32(at + 4) == 0x1e202008 { at } else { 0 }
    });
    if aim_lr != 0 && c.arg(30) == aim_lr {
        s.aim.0 += vx;
        s.aim.1 += vy;
        if s.aim.0 * s.aim.0 + s.aim.1 * s.aim.1 < AIM_MIN_INPUT * AIM_MIN_INPUT {
            (vx, vy) = (0.0, 0.0);
        } else {
            (vx, vy) = std::mem::take(&mut s.aim);
        }
    }
    drop(s);
    (vx, vy) = reversed((vx, vy), REVERSE.load(Ordering::Relaxed));
    let out = c.arg(0);
    if !crate::hle::guest::ok(out, 8) {
        c.decline();
        return;
    }
    crate::hle::guest::w32(c.m, out, vx.to_bits());
    crate::hle::guest::w32(c.m, out + 4, vy.to_bits());
}

/// A chase-like camera about to square the vertical part (s0; s1 holds
/// s0 x s0 already, the next instruction makes s3 = -s0 x s0 and the sign of
/// s0 picks one): from the mouse it goes through linear, scaled to turn as
/// far as the horizontal part.
fn cam_pitch(c: &mut GuestCall) {
    c.decline();
    if !MOUSE_NOW.load(Ordering::Relaxed) || off() {
        return;
    }
    let y = f32::from_bits(unsafe { c.cpu.q[0].d[0] } as u32) * PITCH_LINEAR;
    let root = y.abs().sqrt().copysign(y);
    c.cpu.q[0] = crate::cpu::VReg { d: [root.to_bits() as u64, 0] };
    c.cpu.q[1] = crate::cpu::VReg { d: [y.abs().to_bits() as u64, 0] };
}

/// Right after the cameras' controller read an invert option (w0: the
/// flag), every frame; its own stick handling goes on as it was.
fn set_reverse(c: &mut GuestCall, bit: u8) {
    c.decline();
    let on = c.arg(0) & 1 != 0;
    let was = if on { REVERSE.fetch_or(bit, Ordering::Relaxed) } else { REVERSE.fetch_and(!bit, Ordering::Relaxed) };
    // Logged when first read and when it changes.
    if KNOWN.fetch_or(bit, Ordering::Relaxed) & bit == 0 || (was & bit != 0) != on {
        let axis = if bit == 1 { 'X' } else { 'Y' };
        c.env.with_kernel(&mut |k| k.log_line(format!("[mousecam] the game's Camera {axis}-axis option: {}", if on { "Inverted" } else { "Normal" })));
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest("botw:cam_reverse_x", |c| set_reverse(c, 1));
    h.register_guest("botw:cam_reverse_y", |c| set_reverse(c, 2));
    h.register_guest("botw:cam_stick", cam_stick);
    h.register_guest("botw:cam_pitch", cam_pitch);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pitch_square_gives_the_linear_value_back() {
        for y in [0.3f32, -0.7, 2.5, -4.0] {
            let v = y * PITCH_LINEAR;
            let root = v.abs().sqrt().copysign(v);
            // fmul s1 = root^2 (set to |v|), fnmul s3 = -root^2, picked by root's sign.
            let picked = if root >= 0.0 { v.abs() } else { -(root * root) };
            assert!((picked - v).abs() < 1e-5, "{y}: {picked} vs {v}");
        }
    }

    #[test]
    fn the_invert_options_turn_the_mouse_around() {
        assert_eq!(reversed((0.5, -0.25), 0), (0.5, -0.25));
        assert_eq!(reversed((0.5, -0.25), 1), (-0.5, -0.25));
        assert_eq!(reversed((0.5, -0.25), 2), (0.5, 0.25));
        assert_eq!(reversed((0.5, -0.25), 3), (-0.5, 0.25));
    }

    #[test]
    fn a_full_tilt_is_its_degrees_in_a_frame() {
        let mut s = State { pending: (DEG_PER_TILT, 0.0), frame: u64::MAX, at: None, input: None, aim: (0.0, 0.0), aim_lr: None };
        let (x, y) = frame_input(&mut s).unwrap();
        assert!((x - 1.0).abs() < 1e-5 && y == 0.0);
        // Read again in the same frame: the same input, nothing new taken.
        assert_eq!(frame_input(&mut s), Some((x, y)));
    }
}
