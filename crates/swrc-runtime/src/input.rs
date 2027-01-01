//! Controller input: host state (set by the window or tests) written into the
//! guest's hid shared memory as player 1's Pro Controller, in the layout libnx
//! reads (offsets from libnx's hid.h, measured with devkitA64).

use crate::kernel::Event;
use crate::memory::GuestMemory;
use std::sync::Arc;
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

/// The frame the live script's OPLOG line asked for (0: none), and how many.
pub static LIVE_OPLOG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static LIVE_OPLOG_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// What the live script's POKE line writes every frame (as SWRC_POKE), until
/// another line "POKE" changes or empties it.
pub static LIVE_POKE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The frame the live script's DUMP line asked for (0: none).
pub static LIVE_DUMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Tracing turned on from the live script (SWRC_PRESS_LIVE).
pub static LIVE_TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn live_trace() -> bool {
    LIVE_TRACE.load(std::sync::atomic::Ordering::Relaxed)
}

/// A scripted press: (player index, buttons, first frame, end frame, period).
type Press = (usize, u64, u64, u64, u64);

/// Parses "A:600-6000/90;PLUS:300-301/1;P2.A:700-710/1" (an optional
/// player, button, frame range, period), shifting frames by `base`.
fn parse_script(text: &str, base: u64) -> Vec<Press> {
    text.split([';', '\n'])
        .filter_map(|part| {
            let (name, range) = part.trim().split_once(':')?;
            let (player, name) = match name.split_once('.') {
                Some((p, n)) if p.len() >= 2 && p.as_bytes()[0].eq_ignore_ascii_case(&b'p') => {
                    let p: usize = p[1..].parse().ok()?;
                    if !(1..=MAX_PLAYERS).contains(&p) {
                        return None;
                    }
                    (p - 1, n)
                }
                _ => (0, name),
            };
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
                // The sticks pressed in.
                "L3" => button::STICK_L,
                "R3" => button::STICK_R,
                "UP" => button::UP | button::STICK_L_UP,
                "DOWN" => button::DOWN | button::STICK_L_DOWN,
                "LEFT" => button::LEFT | button::STICK_L_LEFT,
                "RIGHT" => button::RIGHT | button::STICK_L_RIGHT,
                // The left stick alone (no D-pad: games that use it for tools).
                "SUP" => button::STICK_L_UP,
                "SDOWN" => button::STICK_L_DOWN,
                "SLEFT" => button::STICK_L_LEFT,
                "SRIGHT" => button::STICK_L_RIGHT,
                "RUP" => button::STICK_R_UP,
                "RDOWN" => button::STICK_R_DOWN,
                "RLEFT" => button::STICK_R_LEFT,
                "RRIGHT" => button::STICK_R_RIGHT,
                _ => return None,
            };
            let (from, to): (u64, u64) = (from.trim().parse().ok()?, to.trim().parse().ok()?);
            Some((player, b, base + from, base + to, period.trim().parse::<u64>().ok()?.max(1)))
        })
        .collect()
}

/// Buttons each player holds at `frame`.
pub type Held = [u64; MAX_PLAYERS];

fn held_by(script: &[Press], frame: u64) -> Held {
    let mut held = [0; MAX_PLAYERS];
    for (p, b, from, to, period) in script {
        if frame >= *from && frame < *to && (frame - from) % period < 4.min(*period) {
            held[*p] |= b;
        }
    }
    held
}

/// Players a test run has (SWRC_PLAYERS=n: players 1..n connected with no
/// device behind them, for party play headless), or those its script
/// presses for.
pub fn scripted_players() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        let from_script = parse_script(&std::env::var("SWRC_PRESS").unwrap_or_default(), 0)
            .iter()
            .map(|p| p.0 + 1)
            .max()
            .unwrap_or(1);
        crate::envs::var("SWRC_PLAYERS")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(1)
            .max(from_script)
            .clamp(1, MAX_PLAYERS)
    })
}

/// The presented frame a live "STEP" script holds at (0: none).
static STEP_UNTIL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Set when a held step is released: the live file is read at once.
static STEP_WOKE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a live "STEP" script holds the game at presented frame `n`.
pub fn step_held(n: u64) -> bool {
    let u = STEP_UNTIL.load(std::sync::atomic::Ordering::Relaxed);
    u != 0 && n >= u
}

/// Waits until the live script file changes (a held step released).
pub fn wait_live_change() {
    let Some(path) = std::env::var_os("SWRC_PRESS_LIVE") else { return };
    let m0 = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(10));
        if std::fs::metadata(&path).and_then(|m| m.modified()).ok() != m0 {
            break;
        }
    }
    STEP_UNTIL.store(0, std::sync::atomic::Ordering::Relaxed);
    STEP_WOKE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Buttons a test script holds at presented frame `frame`, from
/// SWRC_PRESS="A:600-6000/90;PLUS:300-301/1": button, frame range, period
/// (each press lasts a few frames). With SWRC_PRESS_LIVE=<file>, the file is
/// re-read whenever it changes and its script (same format, frames relative
/// to when it was read) is added, for driving a running game step by step.
/// None when no script is set.
pub fn scripted(frame: u64) -> Option<Held> {
    // SWRC_PRESS_CLOCK=1: scripts count 1/30 s of real time (since the
    // first frame) instead of frames, so the same script presses the same
    // moments at 30 and at 60 fps.
    let frame = if crate::env_flag!("SWRC_PRESS_CLOCK") && frame > 0 {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * 30.0) as u64 + 1
    } else {
        frame
    };
    static SCRIPT: std::sync::OnceLock<Vec<Press>> = std::sync::OnceLock::new();
    /// The live script file's modification time and script.
    static LIVE: std::sync::Mutex<(Option<std::time::SystemTime>, Vec<Press>)> = std::sync::Mutex::new((None, Vec::new()));
    let script = SCRIPT.get_or_init(|| parse_script(&std::env::var("SWRC_PRESS").unwrap_or_default(), 0));
    let live = std::env::var_os("SWRC_PRESS_LIVE");
    if script.is_empty() && live.is_none() && scripted_players() == 1 {
        return None;
    }
    let mut held = held_by(script, frame);
    if let Some(path) = live {
        let mut l = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        if (frame.is_multiple_of(5) || STEP_WOKE.swap(false, std::sync::atomic::Ordering::Relaxed))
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
                // "PEEK <hex address> <length> <file>": append those guest
                // bytes to a file, as hex (debugging).
                let mut w = l.split_whitespace();
                if w.next() == Some("PEEK") {
                    peek(w.next(), w.next(), w.next().unwrap_or("peek.txt"));
                }
                // "FIND <hex value> <file>": the writable guest addresses
                // holding that 64-bit value, appended to a file (debugging).
                let mut w = l.split_whitespace();
                if w.next() == Some("FIND")
                    && let Some(v) = w.next().and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
                    && let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(w.next().unwrap_or("find.txt"))
                {
                    use std::io::Write;
                    let _ = writeln!(f, "{v:x}: {}", crate::memory::find_u64(v).iter().map(|a| format!("{a:x}")).collect::<Vec<_>>().join(" "));
                }
                // "TRACK <hex address>[:words] ...": from now on every frame's
                // time and those words as floats go to track.csv (none:
                // stop). "DELTASCAN": SWRC_DELTA_SCAN at the next frame.
                let mut w = l.split_whitespace();
                if w.next() == Some("TRACK") {
                    crate::nvn::track(
                        w.filter_map(|a| {
                            let (a, n) = a.split_once(':').unwrap_or((a, "1"));
                            Some((u64::from_str_radix(a.trim_start_matches("0x"), 16).ok()?, n.parse().ok()?))
                        })
                        .collect(),
                    );
                }
                // "HANDHELD 1" / "HANDHELD 0": the console mode (tests).
                match l.trim() {
                    "HANDHELD 1" => crate::graphics::set_handheld(true),
                    "HANDHELD 0" => crate::graphics::set_handheld(false),
                    _ => {}
                }
                if l.trim() == "DELTASCAN" {
                    crate::nvn::DELTA_AT.store(PRESENTED.load(std::sync::atomic::Ordering::Relaxed) + 2, std::sync::atomic::Ordering::Relaxed);
                }
                // "WATCH <hex address> [length]": log guest writes there
                // (as SWRC_WATCH, armed while running; debugging).
                let mut w = l.split_whitespace();
                if w.next() == Some("WATCH")
                    && let Some(a) = w.next().and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok())
                {
                    crate::crash::arm_watch(a, w.next().and_then(|n| n.parse().ok()).unwrap_or(8));
                }
            }
            // A line "DRAWLOG": the next frame's draws are logged (as
            // SWRC_DRAWLOG).
            if text.lines().any(|l| l.trim() == "DRAWLOG") {
                LIVE_DRAWLOG.store(crate::nvn::presents() + 2, std::sync::atomic::Ordering::Relaxed);
            }
            // A line "OPLOG [frames]": the next frames' GPU commands,
            // submissions and syncs are logged (as SWRC_OPLOG).
            if let Some(n) = text.lines().find_map(|l| l.trim().strip_prefix("OPLOG")) {
                LIVE_OPLOG_FRAMES.store(n.trim().parse().unwrap_or(1), std::sync::atomic::Ordering::Relaxed);
                LIVE_OPLOG.store(crate::nvn::presents() + 2, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(spec) = text.lines().find_map(|l| l.trim().strip_prefix("POKE")) {
                *LIVE_POKE.lock().unwrap() = spec.trim().to_string();
            }
            // A line "DUMP": the next frame's textures and render targets
            // are written to targets/ (as SWRC_DUMP_TEXTURES/TARGETS).
            if text.lines().any(|l| l.trim() == "DUMP") {
                LIVE_DUMP.store(crate::nvn::presents() + 2, std::sync::atomic::Ordering::Relaxed);
            }
            // A line "THREADS" prints every guest thread's backtrace (a game
            // that waits for something).
            if text.lines().any(|l| l.trim() == "THREADS") {
                eprint!("swrc: guest threads at frame {frame}:\n{}", crate::crash::all_backtraces_text());
            }
            // A line "DIFF" arms differential testing (SWRC_DIFF) for a few frames.
            if text.lines().any(|l| l.trim() == "DIFF") {
                crate::diff::arm(crate::envs::var("SWRC_DIFF_FRAMES").and_then(|v| v.parse().ok()).unwrap_or(4));
            }
            // A line "STEP <frames>": run that many frames, then hold the
            // picture until the file changes again (playing step by step).
            let step = text.lines().find_map(|l| l.trim().strip_prefix("STEP ").and_then(|n| n.trim().parse::<u64>().ok()));
            STEP_UNTIL.store(step.map_or(0, |n| frame + n.max(1)), std::sync::atomic::Ordering::Relaxed);
            l.1 = parse_script(&text, frame);
            eprintln!("swrc: live script at frame {frame}");
        }
        for (h, l) in held.iter_mut().zip(held_by(&l.1, frame)) {
            *h |= l;
        }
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

/// When a player last pressed a button or moved a stick (milliseconds after
/// `since_start`'s start; 0: never): headroom.rs counts only frames played.
static LAST_ACTIVE_MS: AtomicU64 = AtomicU64::new(0);

fn since_start() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

fn note_active() {
    LAST_ACTIVE_MS.store(since_start().as_millis() as u64 + 1, Ordering::Relaxed);
}

/// Whether a player pressed or moved something within `d`.
pub fn active_within(d: Duration) -> bool {
    let last = LAST_ACTIVE_MS.load(Ordering::Relaxed);
    last != 0 && (since_start().as_millis() as u64 + 1).saturating_sub(last) <= d.as_millis() as u64
}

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
        if player == 0 {
            crate::latency::buttons_in(crate::latency::key(b, l));
        }
        if b != 0 || [l.0, l.1, r.0, r.1].iter().any(|v| v.unsigned_abs() > 8000) {
            note_active();
        }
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
pub const HANDHELD_INDEX: u64 = 8;
const DEVICE_TYPE: u64 = 0x4188;
const SYSTEM_PROPERTIES: u64 = 0x4190;
const BATTERY_LEVEL: u64 = 0x419C;
const LIFO_ENTRIES: u64 = 17;
const LIFO_STORAGE: u64 = 0x20;
const STORAGE_SIZE: u64 = 0x30;

/// NpadInternalState: the two-Joy-Con and system lifos.
const JOY_DUAL_LIFO: u64 = 0x6C8;
const SYSTEM_EXT_LIFO: u64 = 0x1408;
/// NpadInternalState: the six-axis sensor lifos (17 SixAxisSensorStates
/// of 0x60 bytes, each behind its sampling word) of the Full Key style, the
/// console's own controls and the two halves of a Joy-Con pair.
const SIXAXIS_FULL_KEY: u64 = 0x1758;
const SIXAXIS_HANDHELD: u64 = 0x1E60;
const SIXAXIS_DUAL_LEFT: u64 = 0x2568;
const SIXAXIS_DUAL_RIGHT: u64 = 0x2C70;
const SIXAXIS_STORAGE: u64 = 0x68;
/// Joy assignment mode (0: dual) and the colour block's attribute word.
const JOY_ASSIGNMENT: u64 = 0x4;
const FULL_KEY_COLOR: u64 = 0x8;
const JOY_COLOR: u64 = 0x14;

pub const STYLE_FULL_KEY: u32 = 1;
pub const STYLE_HANDHELD: u32 = 2;
pub const STYLE_JOY_DUAL: u32 = 4;
const DEVICE_FULL_KEY: u32 = 1;
/// JoyLeft | JoyRight
const DEVICE_JOY_DUAL: u32 = (1 << 4) | (1 << 5);
/// IsLeftConnected | IsRightConnected (with IsConnected).
const ATTR_JOYS_CONNECTED: u32 = (1 << 2) | (1 << 4);
/// HandheldLeft | HandheldRight
const DEVICE_HANDHELD: u32 = (1 << 2) | (1 << 3);
const ATTR_IS_CONNECTED: u32 = 1;
/// is_abxy_button_oriented | is_plus_available | is_minus_available | is_directional_buttons_available
const SYSTEM_PROPS: u64 = (1 << 11) | (1 << 13) | (1 << 14) | (1 << 15);
const MIN_INTERVAL: Duration = Duration::from_millis(4);

/// NpadCondition (newer SDKs' npad accessor attaches it at 0x3E200, after
/// the npad entries and gesture/six-axis blocks): the hold type at +8 and
/// a "set" byte at +0xC. nn::hid::GetNpadJoyHoldType reads it and aborts
/// with 202-710 while the byte is 0 (Animal Crossing 3.0.3's party play,
/// on the controller screen).
const NPAD_CONDITION: u64 = 0x3E200;

/// The touch screen's lifo (TouchScreenState: sampling number, touch count,
/// reserved, 16 TouchStates of 0x28 bytes; each kept behind its own
/// sampling number).
const TOUCH: u64 = 0x400;
const TOUCH_STORAGE_SIZE: u64 = 8 + 0x10 + 16 * 0x28;

/// What the game told hid about the controllers it takes (hid commands
/// 100-125), shared by every hid session and the writer.
pub struct NpadConfig {
    /// SetSupportedNpadStyleSet; None until the game sets one (then every
    /// player is a full controller and player 1 also the handheld, as
    /// before any game asked).
    pub style_set: Option<u32>,
    /// SetSupportedNpadIdType; None: all.
    pub ids: Option<Vec<u32>>,
    pub hold_type: u64,
    /// The style-set update event of each entry (No1-No8, Handheld, Other).
    pub events: [Arc<Event>; NPAD_ENTRIES],
    /// Entries connected now (by entry index), for signalling at acquisition.
    pub connected: [bool; NPAD_ENTRIES],
    /// Entries the game disconnected (DisconnectNpad): they stay away until
    /// their controller presses a button, as on a console (a title screen's
    /// "press any button" disconnects every npad and takes the controller
    /// that comes back; party play's "press L and R" is a press too).
    pub dropped: [bool; NPAD_ENTRIES],
    /// Which npad entry each player's controller drives (SwapNpadAssignment
    /// exchanges two: party play hands the controller that pressed L and R
    /// to the resident who asked).
    pub entry_of: [usize; MAX_PLAYERS],
    /// What the controller applet's last answer left connected (only with
    /// applet_choice_connects).
    pub chosen: Option<AppletChoice>,
}

pub const NPAD_ENTRIES: usize = 10;

/// Whether npad style-set update events are signalled (on connect, style
/// change and acquisition, as a console does). Party play needs them; titles
/// that already worked without them keep them off (quirks.rs): Shield's
/// controller refresh, run by the event, met a switch its older builds
/// never resolved and stopped at start-up.
static STYLE_EVENTS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// A controller reports one style (Full Key when the game supports it), not
/// Full Key and Joy-Con pair together (quirks.rs).
static SINGLE_STYLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn single_style() {
    SINGLE_STYLE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The Handheld npad's lifo holds samples while it is unplugged too, as
/// on a console, where the system writes every npad's lifo (quirks.rs).
/// nn::hid's GetNpadState leaves the caller's state untouched when a lifo
/// has no samples: Skyward Sword HD read its own stack garbage as buttons
/// held on the console and asked for a controller again, forever.
static IDLE_HANDHELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn idle_handheld_samples() {
    IDLE_HANDHELD.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The console's own controls (the Handheld npad) stay connected when
/// docked too, with player 1's input (quirks.rs).
static HANDHELD_DOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn handheld_when_docked() {
    HANDHELD_DOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The controller applet's answer decides what stays connected, as on a
/// console (quirks.rs): the players who were chosen (No1 to No n), the
/// console's own controls only when they are the one chosen controller;
/// every other controller is away until the game asks again. Mario Tennis
/// Aces on a Steam Deck (handheld: player 1 is also the Handheld npad)
/// saw the handheld controls and another controller at once and asked for
/// controllers again every few seconds, in menus and in matches.
static APPLET_CHOICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn applet_choice_connects() {
    APPLET_CHOICE.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// What the controller applet's last answer left connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppletChoice {
    /// Npads No1 to No `players` stay connected.
    pub players: usize,
    /// The Handheld npad stays connected.
    pub handheld: bool,
}

impl AppletChoice {
    /// From an answer: `players` joined (None: cancelled, nothing changes),
    /// `selected` the npad id a one-player answer names (0x20 = Handheld).
    pub fn from_answer(players: Option<u8>, single: bool, selected: u32) -> Option<AppletChoice> {
        let n = players? as usize;
        Some(if (single || n == 1) && selected == 0x20 {
            AppletChoice { players: 0, handheld: true }
        } else {
            AppletChoice { players: n.max(1), handheld: false }
        })
    }
}

/// Records the controller applet's answer (applet.rs), where it decides
/// what stays connected (applet_choice_connects).
pub fn applet_answered(players: Option<u8>, single: bool, selected: u32) {
    if !APPLET_CHOICE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some(c) = AppletChoice::from_answer(players, single, selected) {
        eprintln!("[hid] controller applet: npads No1-No{} stay connected{}", c.players, if c.handheld { ", and the handheld controls" } else { "" });
        npad_config().chosen = Some(c);
    }
}

/// The console's own controls (the Handheld npad) stay disconnected in
/// handheld mode too (quirks.rs): a title that takes every npad as its own
/// player saw player 1's controller twice, as two players moving together.
static NO_HANDHELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn no_handheld() {
    NO_HANDHELD.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The right stick turns the controller like a gyroscope (quirks.rs): the
/// six-axis sensor lifos get the orientation the stick's deflection, taken
/// as an angular velocity, has turned it to. For titles that aim by tilting
/// the controller, on a PC with a keyboard or a pad without one.
static STICK_GYRO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn stick_gyro() {
    STICK_GYRO.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The console's own controls report a motion sensor lying still
/// (quirks.rs): for titles that read it all the time in handheld mode and
/// have buttons for the same thing (Pokémon: Let's Go aims with the left
/// stick too). Without samples nn::hid leaves the caller's state unfilled.
static MOTION_AT_REST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn motion_at_rest() {
    MOTION_AT_REST.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The right stick as the motion sensor sees it: its deflection with
/// stick_gyro, centred with motion_at_rest, None for no samples.
/// Every controller's motion sensor lies still (quirks.rs), the Pro
/// Controller's and the Joy-Con pair's too, not only the console's own
/// controls: Mario Tennis Aces reads it while a Special or Zone Shot is
/// aimed, and with no samples its camera took the unfilled state and every
/// scene after it stayed black.
static MOTION_AT_REST_ALL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn motion_at_rest_everywhere() {
    MOTION_AT_REST_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
    motion_at_rest();
}

fn motion_input(r: [i32; 2], stick: bool, at_rest: bool) -> Option<[i32; 2]> {
    if stick { Some(r) } else { at_rest.then_some([0, 0]) }
}

pub fn quiet_style_events() {
    STYLE_EVENTS.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Signals an npad's style-set update event, unless they are kept quiet.
pub fn signal_style(ev: &Event) {
    if STYLE_EVENTS.load(std::sync::atomic::Ordering::Relaxed) {
        ev.signal();
    }
}

impl Default for NpadConfig {
    fn default() -> Self {
        NpadConfig {
            style_set: None,
            ids: None,
            hold_type: 0,
            events: std::array::from_fn(|_| Arc::new(Event::default())),
            connected: [false; NPAD_ENTRIES],
            dropped: [false; NPAD_ENTRIES],
            entry_of: std::array::from_fn(|i| i),
            chosen: None,
        }
    }
}

pub static NPAD_CONFIG: std::sync::LazyLock<std::sync::Mutex<NpadConfig>> = std::sync::LazyLock::new(Default::default);

pub fn npad_config() -> std::sync::MutexGuard<'static, NpadConfig> {
    NPAD_CONFIG.lock().unwrap_or_else(|e| e.into_inner())
}

/// The shared-memory entry of an NpadIdType (No1-No8 = 0-7, Handheld =
/// 0x20, Other = 0x10).
pub fn npad_entry(id: u32) -> Option<usize> {
    match id {
        0..=7 => Some(id as usize),
        0x20 => Some(8),
        0x10 => Some(9),
        _ => None,
    }
}

/// The player LEDs a console lights for No1-No8.
pub fn led_pattern(id: u32) -> u64 {
    [1, 3, 7, 15, 9, 5, 13, 6].get(id as usize).copied().unwrap_or(0)
}

/// How a player shows up for the game's supported styles: (style set,
/// device type, attributes, lifos), or None to leave it unplugged.
fn player_style(cfg: &NpadConfig, player: usize) -> Option<(u32, u32, u32, &'static [u64])> {
    let Some(styles) = cfg.style_set else {
        return Some((STYLE_FULL_KEY, DEVICE_FULL_KEY, ATTR_IS_CONNECTED, &[FULL_KEY_LIFO]));
    };
    if let Some(ids) = &cfg.ids
        && !ids.contains(&(player as u32))
    {
        return None;
    }
    let mut both = styles & (STYLE_FULL_KEY | STYLE_JOY_DUAL);
    if both == STYLE_FULL_KEY | STYLE_JOY_DUAL && SINGLE_STYLE.load(std::sync::atomic::Ordering::Relaxed) {
        both = STYLE_FULL_KEY;
    }
    if both == STYLE_FULL_KEY | STYLE_JOY_DUAL {
        // Read as a Joy-Con pair, a sample keeps only the buttons of the
        // halves it says are attached: without IsLeftConnected and
        // IsRightConnected, L and R never reach the game (Animal Crossing's
        // party play reads player 2 this way for its "press L and R").
        Some((
            both,
            DEVICE_FULL_KEY,
            ATTR_IS_CONNECTED | ATTR_JOYS_CONNECTED,
            &[FULL_KEY_LIFO, JOY_DUAL_LIFO, SYSTEM_EXT_LIFO],
        ))
    } else if both == STYLE_FULL_KEY {
        Some((both, DEVICE_FULL_KEY, ATTR_IS_CONNECTED, &[FULL_KEY_LIFO, SYSTEM_EXT_LIFO]))
    } else if both == STYLE_JOY_DUAL {
        Some((
            both,
            DEVICE_JOY_DUAL,
            ATTR_IS_CONNECTED | ATTR_JOYS_CONNECTED,
            &[JOY_DUAL_LIFO, SYSTEM_EXT_LIFO],
        ))
    } else {
        None
    }
}

#[derive(Default, Clone, Copy)]
struct LifoCursor {
    /// The samples' sampling number (+1 a sample). Each storage entry is
    /// headed by twice it: newer SDKs (Animal Crossing 3.0.x's nn::hid) read
    /// that word as a sequence lock, odd meaning "being written, read
    /// again", and also want consecutive samples' numbers one apart; older
    /// SDKs only check the word reads the same before and after the copy.
    /// An odd word made 3.0.3's input read spin before its first frame.
    sampling: u64,
    tail: u64,
    count: u64,
    connected: bool,
    /// The style set written while connected (a change is announced).
    style: u32,
}

/// Writes controller samples into the hid shared memory's npad lifos
/// (player N uses npad entry N-1).
#[derive(Default)]
pub struct HidWriter {
    players: [LifoCursor; MAX_PLAYERS],
    handheld: LifoCursor,
    touch: LifoCursor,
    /// Six-axis samples (stick_gyro): player 1's controller and the
    /// console's own controls.
    motion: [Motion; 2],
    /// The other players' still sensors (motion_at_rest_everywhere).
    still: [Motion; MAX_PLAYERS],
    last: Option<Instant>,
    last_generation: u64,
    /// The star pointer's mode last logged: 1 sensor, 2 none (0: not yet).
    pointer_mode: u8,
    /// L + left stick tilting was logged.
    tilt_said: bool,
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
        let mut cfg = npad_config();
        let _ = mem.write_u32(shmem + NPAD_CONDITION + 8, cfg.hold_type as u32);
        let _ = mem.write(shmem + NPAD_CONDITION + 0xC, &[1]);
        self.write_players(mem, shmem, input, &mut cfg);
        drop(cfg);
        if crate::latency::on() {
            let p = &input.players[0];
            let l = (p.stick[0].load(Ordering::Relaxed), p.stick[1].load(Ordering::Relaxed));
            crate::latency::buttons_hid(crate::latency::key(p.buttons.load(Ordering::Relaxed), l));
        }
        write_touch(mem, shmem + TOUCH, &mut self.touch);
    }

    #[cfg(test)]
    fn update_with(&mut self, mem: &mut GuestMemory, shmem: u64, input: &InputState, cfg: &mut NpadConfig) {
        self.write_players(mem, shmem, input, cfg);
    }

    fn write_players(&mut self, mem: &mut GuestMemory, shmem: u64, input: &InputState, cfg: &mut NpadConfig) {
        // The console's own controls exist in handheld mode only: docked,
        // the Handheld npad stays disconnected, as on a console. (Link's
        // Awakening takes input on it as "the player picked up the console"
        // and switches to handheld assignment, over and over.)
        let handheld_ok = !NO_HANDHELD.load(std::sync::atomic::Ordering::Relaxed)
            && (crate::graphics::handheld() || HANDHELD_DOCKED.load(std::sync::atomic::Ordering::Relaxed))
            && cfg.style_set.is_none_or(|s| s & STYLE_HANDHELD != 0) && cfg.ids.as_ref().is_none_or(|ids| ids.contains(&0x20))
            && cfg.chosen.is_none_or(|c| c.handheld);
        // The star pointer (star_pointer): a real sensor's turn, the
        // mouse's, or the right stick's while ZL is held when there is no
        // sensor (hidden from the game then).
        let pointer = POINTER.load(Ordering::Relaxed);
        let real = REAL_MOTION.load(Ordering::Relaxed);
        let mut aim = MotionIn::default();
        if pointer || real {
            if let Some((turned, gravity)) = crate::gyro::take() {
                aim.turned = turned;
                aim.gravity = gravity;
            }
        }
        if pointer {
            aim.pointer = crate::gyro::take_mouse();
        }
        // Hold L (unused by the Galaxy games; R centres the pointer) and the
        // right stick aims, with or without a sensor: a controller without
        // one (an Xbox controller on a couch) has the whole pointer.
        let aim_by_stick = pointer;
        if pointer {
            let mode = if crate::gyro::active() { 1 } else { 2 };
            if self.pointer_mode != mode {
                self.pointer_mode = mode;
                match crate::gyro::source() {
                    Some(src) if mode == 1 => eprintln!("[pointer] star pointer: motion sensor ({src}); also L + right stick, mouse, touch"),
                    _ => eprintln!("[pointer] star pointer: no motion sensor: hold L and use the right stick to aim (mouse and touch too)"),
                }
            }
        }
        // `player` is the npad entry here; the controller driving it is
        // the host player assigned to it (swaps exchange them).
        for player in 0..MAX_PLAYERS {
            let source = cfg.entry_of.iter().position(|&e| e == player).unwrap_or(player);
            let mut sample = input.snapshot(source);
            if player == 0
                && aim_by_stick
                && let Some((b, l, r)) = sample
                && b & button::L != 0
            {
                use button::*;
                aim.stick = r;
                // ... and the left stick tilts the controller (Ray Surfing,
                // the Star Ball: the Galaxy games steer those by tilt).
                aim.tilt = l;
                let sticks = STICK_L_LEFT | STICK_L_UP | STICK_L_RIGHT | STICK_L_DOWN | STICK_R_LEFT | STICK_R_UP | STICK_R_RIGHT | STICK_R_DOWN;
                if l != [0, 0] && !self.tilt_said {
                    self.tilt_said = true;
                    eprintln!("[pointer] L + left stick: the controller is tilted (steers Ray Surfing and the Star Ball)");
                }
                sample = Some((b & !(L | sticks), [0, 0], [0, 0]));
            }
            let npad = shmem + NPAD + player as u64 * NPAD_ENTRY;
            // SWRC_HANDHELD_ONLY: player 1 is only the handheld controls (debugging).
            let full = if player == 0 && crate::env_flag!("SWRC_HANDHELD_ONLY") {
                None
            } else {
                sample
            };
            // Disconnected by the game: back at a button press.
            if cfg.dropped[player]
                && let Some((b, ..)) = full
                && b != 0
            {
                eprintln!("[hid] player {} connects again (button {b:#x})", player + 1);
                cfg.dropped[player] = false;
            }
            let full = if cfg.dropped[player] { None } else { full };
            // Not chosen by the controller applet's last answer: away.
            let full = if cfg.chosen.is_some_and(|c| player >= c.players) { None } else { full };
            let style = player_style(cfg, player);
            let (full, (st, device, attrs, lifos)) = match style {
                Some(s) => (full, s),
                None => (None, (0, 0, 0, &[][..])),
            };
            if write_npad(mem, npad, &mut self.players[player], full, st, device, attrs, lifos) {
                signal_style(&cfg.events[player]);
            }
            cfg.connected[player] = self.players[player].connected;
            if player == 0
                && let Some((_, _, r)) = full
                && let Some(r) = motion_input(
                    r,
                    STICK_GYRO.load(std::sync::atomic::Ordering::Relaxed),
                    MOTION_AT_REST_ALL.load(std::sync::atomic::Ordering::Relaxed),
                )
            {
                let mut six = Vec::new();
                if st & STYLE_FULL_KEY != 0 {
                    six.push(SIXAXIS_FULL_KEY);
                }
                if st & STYLE_JOY_DUAL != 0 {
                    six.extend([SIXAXIS_DUAL_LEFT, SIXAXIS_DUAL_RIGHT]);
                }
                let m = if pointer || (real && r == [0, 0]) { aim } else { MotionIn { stick: r, ..Default::default() } };
                self.motion[0].write(mem, npad, m, &six);
            } else if player > 0
                && full.is_some()
                && MOTION_AT_REST_ALL.load(std::sync::atomic::Ordering::Relaxed)
            {
                let mut six = Vec::new();
                if st & STYLE_FULL_KEY != 0 {
                    six.push(SIXAXIS_FULL_KEY);
                }
                if st & STYLE_JOY_DUAL != 0 {
                    six.extend([SIXAXIS_DUAL_LEFT, SIXAXIS_DUAL_RIGHT]);
                }
                self.still[player].write(mem, npad, MotionIn::default(), &six);
            }
            // Player 1 is also the console's own controls (handheld mode):
            // many titles read only the Handheld npad.
            if player == 0 {
                let handheld = shmem + NPAD + HANDHELD_INDEX * NPAD_ENTRY;
                let hi = HANDHELD_INDEX as usize;
                if cfg.dropped[hi]
                    && let Some((b, ..)) = sample
                    && b != 0
                {
                    eprintln!("[hid] the handheld controls connect again (button {b:#x})");
                    cfg.dropped[hi] = false;
                }
                let sample = if handheld_ok && !cfg.dropped[hi] { sample } else { None };
                if write_npad(
                    mem,
                    handheld,
                    &mut self.handheld,
                    sample,
                    STYLE_HANDHELD,
                    DEVICE_HANDHELD,
                    ATTR_IS_CONNECTED,
                    &[HANDHELD_LIFO],
                ) {
                    signal_style(&cfg.events[HANDHELD_INDEX as usize]);
                }
                cfg.connected[HANDHELD_INDEX as usize] = self.handheld.connected;
                if !self.handheld.connected && IDLE_HANDHELD.load(std::sync::atomic::Ordering::Relaxed) {
                    push_idle(mem, handheld + HANDHELD_LIFO, &mut self.handheld);
                }
                if let Some((_, _, r)) = sample
                    && let Some(r) = motion_input(
                        r,
                        STICK_GYRO.load(std::sync::atomic::Ordering::Relaxed),
                        MOTION_AT_REST.load(std::sync::atomic::Ordering::Relaxed),
                    )
                {
                    let m = if pointer || (real && r == [0, 0]) { aim } else { MotionIn { stick: r, ..Default::default() } };
                    // The Galaxy games ask for the console held upright in
                    // handheld mode (Ray Surfing's "basic position"); lying
                    // flat, that step never passed (Steam Deck).
                    if pointer && !self.motion[1].upright && !crate::env_flag!("SWRC_FLAT_HANDHELD") {
                        self.motion[1] = Motion { axes: UPRIGHT, upright: true, ..Default::default() };
                    }
                    self.motion[1].write(mem, handheld, m, &[SIXAXIS_HANDHELD]);
                }
            }
        }
    }
}

/// A controller turned by the right stick (stick_gyro): its axes in the
/// world (x right, y forward, z up when it lies flat), the angle turned
/// about each of its own axes (in turns, as the sensor counts) and the
/// lifo's cursor.
struct Motion {
    axes: [[f32; 3]; 3],
    turned: [f32; 3],
    cur: LifoCursor,
    last: Option<Instant>,
    /// A real sensor's axes at the start, in the world (`pose_from_gravity`).
    frame: Option<[[f32; 3]; 3]>,
    /// The stick's tilt now, radians: [roll right, front down].
    tilt: [f32; 2],
    /// The console's own sensor (star pointer titles): it starts upright
    /// (UPRIGHT), and a real sensor's pose is taken as it is.
    upright: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Motion {
            axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            turned: [0.0; 3],
            cur: LifoCursor::default(),
            last: None,
            frame: None,
            tilt: [0.0; 2],
            upright: false,
        }
    }
}

/// Turns per second at full deflection (SWRC_STICK_GYRO_SPEED overrides;
/// a title's own speed from quirks.rs comes before this one).
const STICK_GYRO_SPEED: f32 = 0.35;

/// A title's own speed (f32 bits; 0: none).
static STICK_GYRO_TITLE_SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// [`stick_gyro`] at `speed` turns per second at full deflection: for a
/// title that aims a pointer on the screen with it, where the usual speed
/// crosses the picture in a quarter of a second.
pub fn stick_gyro_at(speed: f32) {
    STICK_GYRO_TITLE_SPEED.store(speed.to_bits(), std::sync::atomic::Ordering::Relaxed);
    stick_gyro();
}

/// A star pointer aimed by turning the controller (the Super Mario Galaxy
/// games, quirks.rs): a real motion sensor turns it (gyro.rs: the Steam
/// Deck's, or a controller's through SDL), the mouse or a finger on the
/// screen too; the right stick stays the camera. With no motion sensor the
/// right stick aims while ZL is held (`speed` turns per second at full
/// deflection), and the game sees neither then.
static POINTER: AtomicBool = AtomicBool::new(false);
pub fn star_pointer(speed: f32) {
    POINTER.store(true, Ordering::Relaxed);
    stick_gyro_at(speed);
    crate::gyro::start();
}
/// A real motion sensor (gyro.rs) turns every motion sample the game reads
/// (quirks.rs), without the star pointer's mouse and stick aiming: Mario
/// Tennis Aces aims Special and Zone Shots by tilting the controller, and
/// with only a controller held still the Steam Deck's tilt did nothing.
/// No sensor: the samples stay a controller held still.
static REAL_MOTION: AtomicBool = AtomicBool::new(false);
pub fn real_motion() {
    REAL_MOTION.store(true, Ordering::Relaxed);
    crate::gyro::start();
}
pub fn star_pointer_on() -> bool {
    POINTER.load(Ordering::Relaxed)
}

/// What turns a [`Motion`] this sample.
#[derive(Default, Clone, Copy)]
struct MotionIn {
    /// Stick deflection: up tips the controller up, right turns it right.
    stick: [i32; 2],
    /// Turned since the last sample about the controller's own axes, turns.
    turned: [f32; 3],
    /// Turned about the controller's x axis and the world's up, turns.
    pointer: [f32; 2],
    /// Gravity from a real sensor, to start from the controller's real pose.
    gravity: Option<[f32; 3]>,
    /// Left stick deflection held as a tilt (star pointer, L held): right
    /// tips the right side down, up tips the front down; back level when
    /// let go.
    tilt: [i32; 2],
}

/// The controller's axes in the world for a sensor feeling `g` (in G, its
/// frame): the world's up (z) is -g, the world's forward the controller's
/// y with that removed (its -z when it points up).
fn pose_from_gravity(g: [f32; 3]) -> Option<[[f32; 3]; 3]> {
    let n = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        (l > 1e-3).then(|| [v[0] / l, v[1] / l, v[2] / l])
    };
    let up = n([-g[0], -g[1], -g[2]])?;
    let flat = |v: [f32; 3]| {
        let d = v[0] * up[0] + v[1] * up[1] + v[2] * up[2];
        n([v[0] - d * up[0], v[1] - d * up[1], v[2] - d * up[2]])
    };
    let fwd = if up[1].abs() < 0.9 { flat([0.0, 1.0, 0.0])? } else { flat([0.0, 0.0, -up[1].signum()])? };
    let right = [fwd[1] * up[2] - fwd[2] * up[1], fwd[2] * up[0] - fwd[0] * up[2], fwd[0] * up[1] - fwd[1] * up[0]];
    // Row i: the controller's axis i in world coordinates (right, fwd, up).
    Some(std::array::from_fn(|i| [right[i], fwd[i], up[i]]))
}

/// Largest tilt by the stick, radians (45 degrees), and how fast it moves.
const TILT_MAX: f32 = std::f32::consts::FRAC_PI_4;
const TILT_SPEED: f32 = 4.0;

/// `axes` (rows: the controller's axes in the world) tipped front down by
/// `tilt[1]` about the world's right, then rolled right by `tilt[0]`
/// about the world's forward (toward the screen): the same steering
/// whether the controller lies flat pointing at the screen or the console
/// is held upright.
fn tilted(axes: [[f32; 3]; 3], tilt: [f32; 2]) -> [[f32; 3]; 3] {
    if tilt == [0.0, 0.0] {
        return axes;
    }
    let (sr, cr) = tilt[0].sin_cos();
    let (sp, cp) = tilt[1].sin_cos();
    axes.map(|v| {
        // Front down: about x by -tilt[1] (forward goes below the horizon).
        let v = [v[0], v[1] * cp + v[2] * sp, v[2] * cp - v[1] * sp];
        // Roll right: about y by tilt[0] (right goes down).
        [v[0] * cr + v[2] * sr, v[1], v[2] * cr - v[0] * sr]
    })
}

/// The console held upright in front of the player (handheld mode): x
/// right, its top edge (y) up, its face (z) toward the player.
const UPRIGHT: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];

impl Motion {
    /// Turns the controller by the stick's deflection over the time since
    /// the last sample, then appends a sample to each of `lifos`.
    fn write(&mut self, mem: &mut GuestMemory, npad: u64, input: MotionIn, lifos: &[u64]) {
        let now = Instant::now();
        let dt = self.last.map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.1));
        self.last = Some(now);
        // A real sensor is read as a controller lying flat and pointing at
        // the screen (the pointer's pose: R centres only the turn about the
        // world's up): its turns are taken about the axes it had at the
        // start, the world's right, forward and up then. A Steam Deck held
        // upright points with its back.
        if self.frame.is_none()
            && let Some(g) = input.gravity
        {
            self.frame = pose_from_gravity(g);
            // The console's own sensor: the console is where it really is
            // (a Steam Deck held upright is a console held upright).
            if self.upright
                && let Some(f) = self.frame
            {
                self.axes = f;
            }
        }
        let turned = match self.frame {
            Some(c) if !self.upright => std::array::from_fn(|j| (0..3).map(|i| input.turned[i] * c[i][j]).sum()),
            _ => input.turned,
        };
        let stick = input.stick;
        let speed = crate::envs::var("SWRC_STICK_GYRO_SPEED").and_then(|v| v.parse::<f32>().ok()).unwrap_or_else(|| {
            match f32::from_bits(STICK_GYRO_TITLE_SPEED.load(std::sync::atomic::Ordering::Relaxed)) {
                s if s > 0.0 => s,
                _ => STICK_GYRO_SPEED,
            }
        });
        let (sx, sy) = (stick[0] as f32 / STICK_MAX as f32, stick[1] as f32 / STICK_MAX as f32);
        // Right turns the front to the right (about the world's up,
        // clockwise seen from above), up tips it up (about x). Lying flat,
        // as without a real sensor, the world's up is the controller's z.
        let per_s = |t: f32| if dt > 0.0 { t / dt } else { 0.0 };
        let mut rate = [sy * speed + per_s(input.pointer[0]), 0.0, 0.0];
        for (r, t) in rate.iter_mut().zip(turned) {
            *r += per_s(t);
        }
        let yaw = -sx * speed + per_s(input.pointer[1]);
        // The turn about the controller's own axes, as one about a world axis.
        let mut k = [0.0f32, 0.0, yaw];
        for (i, w) in rate.iter().enumerate() {
            for (kj, aj) in k.iter_mut().zip(self.axes[i]) {
                *kj += w * aj;
            }
        }
        // ... and the sensor's reading of it, about its own axes.
        let rate: [f32; 3] = std::array::from_fn(|i| k[0] * self.axes[i][0] + k[1] * self.axes[i][1] + k[2] * self.axes[i][2]);
        for (t, w) in self.turned.iter_mut().zip(rate) {
            *t += w * dt;
        }
        let len = (k[0] * k[0] + k[1] * k[1] + k[2] * k[2]).sqrt();
        if len > 0.0 {
            let angle = len * dt * std::f32::consts::TAU;
            let k = [k[0] / len, k[1] / len, k[2] / len];
            let (sn, cs) = angle.sin_cos();
            for v in self.axes.iter_mut() {
                let dot = k[0] * v[0] + k[1] * v[1] + k[2] * v[2];
                let cross = [k[1] * v[2] - k[2] * v[1], k[2] * v[0] - k[0] * v[2], k[0] * v[1] - k[1] * v[0]];
                *v = std::array::from_fn(|j| v[j] * cs + cross[j] * sn + k[j] * dot * (1.0 - cs));
            }
            // Keep the axes square to each other (rounding drifts).
            let n = |v: [f32; 3]| {
                let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
                [v[0] / l, v[1] / l, v[2] / l]
            };
            let x = n(self.axes[0]);
            let y0 = self.axes[1];
            let d = x[0] * y0[0] + x[1] * y0[1] + x[2] * y0[2];
            let y = n([y0[0] - d * x[0], y0[1] - d * x[1], y0[2] - d * x[2]]);
            let z = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
            self.axes = [x, y, z];
        }
        // The stick's tilt on top (MotionIn::tilt), eased toward the
        // deflection so a key press tips it over a fifth of a second.
        let target = [input.tilt[0] as f32 / STICK_MAX as f32 * TILT_MAX, input.tilt[1] as f32 / STICK_MAX as f32 * TILT_MAX];
        let mut tilt_rate = [0.0f32; 2];
        for ((t, g), r) in self.tilt.iter_mut().zip(target).zip(tilt_rate.iter_mut()) {
            let step = (g - *t).clamp(-TILT_SPEED * dt, TILT_SPEED * dt);
            *t += step;
            if dt > 0.0 {
                *r = step / dt / std::f32::consts::TAU;
            }
        }
        // About the world's right (front down) and forward (roll right),
        // as the sensor reads it about its own axes.
        let w = [-tilt_rate[1], tilt_rate[0], 0.0];
        let own: [f32; 3] = std::array::from_fn(|i| w[0] * self.axes[i][0] + w[1] * self.axes[i][1] + w[2] * self.axes[i][2]);
        let rate: [f32; 3] = std::array::from_fn(|i| rate[i] + own[i]);
        for (t, w) in self.turned.iter_mut().zip(own) {
            *t += w * dt;
        }
        let axes = tilted(self.axes, self.tilt);
        // Gravity as the controller feels it, in G.
        let accel = [-axes[0][2], -axes[1][2], -axes[2][2]];
        let cur = &mut self.cur;
        if !cur.connected {
            for &off in lifos {
                let _ = mem.write_u64(npad + off + 8, LIFO_ENTRIES);
            }
            cur.connected = true;
        }
        cur.sampling += 1;
        let idx = if cur.count == 0 { 0 } else { (cur.tail + 1) % LIFO_ENTRIES };
        let mut state = Vec::with_capacity(SIXAXIS_STORAGE as usize);
        state.extend_from_slice(&(cur.sampling * 2).to_le_bytes());
        state.extend_from_slice(&((dt * 1e9) as i64).to_le_bytes());
        state.extend_from_slice(&cur.sampling.to_le_bytes());
        for f in accel.iter().chain(&rate).chain(&self.turned).chain(axes.iter().flatten()) {
            state.extend_from_slice(&f.to_le_bytes());
        }
        // Attributes: connected.
        state.extend_from_slice(&1u32.to_le_bytes());
        state.extend_from_slice(&0u32.to_le_bytes());
        cur.tail = idx;
        cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
        for &off in lifos {
            let lifo = npad + off;
            let _ = mem.write(lifo + LIFO_STORAGE + idx * SIXAXIS_STORAGE, &state);
            let _ = mem.write_u64(lifo + 16, cur.tail);
            let _ = mem.write_u64(lifo + 24, cur.count);
        }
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
    state[0..8].copy_from_slice(&(cur.sampling * 2).to_le_bytes());
    state[8..16].copy_from_slice(&cur.sampling.to_le_bytes());
    // Touch count (+0x10 of the state) stays 0.
    let _ = mem.write(slot, &state);
    cur.tail = idx;
    cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
    let _ = mem.write_u64(lifo + 16, cur.tail);
    let _ = mem.write_u64(lifo + 24, cur.count);
}

/// Appends one sample to each of an npad entry's `lifos` (or marks it
/// unplugged). Every lifo gets the same sample under the same sampling
/// number, so one cursor serves them all. Returns whether the entry was
/// connected, disconnected or changed style (the game's style-set update
/// event is due).
#[allow(clippy::too_many_arguments)]
fn write_npad(
    mem: &mut GuestMemory,
    npad: u64,
    cur: &mut LifoCursor,
    sample: Option<(u64, [i32; 2], [i32; 2])>,
    style: u32,
    device: u32,
    attrs: u32,
    lifos: &[u64],
) -> bool {
    let Some((buttons, l, r)) = sample else {
        if cur.connected {
            // Unplugged: the style set goes away; readers stop reading the lifo.
            let _ = mem.write_u32(npad + STYLE_SET, 0);
            let _ = mem.write_u32(npad + DEVICE_TYPE, 0);
            cur.connected = false;
            cur.style = 0;
            return true;
        }
        return false;
    };
    let changed = !cur.connected || cur.style != style;
    if changed {
        let _ = mem.write_u32(npad + STYLE_SET, style);
        let _ = mem.write_u32(npad + JOY_ASSIGNMENT, 0);
        let _ = mem.write_u32(npad + DEVICE_TYPE, device);
        let _ = mem.write_u64(npad + SYSTEM_PROPERTIES, SYSTEM_PROPS);
        // Battery levels (dual, left, right): full.
        for i in 0..3 {
            let _ = mem.write_u32(npad + BATTERY_LEVEL + 4 * i, 4);
        }
        // Colours: attribute 0 (ok), grey body, dark buttons.
        let _ = mem.write(npad + FULL_KEY_COLOR, &[0, 0, 0, 0, 0x82, 0x82, 0x82, 0xFF, 0x0F, 0x0F, 0x0F, 0xFF]);
        let mut joy = vec![0u8; 0x14];
        for side in 0..2 {
            joy[4 + side * 8..8 + side * 8].copy_from_slice(&[0x82, 0x82, 0x82, 0xFF]);
            joy[8 + side * 8..12 + side * 8].copy_from_slice(&[0x0F, 0x0F, 0x0F, 0xFF]);
        }
        let _ = mem.write(npad + JOY_COLOR, &joy);
        for &off in lifos {
            let _ = mem.write_u64(npad + off + 8, LIFO_ENTRIES);
        }
        cur.connected = true;
        cur.style = style;
        // The lifos written may differ from before (a style change adds the
        // two-Joy-Con lifo): each starts again with the samples it really
        // holds. Carrying the count over told readers of a new lifo that 16
        // samples were there when one was, and NintendoSDK 7's reader
        // (Super Mario Odyssey) retries until every sample it was promised
        // follows the one before: it spun before the first frame.
        cur.count = 0;
    }
    cur.sampling += 1;
    let idx = if cur.count == 0 { 0 } else { (cur.tail + 1) % LIFO_ENTRIES };
    let mut state = Vec::with_capacity(STORAGE_SIZE as usize);
    state.extend_from_slice(&(cur.sampling * 2).to_le_bytes());
    state.extend_from_slice(&cur.sampling.to_le_bytes());
    state.extend_from_slice(&buttons.to_le_bytes());
    for v in [l[0], l[1], r[0], r[1]] {
        state.extend_from_slice(&v.to_le_bytes());
    }
    state.extend_from_slice(&attrs.to_le_bytes());
    state.extend_from_slice(&0u32.to_le_bytes());
    cur.tail = idx;
    cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
    for &off in lifos {
        let lifo = npad + off;
        let _ = mem.write(lifo + LIFO_STORAGE + idx * STORAGE_SIZE, &state);
        let _ = mem.write_u64(lifo + 16, cur.tail);
        let _ = mem.write_u64(lifo + 24, cur.count);
    }
    changed
}

/// Appends a sample of an unplugged npad (nothing held, no attributes)
/// to one of its lifos.
fn push_idle(mem: &mut GuestMemory, lifo: u64, cur: &mut LifoCursor) {
    cur.sampling += 1;
    let idx = if cur.count == 0 { 0 } else { (cur.tail + 1) % LIFO_ENTRIES };
    let mut state = vec![0u8; STORAGE_SIZE as usize];
    state[..8].copy_from_slice(&(cur.sampling * 2).to_le_bytes());
    state[8..16].copy_from_slice(&cur.sampling.to_le_bytes());
    cur.tail = idx;
    cur.count = (cur.count + 1).min(LIFO_ENTRIES - 1);
    let _ = mem.write_u64(lifo + 8, LIFO_ENTRIES);
    let _ = mem.write(lifo + LIFO_STORAGE + idx * STORAGE_SIZE, &state);
    let _ = mem.write_u64(lifo + 16, cur.tail);
    let _ = mem.write_u64(lifo + 24, cur.count);
}

/// Default keyboard layout (also shown by `swrc run --help`).
pub const KEYBOARD_HELP: &str = "\
Keyboard: D-pad = arrow keys; A/B/X/Y = L/K/I/J (Switch layout); L/R = Q/E; ZL/ZR = Z/C;
          + = Enter; - = Backspace; left stick = W/A/S/D (click: F); right stick = numpad 8/4/5/6 (click: numpad 0)
Gamepad:  the first connected controller also drives player 1 (Xbox-style pads by letter: A = A, X = X; Nintendo pads by position)";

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

    #[test]
    fn motion_at_rest_ignores_the_stick() {
        assert_eq!(motion_input([5000, -5000], false, false), None);
        assert_eq!(motion_input([5000, -5000], false, true), Some([0, 0]));
        assert_eq!(motion_input([5000, -5000], true, false), Some([5000, -5000]));
        // The samples of a sensor lying still: gravity down, nothing turned.
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let mut m = Motion::default();
        for _ in 0..3 {
            m.write(&mut mem, shm, MotionIn::default(), &[SIXAXIS_HANDHELD]);
        }
        let lifo = shm + SIXAXIS_HANDHELD;
        let tail = mem.read_u64(lifo + 16).unwrap();
        let state = lifo + LIFO_STORAGE + tail * SIXAXIS_STORAGE + 8;
        let f = |i: u64| f32::from_bits(mem.read_u32(state + 16 + 4 * i).unwrap());
        assert_eq!([f(0), f(1), f(2)], [0.0, 0.0, -1.0]);
        for i in 3..9 {
            assert_eq!(f(i), 0.0);
        }
        assert_eq!([f(9), f(13), f(17)], [1.0, 1.0, 1.0]);
    }

    #[test]
    fn a_real_sensor_is_read_as_a_controller_pointing_at_the_screen() {
        // Held upright (a handheld console facing the player): its y is up,
        // its -z forward.
        let axes = pose_from_gravity([0.0, -1.0, 0.0]).unwrap();
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        assert!(close(axes[0], [1.0, 0.0, 0.0]), "{axes:?}");
        assert!(close(axes[1], [0.0, 0.0, 1.0]), "{axes:?}");
        assert!(close(axes[2], [0.0, -1.0, 0.0]), "{axes:?}");
        assert!(close(pose_from_gravity([0.0, 0.0, -1.0]).unwrap()[2], [0.0, 0.0, 1.0]));
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let mut m = Motion::default();
        let g = Some([0.0, -1.0, 0.0]);
        m.write(&mut mem, shm, MotionIn { gravity: g, ..Default::default() }, &[SIXAXIS_HANDHELD]);
        // Upright, turned right about its own y (the world's up): the
        // pointing controller turns right about its z.
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.write(&mut mem, shm, MotionIn { gravity: g, turned: [0.0, -0.01, 0.0], ..Default::default() }, &[SIXAXIS_HANDHELD]);
        assert!((m.turned[2] + 0.01).abs() < 1e-4, "{:?}", m.turned);
        assert!(m.turned[0].abs() < 1e-5 && m.turned[1].abs() < 1e-5, "{:?}", m.turned);
        // Its top tipped back (about its x): the pointer goes up.
        let before = m.turned;
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.write(&mut mem, shm, MotionIn { gravity: g, turned: [0.02, 0.0, 0.0], ..Default::default() }, &[SIXAXIS_HANDHELD]);
        assert!((m.turned[0] - before[0] - 0.02).abs() < 1e-4, "{:?}", m.turned);
        // The mouse turns it about the world's up too.
        let before = m.turned;
        std::thread::sleep(std::time::Duration::from_millis(20));
        m.write(&mut mem, shm, MotionIn { gravity: g, pointer: [0.0, -0.01], ..Default::default() }, &[SIXAXIS_HANDHELD]);
        assert!((m.turned[2] - before[2] + 0.01).abs() < 2e-3, "{:?}", m.turned);
    }

    /// A game without full controllers or Joy-Con pairs (Pokémon: Let's Go,
    /// styles 0x5a) has none for any player: a second controller plugged in
    /// takes nothing away from player 1's handheld controls.
    #[test]
    fn the_left_stick_tilts_the_star_pointer_controller() {
        let flat = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        // Rolled right: the right side (x) goes down; gravity's reaction
        // shows on +x as on a real controller rolled right.
        let a = tilted(flat, [0.5, 0.0]);
        assert!(a[0][2] < -0.4 && a[1] == flat[1]);
        // Front down: y points below the horizon.
        let a = tilted(flat, [0.0, 0.5]);
        assert!(a[1][2] < -0.4 && a[0] == flat[0]);
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let mut m = Motion::default();
        for _ in 0..30 {
            m.write(&mut mem, shm, MotionIn { tilt: [STICK_MAX, 0], ..Default::default() }, &[SIXAXIS_HANDHELD]);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(m.tilt[0] > 0.5, "{:?}", m.tilt);
        assert!(m.axes == flat, "the pointer's own pose stays");
    }

    #[test]
    fn single_joy_con_titles_have_no_full_controllers() {
        let cfg = NpadConfig { style_set: Some(0x5a), ids: Some(vec![0x20, 0, 1]), ..Default::default() };
        for p in 0..MAX_PLAYERS {
            assert!(player_style(&cfg, p).is_none());
        }
    }

    #[test]
    fn scripts_press_for_other_players() {
        let script = parse_script("A:10-20/1;P2.B:10-20/1;P9.X:10-20/1;p3.UP:15-16/1", 0);
        assert_eq!(script.len(), 3);
        let held = held_by(&script, 15);
        assert_eq!(held[0], button::A);
        assert_eq!(held[1], button::B);
        assert_eq!(held[2], button::UP | button::STICK_L_UP);
        assert_eq!(held_by(&script, 30), [0; MAX_PLAYERS]);
    }

    #[test]
    fn the_controller_applets_answer_decides_who_stays_connected() {
        // Cancelled: nothing changes.
        assert_eq!(AppletChoice::from_answer(None, true, 0), None);
        // One controller, No1 chosen: the handheld controls go away.
        assert_eq!(AppletChoice::from_answer(Some(1), true, 0), Some(AppletChoice { players: 1, handheld: false }));
        // One controller, the handheld chosen: No1 and the rest go away.
        assert_eq!(AppletChoice::from_answer(Some(1), true, 0x20), Some(AppletChoice { players: 0, handheld: true }));
        // Two players: No1 and No2, no handheld.
        assert_eq!(AppletChoice::from_answer(Some(2), false, 0), Some(AppletChoice { players: 2, handheld: false }));
        // Three controllers on the host, two chosen: the third is away.
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let entry = |p: u64| shm + NPAD + p * NPAD_ENTRY;
        let input = InputState::default();
        input.set_player(1, Some((0, (0, 0), (0, 0))));
        input.set_player(2, Some((button::A, (0, 0), (0, 0))));
        let mut w = HidWriter::default();
        let mut cfg = NpadConfig { chosen: AppletChoice::from_answer(Some(2), false, 0), ..Default::default() };
        w.update_with(&mut mem, shm, &input, &mut cfg);
        assert_eq!(mem.read_u32(entry(0) + STYLE_SET).unwrap(), STYLE_FULL_KEY);
        assert_eq!(mem.read_u32(entry(1) + STYLE_SET).unwrap(), STYLE_FULL_KEY);
        assert_eq!(mem.read_u32(entry(2) + STYLE_SET).unwrap(), 0);
        // (Its buttons don't bring it back, unlike a game's DisconnectNpad.)
        w.update_with(&mut mem, shm, &input, &mut cfg);
        assert_eq!(mem.read_u32(entry(2) + STYLE_SET).unwrap(), 0);
        assert_eq!(mem.read_u32(entry(8) + STYLE_SET).unwrap(), 0);
    }

    #[test]
    fn players_take_a_style_the_game_supports() {
        let mut mem = GuestMemory::new().unwrap();
        let shm = 0x10_0000;
        mem.map(shm, 0x40000, state::SHARED, perm::RW).unwrap();
        let entry = |p: u64| shm + NPAD + p * NPAD_ENTRY;
        let newest = |mem: &GuestMemory, lifo: u64| {
            let tail = mem.read_u64(lifo + 16).unwrap();
            let slot = lifo + LIFO_STORAGE + tail * STORAGE_SIZE;
            (mem.read_u64(slot).unwrap(), mem.read_u64(slot + 8).unwrap(), mem.read_u64(slot + 16).unwrap())
        };
        let cfg = NpadConfig {
            // Two Joy-Con only, players 1 and 2 (no handheld).
            style_set: Some(STYLE_JOY_DUAL),
            ids: Some(vec![0, 1]),
            ..Default::default()
        };
        let input = InputState::default();
        input.set_player(1, Some((button::A, (0, 0), (0, 0))));
        input.set_player(2, Some((button::B, (0, 0), (0, 0))));
        let mut w = HidWriter::default();
        let events = cfg.events.to_vec();
        w.update_with(&mut mem, shm, &input, &mut { cfg });
        assert_eq!(mem.read_u32(entry(1) + STYLE_SET).unwrap(), STYLE_JOY_DUAL);
        assert_eq!(mem.read_u32(entry(1) + DEVICE_TYPE).unwrap(), DEVICE_JOY_DUAL);
        // The sample is in the two-Joy-Con lifo, under header 2n / number n.
        let (header, n, buttons) = newest(&mem, entry(1) + JOY_DUAL_LIFO);
        assert_eq!((header, n, buttons), (2, 1, button::A));
        // Player 3 isn't among the supported ids: unplugged.
        assert_eq!(mem.read_u32(entry(2) + STYLE_SET).unwrap(), 0);
        // Nor is the handheld.
        assert_eq!(mem.read_u32(entry(8) + STYLE_SET).unwrap(), 0);
        // Connecting announced players 1 and 2.
        assert!(events[0].signaled.load(Ordering::SeqCst));
        assert!(events[1].signaled.load(Ordering::SeqCst));
        assert!(!events[2].signaled.load(Ordering::SeqCst));
    }
}

/// The live script's PEEK: `len` guest bytes at `addr` (hex), appended to
/// `file` as one line of hex, or a note when they are not mapped.
pub(crate) fn peek(addr: Option<&str>, len: Option<&str>, file: &str) {
    use std::io::Write;
    let addr = addr.and_then(|a| u64::from_str_radix(a.trim_start_matches("0x"), 16).ok());
    let len = len.and_then(|l| l.parse::<u64>().ok()).unwrap_or(16).min(1 << 20);
    let base = crate::memory::HOST_BASE.load(std::sync::atomic::Ordering::Relaxed);
    let line = match addr {
        Some(a) if base != 0 && crate::memory::mapped_now(a, len) => {
            // SAFETY: the range is mapped guest memory (checked above).
            let bytes = unsafe { std::slice::from_raw_parts((base + a as usize) as *const u8, len as usize) };
            format!("{a:x} {}", bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
        }
        Some(a) => format!("{a:x} not mapped"),
        None => "PEEK needs a hex address".to_string(),
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(f, "{line}");
    }
}
