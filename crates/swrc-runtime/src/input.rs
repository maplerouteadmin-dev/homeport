//! Controller input: host state (set by the window or tests) written into the
//! guest's hid shared memory as player 1's Pro Controller, in the layout libnx
//! reads (offsets from libnx's hid.h, measured with devkitA64).

use crate::memory::GuestMemory;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// HidNpadButton bits.
pub mod button {
    pub const A: u64 = 1 << 0;
    pub const B: u64 = 1 << 1;
    pub const X: u64 = 1 << 2;
    pub const Y: u64 = 1 << 3;
    pub const STICK_L: u64 = 1 << 4;
    pub const STICK_R: u64 = 1 << 5;
    pub const L: u64 = 1 << 6;
    pub const R: u64 = 1 << 7;
    pub const ZL: u64 = 1 << 8;
    pub const ZR: u64 = 1 << 9;
    pub const PLUS: u64 = 1 << 10;
    pub const MINUS: u64 = 1 << 11;
    pub const LEFT: u64 = 1 << 12;
    pub const UP: u64 = 1 << 13;
    pub const RIGHT: u64 = 1 << 14;
    pub const DOWN: u64 = 1 << 15;
    pub const STICK_L_LEFT: u64 = 1 << 16;
    pub const STICK_L_UP: u64 = 1 << 17;
    pub const STICK_L_RIGHT: u64 = 1 << 18;
    pub const STICK_L_DOWN: u64 = 1 << 19;
    pub const STICK_R_LEFT: u64 = 1 << 20;
    pub const STICK_R_UP: u64 = 1 << 21;
    pub const STICK_R_RIGHT: u64 = 1 << 22;
    pub const STICK_R_DOWN: u64 = 1 << 23;
}

pub const STICK_MAX: i32 = 0x7FFF;

/// The frame the live script's DRAWLOG line asked for (0: none).
pub static LIVE_DRAWLOG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The frame the live script's DUMP line asked for (0: none).
pub static LIVE_DUMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tracing turned on from the live script (SWRC_PRESS_LIVE).
pub static LIVE_TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn live_trace() -> bool {
    LIVE_TRACE.load(std::sync::atomic::Ordering::Relaxed)
}

/// A scripted press: (buttons, first frame, end frame, period).
type Press = (u64, u64, u64, u64);

/// Parses "A:600-6000/90;PLUS:300-301/1" (button, frame range, period),
/// shifting frames by `base`.
fn parse_script(text: &str, base: u64) -> Vec<Press> {
    text.split([';', '\n'])
        .filter_map(|part| {
            let (name, range) = part.trim().split_once(':')?;
            let (range, period) = range.split_once('/').unwrap_or((range, "1"));
            let (from, to) = range.split_once('-')?;
            let b = match name.to_ascii_uppercase().as_str() {
                "A" => button::A,
                "B" => button::B,
                "X" => button::X,
                "Y" => button::Y,
                "L" => button::L,
                "R" => button::R,
                "ZL" => button::ZL,
                "ZR" => button::ZR,
                "PLUS" => button::PLUS,
                "MINUS" => button::MINUS,
                "UP" => button::UP | button::STICK_L_UP,
                "DOWN" => button::DOWN | button::STICK_L_DOWN,
                "LEFT" => button::LEFT | button::STICK_L_LEFT,
                "RIGHT" => button::RIGHT | button::STICK_L_RIGHT,
                _ => return None,
            };
            let (from, to): (u64, u64) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
            Some((b, base + from, base + to, period.trim().parse::<u64>().ok()?.max(1)))
        })
        .collect()
}

fn held_by(script: &[Press], frame: u64) -> u64 {
    script
        .iter()
        .filter(|(_, from, to, period)| frame >= *from && frame < *to && (frame - from) % period < 4.min(*period))
        .fold(0, |acc, (b, ..)| acc | b)
}

/// Buttons a test script holds at presented frame `frame`, from
/// SWRC_PRESS="A:600-6000/90;PLUS:300-301/1": button, frame range, period
/// (each press lasts a few frames). With SWRC_PRESS_LIVE=<file>, the file is
/// re-read whenever it changes and its script (same format, frames relative
/// to when it was read) is added, for driving a running game step by step.
/// None when no script is set.
pub fn scripted(frame: u64) -> Option<u64> {
    static SCRIPT: std::sync::OnceLock<Vec<Press>> = std::sync::OnceLock::new();
    /// The live script file's modification time and script.
    static LIVE: std::sync::Mutex<(Option<std::time::SystemTime>, Vec<Press>)> = std::sync::Mutex::new((None, Vec::new()));
    let script = SCRIPT.get_or_init(|| parse_script(&std::env::var("SWRC_PRESS").unwrap_or_default(), 0));
    let live = std::env::var_os("SWRC_PRESS_LIVE");
    if script.is_empty() && live.is_none() {
        return None;
    }
    let mut held = held_by(script, frame);
    if let Some(path) = live {
        let mut l = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        if frame.is_multiple_of(5)
            && let Ok(m) = std::fs::metadata(&path).and_then(|m| m.modified())
            && l.0 != Some(m)
        {
            l.0 = Some(m);
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            // A line "TRACE" turns on IPC and SVC tracing (debugging).
            LIVE_TRACE.store(text.lines().any(|l| l.trim() == "TRACE"), std::sync::atomic::Ordering::Relaxed);
            // "CALLTRACE <frames> <file>": trace the next frames into a file.
            for l in text.lines() {
                let mut w = l.split_whitespace();
                if w.next() == Some("CALLTRACE") {
                    let frames = w.next().and_then(|v| v.parse().ok()).unwrap_or(3);
                    let file = w.next().unwrap_or("calltrace.txt").to_string();
                    crate::calltrace::arm(frames, file);
                }
            }
            // A line "DRAWLOG": the next frame's draws are logged (as
            // SWRC_DRAWLOG).
            if text.lines().any(|l| l.trim() == "DRAWLOG") {
                LIVE_DRAWLOG.store(PRESENTED.load(std::sync::atomic::Ordering::Relaxed) + 2, std::sync::atomic::Ordering::Relaxed);
            }
            // A line "DUMP": the next frame's textures and render targets
            // are written to targets/ (as SWRC_DUMP_TEXTURES/TARGETS).
            if text.lines().any(|l| l.trim() == "DUMP") {
                LIVE_DUMP.store(PRESENTED.load(std::sync::atomic::Ordering::Relaxed) + 2, std::sync::atomic::Ordering::Relaxed);
            }
            // A line "DIFF" arms differential testing (SWRC_DIFF) for a few frames.
            if text.lines().any(|l| l.trim() == "DIFF") {
                crate::diff::arm(crate::envs::var("SWRC_DIFF_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(4));
            }
            l.1 = parse_script(&text, frame);
            eprintln!("swrc: live script at frame {frame}");
        }
        held |= held_by(&l.1, frame);
    }
    Some(held)
}

/// Continue a save past the opening: A pressed at the title (after the
/// logo has shown) unless the player presses something first. Armed by the
/// host when a save with progress was chosen.
static AUTO_CONTINUE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The frames (as presented) A is held at: the title shows its logo by
/// frame ~540 and "Continue" by ~600 (Pokémon Shield); a second and third
/// press in case the first came early.
const AUTO_CONTINUE_AT: [u64; 3] = [640, 700, 760];

/// Frames the game has presented (for timing the press).
static PRESENTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn note_presented(n: u64) {
    PRESENTED.store(n, std::sync::atomic::Ordering::Relaxed);
}
pub fn presented() -> u64 {
    PRESENTED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn arm_auto_continue() {
    AUTO_CONTINUE.store(true, std::sync::atomic::Ordering::Relaxed);
}
pub fn auto_continue_armed() -> bool {
    AUTO_CONTINUE.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn cancel_auto_continue() {
    AUTO_CONTINUE.store(false, std::sync::atomic::Ordering::Relaxed);
}
/// Whether A should be held now (presented frame `frame`); disarms after
/// the last press.
pub fn auto_continue_now(frame: u64) -> bool {
    if frame > AUTO_CONTINUE_AT[AUTO_CONTINUE_AT.len() - 1] + 8 {
        cancel_auto_continue();
        return false;
    }
    AUTO_CONTINUE_AT.iter().any(|&f| frame >= f && frame < f + 5)
}

pub const MAX_PLAYERS: usize = 8;

/// Controllers connected now (at least player 1, the keyboard): what the
/// controller applet reports to a game asking for players (party play).
pub static CONNECTED_PLAYERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

/// One controller sample: (buttons, left stick, right stick).
pub type PadSample = (u64, (i32, i32), (i32, i32));

#[derive(Default)]
struct PlayerSlot {
    connected: AtomicBool,
    buttons: AtomicU64,
    stick: [AtomicI32; 4],
}

/// Controller state for up to eight players, shared between the host
/// (window, gamepads, tests) and the runtime.
pub struct InputState {
    players: [PlayerSlot; MAX_PLAYERS],
    generation: AtomicU64,
}

impl Default for InputState {
    fn default() -> Self {
        let s = InputState {
            players: Default::default(),
            generation: AtomicU64::new(0),
        };
        // Player 1 is present from the start (keyboard), as on a console with
        // a controller attached.
        s.players[0].connected.store(true, Ordering::Relaxed);
        s
    }
}

impl InputState {
    /// Sets player 1's state (connected).
    pub fn set(&self, buttons: u64, stick_l: (i32, i32), stick_r: (i32, i32)) {
        self.set_player(0, Some((buttons, stick_l, stick_r)));
    }

    /// Sets a player's state; `None` disconnects the controller.
    pub fn set_player(&self, player: usize, sample: Option<PadSample>) {
        let Some(p) = self.players.get(player) else { return };
        let (b, l, r) = sample.unwrap_or_default();
        p.connected.store(sample.is_some(), Ordering::Relaxed);
        let n = self.players.iter().filter(|q| q.connected.load(Ordering::Relaxed)).count();
        CONNECTED_PLAYERS.store(n, Ordering::Relaxed);
        p.buttons.store(b, Ordering::Relaxed);
        for (slot, v) in p.stick.iter().zip([l.0, l.1, r.0, r.1]) {
            slot.store(v, Ordering::Relaxed);
        }
        self.generation.fetch_add(1, Ordering::Release);
    }

    fn snapshot(&self, player: usize) -> Option<(u64, [i32; 2], [i32; 2])> {
        let p = &self.players[player];
        if !p.connected.load(Ordering::Relaxed) {
            return None;
        }
        let v: Vec<i32> = p.stick.iter().map(|a| a.load(Ordering::Relaxed)).collect();
        let (l, r) = ([v[0], v[1]], [v[2], v[3]]);
        let mut b = p.buttons.load(Ordering::Relaxed);
        // Stick-direction pseudo buttons, as hid reports them.
        let dir = |v: [i32; 2], bits: [u64; 4]| {
            let t = STICK_MAX / 2;
            (if v[0] < -t { bits[0] } else { 0 })
                | (if v[1] > t { bits[1] } else { 0 })
                | (if v[0] > t { bits[2] } else { 0 })
                | (if v[1] < -t { bits[3] } else { 0 })
        };
        b |= dir(l, [button::STICK_L_LEFT, button::STICK_L_UP, button::STICK_L_RIGHT, button::STICK_L_DOWN]);
        b |= dir(r, [button::STICK_R_LEFT, button::STICK_R_UP, button::STICK_R_RIGHT, button::STICK_R_DOWN]);
        Some((b, l, r))
    }
}

// HidSharedMemory layout.
const NPAD: u64 = 0x9A00;
const NPAD_ENTRY: u64 = 0x5000;
const STYLE_SET: u64 = 0x0;
const FULL_KEY_LIFO: u64 = 0x28;
/// NpadInternalState: the handheld lifo follows the full-key one.
const HANDHELD_LIFO: u64 = 0x378;
/// The Handheld npad's entry (after No1-No8).
const HANDHELD_INDEX: u64 = 8;
const DEVICE_TYPE: u64 = 0x4188;
const SYSTEM_PROPERTIES: u64 = 0x4190;
const BATTERY_LEVEL: u64 = 0x419C;
const LIFO_ENTRIES: u64 = 17;
const LIFO_STORAGE: u64 = 0x20;
const STORAGE_SIZE: u64 = 0x30;

const STYLE_FULL_KEY: u32 = 1;
const STYLE_HANDHELD: u32 = 2;
const DEVICE_FULL_KEY: u32 = 1;
/// HandheldLeft | HandheldRight
const DEVICE_HANDHELD: u32 = (1 << 2) | (1 << 3);
const ATTR_IS_CONNECTED: u32 = 1;
/// is_abxy_button_oriented | is_plus_available | is_minus_available | is_directional_buttons_available
const SYSTEM_PROPS: u64 = (1 << 11) | (1 << 13) | (1 << 14) | (1 << 15);
const MIN_INTERVAL: Duration = Duration::from_millis(4);

/// The touch screen's lifo (TouchScreenState: sampling number, touch count,
/// reserved, 16 TouchStates of 0x28 bytes; each kept behind its own
/// sampling number).
const TOUCH: u64 = 0x400;
const TOUCH_STORAGE_SIZE: u64 = 8 + 0x10 + 16 * 0x28;

#[derive(Default, Clone, Copy)]
struct LifoCursor {
    sampling: u64,
    tail: u64,
    count: u64,
    connected: bool,
}

/// Writes controller samples into the hid shared memory's npad lifos
/// (player N uses npad entry N-1).
#[derive(Default)]
pub struct HidWriter {
    players: [LifoCursor; MAX_PLAYERS],
    handheld: LifoCursor,
    touch: LifoCursor,
    last: Option<Instant>,
    last_generation: u64,
}

impl HidWriter {
    /// Appends samples when the input changed or enough time passed.
    pub fn update(&mut self, mem: &mut GuestMemory, shmem: u64, input: &InputState) {
        if std::env::var_os("SWRC_NO_PAD").is_some() {
            return;
        }
        let generation = input.generation.load(Ordering::Acquire);
        let due = self.last.is_none_or(|t| t.elapsed() >= MIN_INTERVAL);
        if !due && generation == self.last_generation {
            return;
        }
        self.last = Some(Instant::now());
        self.last_generation = generation;
        for player in 0..MAX_PLAYERS {
            let sample = input.snapshot(player);
            let npad = shmem + NPAD + player as u64 * NPAD_ENTRY;
            // SWRC_HANDHELD_ONLY: player 1 is only the handheld controls (debugging).
            let full = if player == 0 && crate::env_flag!("SWRC_HANDHELD_ONLY") {
                None
            } else {
                sample
            };
            write_npad(mem, npad, &mut self.players[player], full, STYLE_FULL_KEY, DEVICE_FULL_KEY, FULL_KEY_LIFO);
            // Player 1 is also the console's own controls (handheld mode):
            // many titles read only the Handheld npad.
            if player == 0 {
                let handheld = shmem + NPAD + HANDHELD_INDEX * NPAD_ENTRY;
                write_npad(mem, handheld, &mut self.handheld, sample, STYLE_HANDHELD, DEVICE_HANDHELD, HANDHELD_LIFO);
            }
        }
        write_touch(mem, shmem + TOUCH, &mut self.touch);
    }
}

/// Appends a touch screen sample with no fingers down. A console's touch
/// lifo always has samples: Animal Crossing's UI read the count of a state
/// the SDK never filled (an empty lifo) and walked off its stack.
fn write_touch(mem: &mut GuestMemory, lifo: u64, cur: &mut LifoCursor) {
    if !cur.connected {
        let _ = mem.write_u64(lifo + 8, LIFO_ENTRIES);
        cur.connected = true;
    }
    cur.sampling += 1;
    let idx = if cur.count == 0 { 0 } else { (cur.tail + 1) % LIFO_ENTRIES };
    let slot = lifo + LIFO_STORAGE + idx * TOUCH_STORAGE_SIZE;
    let mut state = vec![0u8; TOUCH_STORAGE_SIZE as usize];
    state[0..8].copy_from_slice(&cur.sampling.to_le_bytes());
    state[8..16].copy_from_slice(&cur.sampling.to_le_bytes());
    // Touch count (+0x10 of the state) stays 0.
    let _ = mem.write(slot, &state);
    cur.tail = idx;
    cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
    let _ = mem.write_u64(lifo + 16, cur.tail);
    let _ = mem.write_u64(lifo + 24, cur.count);
}

/// Appends one sample to an npad entry's lifo (or marks it unplugged).
fn write_npad(mem: &mut GuestMemory, npad: u64, cur: &mut LifoCursor, sample: Option<(u64, [i32; 2], [i32; 2])>, style: u32, device: u32, lifo_off: u64) {
    let Some((buttons, l, r)) = sample else {
        if cur.connected {
            // Unplugged: the style set goes away; readers stop reading the lifo.
            let _ = mem.write_u32(npad + STYLE_SET, 0);
            let _ = mem.write_u32(npad + DEVICE_TYPE, 0);
            cur.connected = false;
        }
        return;
    };
    if !cur.connected {
        let _ = mem.write_u32(npad + STYLE_SET, style);
        let _ = mem.write_u32(npad + DEVICE_TYPE, device);
        let _ = mem.write_u64(npad + SYSTEM_PROPERTIES, SYSTEM_PROPS);
        let _ = mem.write_u32(npad + BATTERY_LEVEL, 4);
        let _ = mem.write_u64(npad + lifo_off + 8, LIFO_ENTRIES);
        cur.connected = true;
    }
    cur.sampling += 1;
    let idx = if cur.count == 0 { 0 } else { (cur.tail + 1) % LIFO_ENTRIES };
    let lifo = npad + lifo_off;
    let slot = lifo + LIFO_STORAGE + idx * STORAGE_SIZE;
    let mut state = Vec::with_capacity(STORAGE_SIZE as usize);
    state.extend_from_slice(&cur.sampling.to_le_bytes());
    state.extend_from_slice(&cur.sampling.to_le_bytes());
    state.extend_from_slice(&buttons.to_le_bytes());
    for v in [l[0], l[1], r[0], r[1]] {
        state.extend_from_slice(&v.to_le_bytes());
    }
    state.extend_from_slice(&ATTR_IS_CONNECTED.to_le_bytes());
    state.extend_from_slice(&0u32.to_le_bytes());
    let _ = mem.write(slot, &state);
    cur.tail = idx;
    cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
    let _ = mem.write_u64(lifo + 16, cur.tail);
    let _ = mem.write_u64(lifo + 24, cur.count);
}

/// Default keyboard layout (also shown by `swrc run --help`).
pub const KEYBOARD_HELP: &str = "\
Keyboard: D-pad = arrow keys; A/B/X/Y = L/K/I/J (Switch layout); L/R = Q/E; ZL/ZR = Z/C;
          + = Enter; - = Backspace; left stick = W/A/S/D (click: F); right stick = numpad 8/4/5/6 (click: numpad 0)
Gamepad:  the first connected controller also drives player 1 (face buttons by position: bottom = B, right = A)";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{GuestMemory, perm, state};

    #[test]
    fn players_get_their_own_npad_entries() {
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let input = InputState::default();
        input.set_player(1, Some((button::B, (0, 0), (0, 0))));
        let mut w = HidWriter::default();
        w.update(&mut mem, shm, &input);
        let entry = |p: u64| shm + NPAD + p * NPAD_ENTRY;
        assert_eq!(mem.read_u32(entry(0) + STYLE_SET).unwrap(), STYLE_FULL_KEY);
        assert_eq!(mem.read_u32(entry(1) + STYLE_SET).unwrap(), STYLE_FULL_KEY);
        assert_eq!(mem.read_u32(entry(2) + STYLE_SET).unwrap(), 0);
        // Player 2's newest sample has B pressed.
        let lifo = entry(1) + FULL_KEY_LIFO;
        let tail = mem.read_u64(lifo + 16).unwrap();
        let buttons = mem.read_u64(lifo + LIFO_STORAGE + tail * STORAGE_SIZE + 16).unwrap();
        assert_eq!(buttons, button::B);
        // Unplugging player 2 removes its style set.
        input.set_player(1, None);
        w.update(&mut mem, shm, &input);
        assert_eq!(mem.read_u32(entry(1) + STYLE_SET).unwrap(), 0);
    }
}
