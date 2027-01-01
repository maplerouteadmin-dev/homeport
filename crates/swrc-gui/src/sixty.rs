//! 60 fps in a game made for 30, per game and per machine (Advanced, on the
//! game's page). Only for games where the runtime has it
//! (swrc_runtime::quirks: Kirby and the Forgotten Land, Echoes of Wisdom,
//! which on a Switch switches between 60 and 30 by itself and here holds
//! one of them for the whole session, and Dragon Quest Monsters: The
//! Withered World, whose other versions run at 60 with the same code);
//! play_args adds `--fps60` while it is on.
//!
//! The setting is always shown for those games, off by default. When the
//! measurement below found that this computer wouldn't hold 60, a short
//! line under it says so (`caution`); it can still be switched on.
//!
//! The game starts at 30. While it plays at 30 the runtime measures whether
//! this computer would hold 60 with room to spare (swrc_runtime::headroom,
//! swrc_profiles::headroom). When it would, Homeport asks once, between
//! sessions (after the game closes, on its own screens, never during play):
//! 60 from the next start, or not now. "Not now" is asked again only after a
//! Homeport update or on other hardware. Nothing switches by itself while a
//! game plays. Switching it by hand counts as an answer too.
//!
//! Kept in `fps60.json` in Homeport's settings folder, by title ID; an older
//! empty `fps60` file in the game's folder (rc043) means on until it is
//! changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use swrc_profiles::headroom::{Headroom, Verdict};

const LEGACY: &str = "fps60";
const KIRBY: u64 = 0x0100_4d30_0c5a_e000;
const ECHOES: u64 = 0x0100_8cf0_1baa_c000;
const DQM: u64 = 0x0100_0f10_21fb_0000;
const GAMES: &[u64] = &[KIRBY, ECHOES, DQM];

#[derive(Clone, Debug, Default, PartialEq)]
struct Entry {
    on: bool,
    /// The Homeport version and hardware the player answered for.
    answered: Option<(String, String)>,
}

impl Entry {
    fn from_json(v: &serde_json::Value) -> Entry {
        let answered = v["answered"].as_array().and_then(|a| Some((a.first()?.as_str()?.to_owned(), a.get(1)?.as_str()?.to_owned())));
        Entry { on: v["on"].as_bool().unwrap_or(false), answered }
    }

    fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "on": self.on });
        if let Some((version, hardware)) = &self.answered {
            v["answered"] = serde_json::json!([version, hardware]);
        }
        v
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: another settings folder, for this thread.
    pub static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(d) = DIR.with(|d| d.borrow().clone()) {
        return Some(d);
    }
    swrc_profiles::config_dir()
}

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn title(folder: &Path) -> Option<u64> {
    crate::games::title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok()).filter(|t| GAMES.contains(t))
}

fn load() -> BTreeMap<String, Entry> {
    let v: serde_json::Value = dir()
        .and_then(|d| std::fs::read_to_string(d.join("fps60.json")).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    v.as_object().map(|o| o.iter().map(|(k, e)| (k.clone(), Entry::from_json(e))).collect()).unwrap_or_default()
}

fn store(all: &BTreeMap<String, Entry>) -> Result<(), String> {
    let d = dir().ok_or("no settings folder")?;
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let v: serde_json::Map<String, serde_json::Value> = all.iter().map(|(k, e)| (k.clone(), e.to_json())).collect();
    let text = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    std::fs::write(d.join("fps60.json"), text).map_err(|e| e.to_string())
}

fn entry(folder: &Path, t: u64) -> Entry {
    load().remove(&format!("{t:016x}")).unwrap_or_else(|| Entry { on: folder.join(LEGACY).is_file(), answered: None })
}

/// What the runtime measured for this game on this machine.
fn measured(t: u64) -> Option<Headroom> {
    Headroom::load(&dir()?.join("fps60").join(format!("{t:016x}.json")))
}

/// Whether the game in `folder` has the setting.
pub fn offered(folder: &Path) -> bool {
    title(folder).is_some()
}

pub fn on(folder: &Path) -> bool {
    title(folder).is_some_and(|t| entry(folder, t).on)
}

fn keep(folder: &Path, t: u64, on: bool) -> Result<(), String> {
    let mut all = load();
    let hardware = measured(t).map(|m| m.hardware).unwrap_or_default();
    all.insert(format!("{t:016x}"), Entry { on, answered: Some((version().into(), hardware)) });
    store(&all).map_err(|e| format!("Couldn't keep the setting: {e}"))?;
    match std::fs::remove_file(folder.join(LEGACY)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't keep the setting: {e}")),
        _ => Ok(()),
    }
}

/// What the setting does, under Advanced on the game's page.
pub fn about(folder: &Path) -> &'static str {
    match title(folder) {
        Some(DQM) => "The game runs at 30 fps on a Switch; its Switch 2, PlayStation, Xbox and PC versions run at 60. With this on, walking, battles and cutscenes keep their speed at 60; its movies (the storybook opening) still play at 30. It needs about twice the speed from this computer. Not tried on a Steam Deck yet. Your save works with both. Only for update 1.0.1 (other versions stay at 30). While you play at 30, Homeport measures whether this computer would hold 60, and asks you once if it would.",
        Some(ECHOES) => "On a Switch this game switches between 60 and 30 fps by itself, many times a second where it is busy. Homeport keeps one rate for the whole session instead: 30, or 60 with this on. At 60 it needs about twice the speed from this computer, and a busy place that doesn't fit stutters instead of dropping to 30. Your save works with both. While you play at 30, Homeport measures whether this computer would hold 60, and asks you once if it would.",
        _ => "The game runs at 30 fps on a Switch. At 60 it needs about twice the speed from this computer. A Steam Deck doesn't hold 60 in busy places (it drops to the 40s): 30 is the better choice there. Your save works with both. Only the first stages were tested at 60, not timed missions, later bosses or two players. While you play at 30, Homeport measures whether this computer would hold 60, and asks you once if it would.",
    }
}

/// A short line under the setting when Homeport measured, while the game
/// played at 30 with this Homeport, that this computer wouldn't hold 60.
/// (Not before enough play was measured, nor where GPU time can't be read.)
pub fn caution(folder: &Path) -> Option<&'static str> {
    let m = measured(title(folder)?)?;
    (m.version == version() && m.gpu_known && m.verdict() == Verdict::Cannot)
        .then_some("Homeport measured this game on this computer: it may not stay at 60 fps here (it would stutter in busy places). You can still try it.")
}

/// From the next start on. Says what happens then.
pub fn set(folder: &Path, on: bool) -> Result<&'static str, String> {
    let t = title(folder).ok_or("This game has no 60 fps setting.")?;
    keep(folder, t, on)?;
    Ok(match (on, t) {
        (true, _) => "60 fps from the next start on.",
        (false, ECHOES) => "Back to 30 fps from the next start on.",
        (false, _) => "Back to the game's own 30 fps from the next start on.",
    })
}

/// The question to ask about a game.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub folder: PathBuf,
}

impl Offer {
    pub fn title(&self) -> &'static str {
        "60 fps?"
    }

    pub fn words(&self) -> String {
        let machine = if crate::steam_deck() { "Steam Deck" } else { "computer" };
        format!(
            "Your {machine} can run {} at 60 fps. Switch to 60 fps from the next start? You can change it any time under Advanced on the game's page.",
            crate::games::name(&self.folder)
        )
    }
}

/// Whether to ask about the game in `folder`: it plays at 30, the runtime
/// found 60 would hold here, and the player hasn't answered for this
/// Homeport version on this hardware.
pub fn asks(folder: &Path) -> bool {
    let Some(t) = title(folder) else { return false };
    let e = entry(folder, t);
    let Some(m) = measured(t) else { return false };
    !e.on && m.version == version() && m.verdict() == Verdict::Can && e.answered != Some((version().into(), m.hardware))
}

/// Said in the game when it starts with the question still open (someone
/// who plays from Steam doesn't see Homeport).
pub fn notice() -> String {
    let machine = if crate::steam_deck() { "Steam Deck" } else { "computer" };
    format!("Your {machine} can run this game at 60 fps. Open Homeport to switch to 60 from the next start.")
}

/// The first game among `games` to ask about.
pub fn pending(games: &[String]) -> Option<Offer> {
    games.iter().map(PathBuf::from).find(|f| asks(f)).map(|folder| Offer { folder })
}

/// The answer: Yes (60 from the next start) or Not now. Says what happens.
pub fn answer(folder: &Path, yes: bool) -> String {
    let Some(t) = title(folder) else { return String::new() };
    match keep(folder, t, yes) {
        Err(e) => e,
        Ok(()) if yes => format!("{} plays at 60 fps from its next start. Advanced on its page switches it back.", crate::games::name(folder)),
        Ok(()) => "It stays at 30 fps. You can switch to 60 any time under Advanced on the game's page.".into(),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use swrc_profiles::headroom::Headroom;

    /// This thread's settings folder: `settings` in `root`.
    pub fn settings_in(root: &Path) {
        DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
    }

    /// A Kirby folder, with this thread's settings folder beside it.
    pub fn kirby(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("hp_sixty_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let g = root.join("Kirby and the Forgotten Land");
        std::fs::create_dir_all(&g).unwrap();
        std::fs::write(g.join("meta.json"), br#"{"title_id":"01004d300c5ae000"}"#).unwrap();
        settings_in(&root);
        (root, g)
    }

    /// What the runtime would write after 20 minutes at `frame_ms`.
    pub fn measure(hardware: &str, version: &str, frame_ms: f64) {
        let mut h = Headroom::new(version, hardware, "1.00", true);
        for _ in 0..36_000 {
            h.add_frame((frame_ms * 1000.0) as u32);
        }
        for _ in 0..120 {
            h.add_window((frame_ms * 1000.0) as u32);
        }
        h.save(&dir().unwrap().join("fps60").join("01004d300c5ae000.json")).unwrap();
    }

    #[test]
    fn off_by_default_and_only_for_kirby() {
        let (root, g) = kirby("default");
        assert!(offered(&g) && !on(&g));
        set(&g, true).unwrap();
        assert!(on(&g));
        // Another game in the folder: not offered, not on.
        std::fs::write(g.join("meta.json"), br#"{"title_id":"01006f8002326000"}"#).unwrap();
        assert!(!offered(&g) && !on(&g) && set(&g, false).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn echoes_has_it_too() {
        let (root, g) = kirby("echoes");
        std::fs::write(g.join("meta.json"), br#"{"title_id":"01008cf01baac000"}"#).unwrap();
        assert!(offered(&g) && !on(&g));
        assert!(about(&g).contains("one rate"));
        set(&g, true).unwrap();
        assert!(on(&g));
        let all = load();
        assert!(all["01008cf01baac000"].on && !all.contains_key("01004d300c5ae000"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dqm_has_it_with_a_caution_when_too_slow() {
        let (root, g) = kirby("dqm");
        std::fs::write(g.join("meta.json"), br#"{"title_id":"01000f1021fb0000"}"#).unwrap();
        assert!(offered(&g) && !on(&g), "shown, off by default");
        assert!(about(&g).contains("cutscenes"));
        assert_eq!(caution(&g), None, "nothing measured yet");
        let at = |ms: f64| {
            measure("cpu | gpu", version(), ms);
            let from = dir().unwrap().join("fps60").join("01004d300c5ae000.json");
            std::fs::rename(&from, from.with_file_name("01000f1021fb0000.json")).unwrap();
        };
        at(17.0);
        assert!(caution(&g).is_some_and(|c| c.contains("may not stay at 60")));
        // Still offered and can be switched on: the line only warns.
        assert!(offered(&g) && set(&g, true).is_ok() && on(&g));
        at(7.0);
        assert_eq!(caution(&g), None, "would hold");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_older_file_still_means_on() {
        let (root, g) = kirby("legacy");
        std::fs::write(g.join(LEGACY), b"").unwrap();
        assert!(on(&g));
        set(&g, false).unwrap();
        assert!(!on(&g) && !g.join(LEGACY).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn asks_once_when_sixty_would_hold() {
        let (root, g) = kirby("asks");
        let games = vec![g.display().to_string()];
        // Nothing measured yet, or too slow: no question.
        assert_eq!(pending(&games), None);
        measure("cpu | gpu", version(), 16.0);
        assert_eq!(pending(&games), None);
        // Fast enough: asked.
        measure("cpu | gpu", version(), 7.0);
        assert_eq!(pending(&games), Some(Offer { folder: g.clone() }));
        // Not now: not asked again, and still at 30.
        answer(&g, false);
        assert_eq!(pending(&games), None);
        assert!(!on(&g));
        // Other hardware: asked again.
        measure("other cpu | gpu", version(), 7.0);
        assert!(pending(&games).is_some());
        // Yes: on from the next start, and not asked again.
        answer(&g, true);
        assert!(on(&g) && pending(&games).is_none());
        // Switched off by hand: that's an answer for this version too.
        set(&g, false).unwrap();
        assert!(pending(&games).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn not_now_is_asked_again_after_an_update() {
        let (root, g) = kirby("update");
        measure("cpu | gpu", version(), 7.0);
        let mut all = load();
        all.insert("01004d300c5ae000".into(), Entry { on: false, answered: Some(("0.4.2".into(), "cpu | gpu".into())) });
        store(&all).unwrap();
        assert!(asks(&g), "answered for an older Homeport");
        // (Measured by the older one: not yet.)
        measure("cpu | gpu", "0.4.2", 7.0);
        assert!(!asks(&g));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
