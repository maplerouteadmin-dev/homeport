//! What Play starts in a title of several programs (Kingdom Hearts HD
//! 1.5+2.5 ReMIX): its first program, the collection's menu (the default),
//! or one of its games directly. Prepare puts program N in programs/<N>/ of
//! the game's folder; `swrc run` with that program's module and RomFS
//! starts it, and finds program 0's folder (whose RomFS the games read
//! from too) above it. A game going back to the menu starts the menu as
//! usual. The choice is kept in `start.json` in the game's folder (kept
//! when the game is prepared again).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub const FILE: &str = "start.json";

/// The programs Play can start, by title: (index, name). Program 0 is the
/// collection's menu. Kingdom Hearts' Theater (program 5: 358/2 Days and
/// Re:coded) is left out: it plays the movies the menu picks for it.
const NAMES: &[(u64, &[(u32, &str)])] = &[(
    0x010090c022978000,
    &[
        (0, "The collection's menu"),
        (1, "Kingdom Hearts Final Mix"),
        (2, "Kingdom Hearts Re:Chain of Memories"),
        (3, "Kingdom Hearts II Final Mix"),
        (4, "Kingdom Hearts Birth by Sleep Final Mix"),
    ],
)];

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub index: u32,
    pub label: String,
    pub hint: String,
    /// Whether it's prepared (a game left out of Prepare can't start).
    pub ready: bool,
    /// What Play starts now.
    pub now: bool,
}

fn names(folder: &Path) -> &'static [(u32, &'static str)] {
    let tid = crate::games::title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok());
    match tid {
        Some(t) if crate::games::programs(t) > 1 => NAMES.iter().find(|(id, _)| *id == t).map_or(&[], |(_, n)| *n),
        _ => &[],
    }
}

/// Program `index`'s folder (program 0's is the game's own).
fn dir(folder: &Path, index: u32) -> PathBuf {
    if index == 0 { folder.to_path_buf() } else { folder.join("programs").join(index.to_string()) }
}

/// Program `index`'s module and RomFS.
pub fn paths(folder: &Path, index: u32) -> (PathBuf, PathBuf) {
    let d = dir(folder, index);
    (d.join("recomp").join(crate::module_file_name()), d.join("romfs.bin"))
}

fn ready(folder: &Path, index: u32) -> bool {
    let (module, romfs) = paths(folder, index);
    module.is_file() && (index == 0 || romfs.is_file())
}

/// The program chosen in start.json (0 when none is, or it can't be read).
fn stored(folder: &Path) -> u32 {
    let Ok(text) = std::fs::read_to_string(folder.join(FILE)) else { return 0 };
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    v.get("program").and_then(|p| p.as_u64()).and_then(|p| u32::try_from(p).ok()).unwrap_or(0)
}

/// The program Play starts: the chosen one while it's one of the title's
/// games and prepared, else 0 (the menu, as before there was a choice).
pub fn chosen(folder: &Path) -> u32 {
    let p = stored(folder);
    if p != 0 && names(folder).iter().any(|(i, _)| *i == p) && ready(folder, p) { p } else { 0 }
}

/// `args` (games::play_args) for the collection's menu, whatever is chosen:
/// for a `swrc` from before Start with (runtimes::pick).
pub fn menu_args(folder: &Path, args: &[OsString]) -> Vec<OsString> {
    let (chosen, menu) = (paths(folder, chosen(folder)), paths(folder, 0));
    args.iter()
        .map(|a| match a {
            a if *a == chosen.0 => menu.0.clone().into(),
            a if *a == chosen.1 => menu.1.clone().into(),
            a => a.clone(),
        })
        .collect()
}

/// The choices for the game in `folder`: empty for a game of one program
/// (most), or when none of its games can start without the menu.
pub fn choices(folder: &Path) -> Vec<Choice> {
    let names = names(folder);
    if !names.iter().any(|(i, _)| *i != 0 && ready(folder, *i)) {
        return Vec::new();
    }
    let now = chosen(folder);
    names
        .iter()
        .map(|(index, name)| {
            let ready = ready(folder, *index);
            let hint = match (*index, ready) {
                (0, _) => "Choose a game there; each goes back to it when you quit to its title screen's menu.".to_owned(),
                (_, true) => "Starts this game directly, without the collection's menu first.".to_owned(),
                (_, false) => "Not prepared: Prepare the game again.".to_owned(),
            };
            Choice { index: *index, label: name.to_string(), hint, ready, now: *index == now }
        })
        .collect()
}

/// The chosen program's name (None for a game of one program).
pub fn chosen_name(folder: &Path) -> Option<String> {
    choices(folder).into_iter().find(|c| c.now).map(|c| c.label)
}

/// From the next start on, Play starts program `index` (0: the menu).
pub fn choose(folder: &Path, index: u32) -> Result<(), String> {
    let path = folder.join(FILE);
    if index == 0 {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't keep the choice: {e}")),
            _ => Ok(()),
        };
    }
    if !names(folder).iter().any(|(i, _)| *i == index) || !ready(folder, index) {
        return Err("That game isn't prepared: Prepare the game again.".into());
    }
    let text = serde_json::json!({ "program": index }).to_string();
    swrc_profiles::write_atomic(&path, text.as_bytes()).map_err(|e| format!("Couldn't keep the choice: {e}"))
}

/// The words said once the choice is made.
pub fn said(folder: &Path, index: u32) -> String {
    match choices(folder).into_iter().find(|c| c.index == index) {
        Some(c) if index != 0 => format!("Play now starts {} directly.", c.label),
        _ => "Play now starts the collection's menu.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(name: &str, tid: &str) -> PathBuf {
        let g = std::env::temp_dir().join(format!("hp_start_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        std::fs::create_dir_all(g.join("recomp")).unwrap();
        std::fs::write(g.join("meta.json"), format!(r#"{{"title_id":"{tid}"}}"#)).unwrap();
        std::fs::write(paths(&g, 0).0, b"x").unwrap();
        std::fs::write(g.join("romfs.bin"), b"x").unwrap();
        g
    }

    fn program(g: &Path, index: u32) {
        let (module, romfs) = paths(g, index);
        std::fs::create_dir_all(module.parent().unwrap()).unwrap();
        std::fs::write(module, b"x").unwrap();
        std::fs::write(romfs, b"x").unwrap();
    }

    #[test]
    fn one_program_games_have_no_choice() {
        let g = game("one", "01006f8002326000");
        assert!(choices(&g).is_empty());
        assert_eq!(chosen(&g), 0);
        assert!(choose(&g, 1).is_err());
        assert_eq!(chosen_name(&g), None);
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn kingdom_hearts_starts_the_menu_unless_told_otherwise() {
        let g = game("kh", "010090c022978000");
        // Only the menu prepared: nothing to choose.
        assert!(choices(&g).is_empty());
        program(&g, 1);
        program(&g, 3);
        program(&g, 5);
        let c = choices(&g);
        assert_eq!(c.iter().map(|c| c.index).collect::<Vec<_>>(), [0, 1, 2, 3, 4], "the Theater isn't offered");
        assert!(c[0].now && c[1].ready && !c[2].ready && c[3].ready);
        assert_eq!(chosen(&g), 0);
        // Not prepared, or not one of its games: refused.
        assert!(choose(&g, 2).is_err() && choose(&g, 5).is_err() && choose(&g, 9).is_err());
        choose(&g, 3).unwrap();
        assert_eq!(chosen(&g), 3);
        assert_eq!(chosen_name(&g).as_deref(), Some("Kingdom Hearts II Final Mix"));
        assert!(said(&g, 3).contains("II Final Mix directly"));
        // Its build deleted: the menu again (the choice is kept for later).
        std::fs::remove_file(paths(&g, 3).0).unwrap();
        assert_eq!(chosen(&g), 0);
        program(&g, 3);
        assert_eq!(chosen(&g), 3);
        // For a swrc from before Start with: the menu, the rest as it was.
        let run = |p: u32| -> Vec<OsString> { ["run".into(), "--module".into(), paths(&g, p).0.into(), "--romfs".into(), paths(&g, p).1.into(), "--saves".into(), g.join("save").into()].into() };
        assert_eq!(menu_args(&g, &run(3)), run(0));
        assert_eq!(menu_args(&g, &run(0)), run(0));
        choose(&g, 0).unwrap();
        assert!(!g.join(FILE).exists() && chosen(&g) == 0);
        choose(&g, 0).unwrap();
        // An unreadable file: the menu.
        std::fs::write(g.join(FILE), b"{oops").unwrap();
        assert_eq!(chosen(&g), 0);
        let _ = std::fs::remove_dir_all(&g);
    }
}
