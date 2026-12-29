//! Which version of Prepare's shader step a game's shader cache has.
//!
//! `swrc shaders` (Prepare's shader step) writes `prepared.stamp` in the
//! shader cache when it's done: the step's version for that game. When a
//! newer Homeport finds more of a game's shaders, or builds its pipelines
//! ahead (`swrc prebuild`), that game's number here goes up. Homeport then
//! runs just the shader step again before the next play (a minute or two),
//! not the whole Prepare: a game prepared earlier gets the smoother first
//! play too.

use std::path::Path;

/// The stamp's file in a shader cache.
pub const STAMP: &str = "prepared.stamp";

/// The shader step's version for each game whose step changed (title id,
/// version). Games not listed are at 0: a cache from any Prepare is fine.
const VERSIONS: &[(u64, u32)] = &[
    // 0.4.1: Kirby and the Forgotten Land's shaders (.bfsha, .cmp,
    // main.elf), Echoes of Wisdom's, Arceus's, Link's Awakening's and more
    // of Animal Crossing's (lists of those they use); the variants the
    // warm-up list's pipelines need; the pipelines built ahead for the
    // games in swrc's PREBUILD_TITLES.
    (0x0100_4d30_0c5a_e000, 1), // Kirby and the Forgotten Land
    (0x0100_8cf0_1baa_c000, 1), // The Legend of Zelda: Echoes of Wisdom
    (0x0100_1f50_10df_a000, 1), // Pokémon Legends: Arceus
    (0x0100_6bb0_0c6f_0000, 1), // The Legend of Zelda: Link's Awakening
    // 0.4.4: Animal Crossing's 0x848 shader archives and programs alike,
    // Sword and Shield's packs, 3D World's agl shaders (SARCs in SARCs).
    (0x0100_6f80_0232_6000, 2), // Animal Crossing: New Horizons
    (0x0100_2860_0ebd_a000, 2), // Super Mario 3D World + Bowser's Fury (0.4.4: agl's, a list)
    (0x0100_0000_0001_0000, 1), // Super Mario Odyssey
    (0x0100_7ef0_0011_e000, 1), // Zelda: Breath of the Wild (0.4.4: agl's)
    (0x0100_8db0_08c2_c000, 1), // Pokémon Shield
    (0x0100_abf0_0896_8000, 1), // Pokémon Sword
    // 0.4.5: Mario Kart 8 Deluxe's .sarc, models and effects (a list).
    (0x0100_1520_0002_2000, 1), // Mario Kart 8 Deluxe
    // 0.4.9: Tomodachi Life's ground indexed non-uniformly (new keys), its
    // face paint editor's compute shaders (bare in main.elf) and their
    // pipelines built ahead (prebuild --computes).
    // After 0.4.9 (2): on Linux its compute shaders translated without expression folding
    // (new keys; the face paint editor's GPU time on a Steam Deck 12 -> 4 ms a frame).
    (0x0100_51f0_207b_2000, 2), // Tomodachi Life: Living the Dream
    // 0.4.11: Mario Tennis Aces' model and effect archives (NARC), and the
    // variant each program is drawn with.
    // 0.4.18 (2): its unsigned float target variants translated again (new
    // keys: values too big kept finite, the black boxes on a Steam Deck).
    (0x0100_bde0_0862_a000, 2), // Mario Tennis Aces
    // 0.4.11: Mario Golf: Super Rush's 0x850-byte control sections trimmed
    // (new keys for a few programs), its pipelines list carried over.
    (0x0100_c9c0_0e25_c000, 1), // Mario Golf: Super Rush
    // 0.4.11: Skyward Sword HD's shaders (its Shaders folder: Prepare found
    // none before) and the pipelines of its opening built ahead.
    (0x0100_2da0_1348_4000, 1), // The Legend of Zelda: Skyward Sword HD
    // 0.4.11: Super Mario Bros. Wonder's shaders (zstd streams, its layouts
    // and its executable: Prepare found none before) and the pipelines of
    // its first course built ahead.
    (0x0100_1510_0b51_4000, 1), // Super Mario Bros. Wonder
    // 0.4.13: Metroid Dread's, Civilization VII's and Unicorn Overlord's
    // shaders (kept bare with long control sections, in .bshdat files, one
    // .bs file and the executable: Prepare found none before).
    (0x0100_9380_1237_c000, 1), // Metroid Dread
    (0x0100_c360_1518_c000, 1), // Sid Meier's Civilization VII
    (0x0100_6940_1adb_8000, 1), // Unicorn Overlord
];

const TOMODACHI_LIFE: u64 = 0x0100_51f0_207b_2000;

/// The shader step's version for `title`.
pub fn wanted(title: u64) -> u32 {
    // Tomodachi Life's step 2 (unfolded compute shaders) is Linux's only:
    // elsewhere its translations are 0.4.9's and step 1 stays.
    if title == TOMODACHI_LIFE && !cfg!(target_os = "linux") {
        return 1;
    }
    VERSIONS.iter().find(|(t, _)| *t == title).map_or(0, |(_, v)| *v)
}

/// The version in `cache`'s stamp (0: none, an older Prepare's).
pub fn stamped(cache: &Path) -> u32 {
    std::fs::read_to_string(cache.join(STAMP)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// How often the step was tried without anything to show for it, and how
/// often it may be.
const FAILURES: &str = "prepared.failed";
const TRIES: u32 = 3;

/// Notes in `cache` that the shader step for `title` could do none of its
/// work. It's tried again before the next play, up to TRIES times in all.
pub fn failed(cache: &Path, title: u64) -> std::io::Result<()> {
    let file = cache.join(FAILURES);
    let n = std::fs::read_to_string(&file).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0u32) + 1;
    if n >= TRIES {
        return stamp(cache, title);
    }
    std::fs::create_dir_all(cache)?;
    crate::write_atomic(&file, format!("{n}\n").as_bytes())
}

/// Notes in `cache` that the shader step for `title` is done.
pub fn stamp(cache: &Path, title: u64) -> std::io::Result<()> {
    std::fs::create_dir_all(cache)?;
    let _ = std::fs::remove_file(cache.join(FAILURES));
    crate::write_atomic(&cache.join(STAMP), format!("{}\n", wanted(title)).as_bytes())
}

/// Whether the game prepared in `folder` (title id `title`) needs its
/// shader step run again: its cache is from an older step.
pub fn outdated(folder: &Path, title: u64) -> bool {
    stamped(&folder.join("shader_cache")) < wanted(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tomodachi_redoes_its_step_only_where_its_shaders_changed() {
        assert_eq!(wanted(TOMODACHI_LIFE), if cfg!(target_os = "linux") { 2 } else { 1 });
    }

    #[test]
    fn an_old_cache_is_outdated_until_stamped() {
        let dir = std::env::temp_dir().join(format!("swrc-shaderprep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let kirby = 0x0100_4d30_0c5a_e000;
        let other = 0x0100_0000_0000_0001;
        assert!(outdated(&dir, kirby));
        assert!(!outdated(&dir, other));
        stamp(&dir.join("shader_cache"), kirby).unwrap();
        assert!(!outdated(&dir, kirby));
        // Nothing worked: again, three times in all; a success starts over.
        let cache = dir.join("shader_cache");
        std::fs::remove_file(cache.join(STAMP)).unwrap();
        failed(&cache, kirby).unwrap();
        failed(&cache, kirby).unwrap();
        assert!(outdated(&dir, kirby));
        failed(&cache, kirby).unwrap();
        assert!(!outdated(&dir, kirby) && !cache.join(FAILURES).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
