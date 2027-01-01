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
    /// The picture's rows: 1440 for 1440p, 0 for the game's own (1080p
    /// docked, 720p handheld). It stays what it is when the console mode
    /// changes. None: settings of a version before 0.3 (`upgrade`).
    pub resolution: Option<u32>,
    /// The same as a factor on the game's own size, which versions before
    /// 0.3 read (a game can be kept on one).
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
    /// "Building shaders…" at the top of the picture while shaders are
    /// made in play (shaderbar.rs).
    pub shader_bar: bool,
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
            resolution: None,
            resolution_scale: 1.0,
            stretch: false,
            fsr: true,
            fxaa: true,
            handheld: deck,
            fullscreen: false,
            stats: 0,
            shader_bar: true,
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

static CURRENT_SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// The anisotropy choices, in order.
pub const ANISOTROPY: [u32; 5] = [1, 2, 4, 8, 16];

static CURRENT_ANISOTROPY: AtomicU32 = AtomicU32::new(4);

impl GraphicsSettings {
    /// Makes these the settings the renderer uses.
    pub fn apply(&self) {
        CURRENT_ANISOTROPY.store(self.anisotropy.clamp(1, 16), Ordering::Relaxed);
        CURRENT_SCALE.store(self.scale().to_bits(), Ordering::Relaxed);
        STRETCH.store(self.stretch, Ordering::Relaxed);
        FSR.store(self.fsr, Ordering::Relaxed);
        FXAA.store(self.fxaa, Ordering::Relaxed);
        FULLSCREEN.store(self.fullscreen, Ordering::Relaxed);
        STATS.store(self.stats.min(2) as u32, Ordering::Relaxed);
        crate::shaderbar::set_enabled(self.shader_bar);
        if HANDHELD.swap(self.handheld, Ordering::Relaxed) != self.handheld {
            MODE_CHANGES.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The rows of the game's own picture: 1080 docked, 720 handheld.
    fn own_height(&self) -> u32 {
        if self.handheld { 720 } else { 1080 }
    }

    /// The rows of the picture chosen.
    fn height(&self) -> u32 {
        match self.resolution {
            Some(0) => self.own_height(),
            Some(h) => h.clamp(360, 4320),
            // Settings of an older version: a factor.
            None => (self.own_height() as f32 * self.resolution_scale).round() as u32,
        }
    }

    /// What the game's sizes are multiplied by for it.
    fn scale(&self) -> f32 {
        (self.height() as f32 / self.own_height() as f32).clamp(0.25, 4.0)
    }

    /// Settings read from a file: an older version's factor becomes the
    /// resolution it stood for.
    pub fn upgrade(&mut self) {
        if self.resolution.is_none() {
            let h = self.height();
            self.resolution = Some(if h == self.own_height() { 0 } else { h });
        }
    }

    /// The next (or previous) resolution choice.
    pub fn step_resolution(&mut self, up: bool) {
        let own = self.own_height();
        // The lightest choice is two thirds of the game's own.
        let mut all = vec![own * 2 / 3];
        all.extend([720, 1080, 1440, 2160, 3240].into_iter().filter(|&h| h >= own && h <= own * 3));
        let now = self.height();
        let i = (0..all.len()).min_by_key(|&i| all[i].abs_diff(now)).unwrap_or(0);
        let h = all[if up { (i + 1).min(all.len() - 1) } else { i.saturating_sub(1) }];
        self.resolution = Some(if h == own { 0 } else { h });
        // (For an older version reading this file.)
        self.resolution_scale = self.scale();
    }

    /// The current choice: "1440p (2560 x 1440)".
    pub fn resolution_label(&self) -> String {
        let h = self.height();
        let w = (h as f32 * 16.0 / 9.0).round() as u32;
        let name = match h {
            2160 => "4K".to_owned(),
            4320 => "8K".to_owned(),
            3240 => "6K".to_owned(),
            p => format!("{p}p"),
        };
        let note = if h == self.own_height() { ", as on Switch" } else { "" };
        format!("{name} ({w} x {h}{note})")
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

/// The rows of the running title's scene, docked, where that is less than
/// the 1080 of its picture (quirks.rs: Breath of the Wild, 900).
static SCENE_HEIGHT: AtomicU32 = AtomicU32::new(1080);

/// The title draws its scene at `h` rows when docked. A resolution above
/// the game's own is then reached by the scene too: 1440p is 1440 rows of
/// scene, not 1440 rows of a picture stretched from fewer.
pub fn set_scene_height(h: u32) {
    SCENE_HEIGHT.store(h.clamp(540, 1080), Ordering::Relaxed);
}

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
    // SWRC_RES=1440: the resolution setting, for this run.
    static RES: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let chosen = match *RES.get_or_init(|| crate::envs::var("SWRC_RES").and_then(|v| v.trim_end_matches('p').parse().ok())) {
        Some(h) => h as f32 / if handheld() { 720.0 } else { 1080.0 },
        None => f32::from_bits(CURRENT_SCALE.load(Ordering::Relaxed)),
    };
    let mut s = chosen * f32::from_bits(GAME_SCALE.load(Ordering::Relaxed));
    if s > 1.01 && !handheld() {
        s *= 1080.0 / SCENE_HEIGHT.load(Ordering::Relaxed) as f32;
    }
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

/// Switches the console mode while running (live scripts' "HANDHELD 1" /
/// "HANDHELD 0", for tests).
pub fn set_handheld(on: bool) {
    if HANDHELD.swap(on, Ordering::Relaxed) != on {
        MODE_CHANGES.fetch_add(1, Ordering::Relaxed);
    }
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
    if v == 0 {
        // SWRC_SHOWN_SIZE=<w>x<h>: a run without a window reads its frames
        // back at that size (FSR 1 and all), to measure what a window of
        // that size costs the GPU queue thread.
        static ASKED: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
        return *ASKED.get_or_init(|| {
            let v = crate::envs::var("SWRC_SHOWN_SIZE")?;
            let (w, h) = v.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        });
    }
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

/// The anisotropy samplers are created with now. SWRC_ANISOTROPY=<n> sets it
/// for a run, headless ones included (they don't read the settings file).
pub fn anisotropy() -> u32 {
    static FORCED: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    let forced = *FORCED.get_or_init(|| crate::envs::var("SWRC_ANISOTROPY").and_then(|v| v.parse().ok()).map(|v: u32| v.clamp(1, 16)));
    forced.unwrap_or_else(|| CURRENT_ANISOTROPY.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resolution_is_a_resolution() {
        let old = |scale, handheld| {
            let mut g = GraphicsSettings { resolution: None, resolution_scale: scale, handheld, ..Default::default() };
            g.upgrade();
            g
        };
        // An older version's factors.
        assert_eq!(old(4.0 / 3.0, false).resolution, Some(1440));
        assert_eq!(old(1.333_333_4, false).resolution_label(), "1440p (2560 x 1440)");
        assert_eq!(old(1.0, false).resolution, Some(0));
        assert_eq!(old(2.0, true).resolution, Some(1440));
        assert_eq!(old(2.0 / 3.0, true).resolution_label(), "480p (853 x 480)");
        // 1440p stays 1440p in the other console mode; the game's own follows it.
        let mut g = old(4.0 / 3.0, false);
        g.handheld = true;
        assert_eq!((g.height(), g.scale()), (1440, 2.0));
        let mut g = old(1.0, false);
        assert_eq!(g.resolution_label(), "1080p (1920 x 1080, as on Switch)");
        g.handheld = true;
        assert_eq!(g.resolution_label(), "720p (1280 x 720, as on Switch)");
        // The choices.
        let steps = |mut g: GraphicsSettings| {
            (0..9).for_each(|_| g.step_resolution(false));
            let mut v = vec![g.height()];
            for _ in 0..9 {
                g.step_resolution(true);
                if v.last() != Some(&g.height()) {
                    v.push(g.height());
                }
            }
            v
        };
        assert_eq!(steps(old(1.0, false)), [720, 1080, 1440, 2160, 3240]);
        assert_eq!(steps(old(1.0, true)), [480, 720, 1080, 1440, 2160]);
        // And what an older version reads of it.
        let mut g = old(1.0, false);
        g.step_resolution(true);
        assert!((g.resolution_scale - 4.0 / 3.0).abs() < 0.001);
    }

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
