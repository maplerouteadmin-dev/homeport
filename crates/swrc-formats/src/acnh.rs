//! Animal Crossing: New Horizons saves: who lives on the island.
//!
//! The game links each resident to the console account (user id) that made
//! them. A save brought from a Switch or another emulator only plays as
//! that island's residents when the player's account has the same id;
//! otherwise the game starts someone new (Nook Inc.'s desk, a new name),
//! which looks like a brand-new island. `residents` reads the ids, so the
//! player can play as them.
//!
//! main.dat is encrypted with AES-128-CTR; the key and counter come from
//! the 0x200 bytes at 0x100 in mainHeader.dat, run through the game's
//! random number generator (sead::Random, a xorshift128). The residents'
//! table is eight 0x48-byte entries: the account id (16 bytes), then the
//! resident's id: island id (4), island name (20, then 4 more), player id
//! (4), player name (22 + 2). Its place may move between versions, so it is
//! found by the island's name: the first 20 bytes of landname.dat (not
//! encrypted; its last 2 bytes needn't match the table's, as in an Eden save).

use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use std::path::Path;

/// The game's random number generator (sead::Random).
struct Sead([u32; 4]);

impl Sead {
    fn new(seed: u32) -> Sead {
        let mut s = [0u32; 4];
        let mut p = seed;
        for (i, v) in s.iter_mut().enumerate() {
            p = 0x6C07_8965u32.wrapping_mul(p ^ (p >> 30)).wrapping_add(i as u32 + 1);
            *v = p;
        }
        Sead(s)
    }

    fn next(&mut self) -> u32 {
        let a = self.0[0] ^ (self.0[0] << 11);
        let b = self.0[3];
        self.0 = [self.0[1], self.0[2], self.0[3], a ^ (a >> 8) ^ b ^ (b >> 19)];
        self.0[3]
    }
}

/// A key or counter from the header's words.
fn param(words: &[u32; 128], i: usize) -> [u8; 16] {
    let mut r = Sead::new(words[(words[i] & 0x7F) as usize]);
    let skip = (words[(words[i + 1] & 0x7F) as usize] & 0xF) + 1;
    // (64-bit draws: two each.)
    for _ in 0..skip * 2 {
        r.next();
    }
    let mut out = [0u8; 16];
    for b in &mut out {
        *b = (r.next() >> 24) as u8;
    }
    out
}

/// Decrypts (or encrypts: CTR is the same both ways) a save file with its
/// header file. None: the header is too short.
pub fn crypt(header: &[u8], data: &mut [u8]) -> Option<()> {
    let raw = header.get(0x100..0x300)?;
    let mut words = [0u32; 128];
    for (w, c) in words.iter_mut().zip(raw.chunks_exact(4)) {
        *w = u32::from_le_bytes(c.try_into().unwrap());
    }
    let aes = Aes128::new(GenericArray::from_slice(&param(&words, 0)));
    let mut counter = u128::from_be_bytes(param(&words, 2));
    for chunk in data.chunks_mut(16) {
        let mut block = counter.to_be_bytes();
        aes.encrypt_block(GenericArray::from_mut_slice(&mut block));
        for (d, s) in chunk.iter_mut().zip(block) {
            *d ^= s;
        }
        counter = counter.wrapping_add(1);
    }
    Some(())
}

/// One resident: the account id the game links them to, and their name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resident {
    pub account: [u8; 16],
    pub name: String,
}

const ENTRY: usize = 0x48;
const ENTRIES: usize = 8;

/// The residents in decrypted main.dat `main`, found by the island's name
/// as landname.dat holds it (its first 20 bytes).
pub fn residents_in(main: &[u8], land: &[u8]) -> Vec<Resident> {
    let land = &land[..land.len().min(20)];
    if land.len() < 2 || land.iter().all(|&b| b == 0) {
        return Vec::new();
    }
    let mut at = 0;
    while let Some(i) = main[at..].windows(land.len()).position(|w| w == land) {
        let hit = at + i;
        at = hit + 1;
        let Some(base) = hit.checked_sub(20) else { continue };
        if base + ENTRY * ENTRIES > main.len() {
            continue;
        }
        let island = &main[base + 16..base + 20];
        let mut found = Vec::new();
        let ok = (0..ENTRIES).all(|k| {
            let e = &main[base + k * ENTRY..base + (k + 1) * ENTRY];
            let account: [u8; 16] = e[..16].try_into().unwrap();
            if account == [0; 16] {
                // An empty place: no resident at all.
                return e[16..20] == [0; 4];
            }
            if e[16..20] != *island || e[20..20 + land.len()] != *land {
                return false;
            }
            let name: Vec<u16> = e[48..70].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
            found.push(Resident { account, name: String::from_utf16_lossy(&name) });
            true
        });
        if ok && !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// The residents of the island saved in folder `dir` (main.dat,
/// mainHeader.dat, landname.dat). Empty when it isn't such a save or they
/// can't be read.
pub fn residents(dir: &Path) -> Vec<Resident> {
    let (Ok(header), Ok(mut main), Ok(land)) =
        (std::fs::read(dir.join("mainHeader.dat")), std::fs::read(dir.join("main.dat")), std::fs::read(dir.join("landname.dat")))
    else {
        return Vec::new();
    };
    if crypt(&header, &mut main).is_none() {
        return Vec::new();
    }
    residents_in(&main, &land)
}

/// For tests elsewhere: an island save's files (mainHeader.dat, main.dat,
/// landname.dat) with these residents (account id, name).
#[doc(hidden)]
pub fn test_island(residents: &[([u8; 16], &str)]) -> [(&'static str, Vec<u8>); 3] {
    let utf16 = |s: &str, n: usize| {
        let mut v: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        v.resize(n, 0);
        v
    };
    let mut land = utf16("Testisle", 20);
    land.extend([2, 0]);
    // As in an Eden save: landname.dat's last byte differs from main.dat's.
    let mut land_file = land.clone();
    land_file[21] = 1;
    let at = 0x6c0;
    let mut main = vec![0u8; at + 0x1000];
    // The island's name elsewhere too, as in the real file.
    main[0x40..0x40 + 22].copy_from_slice(&land);
    for (k, (acc, name)) in residents.iter().enumerate() {
        let e = &mut main[at + k * ENTRY..at + (k + 1) * ENTRY];
        e[..16].copy_from_slice(acc);
        e[16..20].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        e[20..42].copy_from_slice(&land);
        e[44..48].copy_from_slice(&(0x100 + k as u32).to_le_bytes());
        e[48..70].copy_from_slice(&utf16(name, 22));
    }
    for k in residents.len()..ENTRIES {
        main[at + k * ENTRY + 40] = 2;
    }
    let mut h = vec![0u8; 0x300];
    for i in 0..128u32 {
        let w = i.wrapping_mul(0x9E37_79B9).wrapping_add(7);
        h[0x100 + i as usize * 4..][..4].copy_from_slice(&w.to_le_bytes());
    }
    crypt(&h, &mut main).unwrap();
    [("mainHeader.dat", h), ("main.dat", main), ("landname.dat", land_file)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_counter_as_the_game_makes_them() {
        // Worked out separately (a script of the same algorithm) from these
        // header words; with it, a real 3.0.3 save decrypts.
        let mut words = [0u32; 128];
        for (i, w) in words.iter_mut().enumerate() {
            *w = (i as u32).wrapping_mul(0x9E37_79B9).wrapping_add(7);
        }
        let hex = |b: [u8; 16]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(param(&words, 0)), "3dbb189fcaaa7809c0a4218378f5eb0c");
        assert_eq!(hex(param(&words, 2)), "479d63af58c720f48a6a16cb31637edc");
    }

    #[test]
    fn finds_the_residents_and_their_accounts() {
        let a = *b"eden-user-uuid-1";
        let b = [0x11u8; 16];
        let dir = std::env::temp_dir().join(format!("swrc_acnh_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in test_island(&[(a, "Ana"), (b, "Bo")]) {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        assert_eq!(residents(&dir), vec![Resident { account: a, name: "Ana".into() }, Resident { account: b, name: "Bo".into() }]);
        // Not an island save, or not all of it: nothing.
        std::fs::remove_file(dir.join("landname.dat")).unwrap();
        assert!(residents(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
        assert!(residents(&dir).is_empty());
    }
}

#[cfg(test)]
mod real {
    /// `ACNH_SAVE=<folder with main.dat> cargo test -p swrc-formats real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_a_real_save() {
        let dir = std::env::var_os("ACNH_SAVE").expect("ACNH_SAVE");
        let r = super::residents(std::path::Path::new(&dir));
        assert!(!r.is_empty());
        for p in r {
            println!("resident account {}", p.account.iter().map(|b| format!("{b:02x}")).collect::<String>());
        }
    }
}
