//! When an update changes how a game is converted (a fix in its recompiled
//! code, a new hook site, a change in its games/<id>.recomp.toml), a copy
//! prepared before keeps the old code until it is prepared again. Each such
//! change bumps the game's conversion version here by hand, with a few words
//! on what Prepare again brings; Prepare writes the version it converted
//! with in the game's folder (`STAMP`), and Homeport shows a calm note on a
//! prepared game whose stamp is older. It never stops Play.
//!
//! A game prepared before the stamp existed counts as 0, and a game not in
//! the table is at 0: only games bumped here get the note.
//!
//! To bump a game: add a line with its title id, the next number (1 for its
//! first), the release, and the words (Homeport puts them in the player's
//! language: add them to every lang/*.json of swrc-gui).

use std::path::Path;

/// One change in how a game is converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    /// The game's title id (16 hex digits, lower case).
    pub title_id: &'static str,
    /// Its conversion version from then on (1, 2, ... in order).
    pub version: u32,
    /// The Homeport release that brought it.
    pub since: &'static str,
    /// What Prepare again gets the player, to follow "press Prepare again
    /// to get ...".
    pub what: &'static str,
}

/// Every change, oldest first.
pub const CHANGES: &[Change] = &[
    Change { title_id: "01007ef00011e000", version: 1, since: "0.4.22", what: "a faster mouse camera" },
    Change { title_id: "01007330027ee000", version: 1, since: "0.4.22", what: "the opening movie" },
    Change { title_id: "0100a9400c9c2000", version: 1, since: "0.4.26", what: "a fix for a possible crash" },
];

/// The file in a prepared game's folder: the conversion version it was
/// prepared with.
pub const STAMP: &str = "homeport_conversion.txt";

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The game's conversion version now (0: never changed).
pub fn current(title_id: &str) -> u32 {
    CHANGES.iter().filter(|c| same(c.title_id, title_id)).map(|c| c.version).max().unwrap_or(0)
}

/// The version the game in `folder` was prepared with (0: no stamp, from
/// before stamps, or one that can't be read).
pub fn stamped(folder: &Path) -> u32 {
    std::fs::read_to_string(folder.join(STAMP)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// Written by Prepare when it has finished.
pub fn stamp(folder: &Path, title_id: &str) -> std::io::Result<()> {
    std::fs::write(folder.join(STAMP), format!("{}\n", current(title_id)))
}

/// What Prepare again would bring the game in `folder` (prepared with an
/// older conversion): the changes since its stamp, oldest first. Empty when
/// it is up to date.
pub fn missing(folder: &Path, title_id: &str) -> Vec<&'static Change> {
    let had = stamped(folder);
    CHANGES.iter().filter(|c| same(c.title_id, title_id) && c.version > had).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("swrc_conversion_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_table_is_in_order() {
        for (i, c) in CHANGES.iter().enumerate() {
            assert!(c.title_id.len() == 16 && c.title_id.chars().all(|x| x.is_ascii_hexdigit() && !x.is_ascii_uppercase()), "{c:?}");
            assert!(crate::support::is_supported(u64::from_str_radix(c.title_id, 16).unwrap()), "{c:?} is not a supported game");
            let before = CHANGES[..i].iter().filter(|b| b.title_id == c.title_id).map(|b| b.version).max().unwrap_or(0);
            assert_eq!(c.version, before + 1, "{c:?}: one more than the last");
            assert!(!c.what.trim().is_empty() && !c.what.ends_with('.'), "{c:?}");
        }
    }

    #[test]
    fn games_prepared_before_get_the_note_only_when_bumped() {
        let d = temp("old");
        // Breath of the Wild, prepared before stamps: the note.
        let botw = "01007ef00011e000";
        assert_eq!(current(botw), 1);
        assert_eq!(missing(&d, botw).iter().map(|c| c.what).collect::<Vec<_>>(), ["a faster mouse camera"]);
        // A game never bumped: nothing.
        assert!(missing(&d, "01006f8002326000").is_empty());
        assert_eq!(current("01006f8002326000"), 0);
        // Prepared again: up to date.
        stamp(&d, botw).unwrap();
        assert_eq!(stamped(&d), 1);
        assert!(missing(&d, botw).is_empty());
        // Upper case and spaces in an id read the same.
        assert!(missing(&d, " 01007EF00011E000 ").is_empty());
        // A stamp that can't be read counts as 0.
        std::fs::write(d.join(STAMP), "junk").unwrap();
        assert_eq!(stamped(&d), 0);
        assert_eq!(missing(&d, botw).len(), 1);
        // Ultra Street Fighter II too.
        assert_eq!(missing(&d, "01007330027ee000").iter().map(|c| c.what).collect::<Vec<_>>(), ["the opening movie"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
