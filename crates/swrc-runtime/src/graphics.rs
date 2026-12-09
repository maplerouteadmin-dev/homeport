//! PC graphics options (the F1 panel's Graphics page), shared between the
//! window thread that edits them and the GPU thread that applies them.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};

/// Saved with the input settings (`[graphics]` in input.toml).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GraphicsSettings {
    /// Anisotropic filtering forced on the game's mipmapped textures: 1
    /// (off, as the Switch renders), 2, 4, 8 or 16.
    pub anisotropy: u32,
    /// Internal resolution: the game's render targets are made this many
    /// times larger (1: as the Switch renders, 1080p docked).
    pub resolution_scale: f32,
    /// The picture on a screen of another shape (ultrawide, 16:10): kept
    /// at the game's shape with black bars, or stretched to fill.
    pub stretch: bool,
    /// FSR 1 when the window is bigger than the picture rendered.
    pub fsr: bool,
    /// FXAA on the game's final picture before it is presented.
    pub fxaa: bool,
    /// The console mode games are told: handheld (720p, the Switch's own
    /// screen; lighter, for the Steam Deck) or docked (1080p).
    pub handheld: bool,
    /// The window fills the screen (F11 switches it too).
    pub fullscreen: bool,
    /// Performance figures: 0 off, 1 in the title bar, 2 on screen.
    pub stats: u8,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        // Measured (a Postwick walk, 2560x1440 full screen, RTX 5070): FSR on
        // is steadier and cheaper than the CPU stretching the picture, and
        // 16x filtering costs nothing visible on a PC GPU. A Steam Deck keeps
        // 4x (its GPU is small) and handheld mode.
        let deck = is_steam_deck();
        GraphicsSettings {
            anisotropy: if deck { 4 } else { 16 },
            resolution_scale: 1.0,
            stretch: false,
            fsr: true,
            fxaa: true,
            handheld: deck,
            fullscreen: false,
            stats: 0,
        }
    }
}

/// Whether this is a Steam Deck (LCD "Jupiter" or OLED "Galileo"), to
/// start in handheld mode.
pub fn is_steam_deck() -> bool {
    let read = |f: &str| {
        std::fs::read_to_string(format!("/sys/class/dmi/id/{f}"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    cfg!(target_os = "linux") && read("board_vendor") == "Valve" && matches!(read("product_name").as_str(), "Jupiter" | "Galileo")
}

/// The resolution choices: (scale, label). The scale multiplies every
/// size the game draws at (Shield: its 3D at 1280x720, menus at 1920x1080).
pub const RESOLUTIONS: [(f32, &str); 5] = [
    (2.0 / 3.0, "0.67x (lighter)"),
    (1.0, "1x (as on Switch)"),
    (4.0 / 3.0, "1.33x"),
    (2.0, "2x"),
    (3.0, "3x"),
];

static CURRENT_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// The anisotropy choices, in order.
pub const ANISOTROPY: [u32; 5] = [1, 2, 4, 8, 16];

static CURRENT_ANISOTROPY: AtomicU32 = AtomicU32::new(4);

impl GraphicsSettings {
    /// Makes these the settings the renderer uses.
    pub fn apply(&self) {
        CURRENT_ANISOTROPY.store(self.anisotropy.clamp(1, 16), Ordering::Relaxed);
        CURRENT_SCALE.store(self.resolution_scale.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
        STRETCH.store(self.stretch, Ordering::Relaxed);
        FSR.store(self.fsr, Ordering::Relaxed);
        FXAA.store(self.fxaa, Ordering::Relaxed);
        FULLSCREEN.store(self.fullscreen, Ordering::Relaxed);
        STATS.store(self.stats.min(2) as u32, Ordering::Relaxed);
        if HANDHELD.swap(self.handheld, Ordering::Relaxed) != self.handheld {
            MODE_CHANGES.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The next (or previous) resolution choice.
    pub fn step_resolution(&mut self, up: bool) {
        let i = RESOLUTIONS.iter().position(|(s, _)| (s - self.resolution_scale).abs() < 0.01).unwrap_or(1);
        let j = if up { (i + 1).min(RESOLUTIONS.len() - 1) } else { i.saturating_sub(1) };
        self.resolution_scale = RESOLUTIONS[j].0;
    }

    /// The label of the current resolution choice.
    /// The picture's size at this resolution: "1440p (2560 x 1440)". The
    /// game's picture is 1920 x 1080 docked, 1280 x 720 handheld.
    pub fn resolution_label(&self) -> String {
        let (w, h) = if self.handheld { (1280.0, 720.0) } else { (1920.0, 1080.0) };
        let (pw, ph) = ((w * self.resolution_scale).round() as u32, (h * self.resolution_scale).round() as u32);
        let name = match ph {
            2160 => "4K".to_owned(),
            4320 => "8K".to_owned(),
            3240 => "6K".to_owned(),
            p => format!("{p}p"),
        };
        let note = if (self.resolution_scale - 1.0).abs() < 0.01 { ", as on Switch" } else { "" };
        format!("{name} ({pw} x {ph}{note})")
    }

    /// The next (or previous) anisotropy choice.
    pub fn step_anisotropy(&mut self, up: bool) {
        let i = ANISOTROPY.iter().position(|&a| a == self.anisotropy).unwrap_or(ANISOTROPY.len() - 1);
        let j = if up { (i + 1).min(ANISOTROPY.len() - 1) } else { i.saturating_sub(1) };
        self.anisotropy = ANISOTROPY[j];
    }
}

/// Sets the scale alone (SWRC_SCALE_AT: a test changing it mid-run, as the
/// in-game menu does).
pub fn set_resolution_scale(s: f32) {
    CURRENT_SCALE.store(s.clamp(0.25, 4.0).to_bits(), Ordering::Relaxed);
}

/// A game's own factor on the chosen scale (quirks.rs: Odyssey on a Steam
/// Deck), 1.0 for most.
static GAME_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// Sets the running game's factor on the chosen resolution scale.
pub fn set_game_scale(f: f32) {
    GAME_SCALE.store(f.clamp(0.25, 1.0).to_bits(), Ordering::Relaxed);
}

/// The scale render targets are made at now: the chosen one times the
/// game's factor (SWRC_SCALE overrides both).
pub fn resolution_scale() -> f32 {
    static ENV: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    if let Some(s) = *ENV.get_or_init(|| crate::envs::var("SWRC_SCALE").and_then(|v| v.parse::<f32>().ok()).map(|s| s.clamp(0.25, 4.0))) {
        return s;
    }
    let s = f32::from_bits(CURRENT_SCALE.load(Ordering::Relaxed)) * f32::from_bits(GAME_SCALE.load(Ordering::Relaxed));
    s.clamp(0.25, 4.0)
}

static STRETCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static HANDHELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Counts console mode changes (the game is told with applet messages).
static MODE_CHANGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Set for a game that is always told it is docked (quirks.rs: Odyssey on
/// a Steam Deck), whatever the console mode setting says.
static FORCE_DOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tells the running game it is docked from now on.
pub fn force_docked() {
    FORCE_DOCKED.store(true, Ordering::Relaxed);
}

/// Whether games are told they are handheld (SWRC_HANDHELD=1 too).
pub fn handheld() -> bool {
    !FORCE_DOCKED.load(Ordering::Relaxed) && (HANDHELD.load(Ordering::Relaxed) || crate::env_flag!("SWRC_HANDHELD"))
}

/// How many times the console mode changed.
pub fn mode_changes() -> u64 {
    MODE_CHANGES.load(Ordering::Relaxed)
}

static STATS: AtomicU32 = AtomicU32::new(0);

/// Where the performance figures show: 0 nowhere, 1 the title bar, 2 on
/// screen (SWRC_TITLE_STATS=1: the title bar).
pub fn stats_mode() -> u32 {
    match STATS.load(Ordering::Relaxed) {
        0 if crate::env_flag!("SWRC_TITLE_STATS") => 1,
        m => m,
    }
}

static FULLSCREEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the window should fill the screen.
pub fn fullscreen() -> bool {
    FULLSCREEN.load(Ordering::Relaxed)
}

static FSR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether frames smaller than the window are upscaled with FSR 1.
pub fn fsr() -> bool {
    FSR.load(Ordering::Relaxed)
}

static FXAA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether presented frames use FXAA. SWRC_FXAA=0 or 1 overrides the saved
/// setting.
pub fn fxaa() -> bool {
    static ENV: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    if let Some(value) = *ENV.get_or_init(|| match crate::envs::var("SWRC_FXAA") {
        Some("0") => Some(false),
        Some("1") => Some(true),
        _ => None,
    }) {
        return value;
    }
    FXAA.load(Ordering::Relaxed)
}

/// The size the window shows the picture at (set by the window; 0: not
/// known), for upscaling before the frame is read back.
static SHOWN_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_shown_size(w: usize, h: usize) {
    SHOWN_SIZE.store((w as u64) << 32 | h as u64, Ordering::Relaxed);
}

pub fn shown_size() -> Option<(u32, u32)> {
    let v = SHOWN_SIZE.load(Ordering::Relaxed);
    (v != 0).then_some(((v >> 32) as u32, v as u32))
}

/// Whether the picture is stretched to the window (else kept in shape).
pub fn stretch() -> bool {
    STRETCH.load(Ordering::Relaxed)
}

/// Where a `w` x `h` picture goes in a `ww` x `wh` window, keeping its
/// shape: (x, y, width, height).
pub fn fit(w: usize, h: usize, ww: usize, wh: usize) -> (usize, usize, usize, usize) {
    if w == 0 || h == 0 {
        return (0, 0, ww, wh);
    }
    // Wider window: bars at the sides; taller: bars above and below.
    if ww * h > wh * w {
        let fw = (wh * w / h).max(1);
        ((ww - fw) / 2, 0, fw, wh)
    } else {
        let fh = (ww * h / w).max(1);
        (0, (wh - fh) / 2, ww, fh)
    }
}

/// The anisotropy samplers are created with now.
pub fn anisotropy() -> u32 {
    CURRENT_ANISOTROPY.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anisotropy_steps_stay_in_range() {
        let mut g = GraphicsSettings::default();
        assert_eq!(g.anisotropy, if is_steam_deck() { 4 } else { 16 });
        for _ in 0..10 {
            g.step_anisotropy(true);
        }
        assert_eq!(g.anisotropy, 16);
        for _ in 0..10 {
            g.step_anisotropy(false);
        }
        assert_eq!(g.anisotropy, 1);
        g.step_anisotropy(true);
        assert_eq!(g.anisotropy, 2);
    }
}

#[cfg(test)]
mod fit_tests {
    use super::fit;

    #[test]
    fn keeps_the_picture_in_shape() {
        // Ultrawide 3440x1440: bars at the sides.
        assert_eq!(fit(1920, 1080, 3440, 1440), (440, 0, 2560, 1440));
        // Steam Deck 1280x800: bars above and below.
        assert_eq!(fit(1280, 720, 1280, 800), (0, 40, 1280, 720));
        // Same shape: the whole window.
        assert_eq!(fit(1920, 1080, 2560, 1440), (0, 0, 2560, 1440));
    }
}
