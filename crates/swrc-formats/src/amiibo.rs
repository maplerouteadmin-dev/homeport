//! amiibo figure and card dumps: the 540 bytes of an NTAG215 tag, as players
//! dump them from their own amiibo (and as other emulators read them).
//!
//! A dump comes in one of two forms:
//! - **encrypted** (the tag as it is, "tag layout"): the figure's serial
//!   number (UID) and model info (which character it is) are plain; its
//!   settings, owner and the game's save data on it (the application area)
//!   are encrypted with keys every console shares. Players dump those keys
//!   from their own console as `key_retail.bin`; Homeport never includes or
//!   downloads them.
//! - **decrypted** (amiitool's "internal layout", as `amiitool -d` writes
//!   it): the same data in another order, nothing encrypted.
//!
//! The encryption is amiitool's scheme (socram8888/amiitool, also used by
//! yuzu and its forks): keys from an HMAC-SHA256 counter-mode generator
//! seeded with the tag's write counter, UID and salt; AES-128-CTR over the
//! settings..application area; two HMAC-SHA256 signatures.

use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use sha2::{Digest, Sha256};
use std::path::Path;

/// An NTAG215 dump: 135 pages of 4 bytes.
pub const DUMP_SIZE: usize = 540;
/// Dumps without the last two pages (password and its acknowledge) exist
/// too: they are read with those pages zero.
pub const MIN_DUMP_SIZE: usize = 532;
/// Dumps with 32 more bytes after the tag (some readers add a signature
/// page block): the first 540 are the tag.
pub const SIGNED_DUMP_SIZE: usize = 572;
/// Larger files are taken only when what follows the tag is padding.
const MAX_PADDED_SIZE: usize = 4096;
/// key_retail.bin: the "unfixed infos" key then the "locked secret" key.
pub const KEYS_SIZE: usize = 160;
/// The game's save data on the figure.
pub const APP_AREA_SIZE: usize = 0xD8;

/// Where things are in the decrypted (internal) layout.
pub mod at {
    pub const DATA_HMAC: usize = 0x08;
    pub const WRITE_COUNTER: usize = 0x29;
    pub const VERSION: usize = 0x2B;
    pub const SETTINGS: usize = 0x2C;
    pub const COUNTRY: usize = 0x2D;
    pub const INIT_DATE: usize = 0x30;
    pub const WRITE_DATE: usize = 0x32;
    pub const NAME: usize = 0x38;
    pub const OWNER_MII: usize = 0x4C;
    pub const APP_ID: usize = 0xAC;
    pub const APP_WRITE_COUNTER: usize = 0xB4;
    pub const ACCESS_ID: usize = 0xB6;
    pub const APP_ID_BYTE: usize = 0xBA;
    pub const UNKNOWN: usize = 0xBB;
    pub const UNKNOWN2: usize = 0xC4;
    pub const REGISTER_CRC: usize = 0xD8;
    pub const APP_AREA: usize = 0xDC;
    pub const TAG_HMAC: usize = 0x1B4;
    pub const UID: usize = 0x1D4;
    pub const MODEL: usize = 0x1DC;
    pub const SALT: usize = 0x1E8;
    pub const DYNAMIC_LOCK: usize = 0x208;
}

/// Settings flags (the byte at `at::SETTINGS`).
pub const FLAG_REGISTERED: u8 = 0x10;
pub const FLAG_APP_AREA: u8 = 0x20;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AmiiboError {
    #[error("this file isn't an amiibo dump (it should be 540 bytes, from an NTAG215 amiibo)")]
    NotAnAmiibo,
    #[error("this file isn't an amiibo dump Homeport knows ({0} bytes; amiibo dumps are 532, 540 or 572 bytes)")]
    UnknownSize(usize),
    #[error("this .nfc file isn't from an NTAG215 amiibo, or some of its pages weren't read")]
    NfcNotAmiibo,
    #[error("key_retail.bin isn't the amiibo key file (it should be 160 bytes, \"unfixed infos\" then \"locked secret\")")]
    BadKeys,
    #[error("the amiibo's data doesn't open with this key_retail.bin (the keys don't match, or the dump is damaged)")]
    KeysDontMatch,
}

/// The form a dump file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Encrypted,
    Decrypted,
}

/// One of the two keys in key_retail.bin.
#[derive(Clone)]
pub struct MasterKey {
    hmac_key: [u8; 16],
    type_string: [u8; 14],
    magic_len: usize,
    magic: [u8; 16],
    xor_pad: [u8; 32],
}

impl MasterKey {
    fn parse(b: &[u8]) -> Option<Self> {
        let magic_len = b[31] as usize;
        (magic_len <= 16).then(|| Self {
            hmac_key: b[0..16].try_into().unwrap(),
            type_string: b[16..30].try_into().unwrap(),
            magic_len,
            magic: b[32..48].try_into().unwrap(),
            xor_pad: b[48..80].try_into().unwrap(),
        })
    }

    fn bytes(&self) -> Vec<u8> {
        let mut b = self.hmac_key.to_vec();
        b.extend(self.type_string);
        b.push(0);
        b.push(self.magic_len as u8);
        b.extend(self.magic);
        b.extend(self.xor_pad);
        b
    }
}

/// key_retail.bin (the player's own, from their console).
#[derive(Clone)]
pub struct RetailKeys {
    /// "unfixed infos": encrypts the data and signs it.
    data: MasterKey,
    /// "locked secret": signs the tag's fixed part.
    tag: MasterKey,
}

impl RetailKeys {
    pub fn parse(b: &[u8]) -> Result<Self, AmiiboError> {
        if b.len() != KEYS_SIZE || !b[16..].starts_with(b"unfixed infos") || !b[96..].starts_with(b"locked secret") {
            return Err(AmiiboError::BadKeys);
        }
        match (MasterKey::parse(&b[..80]), MasterKey::parse(&b[80..])) {
            (Some(data), Some(tag)) => Ok(Self { data, tag }),
            _ => Err(AmiiboError::BadKeys),
        }
    }
}

/// The tag layout's blocks in the internal layout: (internal, tag, length).
const BLOCKS: [(usize, usize, usize); 8] = [
    (0x000, 0x008, 0x008),
    (0x008, 0x080, 0x020),
    (0x028, 0x010, 0x024),
    (0x04C, 0x0A0, 0x168),
    (0x1B4, 0x034, 0x020),
    (0x1D4, 0x000, 0x008),
    (0x1DC, 0x054, 0x02C),
    (0x208, 0x208, 0x014),
];

pub fn tag_to_internal(tag: &[u8; DUMP_SIZE]) -> [u8; DUMP_SIZE] {
    let mut i = [0u8; DUMP_SIZE];
    for (a, b, n) in BLOCKS {
        i[a..a + n].copy_from_slice(&tag[b..b + n]);
    }
    i
}

pub fn internal_to_tag(internal: &[u8; DUMP_SIZE]) -> [u8; DUMP_SIZE] {
    let mut t = [0u8; DUMP_SIZE];
    for (a, b, n) in BLOCKS {
        t[b..b + n].copy_from_slice(&internal[a..a + n]);
    }
    t
}

/// Whether `t` (tag layout) has an amiibo's fixed values: the UID's check
/// bytes, the lock and capability bytes every NTAG215 amiibo has, and tag
/// type 2 in the model info.
pub fn looks_like_tag(t: &[u8; DUMP_SIZE]) -> bool {
    0x88 ^ t[0] ^ t[1] ^ t[2] == t[3]
        && t[4] ^ t[5] ^ t[6] ^ t[7] == t[8]
        && t[0x0A..0x0C] == [0x0F, 0xE0]
        && t[0x0C..0x10] == [0xF1, 0x10, 0xFF, 0xEE]
        && t[0x5B] == 0x02
}

/// Reads a dump file: its form and its bytes as the file has them (tag
/// layout for an encrypted dump, internal layout for a decrypted one).
pub fn read(bytes: &[u8]) -> Result<(Form, [u8; DUMP_SIZE]), AmiiboError> {
    let n = bytes.len();
    let padded = n > DUMP_SIZE && n <= MAX_PADDED_SIZE && bytes[DUMP_SIZE..].iter().all(|&b| b == 0 || b == 0xFF);
    if !(n == MIN_DUMP_SIZE || n == DUMP_SIZE || n == SIGNED_DUMP_SIZE || padded) {
        return Err(AmiiboError::UnknownSize(n));
    }
    let mut b = [0u8; DUMP_SIZE];
    let n = bytes.len().min(DUMP_SIZE);
    b[..n].copy_from_slice(&bytes[..n]);
    if looks_like_tag(&b) {
        Ok((Form::Encrypted, b))
    } else if looks_like_tag(&internal_to_tag(&b)) {
        Ok((Form::Decrypted, b))
    } else {
        Err(AmiiboError::NotAnAmiibo)
    }
}

/// A Flipper Zero `.nfc` file (text: "Device type: NTAG215", then
/// "Page N: xx xx xx xx" lines) to the dump's bytes (135 pages, 540 bytes).
/// Newer Flipper firmware writes "Device type: NTAG/Ultralight" and the
/// chip in "NTAG/Ultralight type: NTAG215".
pub fn from_flipper_nfc(text: &str) -> Result<Vec<u8>, AmiiboError> {
    let ntag215 = text.lines().any(|l| {
        let l = l.trim();
        (l.starts_with("Device type:") || l.starts_with("NTAG/Ultralight type:")) && l.contains("NTAG215")
    });
    if !text.lines().any(|l| l.trim().starts_with("Filetype: Flipper NFC device")) || !ntag215 {
        return Err(AmiiboError::NfcNotAmiibo);
    }
    let mut out = vec![0u8; DUMP_SIZE];
    let mut seen = [false; DUMP_SIZE / 4];
    for l in text.lines() {
        let Some(rest) = l.trim().strip_prefix("Page ") else { continue };
        let Some((n, bytes)) = rest.split_once(':') else { continue };
        let Ok(n) = n.trim().parse::<usize>() else { continue };
        if n >= seen.len() {
            continue;
        }
        let b: Vec<u8> = bytes.split_whitespace().map(|h| u8::from_str_radix(h, 16)).collect::<Result<_, _>>().map_err(|_| AmiiboError::NfcNotAmiibo)?;
        if b.len() != 4 {
            return Err(AmiiboError::NfcNotAmiibo);
        }
        out[n * 4..n * 4 + 4].copy_from_slice(&b);
        seen[n] = true;
    }
    // Every page but the last two (password and its acknowledge, which a
    // reader can't read back) must be there.
    if seen[..MIN_DUMP_SIZE / 4].iter().any(|s| !s) {
        return Err(AmiiboError::NfcNotAmiibo);
    }
    Ok(out)
}

/// A file from the player's folder: a Flipper `.nfc` (by its text) or a
/// binary dump.
pub fn read_file(bytes: &[u8]) -> Result<(Form, [u8; DUMP_SIZE]), AmiiboError> {
    if bytes.starts_with(b"Filetype: Flipper NFC device") {
        let text = std::str::from_utf8(bytes).map_err(|_| AmiiboError::NfcNotAmiibo)?;
        return read(&from_flipper_nfc(text)?);
    }
    read(bytes)
}

/// The 7-byte serial number (UID without its check bytes), from the tag layout.
pub fn uid(tag: &[u8; DUMP_SIZE]) -> [u8; 7] {
    [tag[0], tag[1], tag[2], tag[4], tag[5], tag[6], tag[7]]
}

/// The 12 bytes of model info (plain in both forms), from the tag layout:
/// character id (2), variant, figure type, model number (big endian),
/// series, tag type, 4 unknown.
pub fn model(tag: &[u8; DUMP_SIZE]) -> [u8; 12] {
    tag[0x54..0x60].try_into().unwrap()
}

/// HMAC-SHA256 of the parts, one after the other.
fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    k[..key.len()].copy_from_slice(key);
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for p in parts {
        inner.update(p);
    }
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

struct Derived {
    aes_key: [u8; 16],
    iv: [u8; 16],
    hmac_key: [u8; 16],
}

/// The keys for one tag (amiitool's keygen): the seed from its write
/// counter, UID and salt, mixed with the master key, run through the
/// HMAC-SHA256 generator for 48 bytes.
fn derive(key: &MasterKey, internal: &[u8; DUMP_SIZE]) -> Derived {
    let mut seed = [0u8; 64];
    seed[0..2].copy_from_slice(&internal[at::WRITE_COUNTER..at::WRITE_COUNTER + 2]);
    seed[0x10..0x18].copy_from_slice(&internal[at::UID..at::UID + 8]);
    seed[0x18..0x20].copy_from_slice(&internal[at::UID..at::UID + 8]);
    seed[0x20..0x40].copy_from_slice(&internal[at::SALT..at::SALT + 32]);
    // The type string up to and with its first NUL.
    let n = key.type_string.iter().position(|&c| c == 0).map_or(14, |p| p + 1);
    let mut input = key.type_string[..n].to_vec();
    input.extend_from_slice(&seed[..16 - key.magic_len]);
    input.extend_from_slice(&key.magic[..key.magic_len]);
    input.extend_from_slice(&seed[0x10..0x20]);
    input.extend((0..32).map(|i| seed[0x20 + i] ^ key.xor_pad[i]));
    let a = hmac(&key.hmac_key, &[&[0, 0], &input]);
    let b = hmac(&key.hmac_key, &[&[0, 1], &input]);
    Derived {
        aes_key: a[0..16].try_into().unwrap(),
        iv: a[16..32].try_into().unwrap(),
        hmac_key: b[0..16].try_into().unwrap(),
    }
}

/// AES-128-CTR (encrypts and decrypts alike).
fn ctr(k: &Derived, data: &mut [u8]) {
    let aes = Aes128::new(GenericArray::from_slice(&k.aes_key));
    let mut counter = u128::from_be_bytes(k.iv);
    for chunk in data.chunks_mut(16) {
        let mut block = counter.to_be_bytes();
        aes.encrypt_block(GenericArray::from_mut_slice(&mut block));
        for (d, s) in chunk.iter_mut().zip(block) {
            *d ^= s;
        }
        counter = counter.wrapping_add(1);
    }
}

/// An encrypted dump (tag layout) to its decrypted internal layout, both
/// signatures checked.
pub fn decrypt(keys: &RetailKeys, tag: &[u8; DUMP_SIZE]) -> Result<[u8; DUMP_SIZE], AmiiboError> {
    let stored = tag_to_internal(tag);
    let dk = derive(&keys.data, &stored);
    let tk = derive(&keys.tag, &stored);
    let mut plain = stored;
    ctr(&dk, &mut plain[at::SETTINGS..at::TAG_HMAC]);
    sign(&dk, &tk, &mut plain);
    if plain[at::TAG_HMAC..at::UID] != stored[at::TAG_HMAC..at::UID] || plain[at::DATA_HMAC..at::DATA_HMAC + 32] != stored[at::DATA_HMAC..at::DATA_HMAC + 32] {
        return Err(AmiiboError::KeysDontMatch);
    }
    Ok(plain)
}

/// Writes both signatures into a decrypted tag (the tag's, then the data's,
/// which covers the tag's).
fn sign(dk: &Derived, tk: &Derived, plain: &mut [u8; DUMP_SIZE]) {
    let t = hmac(&tk.hmac_key, &[&plain[at::UID..at::DYNAMIC_LOCK]]);
    plain[at::TAG_HMAC..at::UID].copy_from_slice(&t);
    let d = hmac(&dk.hmac_key, &[&plain[at::WRITE_COUNTER..at::DYNAMIC_LOCK]]);
    plain[at::DATA_HMAC..at::DATA_HMAC + 32].copy_from_slice(&d);
}

/// A decrypted internal layout back to an encrypted dump (tag layout),
/// signed with the player's keys.
pub fn encrypt(keys: &RetailKeys, plain: &[u8; DUMP_SIZE]) -> [u8; DUMP_SIZE] {
    let dk = derive(&keys.data, plain);
    let tk = derive(&keys.tag, plain);
    let mut p = *plain;
    sign(&dk, &tk, &mut p);
    ctr(&dk, &mut p[at::SETTINGS..at::TAG_HMAC]);
    internal_to_tag(&p)
}

/// CRC-32 (IEEE), as the console uses for the register info check.
pub fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = !0u32;
    for p in parts {
        for &b in *p {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
    }
    !c
}

/// The register info check over the owner's Mii and the bytes after the
/// application id (in a decrypted tag), updated after a game creates its
/// application area.
pub fn update_register_crc(plain: &mut [u8; DUMP_SIZE]) {
    let c = crc32(&[&plain[at::OWNER_MII..at::APP_ID], &plain[at::APP_ID_BYTE..at::REGISTER_CRC]]);
    plain[at::REGISTER_CRC..at::REGISTER_CRC + 4].copy_from_slice(&c.to_be_bytes());
}

/// A date as amiibo keep it (big endian: 7 bits years since 2000, 4 bits
/// month, 5 bits day) to (year, month, day); 2000-01-01 when it isn't valid.
pub fn date(raw: [u8; 2]) -> (u16, u8, u8) {
    let v = u16::from_be_bytes(raw);
    let (y, m, d) = ((v >> 9) + 2000, ((v >> 5) & 0xF) as u8, (v & 0x1F) as u8);
    if (1..=12).contains(&m) && (1..=31).contains(&d) { (y, m, d) } else { (2000, 1, 1) }
}

pub fn date_raw(year: u16, month: u8, day: u8) -> [u8; 2] {
    let y = year.clamp(2000, 2127) - 2000;
    ((y << 9) | ((month as u16 & 0xF) << 5) | (day as u16 & 0x1F)).to_be_bytes()
}

/// The nickname the owner gave it (UTF-16 big endian, 10 characters).
pub fn nickname(plain: &[u8; DUMP_SIZE]) -> String {
    let units: Vec<u16> = plain[at::NAME..at::NAME + 20].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16_lossy(&units)
}

// ------------------------------------------------- which figure it is

/// What an amiibo is, from its model info (plain in both forms, so it is
/// known without keys): character, variant, figure/card/yarn, model
/// number and series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub character: u16,
    pub variant: u8,
    pub kind: u8,
    pub model_number: u16,
    pub series: u8,
    pub form: Form,
}

/// The built-in names (character id, tab, name), from amiibo_names.txt.
const NAMES: &str = include_str!("amiibo_names.txt");

/// Figures that share a character id with another one but have a name of
/// their own (by the full 8-byte amiibo id).
const OWN_NAMES: [(u64, &str); 3] = [
    (0x0000_0100_0019_0002, "Dr. Mario"),
    (0x0004_0100_0013_0002, "Rosalina & Luma"),
    (0x0100_0000_037c_0002, "Young Link"),
];

/// amiibo series by their byte in the model info.
const SERIES: [(u8, &str); 30] = [
    (0x00, "Super Smash Bros."),
    (0x01, "Super Mario Bros."),
    (0x02, "Chibi-Robo!"),
    (0x03, "Yoshi's Woolly World"),
    (0x04, "Splatoon"),
    (0x05, "Animal Crossing"),
    (0x06, "8-bit Mario"),
    (0x07, "Skylanders"),
    (0x09, "The Legend of Zelda"),
    (0x0a, "Shovel Knight"),
    (0x0c, "Kirby"),
    (0x0d, "Pokémon"),
    (0x0e, "Mario Sports Superstars"),
    (0x0f, "Monster Hunter"),
    (0x10, "BoxBoy!"),
    (0x11, "Pikmin"),
    (0x12, "Fire Emblem"),
    (0x13, "Metroid"),
    (0x14, "Others"),
    (0x15, "Mega Man"),
    (0x16, "Diablo"),
    (0x17, "Power Pros"),
    (0x18, "Monster Hunter Rise"),
    (0x19, "Yu-Gi-Oh!"),
    (0x1a, "Donkey Kong"),
    (0x1b, "Xenoblade Chronicles 3"),
    (0x1c, "My Mario Wooden Blocks"),
    (0x1d, "Street Fighter 6"),
    (0x1e, "Kirby Air Riders"),
    (0xff, "Super Nintendo World"),
];

fn character_name(id: u16) -> Option<&'static str> {
    NAMES.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let (hex, name) = l.split_once('\t')?;
        (u16::from_str_radix(hex, 16).ok()? == id).then_some(name.trim())
    })
}

impl Info {
    /// From a dump as `read` returns it.
    pub fn of(form: Form, bytes: &[u8; DUMP_SIZE]) -> Info {
        let tag = match form {
            Form::Encrypted => *bytes,
            Form::Decrypted => internal_to_tag(bytes),
        };
        let m = model(&tag);
        Info {
            character: u16::from_be_bytes([m[0], m[1]]),
            variant: m[2],
            kind: m[3],
            model_number: u16::from_be_bytes([m[4], m[5]]),
            series: m[6],
            form,
        }
    }

    /// The 8-byte amiibo id (as lists of amiibo write it, in hex).
    pub fn id(&self) -> u64 {
        (self.character as u64) << 48 | (self.variant as u64) << 40 | (self.kind as u64) << 32 | (self.model_number as u64) << 16 | (self.series as u64) << 8 | 0x02
    }

    /// The figure's name, when the built-in list has it.
    pub fn name(&self) -> Option<&'static str> {
        let id = self.id();
        OWN_NAMES.iter().find(|(i, _)| *i == id).map(|(_, n)| *n).or_else(|| character_name(self.character))
    }

    pub fn series_name(&self) -> Option<&'static str> {
        SERIES.iter().find(|(s, _)| *s == self.series).map(|(_, n)| *n)
    }

    /// Figure, card, yarn, band or block.
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            0x01 => "card",
            0x02 => "yarn",
            0x03 => "band",
            0x04 => "block",
            _ => "figure",
        }
    }

    /// Its series and kind in a few words: "Animal Crossing card",
    /// "Super Smash Bros." (figures just by their series).
    pub fn about(&self) -> String {
        let series = self.series_name().map_or_else(|| format!("amiibo series {:02X}", self.series), str::to_owned);
        if self.kind == 0 { series } else { format!("{series} {}", self.kind_name()) }
    }

    /// The name to show: the figure's, else the file's.
    pub fn shown_name(&self, path: &Path) -> String {
        self.name().map_or_else(|| file_stem(path), str::to_owned)
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

// ------------------------------------------------------- the folder

/// Files larger than this aren't read at all (a wrong file in the folder).
pub const MAX_FILE_SIZE: u64 = 65536;

/// The extensions of dump files (Flipper's .nfc too).
pub const DUMP_EXTENSIONS: [&str; 2] = ["bin", "nfc"];

/// The key file's name in the amiibo folder (or beside prod.keys).
pub const KEYS_FILE: &str = "key_retail.bin";

/// Key files, not dumps: key_retail.bin, its two halves, or any 160-byte file.
pub fn is_key_file(p: &Path) -> bool {
    p.file_name().is_some_and(|n| {
        let n = n.to_string_lossy().to_lowercase();
        n == KEYS_FILE || n == "unfixed-info.bin" || n == "locked-secret.bin"
    }) || std::fs::metadata(p).is_ok_and(|m| m.len() == KEYS_SIZE as u64)
}

fn is_dump_name(p: &Path) -> bool {
    p.extension().is_some_and(|x| DUMP_EXTENSIONS.iter().any(|e| x.eq_ignore_ascii_case(e)))
}

/// The dump files in a folder (.bin and .nfc, not key files), by name.
pub fn dump_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_dump_name(p) && !is_key_file(p))
        .collect();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

/// Reads a dump file (the same rules everywhere: sizes 532/540/572 or
/// padded, Flipper .nfc text, nothing over 64 KB read).
pub fn read_path(path: &Path) -> Result<(Form, [u8; DUMP_SIZE]), String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE_SIZE {
        return Err(AmiiboError::UnknownSize(size as usize).to_string());
    }
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    read_file(&b).map_err(|e| e.to_string())
}

/// What a file in the folder is: the figure, or why it isn't one.
pub fn identify(path: &Path) -> Result<Info, String> {
    read_path(path).map(|(form, bytes)| Info::of(form, &bytes))
}

#[doc(hidden)]
pub mod synth {
    //! Made-up keys and figures for tests (no real amiibo data or keys);
    //! also used by swrc-runtime's tests.
    use super::*;

    pub fn keys() -> Vec<u8> {
        let key = |seed: u8, name: &[u8; 14], magic_len: u8| {
            let mut m = MasterKey {
                hmac_key: std::array::from_fn(|i| seed.wrapping_mul(31).wrapping_add(i as u8 * 7)),
                type_string: *name,
                magic_len: magic_len as usize,
                magic: std::array::from_fn(|i| seed ^ (i as u8 * 13)),
                xor_pad: std::array::from_fn(|i| seed.wrapping_add(i as u8 * 3)),
            };
            m.magic_len = magic_len as usize;
            m.bytes()
        };
        let mut b = key(0x11, b"unfixed infos\0", 14);
        b.extend(key(0x5a, b"locked secret\0", 16));
        b
    }

    /// A decrypted figure (internal layout) with this UID's first bytes and
    /// character id: registered, with no application area yet.
    pub fn plain(uid3: [u8; 3], character: [u8; 2]) -> [u8; DUMP_SIZE] {
        let mut t = [0u8; DUMP_SIZE];
        t[0..3].copy_from_slice(&uid3);
        t[3] = 0x88 ^ uid3[0] ^ uid3[1] ^ uid3[2];
        t[4..8].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        t[8] = 0x12 ^ 0x34 ^ 0x56 ^ 0x78;
        t[0x0A..0x0C].copy_from_slice(&[0x0F, 0xE0]);
        t[0x0C..0x10].copy_from_slice(&[0xF1, 0x10, 0xFF, 0xEE]);
        t[0x10] = 0xA5;
        // Model info: character, variant 0, figure, model 0x0102, series 5, type 2.
        t[0x54..0x5C].copy_from_slice(&[character[0], character[1], 0, 0, 0x01, 0x02, 5, 2]);
        for (i, b) in t[0x60..0x80].iter_mut().enumerate() {
            *b = 0x40 + i as u8;
        }
        t[0x208..0x20B].copy_from_slice(&[0x01, 0x00, 0x0F]);
        t[0x20F] = 0x04;
        t[0x210] = 0x5F;
        let mut p = tag_to_internal(&t);
        p[at::SETTINGS] = FLAG_REGISTERED;
        p[at::WRITE_DATE..at::WRITE_DATE + 2].copy_from_slice(&date_raw(2024, 5, 6));
        p[at::INIT_DATE..at::INIT_DATE + 2].copy_from_slice(&date_raw(2023, 1, 2));
        for (i, c) in "Tester".encode_utf16().enumerate() {
            p[at::NAME + 2 * i..at::NAME + 2 * i + 2].copy_from_slice(&c.to_be_bytes());
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_round_trip_and_are_told_apart() {
        let p = synth::plain([0x04, 0xA1, 0xB2], [0x01, 0x80]);
        let t = internal_to_tag(&p);
        assert_eq!(tag_to_internal(&t), p);
        assert!(looks_like_tag(&t));
        assert!(!looks_like_tag(&p));
        assert_eq!(read(&t).unwrap().0, Form::Encrypted);
        assert_eq!(read(&p).unwrap().0, Form::Decrypted);
        // Without the password pages.
        assert_eq!(read(&t[..MIN_DUMP_SIZE]).unwrap().0, Form::Encrypted);
        assert_eq!(read(&[0u8; DUMP_SIZE]), Err(AmiiboError::NotAnAmiibo));
        // The sizes players have: 532, 540, 572 (anything after the tag), padded.
        let mut signed = t.to_vec();
        signed.extend([0x5Au8; 32]);
        assert_eq!(read(&signed).unwrap(), (Form::Encrypted, t));
        let mut padded = t.to_vec();
        padded.resize(1024, 0);
        assert_eq!(read(&padded).unwrap().0, Form::Encrypted);
        padded.resize(2048, 0xFF);
        assert_eq!(read(&padded).unwrap().0, Form::Encrypted);
        // Not padding after the tag, or sizes no dump has: told so, no panic.
        let mut junk = t.to_vec();
        junk.extend([1u8; 100]);
        assert_eq!(read(&junk), Err(AmiiboError::UnknownSize(640)));
        assert_eq!(read(&t[..100]), Err(AmiiboError::UnknownSize(100)));
        assert_eq!(read(&[]), Err(AmiiboError::UnknownSize(0)));
        assert_eq!(read(&vec![0u8; 100_000]), Err(AmiiboError::UnknownSize(100_000)));
        assert!(AmiiboError::UnknownSize(100).to_string().contains("isn't an amiibo dump Homeport knows"));
        assert_eq!(uid(&t), [0x04, 0xA1, 0xB2, 0x12, 0x34, 0x56, 0x78]);
        assert_eq!(&model(&t)[..8], &[0x01, 0x80, 0, 0, 0x01, 0x02, 5, 2]);
        assert_eq!(nickname(&p), "Tester");
        assert_eq!(date([p[at::WRITE_DATE], p[at::WRITE_DATE + 1]]), (2024, 5, 6));
        assert_eq!(date([0, 0]), (2000, 1, 1));
    }

    #[test]
    fn encrypts_and_decrypts_with_the_keys() {
        let keys = RetailKeys::parse(&synth::keys()).unwrap();
        let mut p = synth::plain([0x04, 0x01, 0x02], [0x00, 0x05]);
        p[at::APP_AREA..at::APP_AREA + 4].copy_from_slice(b"SAVE");
        let enc = encrypt(&keys, &p);
        // Encrypted: the data is unreadable, the UID and model stay plain.
        assert!(looks_like_tag(&enc));
        assert_ne!(tag_to_internal(&enc)[at::APP_AREA..at::APP_AREA + 4], *b"SAVE");
        assert_eq!(model(&enc), model(&internal_to_tag(&p)));
        let back = decrypt(&keys, &enc).unwrap();
        assert_eq!(back[at::SETTINGS..at::TAG_HMAC], p[at::SETTINGS..at::TAG_HMAC]);
        assert_eq!(&back[at::APP_AREA..at::APP_AREA + 4], b"SAVE");
        // Encrypting what came out gives the same tag again.
        assert_eq!(encrypt(&keys, &back), enc);
        // One flipped bit, or other keys: refused.
        let mut bad = enc;
        bad[0x140] ^= 1;
        assert_eq!(decrypt(&keys, &bad), Err(AmiiboError::KeysDontMatch));
        let mut other = synth::keys();
        other[0] ^= 0xFF;
        assert_eq!(decrypt(&RetailKeys::parse(&other).unwrap(), &enc), Err(AmiiboError::KeysDontMatch));
    }

    /// A made-up figure as a Flipper Zero would save it.
    fn flipper_text(tag: &[u8; DUMP_SIZE], device: &str) -> String {
        let mut t = format!("Filetype: Flipper NFC device\nVersion: 2\n# comment\nDevice type: {device}\nUID: 04 00 00 00 00 00 00\nPages total: 135\n");
        for (i, p) in tag.chunks(4).enumerate() {
            t += &format!("Page {i}: {:02X} {:02X} {:02X} {:02X}\n", p[0], p[1], p[2], p[3]);
        }
        t
    }

    #[test]
    fn reads_flipper_nfc_files() {
        let tag = internal_to_tag(&synth::plain([0x04, 0x77, 0x88], [0x01, 0x92]));
        let text = flipper_text(&tag, "NTAG215");
        assert_eq!(read_file(text.as_bytes()).unwrap(), (Form::Encrypted, tag));
        // Newer firmware's wording.
        let newer = text.replace("Device type: NTAG215", "Device type: NTAG/Ultralight\nNTAG/Ultralight type: NTAG215");
        assert_eq!(read_file(newer.as_bytes()).unwrap().1, tag);
        // Another chip, a page not read, a page missing: refused.
        assert_eq!(read_file(flipper_text(&tag, "NTAG213").as_bytes()), Err(AmiiboError::NfcNotAmiibo));
        assert_eq!(read_file(text.replace("Page 20: ", "Page 20: ?? ").as_bytes()), Err(AmiiboError::NfcNotAmiibo));
        let missing: String = text.lines().filter(|l| !l.starts_with("Page 50:")).map(|l| format!("{l}\n")).collect();
        assert_eq!(read_file(missing.as_bytes()), Err(AmiiboError::NfcNotAmiibo));
        // Without the last two pages (as readers save them): fine.
        let short: String = text.lines().filter(|l| !l.starts_with("Page 133:") && !l.starts_with("Page 134:")).map(|l| format!("{l}\n")).collect();
        assert_eq!(&read_file(short.as_bytes()).unwrap().1[..0x208], &tag[..0x208]);
    }

    #[test]
    fn names_figures_from_their_model_info() {
        let p = synth::plain([0x04, 0xA1, 0xB2], [0x01, 0x80]);
        let i = Info::of(Form::Decrypted, &p);
        assert_eq!((i.character, i.variant, i.kind, i.model_number, i.series), (0x0180, 0, 0, 0x0102, 5));
        assert_eq!(i.id(), 0x0180_0000_0102_0502);
        assert_eq!(i.name(), Some("Villager"));
        assert_eq!(i.about(), "Animal Crossing");
        // The same from the encrypted form (model info is plain).
        assert_eq!(Info::of(Form::Encrypted, &internal_to_tag(&p)), Info { form: Form::Encrypted, ..i });
        // A card (Blathers' id is 0192), one with a name of its own, and an
        // unknown one shown by its file name.
        let card = Info { character: 0x0192, kind: 1, model_number: 0x0247, ..i };
        assert_eq!((card.name(), card.about().as_str()), (Some("Blathers"), "Animal Crossing card"));
        let dr = Info { character: 0, variant: 1, model_number: 0x0019, series: 0, ..i };
        assert_eq!((dr.name(), dr.about().as_str()), (Some("Dr. Mario"), "Super Smash Bros."));
        assert_eq!(Info { variant: 1, ..i }.name(), Some("Villager"));
        let odd = Info { character: 0xFFF0, series: 0x60, ..i };
        assert_eq!(odd.shown_name(Path::new("x/My figure.bin")), "My figure");
        assert_eq!(odd.about(), "amiibo series 60");
        // The table is well formed: hex id, tab, name; no id twice.
        let mut ids = Vec::new();
        for l in NAMES.lines().filter(|l| !l.starts_with('#')) {
            let (h, n) = l.split_once('\t').expect(l);
            assert!(!n.trim().is_empty(), "{l}");
            ids.push(u16::from_str_radix(h, 16).expect(l));
        }
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
        assert!(n > 600);
    }

    #[test]
    fn lists_and_checks_the_folders_files() {
        let d = std::env::temp_dir().join(format!("swrc-formats-amiibo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = synth::plain([0x04, 0xA1, 0xB2], [0x01, 0x81]);
        std::fs::write(d.join("b figure.bin"), p).unwrap();
        std::fs::write(d.join("A card.NFC"), flipper_text(&internal_to_tag(&p), "NTAG215")).unwrap();
        std::fs::write(d.join("key_retail.bin"), synth::keys()).unwrap();
        std::fs::write(d.join("other keys.bin"), synth::keys()).unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        std::fs::write(d.join("big.bin"), vec![0u8; 70000]).unwrap();
        std::fs::write(d.join("short.bin"), [0u8; 100]).unwrap();
        let names: Vec<String> = dump_files(&d).iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["A card.NFC", "b figure.bin", "big.bin", "short.bin"]);
        assert_eq!(identify(&d.join("b figure.bin")).unwrap().name(), Some("Isabelle"));
        assert_eq!(identify(&d.join("A card.NFC")).unwrap().form, Form::Encrypted);
        assert!(identify(&d.join("big.bin")).unwrap_err().contains("70000 bytes"));
        assert!(identify(&d.join("short.bin")).unwrap_err().contains("100 bytes"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn checks_the_key_file() {
        assert!(RetailKeys::parse(&synth::keys()).is_ok());
        assert_eq!(RetailKeys::parse(&[0u8; KEYS_SIZE]).err(), Some(AmiiboError::BadKeys));
        assert_eq!(RetailKeys::parse(&synth::keys()[..100]).err(), Some(AmiiboError::BadKeys));
    }

    #[test]
    fn hmac_and_crc_match_known_values() {
        // RFC 4231 test case 2.
        let h = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(h[..4], [0x5b, 0xdc, 0xc1, 0x46]);
        assert_eq!(h[28..], [0x64, 0xec, 0x38, 0x43]);
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
    }
}
