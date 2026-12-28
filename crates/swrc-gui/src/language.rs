//! The games' language: the console's system language for every game
//! (Homeport's setting, on the Set up page and in full screen's menu), and
//! a choice per game (Advanced, on the game's page; "Use Homeport's
//! setting" unless changed). English (US) unless chosen.
//!
//! play_args passes `--language CODE` when it isn't English (US); a game
//! that follows the system language starts in it, or in the closest one it
//! has (swrc_profiles::language::desired_language, in the runtime too). A
//! game that asks for its language itself (the Pokémon games) starts its
//! question on it.
//!
//! Kept in `language.json` in Homeport's settings folder:
//! `{"system": "fr", "games": {"<title id>": "de"}}`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use swrc_profiles::language::{self as lang, DEFAULT};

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

const FILE: &str = "language.json";

fn load() -> serde_json::Value {
    dir()
        .and_then(|d| std::fs::read_to_string(d.join(FILE)).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn store(v: &serde_json::Value) -> Result<(), String> {
    let d = dir().ok_or("no settings folder")?;
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(v).map_err(|e| e.to_string())?;
    swrc_profiles::write_atomic(&d.join(FILE), text.as_bytes()).map_err(|e| e.to_string())
}

/// The languages to choose from, in the console's order, with their names
/// (one each for the two Chinese: swrc_profiles::language::choosable).
pub fn choices() -> Vec<(&'static str, &'static str)> {
    lang::choosable().map(|l| (l, lang::friendly(l))).collect()
}

pub fn name(code: &str) -> &'static str {
    lang::friendly(code)
}

/// Homeport's setting: the system language for every game, and Homeport's
/// own words (unless it has a language of its own: app). Until the player
/// chooses one: the computer's own language when Homeport is translated
/// into it (i18n::system_language), else English (US).
pub fn system() -> &'static str {
    load()["system"].as_str().and_then(lang::known).or_else(|| crate::i18n::system_language().and_then(|c| lang::known(&c))).unwrap_or(DEFAULT)
}

pub fn set_system(code: &str) -> Result<String, String> {
    let l = lang::known(code).ok_or_else(|| format!("Unknown language {code}."))?;
    let mut v = load();
    v["system"] = l.into();
    store(&v).map_err(|e| format!("Couldn't keep the setting: {e}"))?;
    apply();
    if app().is_none() && crate::i18n::for_console(l).is_some() {
        Ok(format!("Homeport is in {} now, and games start in it from their next start, where they have it.", name(l)))
    } else {
        Ok(format!("Games start in {} from their next start, where they have it.", name(l)))
    }
}

/// Homeport's own words in a language of their own ("en" English, or one
/// of i18n::LANGS); None: the games' language (system), where Homeport has it.
pub fn app() -> Option<&'static str> {
    let v = load();
    let c = v["app"].as_str()?;
    if c == "en" { Some("en") } else { crate::i18n::LANGS.iter().find(|l| l.0 == c).map(|l| l.0) }
}

/// The choices for Homeport's own words: (code, name); None first, the
/// games' language.
pub fn app_choices() -> Vec<(Option<&'static str>, String)> {
    let same = match crate::i18n::for_console(system()) {
        Some(l) => format!("Same as the games ({})", app_name(l)),
        None => "Same as the games (English here)".to_owned(),
    };
    let mut v = vec![(None, same), (Some("en"), "English".to_owned())];
    v.extend(crate::i18n::LANGS.iter().map(|l| (Some(l.0), l.2.to_owned())));
    v
}

/// The name of a language Homeport's words come in.
pub fn app_name(code: &str) -> &'static str {
    crate::i18n::LANGS.iter().find(|l| l.0 == code).map_or("English", |l| l.2)
}

pub fn set_app(code: Option<&str>) -> Result<String, String> {
    let mut v = load();
    match code {
        Some(c) => v["app"] = c.into(),
        None => {
            if let Some(o) = v.as_object_mut() {
                o.remove("app");
            }
        }
    }
    store(&v).map_err(|e| format!("Couldn't keep the setting: {e}"))?;
    apply();
    Ok(match code {
        Some(c) => format!("Homeport is in {} now; games keep their own language setting.", app_name(c)),
        None => "Homeport follows the games' language now, where it has it.".to_owned(),
    })
}

/// The language Homeport's own words are in (None: English).
pub fn words_language() -> Option<&'static str> {
    match app() {
        Some("en") => None,
        Some(c) => Some(c),
        None => crate::i18n::for_console(system()),
    }
}

/// Homeport's words in the language set (at start, and when it changes).
/// Tests choose theirs themselves (i18n::set).
pub fn apply() {
    #[cfg(not(test))]
    crate::i18n::set(words_language());
}

fn key(folder: &Path) -> Option<String> {
    crate::games::title_id(folder).map(|t| t.to_ascii_lowercase())
}

/// The game's own choice (None: Homeport's setting).
pub fn for_game(folder: &Path) -> Option<&'static str> {
    let k = key(folder)?;
    load()["games"][k.as_str()].as_str().and_then(lang::known)
}

/// Sets (or, with None, clears) the game's own choice. Says what happens.
pub fn set_game(folder: &Path, code: Option<&str>) -> Result<String, String> {
    let k = key(folder).ok_or("This game has no title ID yet: prepare it first.")?;
    let mut v = load();
    if !v["games"].is_object() {
        v["games"] = serde_json::json!({});
    }
    let games = v["games"].as_object_mut().ok_or("settings")?;
    match code {
        None => {
            games.remove(&k);
        }
        Some(c) => {
            let l = lang::known(c).ok_or_else(|| format!("Unknown language {c}."))?;
            games.insert(k, l.into());
        }
    }
    store(&v).map_err(|e| format!("Couldn't keep the setting: {e}"))?;
    Ok(format!("{} from the next start on.", about(folder)))
}

/// The system language the game in `folder` gets.
pub fn chosen(folder: &Path) -> &'static str {
    for_game(folder).unwrap_or_else(system)
}

/// The game's supported-language flags (its control.nacp; 0 unknown).
pub fn game_flags(folder: &Path) -> u32 {
    std::fs::read(folder.join("control").join("control.nacp")).map_or(0, |d| lang::nacp_flags(&d))
}

/// What the game will start in, in words: "Starts in Français (French)",
/// or that it hasn't the chosen one and which it uses instead.
pub fn about(folder: &Path) -> String {
    let want = chosen(folder);
    let (got, _) = lang::desired_language(want, game_flags(folder));
    // (By name: the Chinese system languages and the games' own are spelt
    // apart, zh-CN and zh-Hans.)
    if name(got) == name(want) {
        format!("{} starts in {}", crate::games::name(folder), name(want))
    } else {
        format!("{} has no {}: it starts in {}", crate::games::name(folder), name(want), name(got))
    }
}

/// The languages the game has, by name (empty when unknown).
pub fn game_has(folder: &Path) -> Vec<&'static str> {
    lang::game_languages(game_flags(folder)).into_iter().map(name).collect()
}

/// For play_args: `--language CODE` unless it is English (US), the
/// runtime's own default (older Homeport versions, which lack the option,
/// leave it out: runtimes::fit).
pub fn run_args(folder: &Path) -> Vec<OsString> {
    match chosen(folder) {
        DEFAULT => Vec::new(),
        l => vec!["--language".into(), l.into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(tag: &str, flags: u32) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("hp_lang_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let g = root.join("Pokemon Shield");
        std::fs::create_dir_all(g.join("control")).unwrap();
        std::fs::write(g.join("meta.json"), br#"{"title_id":"01008DB008C2C000"}"#).unwrap();
        let mut nacp = vec![0u8; 0x4000];
        nacp[0x302C..0x3030].copy_from_slice(&flags.to_le_bytes());
        std::fs::write(g.join("control").join("control.nacp"), nacp).unwrap();
        DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
        (root, g)
    }

    #[test]
    fn english_us_by_default_and_no_option() {
        let (root, g) = game("default", 0x70dd);
        assert_eq!(system(), "en-US");
        assert_eq!(chosen(&g), "en-US");
        assert!(run_args(&g).is_empty());
        assert!(about(&g).contains("starts in English (US)"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn global_then_per_game() {
        let (root, g) = game("pergame", 0x70dd);
        set_system("fr").unwrap();
        assert_eq!(chosen(&g), "fr");
        assert_eq!(run_args(&g), vec![OsString::from("--language"), OsString::from("fr")]);
        set_game(&g, Some("de")).unwrap();
        assert_eq!((for_game(&g), chosen(&g)), (Some("de"), "de"));
        // English (US) for this game while the rest are French: nothing to pass.
        set_game(&g, Some("en-US")).unwrap();
        assert!(run_args(&g).is_empty());
        set_game(&g, None).unwrap();
        assert_eq!((for_game(&g), chosen(&g)), (None, "fr"));
        assert!(set_system("xx").is_err());
        assert_eq!(system(), "fr");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn says_when_the_game_lacks_it() {
        // Shield has no British English (0x70dd): American instead.
        let (root, g) = game("lacks", 0x70dd);
        set_game(&g, Some("en-GB")).unwrap();
        assert!(about(&g).contains("has no English (UK): it starts in English (US)"), "{}", about(&g));
        assert!(game_has(&g).contains(&"Deutsch (German)"));
        set_game(&g, Some("zh-CN")).unwrap();
        assert!(about(&g).contains("starts in Chinese (Simplified)"), "{}", about(&g));
        assert_eq!(choices().len(), 16);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
