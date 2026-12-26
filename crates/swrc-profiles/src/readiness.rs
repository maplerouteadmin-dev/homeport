//! Whether a game is set up to be prepared, checked as soon as the player
//! picks its files (not when Prepare runs): the files (the right game, the
//! update Homeport supports, nothing else in their place) and whether the
//! keys open them. `swrc check-setup` reads the files and says one of these;
//! Homeport's window shows it as the player's checklist, and Prepare waits
//! until it passes.
//!
//! Everything here is about the player's files, not about Homeport: the
//! words say what to get and where from, and never that Homeport failed.
//! A check like this is never a game stats report.

use crate::support::{self, Refusal};
use serde::{Deserialize, Serialize};

/// The start of the line `swrc check-setup` prints its answer on (JSON).
pub const LINE: &str = "Setup check: ";

/// What the check found in the chosen files. `file`: a file's name (never
/// its folder), for the player's own screen only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "word", rename_all = "snake_case")]
pub enum Files {
    /// A game and version Homeport prepares.
    Ready { title: u64, version: u32, hint: Option<String> },
    /// A supported game without the update it needs.
    NeedsUpdate { title: u64 },
    /// A supported game with an update Homeport doesn't prepare (yet).
    WrongUpdate { title: u64, version: u32, hint: Option<String> },
    /// The right version number, but another build of the game's code.
    WrongBuild { title: u64, version: u32, hint: Option<String> },
    /// A game Homeport doesn't support yet (`version`: the one Prepare
    /// would use).
    NotSupported {
        title: u64,
        #[serde(default)]
        version: u32,
    },
    /// The file chosen as the game is an update.
    GameIsUpdate { file: String },
    /// The file chosen as the game is DLC.
    GameIsDlc { file: String },
    /// A base game where an update or DLC goes.
    ExtraIsGame { file: String },
    /// Another game's update.
    UpdateForOtherGame { file: String, game: u64, other: u64 },
    /// Another game's DLC.
    DlcForOtherGame { file: String, game: u64, other: u64 },
    /// The keys are older than the file: it needs key generation `need`
    /// (prod.keys has them up to `have`).
    KeysTooOld { file: String, need: Option<u8>, have: Option<u8> },
    /// An eShop file whose title key isn't in the keys.
    NoTitleKey { file: String },
    /// prod.keys can't be read, or isn't a console's keys.
    BadKeys { why: String },
    /// Not a game dump (or one cut short): it can't be read at all.
    NotADump { file: String },
    /// A chosen file isn't there.
    Missing { file: String },
    /// A chosen file is still being copied or downloaded (its size changed
    /// while it was read, or a browser's partial-download name).
    StillCopying { file: String },
}

/// How a checklist line looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Ok,
    /// Worth knowing; doesn't stop Prepare.
    Warn,
    /// Prepare waits until this is fixed.
    Block,
}

fn game_name(title: u64) -> String {
    support::name(title).map(str::to_owned).unwrap_or_else(|| "This game".to_owned())
}

/// The versions in words, "1.0.1" or "1.0.0 (no update) or 1.3.2".
fn wanted(title: u64) -> String {
    support::tested(title).map(support::needs).unwrap_or_default()
}

/// The newest update Homeport supports for a game.
fn best_update(title: u64) -> Option<&'static str> {
    let t = support::tested(title)?;
    t.update.map(|(_, s)| s).or_else(|| t.allowed().iter().rev().find(|(n, _)| *n != 0).map(|(_, s)| *s))
}

impl Files {
    /// The answer for a readable setup: the game's title, the version
    /// Prepare would use (the newest update's, else the base game's), the
    /// main module's build ID, and the version in the update's file name.
    pub fn from_check(title: u64, version: u32, build_id: Option<&str>, hint: Option<&str>) -> Files {
        let hint = hint.map(str::to_owned);
        match support::check(title, version, build_id, hint.as_deref()) {
            Ok(()) => Files::Ready { title, version, hint },
            Err(Refusal::NotSupported { .. }) => Files::NotSupported { title, version },
            Err(Refusal::WrongVersion { .. }) if version == 0 => Files::NeedsUpdate { title },
            Err(Refusal::WrongVersion { .. }) => Files::WrongUpdate { title, version, hint },
            Err(Refusal::WrongBuild { .. }) => Files::WrongBuild { title, version, hint },
        }
    }

    pub fn ready(&self) -> bool {
        matches!(self, Files::Ready { .. })
    }

    /// One fixed word (as `swrc check-setup` prints it).
    pub fn word(&self) -> &'static str {
        match self {
            Files::Ready { .. } => "ready",
            Files::NeedsUpdate { .. } => "needs_update",
            Files::WrongUpdate { .. } => "wrong_update",
            Files::WrongBuild { .. } => "wrong_build",
            Files::NotSupported { .. } => "not_supported",
            Files::GameIsUpdate { .. } => "game_is_update",
            Files::GameIsDlc { .. } => "game_is_dlc",
            Files::ExtraIsGame { .. } => "extra_is_game",
            Files::UpdateForOtherGame { .. } => "update_for_other_game",
            Files::DlcForOtherGame { .. } => "dlc_for_other_game",
            Files::KeysTooOld { .. } => "keys_too_old",
            Files::NoTitleKey { .. } => "no_title_key",
            Files::BadKeys { .. } => "bad_keys",
            Files::NotADump { .. } => "not_a_dump",
            Files::Missing { .. } => "missing",
            Files::StillCopying { .. } => "still_copying",
        }
    }

    /// The short words on the game's tile in the library.
    pub fn badge(&self) -> &'static str {
        match self {
            Files::Ready { .. } => "Ready to prepare",
            Files::NeedsUpdate { .. } => "Needs its update",
            Files::WrongUpdate { .. } | Files::WrongBuild { .. } => "Other update needed",
            Files::NotSupported { .. } => "Not supported yet",
            Files::GameIsUpdate { .. } | Files::GameIsDlc { .. } | Files::ExtraIsGame { .. } | Files::UpdateForOtherGame { .. } | Files::DlcForOtherGame { .. } => {
                "Wrong file picked"
            }
            Files::KeysTooOld { .. } | Files::NoTitleKey { .. } | Files::BadKeys { .. } => "Needs newer keys",
            Files::NotADump { .. } => "File can't be read",
            Files::Missing { .. } => "File missing",
            Files::StillCopying { .. } => "Still copying",
        }
    }

    /// Which checklist line it belongs on: the keys' problems on Keys.
    pub fn about_keys(&self) -> bool {
        matches!(self, Files::KeysTooOld { .. } | Files::NoTitleKey { .. } | Files::BadKeys { .. })
    }

    /// One plain sentence: what was found.
    pub fn headline(&self) -> String {
        match self {
            Files::Ready { title, version, hint } => {
                format!("{}, {}: supported.", game_name(*title), support::describe(*title, *version, hint.as_deref()))
            }
            Files::NeedsUpdate { title } => format!("{} needs {}. You haven't added an update.", game_name(*title), wanted(*title)),
            Files::WrongUpdate { title, version, hint } => format!(
                "Homeport supports {} of {}; yours is {}.",
                wanted(*title),
                game_name(*title),
                support::describe(*title, *version, hint.as_deref())
            ),
            Files::WrongBuild { title, version, hint } => format!(
                "Your {} of {} isn't the release Homeport was made for (same number, different code).",
                support::describe(*title, *version, hint.as_deref()),
                game_name(*title)
            ),
            Files::NotSupported { title, .. } => format!("This game ({title:016X}) isn't supported by Homeport yet."),
            Files::GameIsUpdate { file } => format!("{file} is an update, not the game itself."),
            Files::GameIsDlc { file } => format!("{file} is DLC, not the game itself."),
            Files::ExtraIsGame { file } => format!("{file} is a game, not an update or DLC."),
            Files::UpdateForOtherGame { file, other, .. } => format!("{file} is the update of another game ({other:016X})."),
            Files::DlcForOtherGame { file, other, .. } => format!("{file} is DLC of another game ({other:016X})."),
            Files::KeysTooOld { file, need, have } => match (need, have) {
                (Some(n), Some(h)) => format!("Your keys are older than {file}: it needs keys of generation {n:#04x}, yours go up to {h:#04x}."),
                _ => format!("Your keys are older than {file}."),
            },
            Files::NoTitleKey { file } => format!("{file} is an eShop dump, and its title key isn't in your keys."),
            Files::BadKeys { why } => format!("Your prod.keys can't be used: {why}."),
            Files::NotADump { file } => format!("{file} can't be read as a game dump."),
            Files::Missing { file } => format!("{file} isn't there any more."),
            Files::StillCopying { file } => format!("{file} is still being copied or downloaded."),
        }
    }

    /// What to do, step by step, in the player's terms.
    pub fn steps(&self) -> Vec<String> {
        let dump_update = |v: &str| format!("Dump update {v} from your Switch with nxdumptool (the game must be on exactly {v} there), then add it with Add….");
        match self {
            Files::Ready { .. } => Vec::new(),
            Files::NeedsUpdate { title } => {
                let v = best_update(*title).unwrap_or("its update");
                vec![dump_update(v)]
            }
            Files::WrongUpdate { title, .. } => {
                let mut s = Vec::new();
                match best_update(*title) {
                    Some(v) => {
                        s.push(format!("Remove your update from the list (its Remove button), and add update {v} instead if you have it."));
                        s.push(dump_update(v));
                    }
                    None => s.push("Remove the update from the list (its Remove button): Homeport prepares this game without one.".into()),
                }
                s.push("Or wait: newer updates are added as they are tested (#supported-games on our Discord lists them).".into());
                s
            }
            Files::WrongBuild { .. } => vec![
                "Dump the update again from your own Switch: a copy from elsewhere may be a different release.".into(),
                "Then add the new file with Add… and remove the old one.".into(),
            ],
            Files::NotSupported { .. } => vec![
                "Every game needs its own work before it plays. Ask for it in #game-requests on our Discord, or give it a thumbs-up there if someone already has.".into(),
            ],
            Files::GameIsUpdate { .. } | Files::GameIsDlc { .. } => vec![
                "Choose the base game's file in step 2 (Browse…): the one without [UPD] or [DLC] in its name.".into(),
                "Add this file afterwards with Add…, under Updates and DLC.".into(),
            ],
            Files::ExtraIsGame { .. } => vec!["Remove it from Updates and DLC (its Remove button). If it's the game you want, choose it in step 2 instead.".into()],
            Files::UpdateForOtherGame { .. } | Files::DlcForOtherGame { .. } => {
                vec!["Remove it from Updates and DLC (its Remove button), and add this game's own file instead.".into()]
            }
            Files::KeysTooOld { .. } | Files::BadKeys { .. } => vec![
                "Update your Switch's system software, then dump the keys again with Lockpick_RCM.".into(),
                "Choose the new prod.keys in step 1.".into(),
            ],
            Files::NoTitleKey { .. } => vec![
                "Dump title.keys from the console that owns the game (Lockpick_RCM writes it next to prod.keys).".into(),
                "Choose it in Troubleshooting tools: title.keys.".into(),
            ],
            Files::NotADump { .. } => vec![
                "Homeport needs an uncompressed .nsp or .xci dumped from your own console (not .nsz, .xcz or a zip).".into(),
                "If it is one, copy it again from where you first saved it: it may be cut short.".into(),
            ],
            Files::Missing { .. } => vec!["Connect its drive or card, or choose the file again.".into()],
            Files::StillCopying { .. } => vec!["Wait until the copy or download has finished; Homeport checks again by itself.".into()],
        }
    }

    /// Whether the steps send the player to Discord (#game-requests).
    pub fn asks_discord(&self) -> bool {
        matches!(self, Files::NotSupported { .. } | Files::WrongUpdate { .. })
    }
}

/// Something about the game's folder (where Prepare writes) that would stop
/// Prepare part way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "word", rename_all = "snake_case")]
pub enum Folder {
    /// A test file couldn't be written there (read-only, not allowed, or
    /// Windows' Controlled folder access / an antivirus blocking it).
    NotWritable { why: String },
    /// A FAT32 drive (no file over 4 GB) and a game file bigger than that.
    FileLimit { biggest: u64 },
    /// A network drive: works, but slowly, and a dropped connection stops
    /// Prepare.
    Network,
    /// A very long folder path (Windows tools stop at 260 characters).
    LongPath { length: usize },
}

impl Folder {
    pub fn mark(&self) -> Mark {
        match self {
            Folder::NotWritable { .. } | Folder::FileLimit { .. } => Mark::Block,
            Folder::Network | Folder::LongPath { .. } => Mark::Warn,
        }
    }

    pub fn headline(&self) -> String {
        match self {
            Folder::NotWritable { why } => format!("Homeport can't write into the game's folder ({why})."),
            Folder::FileLimit { biggest } => {
                format!("The games drive is FAT32, which can't hold a file over 4 GB, and this game has a {} file.", gb(*biggest))
            }
            Folder::Network => "The game's folder is on a network drive: Prepare is slower there, and stops if the connection drops.".into(),
            Folder::LongPath { length } => format!("The game's folder path is very long ({length} characters): some tools stop at 260."),
        }
    }

    pub fn steps(&self) -> Vec<String> {
        match self {
            Folder::NotWritable { .. } => vec![
                "Choose a games folder you can write to (Settings: Games folder), for example in your user folder.".into(),
                "On Windows, if Controlled folder access is on (Windows Security > Ransomware protection), allow Homeport there or use another folder.".into(),
            ],
            Folder::FileLimit { .. } => vec![
                "Choose a games folder on another drive (Settings: Games folder), or reformat this one as exFAT or NTFS (that erases it).".into(),
            ],
            Folder::Network => vec!["A games folder on this computer's own drive is faster and safer.".into()],
            Folder::LongPath { .. } => vec!["Choose a games folder with a shorter path, such as D:\\Games.".into()],
        }
    }
}

/// The disk space part of the check: what this game needs and the drive
/// has (bytes), and the drive's name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub need: u64,
    pub free: u64,
    pub drive: String,
}

impl Space {
    pub fn fits(&self) -> bool {
        self.free >= self.need
    }
}

/// What `swrc check-setup` prints (after `LINE`, as JSON).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub files: Files,
    /// None: the files aren't ready, or the free space couldn't be read.
    #[serde(default)]
    pub space: Option<Space>,
    /// The game's folder's problems.
    #[serde(default)]
    pub folder: Vec<Folder>,
    /// With an update: the base game's code is another release than the one
    /// tested (its build ID), so the update may not fit it.
    #[serde(default)]
    pub base_release_differs: bool,
    /// `--deep`: the files whose contents don't match their own checksums
    /// (None: not checked).
    #[serde(default)]
    pub damaged: Option<Vec<String>>,
}

impl Answer {
    pub fn line(&self) -> String {
        format!("{LINE}{}", serde_json::to_string(self).unwrap_or_default())
    }

    /// The last answer line in `out`.
    pub fn read(out: &str) -> Option<Answer> {
        out.lines().rev().find_map(|l| serde_json::from_str(l.trim().strip_prefix(LINE)?).ok())
    }
}

/// "12.3 GB".
pub fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// The key generation a "missing key `key_area_key_application_0b`" (or
/// titlekek_0b) names: the same numbering as prod.keys' master_key_0b.
pub fn missing_generation(missing: &str) -> Option<u8> {
    let suffix = missing.rsplit('_').next()?;
    (suffix.len() == 2).then(|| u8::from_str_radix(suffix, 16).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIELD: u64 = 0x01008db008c2c000;
    const ARCEUS: u64 = 0x01001f5010dfa000;
    const ACNH: u64 = 0x01006f8002326000;

    fn has_tested(t: u64) -> bool {
        support::tested(t).is_some() && support::is_supported(t)
    }

    #[test]
    fn a_supported_setup_is_ready() {
        assert!(has_tested(SHIELD) && has_tested(ACNH));
        let t = support::tested(ACNH).unwrap();
        for (v, _) in t.allowed() {
            let f = Files::from_check(ACNH, v, None, None);
            assert!(f.ready(), "{v}: {f:?}");
            assert!(f.headline().ends_with(": supported."), "{}", f.headline());
            assert!(f.steps().is_empty());
        }
    }

    #[test]
    fn a_missing_update_says_which_and_where_from() {
        let t = support::tested(ARCEUS).unwrap();
        assert!(!t.base, "Arceus needs its update");
        let f = Files::from_check(ARCEUS, 0, None, None);
        assert_eq!(f.word(), "needs_update");
        let (_, v) = t.update.unwrap();
        assert!(f.headline().contains(&format!("update {v}")) && f.headline().contains("haven't added"), "{}", f.headline());
        assert!(f.steps()[0].starts_with(&format!("Dump update {v} from your Switch")), "{:?}", f.steps());
        assert_eq!(f.badge(), "Needs its update");
    }

    #[test]
    fn an_unsupported_update_names_both_versions() {
        let t = support::tested(ARCEUS).unwrap();
        let (good, v) = t.update.unwrap();
        let f = Files::from_check(ARCEUS, good + 0x10000, None, Some("9.9.9"));
        assert_eq!(f.word(), "wrong_update");
        let h = f.headline();
        assert!(h.contains(&format!("supports update {v}")) && h.contains("yours is update 9.9.9"), "{h}");
        assert!(f.steps().iter().any(|s| s.contains(&format!("add update {v} instead"))), "{:?}", f.steps());
        assert!(f.steps().iter().any(|s| s.starts_with("Or wait")));
        assert!(f.asks_discord());
    }

    #[test]
    fn another_build_of_the_right_version() {
        let Some(t) = support::TESTED.iter().find(|t| !t.builds.is_empty() && support::is_supported(t.title_id)) else { return };
        let (v, _) = t.builds[0];
        let f = Files::from_check(t.title_id, v, Some("00000000000000000000"), None);
        assert_eq!(f.word(), "wrong_build", "{f:?}");
        assert!(f.headline().contains("isn't the release"));
        let (_, b) = t.builds[0];
        assert!(Files::from_check(t.title_id, v, Some(b), None).ready());
    }

    #[test]
    fn an_unsupported_game_points_to_game_requests() {
        let f = Files::from_check(0x0100_dead_beef_0000, 0, None, None);
        assert_eq!(f.word(), "not_supported");
        assert_eq!(f.badge(), "Not supported yet");
        assert!(f.headline().contains("0100DEADBEEF0000") && f.headline().contains("isn't supported by Homeport yet"));
        assert!(f.steps()[0].contains("#game-requests"));
        assert!(f.asks_discord());
    }

    #[test]
    fn wrong_files_say_which_file_and_what_it_is() {
        let f = Files::GameIsUpdate { file: "Game [UPD].nsp".into() };
        assert_eq!(f.headline(), "Game [UPD].nsp is an update, not the game itself.");
        assert!(f.steps()[0].contains("base game"));
        assert_eq!(f.badge(), "Wrong file picked");
        let f = Files::GameIsDlc { file: "x.nsp".into() };
        assert!(f.headline().contains("is DLC"));
        let f = Files::UpdateForOtherGame { file: "u.nsp".into(), game: SHIELD, other: ARCEUS };
        assert!(f.headline().contains("01001F5010DFA000") && f.steps()[0].contains("Remove it"));
        let f = Files::ExtraIsGame { file: "g.nsp".into() };
        assert!(f.headline().contains("is a game, not an update"));
        assert!(!f.ready() && !f.about_keys());
    }

    #[test]
    fn old_keys_are_the_keys_line() {
        let f = Files::KeysTooOld { file: "g.nsp".into(), need: Some(0x12), have: Some(0x10) };
        assert!(f.about_keys());
        assert!(f.headline().contains("0x12") && f.headline().contains("0x10"), "{}", f.headline());
        assert!(f.steps()[0].contains("Lockpick_RCM"));
        assert!(Files::NoTitleKey { file: "g.nsp".into() }.steps()[0].contains("title.keys"));
        assert_eq!(missing_generation("key_area_key_application_11"), Some(0x11));
        assert_eq!(missing_generation("header_key"), None);
    }

    #[test]
    fn the_answer_line_reads_back() {
        let a = Answer {
            files: Files::from_check(ARCEUS, 0, None, None),
            space: Some(Space { need: 30 << 30, free: 10 << 30, drive: "drive D:".into() }),
            folder: vec![Folder::FileLimit { biggest: 13 << 30 }, Folder::Network],
            base_release_differs: false,
            damaged: None,
        };
        let out = format!("Update v0 found.\n{}\n", a.line());
        assert_eq!(Answer::read(&out), Some(a.clone()));
        assert!(!a.space.unwrap().fits());
        assert_eq!(Answer::read("Setup check: {nonsense"), None);
        // An older swrc's answer, without the later fields.
        let old = r#"Setup check: {"files":{"word":"missing","file":"a.nsp"}}"#;
        assert_eq!(Answer::read(old).unwrap().folder, Vec::new());
    }

    #[test]
    fn folder_problems_block_only_when_prepare_would_stop() {
        assert_eq!(Folder::NotWritable { why: "access denied".into() }.mark(), Mark::Block);
        let f = Folder::FileLimit { biggest: 13 << 30 };
        assert_eq!(f.mark(), Mark::Block);
        assert!(f.headline().contains("13.0 GB") && f.steps()[0].contains("exFAT"), "{}", f.headline());
        assert_eq!(Folder::Network.mark(), Mark::Warn);
        assert_eq!(Folder::LongPath { length: 240 }.mark(), Mark::Warn);
        assert!(Folder::NotWritable { why: "x".into() }.steps()[1].contains("Controlled folder access"));
    }

    #[test]
    fn nothing_says_homeport_failed() {
        let all = [
            Files::from_check(ARCEUS, 0, None, None),
            Files::from_check(ARCEUS, 0x7fff0000, None, None),
            Files::from_check(0x0100_dead_beef_0000, 0, None, None),
            Files::GameIsUpdate { file: "a".into() },
            Files::NotADump { file: "a".into() },
            Files::Missing { file: "a".into() },
            Files::StillCopying { file: "a".into() },
            Files::BadKeys { why: "no header_key".into() },
        ];
        for f in all {
            let text = format!("{} {}", f.headline(), f.steps().join(" ")).to_lowercase();
            assert!(!text.contains("failed") && !text.contains("error"), "{text}");
        }
    }
}
