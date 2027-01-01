//! Host input devices: keyboard + mouse and gamepads, their assignment to
//! players (saved in a settings file) and the in-window Controllers panel (F1).

use crate::input::{InputState, MAX_PLAYERS, PadSample, STICK_MAX, button as b};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct KeyboardSettings {
    /// Player number (1-8), or 0 for off.
    pub player: u8,
    /// Mouse-look speed multiplier.
    pub mouse_sensitivity: f32,
    /// Action name -> key name, overriding the defaults.
    #[serde(default)]
    pub bindings: std::collections::BTreeMap<String, String>,
}

impl Default for KeyboardSettings {
    fn default() -> Self {
        KeyboardSettings {
            player: 1,
            mouse_sensitivity: 1.0,
            bindings: Default::default(),
        }
    }
}

impl KeyboardSettings {
    /// The key bound to `a` (its default unless rebound; None: unbound).
    pub fn key(&self, a: KeyAction) -> Option<minifb::Key> {
        match self.bindings.get(a.name()) {
            Some(name) => key_by_name(name),
            None => Some(a.default_key()),
        }
    }
}

/// What a key can do: the Switch's buttons and the sticks' directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    A,
    B,
    X,
    Y,
    L,
    R,
    ZL,
    ZR,
    Plus,
    Minus,
    StickClickL,
    StickClickR,
    Up,
    Down,
    Left,
    Right,
    LeftStickUp,
    LeftStickDown,
    LeftStickLeft,
    LeftStickRight,
    RightStickUp,
    RightStickDown,
    RightStickLeft,
    RightStickRight,
}

impl KeyAction {
    pub const ALL: [KeyAction; 24] = {
        use KeyAction::*;
        [
            A,
            B,
            X,
            Y,
            L,
            R,
            ZL,
            ZR,
            Plus,
            Minus,
            StickClickL,
            StickClickR,
            Up,
            Down,
            Left,
            Right,
            LeftStickUp,
            LeftStickDown,
            LeftStickLeft,
            LeftStickRight,
            RightStickUp,
            RightStickDown,
            RightStickLeft,
            RightStickRight,
        ]
    };

    pub fn name(self) -> &'static str {
        use KeyAction::*;
        match self {
            A => "A",
            B => "B",
            X => "X",
            Y => "Y",
            L => "L",
            R => "R",
            ZL => "ZL",
            ZR => "ZR",
            Plus => "Plus",
            Minus => "Minus",
            StickClickL => "Left stick click",
            StickClickR => "Right stick click",
            Up => "D-pad up",
            Down => "D-pad down",
            Left => "D-pad left",
            Right => "D-pad right",
            LeftStickUp => "Left stick up",
            LeftStickDown => "Left stick down",
            LeftStickLeft => "Left stick left",
            LeftStickRight => "Left stick right",
            RightStickUp => "Right stick up",
            RightStickDown => "Right stick down",
            RightStickLeft => "Right stick left",
            RightStickRight => "Right stick right",
        }
    }

    /// The Switch button it presses (None for stick directions).
    pub fn button(self) -> Option<u64> {
        use KeyAction::*;
        Some(match self {
            A => b::A,
            B => b::B,
            X => b::X,
            Y => b::Y,
            L => b::L,
            R => b::R,
            ZL => b::ZL,
            ZR => b::ZR,
            Plus => b::PLUS,
            Minus => b::MINUS,
            StickClickL => b::STICK_L,
            StickClickR => b::STICK_R,
            Up => b::UP,
            Down => b::DOWN,
            Left => b::LEFT,
            Right => b::RIGHT,
            _ => return None,
        })
    }

    fn default_key(self) -> minifb::Key {
        use KeyAction::*;
        use minifb::Key as K;
        match self {
            A => K::L,
            B => K::K,
            X => K::I,
            Y => K::J,
            L => K::Q,
            R => K::E,
            ZL => K::Z,
            ZR => K::C,
            Plus => K::Enter,
            Minus => K::Backspace,
            StickClickL => K::F,
            StickClickR => K::NumPad0,
            Up => K::Up,
            Down => K::Down,
            Left => K::Left,
            Right => K::Right,
            LeftStickUp => K::W,
            LeftStickDown => K::S,
            LeftStickLeft => K::A,
            LeftStickRight => K::D,
            RightStickUp => K::NumPad8,
            RightStickDown => K::NumPad5,
            RightStickLeft => K::NumPad4,
            RightStickRight => K::NumPad6,
        }
    }
}

/// Keys that can be bound (F1 and Escape stay the panel's).
const BINDABLE_KEYS: &[minifb::Key] = {
    use minifb::Key as K;
    &[
        K::A,
        K::B,
        K::C,
        K::D,
        K::E,
        K::F,
        K::G,
        K::H,
        K::I,
        K::J,
        K::K,
        K::L,
        K::M,
        K::N,
        K::O,
        K::P,
        K::Q,
        K::R,
        K::S,
        K::T,
        K::U,
        K::V,
        K::W,
        K::X,
        K::Y,
        K::Z,
        K::Key0,
        K::Key1,
        K::Key2,
        K::Key3,
        K::Key4,
        K::Key5,
        K::Key6,
        K::Key7,
        K::Key8,
        K::Key9,
        K::F2,
        K::F3,
        K::F4,
        K::F5,
        K::F6,
        K::F7,
        K::F8,
        K::F9,
        K::F10,
        K::F11,
        K::F12,
        K::Up,
        K::Down,
        K::Left,
        K::Right,
        K::Space,
        K::Enter,
        K::Backspace,
        K::Tab,
        K::LeftShift,
        K::RightShift,
        K::LeftCtrl,
        K::RightCtrl,
        K::LeftAlt,
        K::RightAlt,
        K::Comma,
        K::Period,
        K::Slash,
        K::Semicolon,
        K::Apostrophe,
        K::LeftBracket,
        K::RightBracket,
        K::Minus,
        K::Equal,
        K::Backquote,
        K::Backslash,
        K::Insert,
        K::Delete,
        K::Home,
        K::End,
        K::PageUp,
        K::PageDown,
        K::NumPad0,
        K::NumPad1,
        K::NumPad2,
        K::NumPad3,
        K::NumPad4,
        K::NumPad5,
        K::NumPad6,
        K::NumPad7,
        K::NumPad8,
        K::NumPad9,
        K::NumPadDot,
        K::NumPadSlash,
        K::NumPadAsterisk,
        K::NumPadMinus,
        K::NumPadPlus,
        K::NumPadEnter,
    ]
};

fn key_name(k: minifb::Key) -> String {
    format!("{k:?}")
}

fn key_by_name(name: &str) -> Option<minifb::Key> {
    BINDABLE_KEYS.iter().copied().find(|k| key_name(*k) == name)
}

/// How a controller's face buttons map to the Switch's.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Layout {
    /// Labels for Xbox-style and PlayStation pads (the letters the game
    /// shows are the ones on the pad), positions for Nintendo pads.
    #[default]
    Auto,
    /// The PC convention: the bottom button confirms (Switch A), the right
    /// one goes back (Switch B), the top one opens the menu (Switch X), the
    /// left one is Switch Y. The game's prompts show the pad's own symbols
    /// for those buttons.
    Standard,
    /// By the letter printed on the button: Xbox A acts as Switch A (the
    /// game's button prompts match the controller's letters).
    Labels,
    /// By position: the bottom button acts as Switch B, the right one as
    /// Switch A (as on a Nintendo controller).
    Positions,
}

impl Layout {
    fn next(self, forward: bool) -> Layout {
        let all = [Layout::Auto, Layout::Standard, Layout::Labels, Layout::Positions];
        let i = all.iter().position(|l| *l == self).unwrap_or(0);
        all[(i + if forward { 1 } else { all.len() - 1 }) % all.len()]
    }
    fn label(self) -> &'static str {
        match self {
            Layout::Auto => "Auto",
            Layout::Standard => "Standard (bottom confirms, top = menu)",
            Layout::Labels => "Xbox labels (A = A)",
            Layout::Positions => "Nintendo positions",
        }
    }
}

/// Whether a controller is Nintendo-made (its buttons are laid out like the
/// Switch's), from its name.
pub fn is_nintendo_pad(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["nintendo", "pro controller", "joy-con", "joycon", "switch"].iter().any(|k| n.contains(k))
}

/// The layout actually used for a controller.
pub fn resolve_layout(layout: Layout, name: &str) -> Layout {
    match layout {
        Layout::Auto if is_nintendo_pad(name) => Layout::Positions,
        Layout::Auto => Layout::Labels,
        l => l,
    }
}

/// Switch buttons that can be bound, in panel order.
pub const SWITCH_BUTTONS: [(&str, u64); 16] = [
    ("A", b::A),
    ("B", b::B),
    ("X", b::X),
    ("Y", b::Y),
    ("L", b::L),
    ("R", b::R),
    ("ZL", b::ZL),
    ("ZR", b::ZR),
    ("Plus", b::PLUS),
    ("Minus", b::MINUS),
    ("Left stick", b::STICK_L),
    ("Right stick", b::STICK_R),
    ("D-pad up", b::UP),
    ("D-pad down", b::DOWN),
    ("D-pad left", b::LEFT),
    ("D-pad right", b::RIGHT),
];

/// Controller buttons by name (as saved in the settings file).
const PAD_BUTTONS: [(&str, gilrs::Button); 16] = [
    ("South", gilrs::Button::South),
    ("East", gilrs::Button::East),
    ("North", gilrs::Button::North),
    ("West", gilrs::Button::West),
    ("LB", gilrs::Button::LeftTrigger),
    ("RB", gilrs::Button::RightTrigger),
    ("LT", gilrs::Button::LeftTrigger2),
    ("RT", gilrs::Button::RightTrigger2),
    ("Start", gilrs::Button::Start),
    ("Select", gilrs::Button::Select),
    ("LS", gilrs::Button::LeftThumb),
    ("RS", gilrs::Button::RightThumb),
    ("Up", gilrs::Button::DPadUp),
    ("Down", gilrs::Button::DPadDown),
    ("Left", gilrs::Button::DPadLeft),
    ("Right", gilrs::Button::DPadRight),
];

/// An SDL-read pad's buttons as bits in PAD_BUTTONS' order.
fn sdl_buttons(p: &crate::gyro::SdlPad) -> u32 {
    use gilrs::Button as G;
    PAD_BUTTONS.iter().enumerate().fold(0, |acc, (i, (_, b))| {
        let down = match b {
            G::South => p.buttons[0],
            G::East => p.buttons[1],
            G::West => p.buttons[2],
            G::North => p.buttons[3],
            G::Select => p.buttons[4],
            G::Start => p.buttons[6],
            G::LeftThumb => p.buttons[7],
            G::RightThumb => p.buttons[8],
            G::LeftTrigger => p.buttons[9],
            G::RightTrigger => p.buttons[10],
            G::DPadUp => p.buttons[11],
            G::DPadDown => p.buttons[12],
            G::DPadLeft => p.buttons[13],
            G::DPadRight => p.buttons[14],
            G::LeftTrigger2 => p.axes[4] > 0.5,
            G::RightTrigger2 => p.axes[5] > 0.5,
            _ => false,
        };
        if down { acc | 1 << i } else { acc }
    })
}

fn pad_button(name: &str) -> Option<gilrs::Button> {
    PAD_BUTTONS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

fn pad_button_name(button: gilrs::Button) -> &'static str {
    PAD_BUTTONS.iter().find(|(_, b)| *b == button).map(|(n, _)| *n).unwrap_or("?")
}

/// How a controller button is labelled for the user: the letter for face
/// buttons on the controller's own layout.
fn pad_button_label(button: gilrs::Button, nintendo: bool) -> String {
    use gilrs::Button as G;
    let face = match (button, nintendo) {
        (G::South, false) => "A (bottom)",
        (G::East, false) => "B (right)",
        (G::West, false) => "X (left)",
        (G::North, false) => "Y (top)",
        (G::South, true) => "B (bottom)",
        (G::East, true) => "A (right)",
        (G::West, true) => "Y (left)",
        (G::North, true) => "X (top)",
        _ => "",
    };
    if face.is_empty() {
        pad_button_name(button).to_string()
    } else {
        face.to_string()
    }
}

/// The menu page a panel belongs to (menu_ui::PAGES).
fn page_of(panel: Panel) -> usize {
    match panel {
        Panel::Game(_) | Panel::Amiibo(_) => 0,
        Panel::List(_) | Panel::Pad { .. } | Panel::Keys { .. } => 1,
        Panel::Graphics(_) => 2,
        Panel::Performance => 3,
        Panel::Debug(_) => 4,
    }
}

/// A controller's name as people know it ("Xbox 360 Controller for
/// Windows" is an Xbox controller).
pub fn friendly_pad_name(name: &str) -> String {
    friendly_pad_name_on(name, crate::graphics::is_steam_deck())
}

/// `friendly_pad_name`, told whether this is a Steam Deck. Steam can hand
/// over an untranslated name ("#SettingsController_SteamControllerPlayer 1"
/// on the Deck): such keys become words, never shown raw.
fn friendly_pad_name_on(name: &str, deck: bool) -> String {
    if let Some(key) = name.trim().strip_prefix('#') {
        let k = key.to_ascii_lowercase();
        if k.contains("steamdeck") || (deck && k.contains("steamcontroller")) {
            return "Steam Deck controls".to_string();
        }
        if k.contains("steamcontroller") {
            return "Steam Controller".to_string();
        }
        // Other keys: drop the "Settings..._" part and the "Player N" tail,
        // and split the CamelCase words.
        let word = key.rsplit('_').next().unwrap_or(key);
        let word = word.split(' ').next().unwrap_or(word);
        let word = word.strip_suffix("Player").unwrap_or(word);
        let mut out = String::new();
        for (i, ch) in word.chars().enumerate() {
            if i > 0 && ch.is_ascii_uppercase() {
                out.push(' ');
            }
            out.push(ch);
        }
        let out = out.trim().to_string();
        return if out.is_empty() { "Controller".to_string() } else { friendly_pad_name_on(&out, deck) };
    }
    let n = name.to_ascii_lowercase();
    let pick = if n.contains("steam deck") || n.contains("steam virtual") || (n.contains("valve") && n.contains("deck")) {
        "Steam Deck controls"
    } else if n.contains("xbox") || n.contains("x-box") || n.contains("xinput") {
        "Xbox controller"
    } else if n.contains("dualsense") || n.contains("ps5") {
        "PlayStation 5 controller"
    } else if n.contains("dualshock") || n.contains("ps4") || n.contains("wireless controller") {
        "PlayStation 4 controller"
    } else if n.contains("pro controller") {
        "Switch Pro Controller"
    } else if n.contains("joy-con") {
        "Joy-Con"
    } else {
        return name.to_string();
    };
    pick.to_string()
}

/// Frame times, CPU per thread, the performance figures and the settings,
/// as text (a diagnostics file, or part of a problem report).
pub fn diagnostics_text(settings: &InputSettings) -> String {
    let gaps = crate::stats::shown_history();
    let mut t = format!("swrc diagnostics\n\n{}\n\nFrames as shown (ms, oldest first):\n", crate::stats::summary());
    t += &gaps.iter().map(|g| format!("{:.1}", *g as f64 / 1000.0)).collect::<Vec<_>>().join(" ");
    t += "\n\nCPU by thread (% of one core):\n";
    for (name, pct) in crate::stats::thread_use() {
        t += &format!("  {name}: {pct:.0}%\n");
    }
    t += &format!("\nSettings:\n{}\n", toml::to_string(settings).unwrap_or_default());
    t
}

/// Writes diagnostics_<time>.txt; returns what to show.
fn write_diagnostics(settings: &InputSettings) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let t = diagnostics_text(settings);
    let path = format!("diagnostics_{stamp}.txt");
    match std::fs::write(&path, t) {
        Ok(()) => format!("Wrote {}", std::fs::canonicalize(&path).map(|p| p.display().to_string()).unwrap_or(path)),
        Err(e) => format!("Could not write {path}: {e}"),
    }
}

/// A short name for a controller button in hints ("A", "Menu", "LB").
fn short_label(button: gilrs::Button, nintendo: bool) -> String {
    use gilrs::Button as G;
    match (button, nintendo) {
        (G::South, false) | (G::East, true) => "A".into(),
        (G::East, false) | (G::South, true) => "B".into(),
        (G::West, false) | (G::North, true) => "X".into(),
        (G::North, false) | (G::West, true) => "Y".into(),
        (G::Start, false) => "Menu".into(),
        (G::Select, false) => "View".into(),
        (G::Start, true) => "+".into(),
        (G::Select, true) => "-".into(),
        (G::LeftTrigger, _) => "LB".into(),
        (G::RightTrigger, _) => "RB".into(),
        (b, _) => pad_button_name(b).to_string(),
    }
}

/// The controller button bound to a Switch button by default.
pub fn default_binding(layout: Layout, switch: u64) -> gilrs::Button {
    use gilrs::Button as G;
    let (a, bb, x, y) = match layout {
        Layout::Labels => (G::South, G::East, G::West, G::North),
        Layout::Positions => (G::East, G::South, G::North, G::West),
        _ => (G::South, G::East, G::North, G::West),
    };
    match switch {
        b::A => a,
        b::B => bb,
        b::X => x,
        b::Y => y,
        b::L => G::LeftTrigger,
        b::R => G::RightTrigger,
        b::ZL => G::LeftTrigger2,
        b::ZR => G::RightTrigger2,
        b::PLUS => G::Start,
        b::MINUS => G::Select,
        b::STICK_L => G::LeftThumb,
        b::STICK_R => G::RightThumb,
        b::UP => G::DPadUp,
        b::DOWN => G::DPadDown,
        b::LEFT => G::DPadLeft,
        _ => G::DPadRight,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GamepadSetting {
    /// Stable id of the controller model/instance (hex UUID).
    pub id: String,
    /// Display name, for people editing the file.
    pub name: String,
    /// Player number (1-8), or 0 for off.
    pub player: u8,
    #[serde(default)]
    pub layout: Layout,
    /// How the game's button prompts look with this controller.
    #[serde(default)]
    pub prompts: crate::prompts::PromptStyle,
    /// Switch button name -> controller button name, overriding the layout.
    #[serde(default)]
    pub bindings: std::collections::BTreeMap<String, String>,
}

impl GamepadSetting {
    /// (Switch button bit, controller button) for every bindable button.
    pub fn mapping(&self) -> Vec<(u64, gilrs::Button)> {
        let layout = resolve_layout(self.layout, &self.name);
        SWITCH_BUTTONS
            .iter()
            .map(|(name, bit)| {
                let host = self
                    .bindings
                    .get(*name)
                    .and_then(|h| pad_button(h))
                    .unwrap_or_else(|| default_binding(layout, *bit));
                (*bit, host)
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct InputSettings {
    pub keyboard: KeyboardSettings,
    pub gamepads: Vec<GamepadSetting>,
    /// F1 > Graphics (kept in the same file).
    pub graphics: crate::graphics::GraphicsSettings,
    /// Local wireless play (`[network]`; `SWRC_LDN*` override it).
    pub network: crate::net::NetworkFile,
    /// A game's own switches in F1 > Game (options.rs), by key.
    pub game_options: std::collections::BTreeMap<String, bool>,
}

impl InputSettings {
    /// `input.toml` in Homeport's settings folder (`settings` beside Homeport
    /// when portable, else `%APPDATA%\swrc`, `$XDG_CONFIG_HOME/swrc` or `~/.config/swrc`).
    pub fn default_path() -> Option<PathBuf> {
        // SWRC_SETTINGS=<file>: another settings file (benchmarks, tests).
        if let Some(p) = std::env::var_os("SWRC_SETTINGS") {
            return Some(PathBuf::from(p));
        }
        Some(swrc_profiles::config_dir()?.join("input.toml"))
    }
    pub fn load(path: &std::path::Path) -> Self {
        let mut s: Self = std::fs::read_to_string(path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        s.graphics.upgrade();
        s
    }
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = toml::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

/// A connected gamepad as seen by the assignment logic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadInfo {
    /// Its settings key (see padslots::pad_key).
    pub id: String,
    pub name: String,
    /// What the player sees it called (Steam's name for the real
    /// controller behind a virtual one, else the friendly name).
    pub label: String,
}

/// Players for the connected gamepads, in connection order: a saved setting
/// wins (matched by id, each entry used once; a Steam virtual gamepad's
/// id has Steam's slot, and an entry saved with the bare UUID still fits
/// it if no entry has the full id); otherwise pads take players 1, 2, 3...
/// in order, skipping players already given to saved pads.
pub fn assign_players(settings: &InputSettings, pads: &[PadInfo]) -> Vec<u8> {
    let mut used_entries = vec![false; settings.gamepads.len()];
    let mut out: Vec<Option<u8>> = vec![None; pads.len()];
    for exact in [true, false] {
        for (o, p) in out.iter_mut().zip(pads) {
            if o.is_some() || p.id.is_empty() {
                continue;
            }
            let fits = |g: &GamepadSetting| if exact { g.id == p.id } else { g.id == crate::padslots::key_uuid(&p.id) && g.id != p.id };
            if let Some(i) = settings.gamepads.iter().enumerate().position(|(i, g)| !used_entries[i] && fits(g)) {
                used_entries[i] = true;
                *o = Some(settings.gamepads[i].player);
            }
        }
    }
    let mut taken: Vec<u8> = out.iter().flatten().copied().filter(|p| *p > 0).collect();
    let mut next = 1u8;
    for slot in out.iter_mut().filter(|s| s.is_none()) {
        while taken.contains(&next) && next < MAX_PLAYERS as u8 {
            next += 1;
        }
        *slot = Some(next);
        taken.push(next);
    }
    out.into_iter().map(|p| p.unwrap_or(0)).collect()
}

/// Merges per-device samples into per-player samples: buttons are combined,
/// each stick comes from the first device that is moving it.
pub fn merge(devices: &[(u8, PadSample)]) -> [Option<PadSample>; MAX_PLAYERS] {
    let mut out: [Option<PadSample>; MAX_PLAYERS] = Default::default();
    for (player, s) in devices {
        if *player == 0 || *player as usize > MAX_PLAYERS {
            continue;
        }
        let slot = out[*player as usize - 1].get_or_insert((0, (0, 0), (0, 0)));
        slot.0 |= s.0;
        if slot.1 == (0, 0) {
            slot.1 = s.1;
        }
        if slot.2 == (0, 0) {
            slot.2 = s.2;
        }
    }
    out
}

/// Mouse movement to right-stick deflection, with smoothing between frames.
#[derive(Default)]
pub struct MouseLook {
    pub captured: bool,
    stick: (f32, f32),
    /// Per mouse button (left, right, middle): it was seen up since the
    /// capture or since the last controller press, so holding it counts.
    ready: [bool; 3],
}

impl MouseLook {
    /// The mouse buttons that count as held this frame (left = ZR, right =
    /// ZL, middle = right stick click) while captured. A button counts only
    /// once it was let go after the capture (the click that captured isn't
    /// a shot) and after the last controller press: a button the window
    /// still thinks is down (a touchscreen tap in Steam's Game Mode can
    /// leave it so) can't hold ZR forever and hide the controller's
    /// trigger, which then never gives the game a new press.
    pub fn buttons(&mut self, down: [bool; 3], pad_pressed: bool) -> [bool; 3] {
        let mut out = [false; 3];
        for i in 0..3 {
            if !down[i] {
                self.ready[i] = true;
            } else if pad_pressed {
                self.ready[i] = false;
            }
            out[i] = down[i] && self.ready[i];
        }
        out
    }

    /// Starts a capture: no button counts until it's let go.
    pub fn capture(&mut self) {
        self.captured = true;
        self.ready = [false; 3];
    }
    /// `delta` is the cursor movement in pixels this frame.
    pub fn feed(&mut self, delta: (f32, f32), sensitivity: f32) -> (i32, i32) {
        const GAIN: f32 = 0.04;
        if delta == (0.0, 0.0) {
            self.stick = (self.stick.0 * 0.5, self.stick.1 * 0.5);
        } else {
            let c = |v: f32| v.clamp(-1.0, 1.0);
            self.stick = (c(delta.0 * GAIN * sensitivity), c(-delta.1 * GAIN * sensitivity));
        }
        let to = |v: f32| {
            let v = v.clamp(-1.0, 1.0);
            if v.abs() < 0.02 { 0 } else { (v * STICK_MAX as f32) as i32 }
        };
        (to(self.stick.0), to(self.stick.1))
    }
}

/// The star pointer's view is about 27 degrees wide (Super Mario Galaxy):
/// a move across the window's width turns the controller that far.
const POINTER_TURNS_PER_WIDTH: f32 = 27.0 / 360.0;

/// Mouse or finger movement, in window pixels, as a turn of the controller.
fn pointer_by_mouse(delta: (f32, f32), width: usize, sensitivity: f32) {
    if delta == (0.0, 0.0) || width == 0 {
        return;
    }
    let k = POINTER_TURNS_PER_WIDTH * sensitivity / width as f32;
    crate::gyro::add_mouse(-delta.1 * k, -delta.0 * k);
}

#[cfg(windows)]
mod cursor {
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ClipCursor, GetClientRect, GetCursorPos, SetCursorPos};

    fn client_rect(hwnd: HWND) -> RECT {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let mut tl = POINT { x: 0, y: 0 };
        unsafe {
            GetClientRect(hwnd, &mut r);
            ClientToScreen(hwnd, &mut tl);
        }
        RECT {
            left: tl.x,
            top: tl.y,
            right: tl.x + r.right,
            bottom: tl.y + r.bottom,
        }
    }
    pub fn warps() -> bool {
        true
    }
    /// Movement since the last call; keeps the cursor centred and clipped.
    pub fn take_delta(hwnd: *mut std::ffi::c_void) -> (f32, f32) {
        let r = client_rect(hwnd as HWND);
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let mut p = POINT { x: cx, y: cy };
        unsafe {
            GetCursorPos(&mut p);
            ClipCursor(&r);
            SetCursorPos(cx, cy);
        }
        ((p.x - cx) as f32, (p.y - cy) as f32)
    }
    pub fn release() {
        unsafe { ClipCursor(std::ptr::null()) };
    }
}

#[cfg(target_os = "linux")]
mod cursor {
    use std::sync::OnceLock;
    use x11_dl::xlib;

    struct X {
        lib: xlib::Xlib,
        display: *mut xlib::Display,
    }
    unsafe impl Send for X {}
    unsafe impl Sync for X {}

    /// A connection of our own to the X server minifb's window is on (None
    /// without X11, for example on a Wayland-only session).
    fn x() -> Option<&'static X> {
        static X11: OnceLock<Option<X>> = OnceLock::new();
        X11.get_or_init(|| {
            let lib = xlib::Xlib::open().ok()?;
            let display = unsafe { (lib.XOpenDisplay)(std::ptr::null()) };
            (!display.is_null()).then_some(X { lib, display })
        })
        .as_ref()
    }

    /// Whether the pointer can be kept centred (else positions are used).
    pub fn warps() -> bool {
        x().is_some()
    }

    /// Movement since the last call; puts the pointer back in the centre.
    pub fn take_delta(hwnd: *mut std::ffi::c_void) -> (f32, f32) {
        let Some(x) = x() else { return (0.0, 0.0) };
        let win = hwnd as xlib::Window;
        unsafe {
            let mut attrs: xlib::XWindowAttributes = std::mem::zeroed();
            if (x.lib.XGetWindowAttributes)(x.display, win, &mut attrs) == 0 {
                return (0.0, 0.0);
            }
            let (cx, cy) = (attrs.width / 2, attrs.height / 2);
            let (mut root, mut child) = (0, 0);
            let (mut rx, mut ry, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0);
            if (x.lib.XQueryPointer)(x.display, win, &mut root, &mut child, &mut rx, &mut ry, &mut wx, &mut wy, &mut mask) == 0 {
                return (0.0, 0.0);
            }
            (x.lib.XWarpPointer)(x.display, 0, win, 0, 0, 0, 0, cx, cy);
            (x.lib.XFlush)(x.display);
            ((wx - cx) as f32, (wy - cy) as f32)
        }
    }
    pub fn release() {}
}

#[cfg(not(any(windows, target_os = "linux")))]
mod cursor {
    pub fn warps() -> bool {
        false
    }
    pub fn take_delta(_hwnd: *mut std::ffi::c_void) -> (f32, f32) {
        (0.0, 0.0)
    }
    pub fn release() {}
}

/// Steam's names for its virtual gamepads, by slot: the file Steam names in
/// `SteamVirtualGamepadInfo` for the games it starts (SDL reads it too).
fn read_steam_names() -> Vec<crate::padslots::SteamSlot> {
    std::env::var_os("SteamVirtualGamepadInfo")
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| crate::padslots::parse_steam_info(&t))
        .unwrap_or_default()
}

/// All host input devices for one window.
pub struct Devices {
    pub settings: InputSettings,
    path: Option<PathBuf>,
    gilrs: Option<gilrs::Gilrs>,
    mouse: MouseLook,
    last_mouse_pos: Option<(f32, f32)>,
    /// Where a drag over the picture was last frame (star pointer).
    pointer_drag: Option<(f32, f32)>,
    panel: Option<Panel>,
    pads: Vec<(gilrs::GamepadId, PadInfo)>,
    /// Controller buttons pressed since the last frame (for binding).
    pad_presses: Vec<(gilrs::GamepadId, gilrs::Button)>,
    /// A controller connected or went away since the pads were last listed.
    pads_changed: bool,
    /// The buttons last seen through SDL (gyro::sdl_pad), for presses.
    sdl_held: Vec<(gilrs::GamepadId, u32)>,
    /// Debug page: a screenshot was asked for; what the last action said.
    pub screenshot_requested: bool,
    /// Game > Report a problem here was chosen: the window keeps this
    /// moment (display.rs) for a report made later in Homeport.
    pub problem_requested: bool,
    /// What the last Report a problem here said.
    pub game_note: String,
    pub debug_note: String,
    /// The software keyboard, while the game asks for text.
    keyboard: crate::swkbd::Keyboard,
    keyboard_open: bool,
    /// Characters typed and keys pressed in the window, as events (a quick
    /// press can come and go between two polls of the key state).
    typed: std::sync::Arc<std::sync::Mutex<Typed>>,
    /// Held direction (from a controller) and when it repeats.
    held_dir: Option<((i32, i32), std::time::Instant)>,
    /// After the keyboard or panel closes, the game sees no input until
    /// every button is let go (so the A that pressed OK isn't seen too).
    hold_until_release: bool,
    /// How to open the menu, shown for a few seconds after starting.
    hint_until: Option<std::time::Instant>,
    /// The mouse button was down (Choose a save takes clicks).
    picker_mouse: bool,
    /// Quit game was chosen in the menu.
    quit_requested: bool,
    /// The left stick's direction in the menu: (key, since, last repeat).
    stick_menu: Option<(minifb::Key, std::time::Instant, std::time::Instant)>,
    /// How the last-used controller labels its buttons, for the hint line.
    keyboard_hint: String,
    /// The game asks for players (party play): the request's number and
    /// the devices that joined so far, in order.
    joining: Option<(u64, Vec<Joiner>)>,
    /// The players chosen last time the game asked: device order is player
    /// order, and devices that didn't join drive no one. Lasts the session.
    party: Option<Vec<Joiner>>,
    /// Each controller's place this session, by a stable key (padslots.rs):
    /// a pad that drops out and comes back is the same player again, and
    /// for a moment its player stays connected.
    slots: crate::padslots::PadSlots<gilrs::GamepadId>,
    /// Steam's virtual gamepad slots: the real controllers' names, vendors
    /// and products (SteamVirtualGamepadInfo).
    steam_names: Vec<crate::padslots::SteamSlot>,
    /// SDL_GAMECONTROLLER_IGNORE_DEVICES: real controllers Steam turned virtual.
    steam_ignore: Vec<(u16, u16)>,
    /// Game > amiibo's list (the amiibo folder's files when it opened):
    /// each file, the figure's name and what it is.
    amiibo_files: Vec<(PathBuf, String, String)>,
}

/// A device taking part in party play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joiner {
    Keyboard,
    /// A controller, by its place (see `Devices::slots`).
    Pad(usize),
}

/// What a press means on the "Connect controllers" screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinPress {
    /// Any button.
    Other,
    Confirm,
    Cancel,
}

/// Applies a press from `device` to the players joined so far: a new device
/// joins (while there is room); player 1's confirm finishes (once enough
/// joined) and cancel gives up. Returns Some(answer) when done.
pub fn join_press(joined: &mut Vec<Joiner>, req: crate::party::Request, device: Joiner, press: JoinPress) -> Option<Option<u8>> {
    if joined.first() == Some(&device) {
        return match press {
            JoinPress::Confirm if joined.len() >= req.min as usize => Some(Some(joined.len() as u8)),
            JoinPress::Cancel => Some(None),
            _ => None,
        };
    }
    if !joined.contains(&device) && joined.len() < req.max as usize {
        joined.push(device);
    }
    None
}

/// Characters typed and keys pressed (with the system's key repeat).
#[derive(Default)]
struct Typed {
    chars: Vec<char>,
    keys: Vec<minifb::Key>,
}

/// Collects the window's text input and key presses.
struct TypedChars(std::sync::Arc<std::sync::Mutex<Typed>>);

impl minifb::InputCallback for TypedChars {
    fn add_char(&mut self, uni_char: u32) {
        // Text, plus Backspace, Enter and Esc as the characters Windows
        // sends for them (these arrive even for the quickest press).
        if let Some(c) = char::from_u32(uni_char)
            && (!c.is_control() || matches!(c, '\u{8}' | '\r' | '\u{1b}'))
        {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).chars.push(c);
        }
    }
    fn set_key_state(&mut self, key: minifb::Key, down: bool) {
        if down {
            let mut t = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if t.keys.len() < 64 {
                t.keys.push(key);
            }
        }
    }
}

/// The F1 panel's page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    /// The Game page: Resume, Quit game.
    Game(usize),
    /// Device list, selected row (0 = keyboard, then the pads).
    List(usize),
    /// One controller's layout and bindings: pad index, selected row (0 =
    /// layout, then the Switch buttons), waiting for a button to bind.
    Pad { pad: usize, row: usize, capture: bool },
    /// The Graphics page, selected row.
    Graphics(usize),
    /// Keyboard bindings: row 0 mouse sensitivity, then KeyAction::ALL;
    /// waiting for a key to bind.
    Keys { row: usize, capture: bool },
    /// Frame times and resource use.
    Performance,
    /// Debugging tools, selected row.
    Debug(usize),
    /// Game > amiibo: Remove amiibo, then the files in the amiibo folder
    /// (Devices::amiibo_files); selected row.
    Amiibo(usize),
}

/// Rows of the Debug page.
const DEBUG_ROWS: usize = 2;
const AMIIBO_TITLE: &str = "amiibo   Esc: back   Up/Down: select   Enter: tap";
const DEBUG_TITLE: &str = "Debug   F1/Esc: close   Tab: controllers   Up/Down: select   Enter: do it";

/// Rows of a controller's page before its buttons: layout, prompts.
const PAD_ROWS: usize = 2;

/// Rows of the Graphics page.
const GRAPHICS_ROWS: usize = 7;
const KEYS_TITLE: &str = "Keyboard   Esc: back   Up/Down: select   Enter: rebind   Backspace: default";
const PERF_TITLE: &str = "Performance   F1/Esc: close   Tab: debug";
/// Text rows the frame-time graph takes on the Performance page.
const PERF_GRAPH_LINES: usize = 7;
const GRAPHICS_TITLE: &str = "Graphics   F1/Esc: close   Tab: performance   Up/Down: select   Left/Right: change";

const ROWS_TITLE: &str = "Controllers   F1/Esc: close   Tab: graphics   Up/Down: select   Left/Right: player   Enter: buttons or keys";
const PAD_TITLE: &str = "Buttons   Esc: back   Left/Right: layout   Enter: rebind   Backspace: default";

impl Devices {
    pub fn new(path: Option<PathBuf>) -> Self {
        let settings = path.as_deref().map(InputSettings::load).unwrap_or_default();
        settings.graphics.apply();
        crate::options::remember(&settings.game_options);
        let gilrs = match gilrs::Gilrs::new() {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("swrc: gamepads unavailable ({e}); keyboard and mouse only");
                None
            }
        };
        let mut devices = Devices {
            settings,
            path,
            gilrs,
            mouse: MouseLook::default(),
            last_mouse_pos: None,
            pointer_drag: None,
            panel: None,
            pads: Vec::new(),
            pad_presses: Vec::new(),
            pads_changed: false,
            sdl_held: Vec::new(),
            screenshot_requested: false,
            problem_requested: false,
            game_note: String::new(),
            debug_note: String::new(),
            keyboard: Default::default(),
            keyboard_open: false,
            joining: None,
            party: None,
            slots: Default::default(),
            steam_names: read_steam_names(),
            steam_ignore: std::env::var("SDL_GAMECONTROLLER_IGNORE_DEVICES")
                .map(|v| crate::padslots::parse_ignore_list(&v))
                .unwrap_or_default(),
            amiibo_files: Vec::new(),
            typed: Default::default(),
            held_dir: None,
            hold_until_release: false,
            keyboard_hint: String::new(),
            hint_until: Some(std::time::Instant::now() + std::time::Duration::from_secs(8)),
            stick_menu: None,
            picker_mouse: false,
            quit_requested: false,
        };
        // Fonts can be loaded before the first displayed frame. Resolve the
        // saved prompt style now so one-time font patching sees it.
        devices.refresh_pads();
        let (_, pad_players) = devices.players();
        devices.update_prompts(&pad_players);
        devices
    }

    /// Receives typed text from the window (for the software keyboard).
    pub fn attach(&mut self, win: &mut minifb::Window) {
        win.set_input_callback(Box::new(TypedChars(self.typed.clone())));
    }

    /// The software keyboard's input: typed characters and keys, and
    /// controllers (D-pad or left stick to move, A to press, B to delete,
    /// X shift, Y space, + done, - cancel; buttons as the player mapped them).
    fn keyboard_input(&mut self, pad_presses: &[(gilrs::GamepadId, gilrs::Button)]) {
        use crate::swkbd::Action;
        use minifb::Key;
        let mut actions: Vec<Action> = Vec::new();
        let typed = std::mem::take(&mut *self.typed.lock().unwrap_or_else(|e| e.into_inner()));
        let controls_as_chars = typed.chars.iter().any(|c| c.is_control()) || cfg!(windows);
        for c in typed.chars {
            actions.push(match c {
                '\u{8}' => Action::Backspace,
                '\r' => Action::Done,
                '\u{1b}' => Action::Cancel,
                c => Action::Type(c),
            });
        }
        for k in &typed.keys {
            actions.push(match k {
                Key::Backspace if !controls_as_chars => Action::Backspace,
                Key::Enter | Key::NumPadEnter if !controls_as_chars => Action::Done,
                Key::Escape if !controls_as_chars => Action::Cancel,
                Key::Left => Action::Move(-1, 0),
                Key::Right => Action::Move(1, 0),
                Key::Up => Action::Move(0, -1),
                Key::Down => Action::Move(0, 1),
                _ => continue,
            });
        }
        // Controllers: each pad's buttons through its own mapping.
        let mut dir = (0, 0);
        for (i, (id, _)) in self.pads.clone().iter().enumerate() {
            let setting = self.pad_setting(i);
            let map = setting.mapping();
            let switch_of = |btn: gilrs::Button| map.iter().find(|(_, h)| *h == btn).map(|(bit, _)| *bit);
            for (pid, btn) in pad_presses {
                if pid != id {
                    continue;
                }
                let nintendo = resolve_layout(setting.layout, &setting.name) == Layout::Positions;
                let label = |bit: u64| map.iter().find(|(m, _)| *m == bit).map(|(_, h)| short_label(*h, nintendo)).unwrap_or_default();
                self.keyboard_hint = format!(
                    "{}: Type   {}: Delete   {}: Shift   {}: Space   {}: OK   {}: Cancel",
                    label(b::A),
                    label(b::B),
                    label(b::X),
                    label(b::Y),
                    label(b::PLUS),
                    label(b::MINUS)
                );
                match switch_of(*btn) {
                    Some(b::A) => actions.push(Action::Press),
                    Some(b::B) => actions.push(Action::Backspace),
                    Some(b::X) => actions.push(Action::Shift),
                    Some(b::Y) => actions.push(Action::Space),
                    Some(b::PLUS) => actions.push(Action::Done),
                    Some(b::MINUS) => actions.push(Action::Cancel),
                    _ => {}
                }
            }
            let Some(g) = self.gilrs.as_ref() else { continue };
            let pad = g.gamepad(*id);
            let axis = |a| pad.axis_data(a).map(|d| d.value()).unwrap_or(0.0);
            use gilrs::{Axis, Button as G};
            let (sx, sy) = (axis(Axis::LeftStickX), axis(Axis::LeftStickY));
            let d = (
                if pad.is_pressed(G::DPadLeft) || sx < -0.6 {
                    -1
                } else if pad.is_pressed(G::DPadRight) || sx > 0.6 {
                    1
                } else {
                    0
                },
                if pad.is_pressed(G::DPadUp) || sy > 0.6 {
                    -1
                } else if pad.is_pressed(G::DPadDown) || sy < -0.6 {
                    1
                } else {
                    0
                },
            );
            if d != (0, 0) {
                dir = d;
            }
        }
        // Moves once, then repeats while held.
        let now = std::time::Instant::now();
        self.held_dir = match (dir, self.held_dir) {
            ((0, 0), _) => None,
            (d, Some((held, next))) if d == held => {
                if now >= next {
                    actions.push(Action::Move(d.0, d.1));
                    Some((d, now + std::time::Duration::from_millis(90)))
                } else {
                    Some((held, next))
                }
            }
            (d, _) => {
                actions.push(Action::Move(d.0, d.1));
                Some((d, now + std::time::Duration::from_millis(380)))
            }
        };
        for a in actions {
            if let Some(answer) = self.keyboard.act(a) {
                crate::swkbd::answer(answer);
                self.keyboard_open = false;
                self.hold_until_release = true;
                break;
            }
        }
    }

    pub fn panel_open(&self) -> bool {
        self.panel.is_some()
    }

    fn save(&self) {
        if let Some(p) = &self.path
            && let Err(e) = self.settings.save(p)
        {
            eprintln!("swrc: could not save {}: {e}", p.display());
        }
    }

    /// Takes the controllers' events from gilrs (which updates its idea of
    /// each pad's buttons and sticks as they are taken); true when there were
    /// any.
    fn take_pad_events(&mut self) -> bool {
        let Some(g) = self.gilrs.as_mut() else { return false };
        let mut any = false;
        while let Some(ev) = g.next_event() {
            any = true;
            match ev.event {
                gilrs::EventType::Connected => {
                    let pad = g.gamepad(ev.id);
                    eprintln!("swrc: controller connected: {} ({})", pad.name(), pad.os_name());
                    self.pads_changed = true;
                }
                gilrs::EventType::Disconnected => {
                    eprintln!("swrc: controller disconnected: {}", g.gamepad(ev.id).os_name());
                    self.pads_changed = true;
                }
                gilrs::EventType::ButtonPressed(button, _) => {
                    if crate::latency::on() {
                        let age = std::time::SystemTime::now().duration_since(ev.time).map(|d| d.as_micros()).unwrap_or(0);
                        crate::latency::mark("pad", button as u64, format_args!("age {age}"));
                    }
                    self.pad_presses.push((ev.id, button));
                }
                gilrs::EventType::AxisChanged(axis, v, _) if crate::latency::on() && v.abs() > 0.5 => {
                    let age = std::time::SystemTime::now().duration_since(ev.time).map(|d| d.as_micros()).unwrap_or(0);
                    crate::latency::mark("pad", 100 + axis as u64, format_args!("age {age}"));
                }
                _ => {}
            }
        }
        // Pads read through SDL (their sensor is on): presses from there.
        let mut held = Vec::new();
        for (id, _) in &self.pads {
            let Some(p) = self.sdl_pad_of(*id) else { continue };
            let now = sdl_buttons(&p);
            let before = self.sdl_held.iter().find(|(i, _)| i == id).map_or(0, |(_, b)| *b);
            for (i, (_, button)) in PAD_BUTTONS.iter().enumerate() {
                if now & !before & (1 << i) != 0 {
                    self.pad_presses.push((*id, *button));
                    any = true;
                }
            }
            if now != before {
                any = true;
            }
            held.push((*id, now));
        }
        self.sdl_held = held;
        any
    }

    /// The state SDL reads for pad `id`, when SDL reads that pad's sensor.
    fn sdl_pad_of(&self, id: gilrs::GamepadId) -> Option<crate::gyro::SdlPad> {
        let g = self.gilrs.as_ref()?;
        let ids = |i: gilrs::GamepadId| Some((g.gamepad(i).vendor_id()?, g.gamepad(i).product_id()?));
        let (vendor, product) = ids(id)?;
        // SDL reads one pad: of two alike, the first place's.
        let first = self.pads.iter().map(|(i, _)| *i).find(|i| ids(*i) == Some((vendor, product)));
        if first.is_some_and(|f| f != id) {
            return None;
        }
        crate::gyro::sdl_pad(vendor, product)
    }

    /// Between the window's turns (which come once a refresh, or once a
    /// frame without a refresh clock): when a controller changed, the
    /// game's input is updated now rather than at the next turn. The
    /// window's turn polled controllers once a refresh, so a press waited
    /// for it up to a refresh (5.6 ms at 180 Hz, 16.7 ms at 60 Hz, a whole
    /// frame on Linux and the Steam Deck). The keyboard and mouse still go
    /// by the window's turns (their state changes only as the window takes
    /// its messages, once a turn), and while the mouse moves the camera the
    /// controllers do too (its movement is read once a turn). True when the
    /// input was updated.
    pub fn poll_input(&mut self, win: &mut minifb::Window, input: &InputState) -> bool {
        if self.mouse.captured || !self.take_pad_events() {
            return false;
        }
        self.frame_with(win, input, false);
        true
    }

    fn refresh_pads(&mut self) {
        self.take_pad_events();
        let Some(g) = self.gilrs.as_mut() else { return };
        if std::mem::take(&mut self.pads_changed) {
            self.steam_names = read_steam_names();
        }
        use crate::padslots::{hidden_by_steam, is_steam_virtual, pad_key, steam_slot};
        let steam_present = g
            .gamepads()
            .any(|(_, p)| p.is_connected() && is_steam_virtual(p.vendor_id(), p.product_id(), p.os_name()));
        // (id, key, Steam slot), Steam's pads first in slot order (as SDL
        // lists them), then the others as gilrs has them.
        let mut connected: Vec<(gilrs::GamepadId, String, Option<u32>)> = g
            .gamepads()
            // (The real pads behind Steam's: the ones Steam's environment
            // lists, and the ones its slot file names.)
            .filter(|(_, p)| {
                let behind: Vec<(u16, u16)> = self.steam_ignore.iter().copied().chain(self.steam_names.iter().map(|s| (s.vendor, s.product))).collect();
                p.is_connected() && !hidden_by_steam(p.vendor_id(), p.product_id(), steam_present, &behind)
            })
            .map(|(id, p)| {
                let uuid: String = p.uuid().iter().map(|b| format!("{b:02x}")).collect();
                let slot = is_steam_virtual(p.vendor_id(), p.product_id(), p.os_name()).then(|| steam_slot(p.os_name())).flatten();
                (id, pad_key(&uuid, slot), slot)
            })
            .collect();
        connected.sort_by_key(|(_, _, slot)| slot.unwrap_or(u32::MAX));
        let keyed: Vec<(gilrs::GamepadId, String)> = connected.iter().map(|(id, k, _)| (*id, k.clone())).collect();
        let before = self.slots.ids();
        self.slots.update(&keyed, std::time::Instant::now());
        if self.slots.ids() != before {
            eprintln!("swrc: controller places: {:?}", self.slots.ids());
        }
        // The pads in place order.
        self.pads = self
            .slots
            .ids()
            .into_iter()
            .flatten()
            .map(|id| {
                let p = g.gamepad(id);
                let (key, slot) = connected.iter().find(|(c, ..)| *c == id).map(|(_, k, s)| (k.clone(), *s)).unwrap_or_default();
                let steam_name = slot.and_then(|s| self.steam_names.iter().find(|n| n.slot == s && !n.name.is_empty()).map(|n| n.name.clone()));
                let label = match steam_name {
                    Some(n) => friendly_pad_name(&n),
                    None if is_steam_virtual(p.vendor_id(), p.product_id(), p.os_name()) => "Steam controller".to_string(),
                    None => friendly_pad_name(p.name()),
                };
                (
                    id,
                    PadInfo {
                        id: key,
                        name: p.name().to_string(),
                        label,
                    },
                )
            })
            .collect();
    }

    /// The pads' labels, told apart where equal.
    fn pad_labels(&self) -> Vec<String> {
        let l: Vec<(usize, String)> = self.pads.iter().map(|(id, info)| (self.slot_of(*id), info.label.clone())).collect();
        crate::padslots::distinct_labels(&l)
    }

    /// The place of a connected pad.
    fn slot_of(&self, id: gilrs::GamepadId) -> usize {
        self.slots.place_of(id).unwrap_or(usize::MAX)
    }

    /// The saved setting of pad `index`, or one with its defaults.
    fn pad_setting(&self, index: usize) -> GamepadSetting {
        let info = &self.pads[index].1;
        let legacy = crate::padslots::key_uuid(&info.id);
        self.settings
            .gamepads
            .iter()
            .find(|g| g.id == info.id)
            .or_else(|| self.settings.gamepads.iter().find(|g| g.id == legacy))
            .cloned()
            .unwrap_or_else(|| GamepadSetting {
                id: info.id.clone(),
                name: info.name.clone(),
                player: 0,
                layout: Layout::Auto,
                prompts: Default::default(),
                bindings: Default::default(),
            })
    }

    /// The saved setting of pad `index`, created (with its current player)
    /// if it has none yet.
    fn pad_setting_mut(&mut self, index: usize) -> &mut GamepadSetting {
        let info = self.pads[index].1.clone();
        if !self.settings.gamepads.iter().any(|g| g.id == info.id) {
            // Starts from what it used before (a setting saved by UUID only).
            let mut new = self.pad_setting(index);
            let (_, current) = self.players();
            new.id = info.id.clone();
            new.name = info.name.clone();
            new.player = current[index];
            self.settings.gamepads.push(new);
        }
        self.settings.gamepads.iter_mut().find(|g| g.id == info.id).unwrap()
    }

    fn pad_sample(&self, index: usize) -> PadSample {
        use gilrs::Axis;
        let id = self.pads[index].0;
        let Some(g) = self.gilrs.as_ref() else { return (0, (0, 0), (0, 0)) };
        let pad = g.gamepad(id);
        let map = self.pad_setting(index).mapping();
        if let Some(p) = self.sdl_pad_of(id) {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!("swrc: controller \"{}\": buttons and sticks read through SDL (its motion sensor is on)", self.pads[index].1.name);
            }
            let held = sdl_buttons(&p);
            let buttons = map
                .iter()
                .filter(|(_, k)| PAD_BUTTONS.iter().position(|(_, b)| b == k).is_some_and(|i| held & (1 << i) != 0))
                .fold(0, |acc, (bit, _)| acc | bit);
            let a = |i: usize| crate::display::stick_axis(p.axes[i]);
            return (buttons, (a(0), a(1)), (a(2), a(3)));
        }
        let buttons = map.iter().filter(|(_, k)| pad.is_pressed(*k)).fold(0, |acc, (bit, _)| acc | bit);
        let axis = |a| pad.axis_data(a).map(|d| crate::display::stick_axis(d.value())).unwrap_or(0);
        (
            buttons,
            (axis(Axis::LeftStickX), axis(Axis::LeftStickY)),
            (axis(Axis::RightStickX), axis(Axis::RightStickY)),
        )
    }

    /// Players for (keyboard, each pad) as played now: the party's order
    /// while one was chosen, else the settings.
    fn live_players(&self) -> (u8, Vec<u8>) {
        let (kb, by_place) = self.place_players();
        (kb, self.pads.iter().map(|(id, _)| by_place.get(self.slot_of(*id)).copied().unwrap_or(0)).collect())
    }

    /// Players for (keyboard, each place) as played now.
    fn place_players(&self) -> (u8, Vec<u8>) {
        let (kb, by_place) = self.players_by_place();
        let Some(party) = &self.party else { return (kb, by_place) };
        let player = |j: Joiner| party.iter().position(|p| *p == j).map(|i| i as u8 + 1).unwrap_or(0);
        (player(Joiner::Keyboard), (0..self.slots.len()).map(|i| player(Joiner::Pad(i))).collect())
    }

    /// Players whose controller went away a moment ago: they stay
    /// connected (with no input) for padslots::GRACE.
    fn held_players(&self) -> Vec<u8> {
        let (_, by_place) = self.place_players();
        self.slots
            .held(std::time::Instant::now())
            .into_iter()
            .filter_map(|i| by_place.get(i).copied())
            .filter(|p| *p > 0)
            .collect()
    }

    /// The "Connect controllers" screen's input: presses join, player 1
    /// confirms or cancels.
    fn join_input(&mut self, req: crate::party::Request, pressed: &[minifb::Key], pad_presses: &[(gilrs::GamepadId, gilrs::Button)]) {
        use minifb::Key;
        let Some((n, mut joined)) = self.joining.take() else { return };
        let mut events: Vec<(Joiner, JoinPress)> = Vec::new();
        for k in pressed {
            let press = match k {
                Key::Enter | Key::NumPadEnter | Key::Space => JoinPress::Confirm,
                Key::Escape | Key::Backspace => JoinPress::Cancel,
                _ => JoinPress::Other,
            };
            events.push((Joiner::Keyboard, press));
        }
        for (id, btn) in pad_presses {
            let Some(i) = self.pads.iter().position(|(p, _)| p == id) else { continue };
            let map = self.pad_setting(i).mapping();
            let press = match map.iter().find(|(_, h)| h == btn).map(|(bit, _)| *bit) {
                Some(b::A | b::PLUS) => JoinPress::Confirm,
                Some(b::B | b::MINUS) => JoinPress::Cancel,
                _ => JoinPress::Other,
            };
            events.push((Joiner::Pad(self.slot_of(*id)), press));
        }
        for (device, press) in events {
            if let Some(answer) = join_press(&mut joined, req, device, press) {
                if answer.is_some() {
                    self.party = Some(joined);
                }
                crate::party::answer(answer);
                self.hold_until_release = true;
                return;
            }
        }
        self.joining = Some((n, joined));
    }

    /// Names of the players who joined, for the screen.
    fn joiner_names(&self) -> Vec<String> {
        let Some((_, joined)) = &self.joining else { return Vec::new() };
        joined
            .iter()
            .map(|j| match j {
                Joiner::Keyboard => "Keyboard".to_string(),
                Joiner::Pad(slot) => {
                    let labels = self.pad_labels();
                    self.pads
                        .iter()
                        .position(|(p, _)| self.slot_of(*p) == *slot)
                        .map(|i| labels[i].clone())
                        .unwrap_or_else(|| "(reconnecting)".to_string())
                }
            })
            .collect()
    }

    /// Players for (keyboard, each pad), current settings applied.
    fn players(&self) -> (u8, Vec<u8>) {
        let (kb, by_slot) = self.players_by_place();
        let pads = self.pads.iter().map(|(id, _)| by_slot.get(self.slot_of(*id)).copied().unwrap_or(0)).collect();
        (kb, pads)
    }

    /// Players for (keyboard, each place), current settings applied.
    fn players_by_place(&self) -> (u8, Vec<u8>) {
        // Assigned over the places, a free one standing in for its pad (so
        // the others keep their numbers while it is away).
        // (An away pad's place keeps its key, so its saved player too.)
        let infos: Vec<PadInfo> = self
            .slots
            .ids()
            .into_iter()
            .zip(self.slots.keys())
            .map(|(s, key)| match s.and_then(|id| self.pads.iter().find(|(p, _)| *p == id)) {
                Some((_, info)) => info.clone(),
                None => PadInfo {
                    id: key.unwrap_or_default(),
                    name: String::new(),
                    label: String::new(),
                },
            })
            .collect();
        (self.settings.keyboard.player, assign_players(&self.settings, &infos))
    }

    fn set_pad_player(&mut self, index: usize, player: u8) {
        let info = self.pads[index].1.clone();
        // Pin every connected pad's current player so others keep theirs.
        let (_, current) = self.players();
        for (i, (_, p)) in self.pads.iter().enumerate() {
            let want = if i == index { player } else { current[i] };
            match self.settings.gamepads.iter_mut().find(|g| g.id == p.id) {
                Some(g) => g.player = want,
                None => self.settings.gamepads.push(GamepadSetting {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    player: want,
                    layout: Layout::Auto,
                    prompts: Default::default(),
                    bindings: Default::default(),
                }),
            }
        }
        let _ = info;
    }

    /// Polls devices, handles the panel and mouse capture, and updates `input`.
    pub fn frame(&mut self, win: &mut minifb::Window, input: &InputState) {
        self.frame_with(win, input, true);
    }

    /// `frame`; `new_turn`: the window took its messages since the last
    /// call (else the keys pressed then were handled already).
    fn frame_with(&mut self, win: &mut minifb::Window, input: &InputState, new_turn: bool) {
        use minifb::{Key, KeyRepeat, MouseButton, MouseMode};
        self.refresh_pads();
        let pressed = if new_turn { win.get_keys_pressed(KeyRepeat::Yes) } else { Vec::new() };
        // Panel toggling and navigation.
        let pad_presses = std::mem::take(&mut self.pad_presses);
        // The software keyboard comes first while the game waits for text.
        let asking = self.keyboard.sync();
        if asking && !self.keyboard_open {
            self.keyboard_open = true;
            self.held_dir = Some(((0, 0), std::time::Instant::now()));
            *self.typed.lock().unwrap_or_else(|e| e.into_inner()) = Typed::default();
            self.release_mouse(win);
            if self.keyboard_hint.is_empty() {
                self.keyboard_hint = "Backspace: Delete   Esc: Cancel   Enter: OK".to_string();
            }
        }
        if !asking {
            self.keyboard_open = false;
            *self.typed.lock().unwrap_or_else(|e| e.into_inner()) = Typed::default();
        }
        // The game asks for players: a fresh "Connect controllers" screen
        // for each request.
        let party_req = crate::party::current();
        match (party_req, &self.joining) {
            (Some((n, _)), j) if j.as_ref().is_none_or(|(m, _)| *m != n) => {
                self.joining = Some((n, Vec::new()));
                self.panel = None;
                self.release_mouse(win);
            }
            (None, Some(_)) => self.joining = None,
            _ => {}
        }
        // Per-thread CPU figures only while the Performance page shows.
        crate::stats::want_threads(self.panel == Some(Panel::Performance));
        // A message over the game (menu_ui::message): A or B closes it,
        // and it takes all input until then (the menu, when open, first).
        if self.panel.is_none() && crate::menu_ui::message_text().is_some() {
            let pad = |b: gilrs::Button| pad_presses.iter().any(|(_, x)| *x == b);
            let down_now = win.get_mouse_down(MouseButton::Left);
            let click = down_now && !self.picker_mouse;
            self.picker_mouse = down_now;
            if pressed.iter().any(|k| matches!(k, Key::Enter | Key::Space | Key::Escape | Key::Backspace))
                || pad(gilrs::Button::South)
                || pad(gilrs::Button::East)
                || click
                // Tests: SWRC_MESSAGE_SECS=<n> closes it after n seconds.
                || crate::menu_ui::message_age().is_some_and(|t| {
                    crate::envs::var("SWRC_MESSAGE_SECS").and_then(|v| v.parse::<f32>().ok()).is_some_and(|n| t >= n)
                })
            {
                crate::menu_ui::close_message();
            }
            // The game doesn't see the button that closed it.
            self.hold_until_release = true;
            return;
        }
        // Choose a save (before the game starts): it takes all input.
        if crate::savepicker::active() {
            let stick = self.stick_menu_key();
            let pad = |b: gilrs::Button| pad_presses.iter().any(|(_, x)| *x == b);
            let up = pressed.contains(&Key::Up)
                || pressed.contains(&Key::Left)
                || pad(gilrs::Button::DPadUp)
                || pad(gilrs::Button::DPadLeft)
                || matches!(stick, Some(Key::Up | Key::Left));
            let down = pressed.contains(&Key::Down)
                || pressed.contains(&Key::Right)
                || pad(gilrs::Button::DPadDown)
                || pad(gilrs::Button::DPadRight)
                || matches!(stick, Some(Key::Down | Key::Right));
            let choose = pressed.contains(&Key::Enter) || pressed.contains(&Key::Space) || pad(gilrs::Button::South);
            let down_now = win.get_mouse_down(MouseButton::Left);
            let click = (down_now && !self.picker_mouse).then(|| win.get_mouse_pos(MouseMode::Discard)).flatten();
            self.picker_mouse = down_now;
            // B / Esc back, X / Delete delete, Y / F2 rename (the Steam
            // Deck's and Xbox pads' labels: East, West, North).
            let back = pressed.contains(&Key::Escape) || pressed.contains(&Key::Backspace) || pad(gilrs::Button::East);
            let delete = pressed.contains(&Key::Delete) || pad(gilrs::Button::West);
            let rename = pressed.contains(&Key::F2) || pad(gilrs::Button::North);
            crate::savepicker::input(crate::savepicker::Nav {
                up,
                down,
                choose,
                back,
                delete,
                rename,
                click,
            });
            // The game doesn't see the button that chose.
            self.hold_until_release = true;
            self.hint_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(8));
            return;
        }
        // − and + (View and Menu) pressed together.
        let combo = pad_presses.iter().any(|(id, button)| {
            let other = match button {
                gilrs::Button::Select => gilrs::Button::Start,
                gilrs::Button::Start => gilrs::Button::Select,
                _ => return false,
            };
            self.gilrs.as_ref().is_some_and(|g| g.gamepad(*id).is_pressed(other))
                || self.sdl_pad_of(*id).is_some_and(|p| {
                    PAD_BUTTONS.iter().position(|(_, b)| *b == other).is_some_and(|i| sdl_buttons(&p) & (1 << i) != 0)
                })
        });
        if self.keyboard_open {
            self.keyboard_input(&pad_presses);
        } else if let (Some((_, req)), Some(_)) = (party_req, &self.joining) {
            self.join_input(req, &pressed, &pad_presses);
        } else if pressed.contains(&Key::F1) || combo {
            self.panel = match self.panel {
                Some(_) => {
                    self.save();
                    None
                }
                None => Some(Panel::Game(0)),
            };
            self.hint_until = None;
            // The game doesn't see the buttons that opened or closed it.
            self.hold_until_release = true;
            self.release_mouse(win);
        } else if let Some(panel) = self.panel {
            let mut keys = pressed.clone();
            let mut page_step: Option<usize> = None;
            // The left stick moves like the D-pad (repeating when held).
            if !matches!(panel, Panel::Pad { capture: true, .. })
                && let Some(k) = self.stick_menu_key()
            {
                keys.push(k);
            }
            // While binding a controller button, presses are for binding.
            if !matches!(panel, Panel::Pad { capture: true, .. }) {
                for (_, button) in &pad_presses {
                    let key = match button {
                        gilrs::Button::DPadUp => Key::Up,
                        gilrs::Button::DPadDown => Key::Down,
                        gilrs::Button::DPadLeft => Key::Left,
                        gilrs::Button::DPadRight => Key::Right,
                        gilrs::Button::South => Key::Enter,
                        gilrs::Button::East => Key::Escape,
                        // Bumpers: the previous or next page.
                        gilrs::Button::LeftTrigger => {
                            page_step = Some(4);
                            continue;
                        }
                        gilrs::Button::RightTrigger => {
                            page_step = Some(1);
                            continue;
                        }
                        _ => continue,
                    };
                    keys.push(key);
                }
            }
            if let Some(step) = page_step {
                let page = page_of(panel);
                self.panel = Some(match (page + step) % 5 {
                    0 => Panel::Game(0),
                    1 => Panel::List(0),
                    2 => Panel::Graphics(0),
                    3 => Panel::Performance,
                    _ => Panel::Debug(0),
                });
            } else {
                self.panel = self.panel_input(panel, &keys, &pad_presses);
                if self.panel.is_none() {
                    self.save();
                    self.hold_until_release = true;
                }
            }
        }
        // Mouse capture: click to capture, Esc or losing focus releases.
        let (kb_player, pad_players) = self.live_players();
        if self.mouse.captured && (pressed.contains(&Key::Escape) || !win.is_active() || self.keyboard_open) {
            let why = if pressed.contains(&Key::Escape) {
                "Esc"
            } else if self.keyboard_open {
                "software keyboard"
            } else {
                "window lost focus"
            };
            eprintln!("[input] mouse released ({why})");
            self.release_mouse(win);
        } else if !self.mouse.captured
            && self.panel.is_none()
            && !self.keyboard_open
            && !self.hold_until_release
            && kb_player > 0
            && win.is_active()
            && win.get_mouse_down(MouseButton::Left)
        {
            self.mouse.capture();
            let moves = if crate::input::star_pointer_on() { "the star pointer" } else { "the right stick" };
            eprintln!("[input] mouse captured by a click: it moves {moves}, left/right button = ZR/ZL (Esc releases)");
            win.set_cursor_visibility(false);
            let _ = cursor::take_delta(win.get_window_handle());
        }
        // The star pointer follows a drag over the picture too (a finger on
        // the Steam Deck's screen, or the mouse with its button held) when
        // the mouse isn't captured.
        if crate::input::star_pointer_on() && !self.mouse.captured {
            let down = win.is_active() && win.get_mouse_down(MouseButton::Left);
            let pos = if down { win.get_mouse_pos(MouseMode::Discard) } else { None };
            if let (Some(p), Some(l)) = (pos, self.pointer_drag) {
                pointer_by_mouse((p.0 - l.0, p.1 - l.1), win.get_size().0, self.settings.keyboard.mouse_sensitivity);
            }
            self.pointer_drag = pos;
        }
        let mut samples: Vec<(u8, PadSample)> = Vec::new();
        if kb_player > 0 {
            let mut kb = crate::display::keyboard_state(win, &self.settings.keyboard);
            if self.mouse.captured {
                let delta = if cursor::warps() {
                    cursor::take_delta(win.get_window_handle())
                } else {
                    let pos = win.get_mouse_pos(MouseMode::Pass);
                    let d = match (pos, self.last_mouse_pos) {
                        (Some(p), Some(l)) => (p.0 - l.0, p.1 - l.1),
                        _ => (0.0, 0.0),
                    };
                    self.last_mouse_pos = pos;
                    d
                };
                if crate::input::star_pointer_on() {
                    // The mouse aims the star pointer; the keys keep the camera.
                    pointer_by_mouse(delta, win.get_size().0, self.settings.keyboard.mouse_sensitivity);
                } else if crate::mousecam::reading() {
                    // The game's camera takes the mouse's motion itself
                    // (mousecam.rs): no stick, so no stick top speed.
                    let k = crate::mousecam::DEG_PER_PX * self.settings.keyboard.mouse_sensitivity;
                    crate::mousecam::add(delta.0 * k, delta.1 * k);
                    self.mouse.feed((0.0, 0.0), 0.0);
                } else {
                    let stick = self.mouse.feed(delta, self.settings.keyboard.mouse_sensitivity);
                    if kb.2 == (0, 0) {
                        kb.2 = stick;
                    }
                }
                let down = [
                    win.get_mouse_down(MouseButton::Left),
                    win.get_mouse_down(MouseButton::Right),
                    win.get_mouse_down(MouseButton::Middle),
                ];
                let held = self.mouse.buttons(down, !pad_presses.is_empty());
                for (on, bit) in held.into_iter().zip([b::ZR, b::ZL, b::STICK_R]) {
                    if on {
                        kb.0 |= bit;
                    }
                }
            }
            samples.push((kb_player, kb));
        }
        for (i, player) in pad_players.iter().enumerate() {
            samples.push((*player, self.pad_sample(i)));
        }
        // A controller that dropped out a moment ago: its player is still
        // there (no input), so the game doesn't ask for controllers again.
        for player in self.held_players() {
            samples.push((player, (0, (0, 0), (0, 0))));
        }
        self.update_prompts(&pad_players);
        let mut merged = merge(&samples);
        if self.hold_until_release && merged.iter().flatten().all(|p| p.0 == 0) {
            self.hold_until_release = false;
        }
        if self.panel.is_some() || self.keyboard_open || self.joining.is_some() || self.hold_until_release {
            // The game sees controllers but no input while the panel or the
            // keyboard is open (and until the buttons that closed it are
            // let go).
            for p in merged.iter_mut().flatten() {
                *p = (0, (0, 0), (0, 0));
            }
        }
        // Continuing a save: A at the title, once the logo has shown (the
        // game's frames count the same on every machine). Any button the
        // player presses first stops it.
        if crate::input::auto_continue_armed() {
            let touched = !pad_presses.is_empty() || !pressed.is_empty() || merged.iter().flatten().any(|p| p.0 != 0);
            if touched {
                crate::input::cancel_auto_continue();
            } else if let Some(p) = merged.first_mut().and_then(|p| p.as_mut())
                && crate::input::auto_continue_now(crate::input::presented())
            {
                p.0 |= b::A;
            }
        }
        // A test script (SWRC_PRESS) in a windowed run: its buttons too
        // (this poll would otherwise undo them each time).
        if let Some(held) = crate::input::scripted(crate::input::presented()) {
            for (p, buttons) in held.iter().enumerate().take(crate::input::scripted_players()) {
                if *buttons != 0 && p < merged.len() {
                    merged[p].get_or_insert((0, (0, 0), (0, 0))).0 |= *buttons;
                }
            }
        }
        for (player, s) in merged.iter().enumerate() {
            input.set_player(player, *s);
        }
    }

    /// Handles keys (and, while rebinding, controller buttons) in the panel;
    /// returns the next page, or None to close it.
    fn panel_input(&mut self, panel: Panel, keys: &[minifb::Key], pad_presses: &[(gilrs::GamepadId, gilrs::Button)]) -> Option<Panel> {
        use minifb::Key;
        // A pad that disconnected while its page was open.
        let panel = match panel {
            Panel::Pad { pad, .. } if pad >= self.pads.len() => Panel::List(0),
            p => p,
        };
        match panel {
            Panel::List(_) if keys.contains(&Key::Tab) => Some(Panel::Graphics(0)),
            Panel::Graphics(_) if keys.contains(&Key::Tab) => Some(Panel::Performance),
            Panel::Performance if keys.contains(&Key::Tab) => Some(Panel::Debug(0)),
            Panel::Debug(_) if keys.contains(&Key::Tab) => Some(Panel::Game(0)),
            Panel::Debug(_) if keys.contains(&Key::Escape) => None,
            Panel::Game(_) if keys.contains(&Key::Tab) => Some(Panel::List(0)),
            Panel::Game(_) if keys.contains(&Key::Escape) => None,
            Panel::Amiibo(_) if keys.contains(&Key::Tab) => Some(Panel::List(0)),
            Panel::Amiibo(_) if keys.contains(&Key::Escape) => Some(Panel::Game(2 + crate::options::offered().len())),
            Panel::Amiibo(sel) => {
                // Remove amiibo, then the files.
                let last = self.amiibo_files.len();
                let mut sel = sel.min(last);
                for k in keys {
                    match k {
                        Key::Up => sel = sel.saturating_sub(1),
                        Key::Down => sel = (sel + 1).min(last),
                        // Tapped (or taken off): back to the game, which
                        // sees it at once.
                        Key::Enter if sel == 0 => {
                            crate::amiibo::remove();
                            crate::menu_ui::notify("amiibo removed.");
                            return None;
                        }
                        Key::Enter => {
                            let note = crate::amiibo::tap(&self.amiibo_files[sel - 1].0);
                            crate::menu_ui::notify(&note);
                            return None;
                        }
                        _ => {}
                    }
                }
                Some(Panel::Amiibo(sel))
            }
            Panel::Game(sel) => {
                // Resume, Report, the game's options, amiibo (when the
                // game uses them), Switch profile, Quit.
                let options = crate::options::offered();
                let amiibo = crate::amiibo::offered().then_some(2 + options.len());
                let switch = 2 + options.len() + amiibo.is_some() as usize;
                let quit = switch + 1;
                let mut sel = sel.min(quit);
                for k in keys {
                    match k {
                        Key::Up => sel = sel.saturating_sub(1),
                        Key::Down => sel = (sel + 1).min(quit),
                        Key::Enter if sel == 0 => return None,
                        // A game's option: at once, and saved.
                        Key::Enter | Key::Left | Key::Right if (2..2 + options.len()).contains(&sel) => {
                            let o = options[sel - 2];
                            o.set(!o.on());
                            self.settings.game_options.insert(o.key.to_string(), o.on());
                            self.save();
                        }
                        // Marks the moment and goes straight back to the
                        // game (the window says so on the picture).
                        Key::Enter if sel == 1 => {
                            self.problem_requested = true;
                            return None;
                        }
                        // amiibo: the list of the player's figures.
                        Key::Enter | Key::Right if Some(sel) == amiibo => {
                            self.amiibo_files = crate::amiibo::files()
                                .into_iter()
                                .map(|f| {
                                    let (name, about) = crate::amiibo::label(&f);
                                    (f, name, about)
                                })
                                .collect();
                            let (on, _) = crate::amiibo::status();
                            let at = on.and_then(|p| self.amiibo_files.iter().position(|f| f.0 == p)).map_or(0, |i| i + 1);
                            return Some(Panel::Amiibo(at));
                        }
                        // Switch profile: the game closes as with Quit and
                        // starts again at Who's playing?.
                        Key::Enter if sel == switch => {
                            crate::host::request_restart();
                            self.quit_requested = true;
                            return None;
                        }
                        Key::Enter => {
                            self.quit_requested = true;
                            return None;
                        }
                        _ => {}
                    }
                }
                Some(Panel::Game(sel))
            }
            Panel::Debug(sel) => {
                let mut sel = sel.min(DEBUG_ROWS - 1);
                for k in keys {
                    match k {
                        Key::Up => sel = sel.saturating_sub(1),
                        Key::Down => sel = (sel + 1).min(DEBUG_ROWS - 1),
                        Key::Enter => {
                            if sel == 0 {
                                self.screenshot_requested = true;
                            } else {
                                self.debug_note = write_diagnostics(&self.settings);
                            }
                        }
                        _ => {}
                    }
                }
                Some(Panel::Debug(sel))
            }
            Panel::Keys { row, capture: true } => {
                if keys.contains(&Key::Escape) {
                    return Some(Panel::Keys { row, capture: false });
                }
                if let Some(k) = keys.iter().find(|k| BINDABLE_KEYS.contains(k)) {
                    let a = KeyAction::ALL[row - 1];
                    self.settings.keyboard.bindings.insert(a.name().to_string(), key_name(*k));
                    return Some(Panel::Keys { row, capture: false });
                }
                Some(Panel::Keys { row, capture: true })
            }
            Panel::Keys { row, capture: false } => {
                let rows = 1 + KeyAction::ALL.len();
                let mut row = row.min(rows - 1);
                for k in keys {
                    match k {
                        Key::Up => row = row.saturating_sub(1),
                        Key::Down => row = (row + 1).min(rows - 1),
                        Key::Left | Key::Right if row == 0 => {
                            let s = &mut self.settings.keyboard.mouse_sensitivity;
                            *s = ((*s + if *k == Key::Right { 0.1 } else { -0.1 }) * 10.0).round() / 10.0;
                            *s = s.clamp(0.1, 5.0);
                        }
                        Key::Enter if row > 0 => return Some(Panel::Keys { row, capture: true }),
                        Key::Backspace | Key::Delete if row > 0 => {
                            self.settings.keyboard.bindings.remove(KeyAction::ALL[row - 1].name());
                        }
                        Key::Backspace | Key::Delete => self.settings.keyboard.bindings.clear(),
                        Key::Escape => return Some(Panel::List(0)),
                        _ => {}
                    }
                }
                Some(Panel::Keys { row, capture: false })
            }
            Panel::Performance if keys.contains(&Key::Escape) => None,
            Panel::Performance => {
                // Left/right: where the figures show.
                for k in keys {
                    let g = &mut self.settings.graphics;
                    match k {
                        Key::Right | Key::Enter => g.stats = (g.stats + 1) % 3,
                        Key::Left => g.stats = (g.stats + 2) % 3,
                        _ => continue,
                    }
                    g.apply();
                }
                Some(Panel::Performance)
            }
            Panel::Graphics(sel) => {
                let mut sel = sel.min(GRAPHICS_ROWS - 1);
                for k in keys {
                    match k {
                        Key::Up => sel = sel.saturating_sub(1),
                        Key::Down => sel = (sel + 1).min(GRAPHICS_ROWS - 1),
                        Key::Left | Key::Right => {
                            let g = &mut self.settings.graphics;
                            match sel {
                                0 => g.step_resolution(*k == Key::Right),
                                1 => g.step_anisotropy(*k == Key::Right),
                                2 => g.stretch = !g.stretch,
                                3 => g.fsr = !g.fsr,
                                4 => g.fxaa = !g.fxaa,
                                5 => g.fullscreen = !g.fullscreen,
                                _ => g.shader_bar = !g.shader_bar,
                            }
                            g.apply();
                        }
                        Key::Escape => return None,
                        _ => {}
                    }
                }
                Some(Panel::Graphics(sel))
            }
            Panel::List(sel) => {
                let rows = 1 + self.pads.len();
                let mut sel = sel.min(rows - 1);
                for k in keys {
                    match k {
                        Key::Up => sel = sel.saturating_sub(1),
                        Key::Down => sel = (sel + 1).min(rows - 1),
                        Key::Left | Key::Right => {
                            let (kb, pads) = self.players();
                            let cur = if sel == 0 { kb } else { pads[sel - 1] };
                            let n = MAX_PLAYERS as u8 + 1;
                            let next = if *k == Key::Right { (cur + 1) % n } else { (cur + n - 1) % n };
                            if sel == 0 {
                                self.settings.keyboard.player = next;
                            } else {
                                self.set_pad_player(sel - 1, next);
                            }
                        }
                        Key::Enter if sel > 0 => {
                            return Some(Panel::Pad {
                                pad: sel - 1,
                                row: 0,
                                capture: false,
                            });
                        }
                        Key::Enter => return Some(Panel::Keys { row: 0, capture: false }),
                        Key::Escape => return None,
                        _ => {}
                    }
                }
                Some(Panel::List(sel))
            }
            Panel::Pad { pad, row, capture: true } => {
                let id = self.pads[pad].0;
                if keys.contains(&Key::Escape) {
                    return Some(Panel::Pad { pad, row, capture: false });
                }
                if let Some((_, button)) = pad_presses.iter().find(|(p, _)| *p == id) {
                    let name = SWITCH_BUTTONS[row - PAD_ROWS].0;
                    let host = pad_button_name(*button);
                    if host != "?" {
                        self.pad_setting_mut(pad).bindings.insert(name.to_string(), host.to_string());
                    }
                    return Some(Panel::Pad { pad, row, capture: false });
                }
                Some(Panel::Pad { pad, row, capture: true })
            }
            Panel::Pad { pad, row, capture: false } => {
                let rows = PAD_ROWS + SWITCH_BUTTONS.len();
                let mut row = row.min(rows - 1);
                for k in keys {
                    match k {
                        Key::Up => row = row.saturating_sub(1),
                        Key::Down => row = (row + 1).min(rows - 1),
                        Key::Left | Key::Right if row == 0 => {
                            let s = self.pad_setting_mut(pad);
                            s.layout = s.layout.next(*k == Key::Right);
                        }
                        Key::Left | Key::Right if row == 1 => {
                            let s = self.pad_setting_mut(pad);
                            s.prompts = s.prompts.next(*k == Key::Right);
                        }
                        Key::Enter if row >= PAD_ROWS => return Some(Panel::Pad { pad, row, capture: true }),
                        Key::Backspace | Key::Delete => {
                            let s = self.pad_setting_mut(pad);
                            if row == 0 {
                                s.bindings.clear();
                            } else if row == 1 {
                                s.prompts = crate::prompts::PromptStyle::Auto;
                            } else {
                                s.bindings.remove(SWITCH_BUTTONS[row - PAD_ROWS].0);
                            }
                        }
                        Key::Escape => return Some(Panel::List(pad + 1)),
                        _ => {}
                    }
                }
                Some(Panel::Pad { pad, row, capture: false })
            }
        }
    }

    fn release_mouse(&mut self, win: &mut minifb::Window) {
        if self.mouse.captured {
            self.mouse.captured = false;
            cursor::release();
            win.set_cursor_visibility(true);
        }
        self.last_mouse_pos = None;
    }

    /// The F1 panel is showing (the window is redrawn every refresh then).
    /// The left stick as menu arrows: a key when it's pushed, then repeats
    /// while it's held (after 0.4 s, five a second).
    fn stick_menu_key(&mut self) -> Option<minifb::Key> {
        use minifb::Key;
        let g = self.gilrs.as_ref()?;
        let dir = self.pads.iter().find_map(|(id, _)| {
            let p = g.gamepad(*id);
            let (x, y) = (p.value(gilrs::Axis::LeftStickX), p.value(gilrs::Axis::LeftStickY));
            if x.abs() < 0.55 && y.abs() < 0.55 {
                return None;
            }
            Some(if y.abs() >= x.abs() {
                if y > 0.0 { Key::Up } else { Key::Down }
            } else if x > 0.0 {
                Key::Right
            } else {
                Key::Left
            })
        });
        let now = std::time::Instant::now();
        match (dir, self.stick_menu) {
            (None, _) => {
                self.stick_menu = None;
                None
            }
            (Some(d), Some((held, since, last))) if held == d => {
                if now.duration_since(since).as_millis() > 400 && now.duration_since(last).as_millis() > 200 {
                    self.stick_menu = Some((d, since, now));
                    Some(d)
                } else {
                    None
                }
            }
            (Some(d), _) => {
                self.stick_menu = Some((d, now, now));
                Some(d)
            }
        }
    }

    /// Quit game was chosen in the menu (taken once).
    pub fn take_quit(&mut self) -> bool {
        std::mem::take(&mut self.quit_requested)
    }

    /// F11: full screen or a window (kept for next time).
    pub fn toggle_fullscreen(&mut self) {
        let g = &mut self.settings.graphics;
        g.fullscreen = !g.fullscreen;
        g.apply();
        self.save();
    }

    pub fn overlay_open(&self) -> bool {
        self.panel.is_some()
            || self.keyboard_open
            || self.joining.is_some()
            || self.hint_until.is_some_and(|t| std::time::Instant::now() < t)
            || crate::menu_ui::notice().is_some()
            || crate::menu_ui::message_text().is_some()
            || crate::savepicker::active()
    }

    /// The game's button prompts follow player 1's controller: its prompt
    /// style, and the controller button each Switch button is mapped to.
    fn update_prompts(&self, pad_players: &[u8]) {
        use crate::prompts::{Icon, PromptStyle};
        let mut glyphs = [None; 8];
        let pad = pad_players.iter().position(|p| *p == 1).or_else(|| pad_players.iter().position(|p| *p > 0));
        if let Some(i) = pad {
            let s = self.pad_setting(i);
            let style = s.prompts.resolve(Some(&s.name));
            if style != PromptStyle::Switch {
                let mapping = s.mapping();
                for (k, icon) in Icon::BUTTONS.iter().enumerate() {
                    let bit = match icon {
                        Icon::A => b::A,
                        Icon::B => b::B,
                        Icon::X => b::X,
                        Icon::Y => b::Y,
                        Icon::L => b::L,
                        Icon::R => b::R,
                        Icon::Plus => b::PLUS,
                        _ => b::MINUS,
                    };
                    glyphs[k] = mapping
                        .iter()
                        .find(|(m, _)| *m == bit)
                        .and_then(|(_, host)| crate::prompts::glyph(style, *host));
                }
            }
        }
        crate::prompts::set(glyphs);
    }

    /// Draws the menu, the keyboard, Choose a save or the start-up hint over
    /// the frame.
    pub fn draw_overlay(&self, buf: &mut [u32], w: usize, h: usize) {
        if crate::savepicker::active() {
            crate::savepicker::draw(buf, w, h, !self.pads.is_empty());
            return;
        }
        if self.keyboard_open {
            self.keyboard.draw(buf, w, h, &self.keyboard_hint);
            return;
        }
        if let (Some(_), Some((_, req))) = (&self.joining, crate::party::current()) {
            crate::menu_ui::draw_join(buf, w, h, req.min, req.max, &self.joiner_names());
            return;
        }
        let Some(panel) = self.panel else {
            if let Some(text) = crate::menu_ui::message_text() {
                crate::menu_ui::draw_message(buf, w, h, &text);
                return;
            }
            if let Some(text) = crate::menu_ui::notice() {
                crate::menu_ui::draw_notice(buf, w, h, &text);
                return;
            }
            // For a few seconds after starting: how to open the menu.
            if let Some(until) = self.hint_until {
                let left = until.saturating_duration_since(std::time::Instant::now()).as_secs_f32();
                if left > 0.0 {
                    crate::menu_ui::draw_hint(buf, w, h, !self.pads.is_empty(), left.min(1.0));
                }
            }
            return;
        };
        let mut lines: Vec<(String, bool)> = Vec::new();
        match panel {
            Panel::Keys { row, capture } => {
                lines.push((KEYS_TITLE.to_string(), false));
                lines.push((String::new(), false));
                let kb = &self.settings.keyboard;
                lines.push((format!("Mouse sensitivity       < {:.1} >", kb.mouse_sensitivity), row == 0));
                // A window of the list around the selection (it is long).
                let first = row.saturating_sub(1).saturating_sub(8).min(KeyAction::ALL.len().saturating_sub(16));
                for (i, a) in KeyAction::ALL.iter().enumerate().skip(first).take(16) {
                    let custom = kb.bindings.contains_key(a.name());
                    let value = if capture && row == i + 1 {
                        "press a key...  (Esc: cancel)".to_string()
                    } else {
                        format!("{}{}", kb.key(*a).map(key_name).unwrap_or_else(|| "-".into()), if custom { "  *" } else { "" })
                    };
                    lines.push((format!("{:<20} {value}", a.name()), row == i + 1));
                }
                lines.push((String::new(), false));
                lines.push((
                    "Mouse (click the game to capture): right stick; left click ZR, right click ZL.".to_string(),
                    false,
                ));
            }
            Panel::Performance => {
                let gaps = crate::stats::shown_history();
                lines.push((PERF_TITLE.to_string(), false));
                lines.push((String::new(), false));
                let where_ = ["Off", "Title bar", "On screen"][self.settings.graphics.stats.min(2) as usize];
                lines.push((format!("Stats                   < {where_} >"), true));
                lines.push((String::new(), false));
                if gaps.is_empty() {
                    lines.push(("(no frames yet)".to_string(), false));
                } else {
                    let mut sorted = gaps.clone();
                    sorted.sort_unstable();
                    let avg = gaps.iter().map(|g| *g as f64).sum::<f64>() / gaps.len() as f64;
                    let low = sorted[(sorted.len() - 1) * 99 / 100] as f64;
                    let worst = *sorted.last().unwrap() as f64;
                    let over = gaps.iter().filter(|g| **g > 34_500).count();
                    lines.push((
                        format!(
                            "{:.1} fps   average {:.1} ms   1% low {:.1} ms   worst {:.1} ms",
                            1e6 / avg,
                            avg / 1000.0,
                            low / 1000.0,
                            worst / 1000.0
                        ),
                        false,
                    ));
                    lines.push((format!("Frames over 34.5 ms in the last {}: {over}", gaps.len()), false));
                }
                lines.push((crate::stats::summary(), false));
                lines.push((String::new(), false));
                // Room for the graph, drawn below.
                for _ in 0..PERF_GRAPH_LINES {
                    lines.push((String::new(), false));
                }
                lines.push(("Each bar is a frame as shown: 33.3 ms (the line) is a steady 30 fps.".to_string(), false));
                let threads = crate::stats::thread_use();
                if !threads.is_empty() {
                    lines.push((String::new(), false));
                    lines.push(("CPU by thread (% of one core):".to_string(), false));
                    for (name, pct) in threads.iter().take(6) {
                        let name: String = name.chars().take(28).collect();
                        lines.push((format!("  {name:<28} {pct:>5.0}%"), false));
                    }
                }
            }
            Panel::Game(sel) => {
                lines.push(("Game".to_string(), false));
                lines.push((String::new(), false));
                lines.push(("Resume".to_string(), sel == 0));
                lines.push(("Report a problem here".to_string(), sel == 1));
                let options = crate::options::offered();
                for (i, o) in options.iter().enumerate() {
                    let v = if o.on() { "On" } else { "Off" };
                    lines.push((format!("{}     < {v} >", o.label), sel == 2 + i));
                }
                let amiibo = crate::amiibo::offered() as usize;
                if amiibo == 1 {
                    let on = crate::amiibo::on_reader();
                    lines.push((format!("amiibo     {}", on.unwrap_or_else(|| "none".into())), sel == 2 + options.len()));
                }
                lines.push(("Switch profile".to_string(), sel == 2 + options.len() + amiibo));
                lines.push(("Quit game".to_string(), sel == 3 + options.len() + amiibo));
                lines.push((String::new(), false));
                lines.push((
                    "Report a problem here (or F9 while playing) keeps this moment for a report you send from Homeport later, and returns to the game."
                        .to_string(),
                    false,
                ));
                for o in &options {
                    lines.push((o.note.to_string(), false));
                }
                if amiibo == 1 {
                    lines.push(("amiibo: choose one of yours to tap it on the reader when the game asks for one.".to_string(), false));
                }
                if !self.game_note.is_empty() {
                    lines.push((self.game_note.clone(), false));
                }
                lines.push((String::new(), false));
                lines.push((
                    "Switch profile closes the game and starts it again at Who's playing? (to play as someone else, or add a profile). Quit game closes the game. Save in the game first: progress since the game last saved is lost.".to_string(),
                    false,
                ));
            }
            Panel::Amiibo(sel) => {
                let (on, note) = crate::amiibo::status();
                lines.extend(amiibo_lines(&self.amiibo_files, sel, on.as_deref(), &note, crate::amiibo::has_keys()));
            }
            Panel::Debug(sel) => {
                lines.push((DEBUG_TITLE.to_string(), false));
                lines.push((String::new(), false));
                lines.push(("Save a screenshot (screenshots folder)".to_string(), sel == 0));
                lines.push(("Write a diagnostics report (for a bug report)".to_string(), sel == 1));
                lines.push((String::new(), false));
                lines.push((self.debug_note.clone(), false));
            }
            Panel::Graphics(sel) => {
                let g = &self.settings.graphics;
                lines.push((GRAPHICS_TITLE.to_string(), false));
                lines.push((String::new(), false));
                let af = if g.anisotropy <= 1 {
                    "Off (as on Switch)".to_string()
                } else {
                    format!("{}x", g.anisotropy)
                };
                lines.push((format!("Resolution              < {} >", g.resolution_label()), sel == 0));
                lines.push((format!("Anisotropic filtering   < {af} >"), sel == 1));
                lines.push((
                    format!("Screen shape            < {} >", if g.stretch { "Stretch to fill" } else { "Keep 16:9" }),
                    sel == 2,
                ));
                lines.push((format!("Upscaling               < {} >", if g.fsr { "FSR 1" } else { "Off" }), sel == 3));
                lines.push((format!("Anti-aliasing           < {} >", if g.fxaa { "FXAA" } else { "Off" }), sel == 4));
                lines.push((
                    format!("Display                 < {} >", if g.fullscreen { "Full screen" } else { "Window" }),
                    sel == 5,
                ));
                lines.push((format!("Show shader building    < {} >", if g.shader_bar { "On" } else { "Off" }), sel == 6));
                lines.push((String::new(), false));
                let help = match sel {
                    0 => "The size the game draws its picture at. Higher is sharper but more work for the graphics card.",
                    1 => "Sharper ground and walls at an angle; almost free on a PC GPU.",
                    2 => "Ultrawide and 16:10 screens (Steam Deck): black bars keep the picture's shape.",
                    3 => "When the window is bigger than the picture: AMD FSR 1, sharper than plain scaling.",
                    4 => "Smooths jagged edges in the game's final picture with fast approximate anti-aliasing.",
                    5 => "Full screen from the start next time too. F11 switches at any time.",
                    _ => "A small \"Building shaders\" strip at the top while new shaders are made in play (a hitch or a moment of missing graphics).",
                };
                lines.push((help.to_string(), false));
            }
            Panel::List(sel) => {
                let (kb, pads) = self.players();
                let label = |p: u8| if p == 0 { "Off".to_string() } else { format!("Player {p}") };
                lines.push((ROWS_TITLE.to_string(), false));
                lines.push((String::new(), false));
                lines.push((format!("Keyboard & mouse            {}", label(kb)), sel == 0));
                let labels = self.pad_labels();
                for (i, (_, info)) in self.pads.iter().enumerate() {
                    let name = &labels[i];
                    let layout = resolve_layout(self.pad_setting(i).layout, &info.name);
                    let tag = match layout {
                        Layout::Labels => "labels",
                        Layout::Positions => "positions",
                        _ => "standard",
                    };
                    lines.push((format!("{name:<28}{:<10}  {tag}", label(pads[i])), sel == i + 1));
                }
                if self.pads.is_empty() {
                    lines.push(("(no gamepads connected)".to_string(), false));
                }
                lines.push((String::new(), false));
                lines.push(("Mouse: click the game to use it as the right stick; Esc releases it.".to_string(), false));
                lines.push(("Keyboard: arrows = D-pad, L/K/I/J = A/B/X/Y, Enter = +, WASD = left stick.".to_string(), false));
            }
            Panel::Pad { pad, row, capture } => {
                let s = self.pad_setting(pad);
                let nintendo = is_nintendo_pad(&s.name);
                let resolved = resolve_layout(s.layout, &s.name);
                lines.push((PAD_TITLE.to_string(), false));
                lines.push((String::new(), false));
                lines.push((friendly_pad_name(&s.name), false));
                let layout = if s.layout == Layout::Auto {
                    format!("Auto: {}", resolved.label())
                } else {
                    s.layout.label().to_string()
                };
                lines.push((format!("Layout          < {layout} >"), row == 0));
                let prompts = if s.prompts == crate::prompts::PromptStyle::Auto {
                    format!("Auto: {}", s.prompts.resolve(Some(&s.name)).label())
                } else {
                    s.prompts.label().to_string()
                };
                lines.push((format!("Button prompts  < {prompts} >"), row == 1));
                for (i, (bit, host)) in s.mapping().iter().enumerate() {
                    let switch = SWITCH_BUTTONS[i].0;
                    let custom = s.bindings.contains_key(switch);
                    let value = if capture && row == i + PAD_ROWS {
                        "press a controller button...  (Esc: cancel)".to_string()
                    } else {
                        format!("{}{}", pad_button_label(*host, nintendo), if custom { "  *" } else { "" })
                    };
                    let _ = bit;
                    lines.push((format!("Switch {switch:<12} {value}"), row == i + PAD_ROWS));
                }
                lines.push((String::new(), false));
                lines.push(("* = changed from the layout.".to_string(), false));
            }
        }
        // Drawn in the console's settings style (menu_ui).
        let page = page_of(panel);
        lines.dedup_by(|a, b| a.0.trim().is_empty() && b.0.trim().is_empty());
        let graph_rows = if panel == Panel::Performance { PERF_GRAPH_LINES } else { 0 };
        let _ = &lines;
        if let Some((gx, gy, gw, gh)) = crate::menu_ui::draw(buf, w, h, page, &lines, !self.pads.is_empty(), graph_rows) {
            let mut canvas = Canvas { buf, w, h };
            draw_frame_graph(&mut canvas, (gx, gy), (gw, gh), &crate::stats::shown_history());
        }
    }
}

/// Frame times as bars (green on time, yellow late, red a hitch) against a
/// 33.3 ms line; the graph's height is 66.7 ms.
fn draw_frame_graph(c: &mut Canvas, (x0, y0): (usize, usize), (gw, gh): (usize, usize), gaps: &[u32]) {
    if gw == 0 || gh == 0 {
        return;
    }
    let (w, h) = (c.w, c.h);
    let mut put = |x: usize, y: usize, color: u32| {
        if x < w && y < h {
            c.buf[y * w + x] = color;
        }
    };
    let n = crate::stats::SHOWN_KEPT;
    let bar_w = (gw / n).max(1);
    let start = n.saturating_sub(gaps.len());
    for (i, g) in gaps.iter().enumerate() {
        let ms = *g as f32 / 1000.0;
        let bh = ((ms / 66.7).min(1.0) * gh as f32) as usize;
        let color = if ms <= 34.5 {
            0x4cd964
        } else if ms <= 50.0 {
            0xffcc00
        } else {
            0xff3b30
        };
        let x = x0 + (start + i) * bar_w;
        for dx in 0..bar_w.saturating_sub(1).max(1) {
            for y in (y0 + gh - bh)..(y0 + gh) {
                put(x + dx, y, color);
            }
        }
    }
    let line_y = y0 + gh - gh / 2;
    for x in x0..x0 + n * bar_w {
        put(x, line_y, 0xe8e8e8);
    }
}

/// A frame buffer region to draw into: pixels, width, height.
struct Canvas<'a> {
    buf: &'a mut [u32],
    w: usize,
    h: usize,
}

/// Game > amiibo's lines: Remove amiibo, the figures by name and what they
/// are (the one on the reader marked), then notes.
pub(crate) fn amiibo_lines(files: &[(PathBuf, String, String)], sel: usize, on: Option<&std::path::Path>, note: &str, keys: Option<bool>) -> Vec<(String, bool)> {
    let mut lines = vec![(AMIIBO_TITLE.to_string(), false), (String::new(), false), ("Remove amiibo".to_string(), sel == 0)];
    // A window of the list around the selection.
    let n = files.len();
    let first = sel.saturating_sub(8).min(n.saturating_sub(12));
    for (i, (f, name, about)) in files.iter().enumerate().skip(first).take(12) {
        // Two of the same figure: told apart by their file names.
        let twice = files.iter().filter(|o| o.1 == *name).count() > 1;
        // (Blathers.bin and Blathers.nfc: by the whole file name.)
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let file = f.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut label = if about.is_empty() { name.clone() } else { format!("{name} ({about})") };
        if twice {
            label = format!("{label} - {}", if stem != *name { stem } else { file });
        }
        // One space at most in a row (two split it into label and value).
        let label: String = label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
        let mark = if on == Some(f.as_path()) { "on the reader" } else { "" };
        lines.push((format!("{label}     {mark}"), sel == i + 1));
    }
    lines.push((String::new(), false));
    if n == 0 {
        lines.push(("The amiibo folder has no amiibo files (.bin or .nfc) now.".to_string(), false));
    }
    if !note.is_empty() {
        lines.push((note.to_string(), false));
    }
    if keys == Some(false) {
        lines.push(("No key_retail.bin: games see which amiibo it is, but can't read or save its data.".to_string(), false));
    }
    lines.push((
        "Add or remove amiibo in Homeport (amiibo, on its home screen). A taps the one you choose and goes back to the game; what the game saves to it is kept for this game only, never in your file.".to_string(),
        false,
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_name_keys_never_show_raw() {
        let key = "#SettingsController_SteamControllerPlayer 1";
        assert_eq!(friendly_pad_name_on(key, true), "Steam Deck controls");
        assert_eq!(friendly_pad_name_on(key, false), "Steam Controller");
        assert_eq!(friendly_pad_name_on("#SettingsController_SteamDeck", false), "Steam Deck controls");
        assert_eq!(friendly_pad_name_on("#SettingsController_XboxOneController", false), "Xbox controller");
        assert_eq!(friendly_pad_name_on("#SettingsController_SomethingNew", false), "Something New");
        assert_eq!(friendly_pad_name_on("#", false), "Controller");
        assert_eq!(friendly_pad_name_on("Xbox Wireless Controller", false), "Xbox controller");
    }

    #[test]
    fn amiibo_page_shows_names_and_the_one_on_the_reader() {
        let f = |file: &str, name: &str, about: &str| (PathBuf::from(format!("amiibo/{file}")), name.to_string(), about.to_string());
        let files = vec![
            f("Blathers.bin", "Blathers", "Animal Crossing card"),
            f("mario-a.bin", "Mario", "Super Smash Bros."),
            f("mario-b.bin", "Mario", "Super Smash Bros."),
            f("junk.bin", "junk", "not an amiibo dump"),
        ];
        let on = PathBuf::from("amiibo/Blathers.bin");
        let l = amiibo_lines(&files, 2, Some(&on), "Blathers is on the reader.", Some(false));
        let text: Vec<&str> = l.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(text[2], "Remove amiibo");
        assert_eq!(text[3], "Blathers (Animal Crossing card)     on the reader");
        assert_eq!(text[4], "Mario (Super Smash Bros.) - mario-a     ");
        assert!(l[4].1 && !l[3].1);
        assert_eq!(text[6], "junk (not an amiibo dump)     ");
        // The same figure as .bin and .nfc: told apart by the whole file name.
        let both = vec![f("Blathers.bin", "Blathers", "Animal Crossing"), f("Blathers.nfc", "Blathers", "Animal Crossing")];
        let l = amiibo_lines(&both, 0, None, "", Some(true));
        assert_eq!(l[3].0, "Blathers (Animal Crossing) - Blathers.bin     ");
        assert_eq!(l[4].0, "Blathers (Animal Crossing) - Blathers.nfc     ");
        assert!(text.iter().any(|t| t.starts_with("No key_retail.bin")));
        // With keys, or before the game opened the reader: no key line.
        assert!(!amiibo_lines(&files, 0, None, "", Some(true)).iter().any(|(t, _)| t.starts_with("No key_retail.bin")));
        assert!(!amiibo_lines(&[], 0, None, "", None).iter().any(|(t, _)| t.starts_with("No key_retail.bin")));
    }

    /// The window draws a message to the player over the game, in the place
    /// of the start-up hint and without opening the menu.
    #[test]
    fn draws_a_notice() {
        let d = Devices::new(None);
        let (w, h) = (1280usize, 800usize);
        let mut hint = vec![0x406080u32; w * h];
        d.draw_overlay(&mut hint, w, h);
        crate::menu_ui::notify("A message.");
        let mut buf = vec![0x406080u32; w * h];
        d.draw_overlay(&mut buf, w, h);
        assert!(d.overlay_open() && d.panel.is_none());
        assert!(buf != hint && buf[w * h / 2] == 0x406080 && buf[(h - 60) * w + w / 2 - 60] != 0x406080);
    }

    /// F1 > Graphics > Show shader building: on by default (also in a
    /// settings file from before it), switched with left/right, kept in the
    /// settings file for the next start.
    #[test]
    fn shader_building_toggle_is_saved() {
        let dir = std::env::temp_dir().join(format!("swrc-shaderbar-{}", std::process::id()));
        let path = dir.join("input.toml");
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(&path, "[graphics]\nanisotropy = 8\n").unwrap();
        let mut d = Devices::new(Some(path.clone()));
        assert!(d.settings.graphics.shader_bar && crate::shaderbar::enabled());
        let row = Panel::Graphics(GRAPHICS_ROWS - 1);
        let mut lines = vec![0u32; 1280 * 800];
        d.panel = Some(row);
        d.draw_overlay(&mut lines, 1280, 800);
        assert_eq!(d.panel_input(row, &[minifb::Key::Right], &[]), Some(row));
        assert!(!d.settings.graphics.shader_bar && !crate::shaderbar::enabled());
        d.save();
        let again = Devices::new(Some(path.clone()));
        assert!(!again.settings.graphics.shader_bar && !crate::shaderbar::enabled());
        assert_eq!(again.settings.graphics.anisotropy, 8);
        let mut d = again;
        d.panel_input(row, &[minifb::Key::Left], &[]);
        assert!(d.settings.graphics.shader_bar && crate::shaderbar::enabled());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pad(id: &str) -> PadInfo {
        PadInfo {
            id: id.into(),
            name: id.into(),
            label: id.into(),
        }
    }

    #[test]
    fn controllers_default_to_players_in_order() {
        let s = InputSettings::default();
        assert_eq!(assign_players(&s, &[pad("a"), pad("b")]), [1, 2]);
        assert_eq!(s.keyboard.player, 1);
    }

    #[test]
    fn saved_assignments_win_and_others_fill_gaps() {
        let mut s = InputSettings::default();
        let g = |id: &str, player| GamepadSetting {
            id: id.into(),
            name: id.into(),
            player,
            layout: Layout::Auto,
            prompts: Default::default(),
            bindings: Default::default(),
        };
        s.gamepads.push(g("b", 1));
        s.gamepads.push(g("c", 0));
        assert_eq!(assign_players(&s, &[pad("a"), pad("b"), pad("c")]), [2, 1, 0]);
    }

    #[test]
    fn steam_virtual_pads_with_one_name_are_two_players() {
        // Two Steam Virtual Gamepads: one UUID, told apart by Steam's slot.
        let (a, b) = (crate::padslots::pad_key("28de", Some(0)), crate::padslots::pad_key("28de", Some(1)));
        let mut s = InputSettings::default();
        assert_eq!(assign_players(&s, &[pad(&a), pad(&b)]), [1, 2]);
        // A setting saved before ids had the slot (bare UUID, player 1)
        // fits one of them; the other still gets its own player.
        s.gamepads.push(GamepadSetting {
            id: "28de".into(),
            name: "Steam Virtual Gamepad".into(),
            player: 1,
            layout: Layout::Auto,
            prompts: Default::default(),
            bindings: Default::default(),
        });
        assert_eq!(assign_players(&s, &[pad(&a), pad(&b)]), [1, 2]);
        // A place with no key (never the case for an away pad, whose place
        // keeps its key) takes no saved setting.
        assert_eq!(assign_players(&s, &[pad(""), pad(&b)]), [2, 1]);
    }

    #[test]
    fn players_join_and_player_one_confirms() {
        let req = crate::party::Request { min: 2, max: 2, single: false };
        let mut joined = Vec::new();
        // The keyboard's Enter joins it (as player 1) rather than starting.
        assert_eq!(join_press(&mut joined, req, Joiner::Keyboard, JoinPress::Confirm), None);
        assert_eq!(joined, vec![Joiner::Keyboard]);
        // Not enough players yet: confirm does nothing.
        assert_eq!(join_press(&mut joined, req, Joiner::Keyboard, JoinPress::Confirm), None);
        joined.push(Joiner::Keyboard);
        assert_eq!(join_press(&mut joined, req, Joiner::Keyboard, JoinPress::Confirm), Some(Some(2)));
        assert_eq!(join_press(&mut joined, req, Joiner::Keyboard, JoinPress::Cancel), Some(None));
    }

    #[test]
    fn merge_combines_devices_per_player() {
        let m = merge(&[
            (1, (b::A, (0, 0), (5, 5))),
            (1, (b::B, (7, 7), (9, 9))),
            (2, (b::X, (0, 0), (0, 0))),
            (0, (b::Y, (0, 0), (0, 0))),
        ]);
        assert_eq!(m[0], Some((b::A | b::B, (7, 7), (5, 5))));
        assert_eq!(m[1], Some((b::X, (0, 0), (0, 0))));
        assert!(m[2].is_none());
    }

    #[test]
    fn mouse_look_scales_and_decays() {
        let mut m = MouseLook::default();
        let (x, y) = m.feed((10.0, -5.0), 1.0);
        assert!(x > 0 && y > 0, "{x},{y}");
        assert_eq!(m.feed((1000.0, 0.0), 1.0).0, STICK_MAX);
        let mut last = STICK_MAX;
        for _ in 0..10 {
            let v = m.feed((0.0, 0.0), 1.0).0;
            assert!(v <= last);
            last = v;
        }
        assert_eq!(last, 0);
    }

    #[test]
    fn mouse_buttons_need_a_fresh_press() {
        let mut m = MouseLook::default();
        // The click that captured doesn't shoot.
        m.capture();
        assert_eq!(m.buttons([true, false, false], false), [false; 3]);
        assert_eq!(m.buttons([false, false, false], false), [false; 3]);
        // A real press counts while held.
        assert_eq!(m.buttons([true, false, false], false), [true, false, false]);
        assert_eq!(m.buttons([true, false, false], false), [true, false, false]);
        // A controller press drops a button that stays down (stuck).
        assert_eq!(m.buttons([true, false, false], true), [false; 3]);
        assert_eq!(m.buttons([true, false, false], false), [false; 3]);
        // Let go and press again: it counts again.
        m.buttons([false, false, false], false);
        assert_eq!(m.buttons([true, true, false], false), [true, true, false]);
    }

    #[test]
    fn keyboard_bindings_default_rebind_and_save() {
        let mut kb = KeyboardSettings::default();
        assert_eq!(kb.key(KeyAction::A), Some(minifb::Key::L));
        assert_eq!(kb.key(KeyAction::LeftStickUp), Some(minifb::Key::W));
        kb.bindings.insert("A".into(), "Space".into());
        assert_eq!(kb.key(KeyAction::A), Some(minifb::Key::Space));
        let s = InputSettings {
            keyboard: kb.clone(),
            ..Default::default()
        };
        let text = toml::to_string(&s).unwrap();
        let back: InputSettings = toml::from_str(&text).unwrap();
        assert_eq!(back.keyboard.key(KeyAction::A), Some(minifb::Key::Space));
        // Older files without bindings still load.
        let old: InputSettings = toml::from_str(
            "gamepads = []
[keyboard]
player = 1
mouse_sensitivity = 1.0
",
        )
        .unwrap();
        assert_eq!(old.keyboard.key(KeyAction::B), Some(minifb::Key::K));
    }

    #[test]
    fn frame_graph_colours_by_frame_time() {
        let (w, h) = (600, 200);
        let mut buf = vec![0u32; w * h];
        let mut c = Canvas { buf: &mut buf, w, h };
        let gaps = vec![33_300u32, 45_000, 90_000];
        draw_frame_graph(&mut c, (0, 0), (480, 100), &gaps);
        // Bars sit at the right end (newest last), two pixels wide each.
        let n = crate::stats::SHOWN_KEPT;
        let x = |i: usize| (n - 3 + i) * 2;
        assert_eq!(buf[99 * w + x(0)], 0x4cd964, "on time: green");
        assert_eq!(buf[99 * w + x(1)], 0xffcc00, "late: yellow");
        assert_eq!(buf[99 * w + x(2)], 0xff3b30, "hitch: red");
        assert_eq!(buf[x(2)], 0xff3b30, "a hitch fills the graph");
        assert_eq!(buf[x(0)], 0, "on time stays below the top");
    }

    #[test]
    fn layouts_map_face_buttons() {
        use gilrs::Button as G;
        let mut s = GamepadSetting {
            id: "x".into(),
            name: "Xbox Wireless Controller".into(),
            player: 1,
            layout: Layout::Auto,
            prompts: Default::default(),
            bindings: Default::default(),
        };
        let get = |s: &GamepadSetting, bit: u64| s.mapping().iter().find(|(b, _)| *b == bit).unwrap().1;
        // Xbox pad, auto: by label (the letters the game shows are the pad's).
        assert_eq!(get(&s, b::A), G::South);
        assert_eq!(get(&s, b::B), G::East);
        assert_eq!(get(&s, b::X), G::West);
        assert_eq!(get(&s, b::Y), G::North);
        // Standard: the top button is Switch X.
        s.layout = Layout::Standard;
        assert_eq!(get(&s, b::X), G::North);
        assert_eq!(get(&s, b::Y), G::West);
        // By label.
        s.layout = Layout::Labels;
        assert_eq!(get(&s, b::A), G::South);
        assert_eq!(get(&s, b::B), G::East);
        assert_eq!(get(&s, b::X), G::West);
        assert_eq!(get(&s, b::Y), G::North);
        // By position.
        s.layout = Layout::Positions;
        assert_eq!(get(&s, b::A), G::East);
        assert_eq!(get(&s, b::B), G::South);
        // Nintendo pad, auto: by position (the same thing for it).
        s.layout = Layout::Auto;
        s.name = "Nintendo Switch Pro Controller".into();
        assert_eq!(get(&s, b::A), G::East);
        // A custom binding wins.
        s.bindings.insert("A".into(), "North".into());
        assert_eq!(get(&s, b::A), G::North);
    }

    #[test]
    fn settings_roundtrip() {
        let mut s = InputSettings::default();
        s.keyboard.player = 2;
        let mut bindings = std::collections::BTreeMap::new();
        bindings.insert("ZR".to_string(), "RB".to_string());
        s.gamepads.push(GamepadSetting {
            id: "00ff".into(),
            name: "Pad".into(),
            player: 1,
            layout: Layout::Labels,
            prompts: Default::default(),
            bindings,
        });
        let text = toml::to_string_pretty(&s).unwrap();
        assert_eq!(toml::from_str::<InputSettings>(&text).unwrap(), s);
    }
}
