//! `mii:e` / `mii:u`: the Mii database (Super Smash Bros. Ultimate opens
//! it at start for its Mii fighters). The console's database is empty
//! here; the default and random Miis the program asks for are one plain
//! Mii (CharInfo, 0x58 bytes). For the titles that need a Mii of the
//! player's own (Mario Golf: Super Rush's Golf Adventure; quirks.rs) it holds
//! one, made from the Homeport profile playing: its name, body, hair and
//! skin, and the favourite colour nearest the profile's colour.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;

pub struct MiiStatic(pub &'static str);

impl Service for MiiStatic {
    fn name(&self) -> &str {
        self.0
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetDatabaseService(spec) -> IDatabaseService
            0 => Reply::ok().move_service(Box::new(Database)),
            c => unknown(ctx, self.0, c),
        }
    }
}

struct Database;

/// The CharInfo fields after the create id and nickname, in order from 0x26
/// (nn::mii::CharInfo; the layout yuzu and Ryujinx use), with the default
/// Mii's values and the largest value each may hold. The SDK's
/// ParamCharInfoAccessor::IsValid checks these ranges: Smash builds a Mii's
/// model only for a valid CharInfo and crashed later on the missing model
/// (the earlier offsets were a few bytes off: eyebrow rotate 12, mouth scale
/// 10, eyebrow y 0, all out of range).
const FIELDS: [(&str, u8, u8); 50] = [
    ("font_region", 0, 3),
    ("favorite_color", 0, 11),
    ("gender", 0, 1),
    ("height", 64, 127),
    ("build", 64, 127),
    ("type", 0, 1),
    ("region_move", 0, 3),
    ("faceline_type", 0, 11),
    ("faceline_color", 0, 9),
    ("faceline_wrinkle", 0, 11),
    ("faceline_make", 0, 11),
    ("hair_type", 33, 131),
    ("hair_color", 1, 99),
    ("hair_flip", 0, 1),
    ("eye_type", 2, 59),
    ("eye_color", 0, 99),
    ("eye_scale", 4, 7),
    ("eye_aspect", 3, 6),
    ("eye_rotate", 4, 7),
    ("eye_x", 2, 12),
    ("eye_y", 12, 18),
    ("eyebrow_type", 6, 23),
    ("eyebrow_color", 1, 99),
    ("eyebrow_scale", 4, 8),
    ("eyebrow_aspect", 3, 6),
    ("eyebrow_rotate", 6, 11),
    ("eyebrow_x", 2, 12),
    ("eyebrow_y", 10, 18),
    ("nose_type", 1, 17),
    ("nose_scale", 4, 8),
    ("nose_y", 9, 18),
    ("mouth_type", 23, 35),
    ("mouth_color", 0, 99),
    ("mouth_scale", 4, 8),
    ("mouth_aspect", 3, 6),
    ("mouth_y", 13, 18),
    ("beard_color", 8, 99),
    ("beard_type", 0, 5),
    ("mustache_type", 0, 5),
    ("mustache_scale", 4, 8),
    ("mustache_y", 10, 16),
    ("glass_type", 0, 19),
    ("glass_color", 0, 99),
    ("glass_scale", 4, 7),
    ("glass_y", 10, 20),
    ("mole_type", 0, 1),
    ("mole_scale", 4, 8),
    ("mole_x", 2, 16),
    ("mole_y", 20, 30),
    ("reserved", 0, 0),
];

/// One plain Mii: CharInfo (nn::mii::CharInfo, 0x58 bytes), the default
/// Mii with its favourite colour and gender varied by `index`.
fn char_info(index: u32) -> [u8; 0x58] {
    let mut c = [0u8; 0x58];
    // CreateId (a valid-looking UUID: version 4, variant bits).
    let id: [u8; 16] = [
        0x5c, 0x7a, 0x11, 0x3b, 0x9d, 0x2e, 0x4f, 0x60, 0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6, 0x07, index as u8,
    ];
    c[0..16].copy_from_slice(&id);
    c[6] = (c[6] & 0x0f) | 0x40;
    c[8] = (c[8] & 0x3f) | 0x80;
    // Nickname (UTF-16, 10 characters + terminator at 0x10..0x26).
    for (i, ch) in "Mii".encode_utf16().enumerate() {
        c[0x10 + i * 2..0x12 + i * 2].copy_from_slice(&ch.to_le_bytes());
    }
    for (i, (_, v, _)) in FIELDS.iter().enumerate() {
        c[0x26 + i] = *v;
    }
    c[0x27] = (index % 12) as u8;
    c[0x28] = (index % 2) as u8;
    c
}

/// The database holds the player's Mii (quirks.rs).
static PROFILE_MII: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_profile_mii(on: bool) {
    PROFILE_MII.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn profile_mii() -> bool {
    PROFILE_MII.load(std::sync::atomic::Ordering::Relaxed)
}

/// The Miis in the console's database (source flag bit 0): none, or the
/// player's.
fn database_count() -> u32 {
    profile_mii() as u32
}

/// The favourite colours (nn::mii::FavoriteColor 0..11) as RGB.
const FAVOURITE_RGB: [u32; 12] = [
    0xd21e14, 0xff6e19, 0xffd820, 0x78d220, 0x007830, 0x0a48b4, 0x3caade, 0xf55a7d, 0x7328ad, 0x483818, 0xe0e0e0,
    0x181814,
];

/// The player's Mii, from the profile playing (services::sdk::User):
/// its name (10 characters at most), a man or a woman as the profile's body,
/// hair and skin near the profile's, the favourite colour nearest its
/// colour. The create id comes from the profile's id, so it stays the same
/// from one start to the next (games keep it in their saves).
pub fn profile_char_info() -> [u8; 0x58] {
    let me = super::sdk::current_user();
    let user = super::sdk::users().into_iter().find(|u| u.uid == me);
    let (name, colour, look) = user.map(|u| (u.name, u.colour, u.look)).unwrap_or(("Player".to_string(), 0x3c78dc, 0));
    mii_of(&me, &name, colour, look)
}

fn mii_of(me: &[u8; 16], name: &str, colour: u32, look: u32) -> [u8; 0x58] {
    let mut c = char_info(0);
    let mut id = [0u8; 16];
    for (i, b) in me.iter().enumerate() {
        id[i] = b.wrapping_mul(31).wrapping_add(0x5c ^ i as u8);
    }
    id[6] = (id[6] & 0x0f) | 0x40;
    id[8] = (id[8] & 0x3f) | 0x80;
    c[0..16].copy_from_slice(&id);
    c[0x10..0x26].fill(0);
    let name: Vec<u16> = name.trim().encode_utf16().take(10).collect();
    let name = if name.is_empty() { "Player".encode_utf16().collect() } else { name };
    for (i, ch) in name.iter().enumerate() {
        c[0x10 + i * 2..0x12 + i * 2].copy_from_slice(&ch.to_le_bytes());
    }
    // The profile's look (swrc-profiles avatar.rs): body bit 0, hair style
    // bits 1-2, hair colour 3-5, skin 6-8.
    let girl = look & 1 != 0;
    let hair_style = ((look >> 1) & 3) % 3;
    let hair_colour = ((look >> 3) & 7) % 6;
    let skin = ((look >> 6) & 7) % 5;
    let field = |name: &str| 0x26 + FIELDS.iter().position(|f| f.0 == name).unwrap();
    let (r, g, b) = ((colour >> 16) & 0xff, (colour >> 8) & 0xff, colour & 0xff);
    let favourite = (0..12)
        .min_by_key(|&i| {
            let f = FAVOURITE_RGB[i];
            let d = |a: u32, b: u32| (a as i32 - b as i32).pow(2);
            d(r, (f >> 16) & 0xff) + d(g, (f >> 8) & 0xff) + d(b, f & 0xff)
        })
        .unwrap_or(5);
    c[field("favorite_color")] = favourite as u8;
    c[field("gender")] = girl as u8;
    // Short, side-parted, swept (men); bob, long, tied (women).
    c[field("hair_type")] = if girl { [12, 60, 76] } else { [33, 30, 8] }[hair_style as usize];
    // Black, chestnut, brown, blond, copper, blue: the Mii colours nearest
    // (black, brown, light brown, blond, red, and the blue of the newer
    // colours).
    c[field("hair_color")] = [0, 1, 3, 6, 2, 61][hair_colour as usize];
    c[field("eyebrow_color")] = c[field("hair_color")];
    c[field("beard_color")] = c[field("hair_color")];
    // Light, warm, tan, brown, deep.
    c[field("faceline_color")] = [0, 1, 2, 4, 5][skin as usize];
    if girl {
        // Fuller eyes and lips.
        c[field("eye_type")] = 4;
        c[field("mouth_type")] = 23;
        c[field("mouth_color")] = 1;
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_miis_are_in_range() {
        assert_eq!(0x26 + FIELDS.len(), 0x58);
        for index in 0..32 {
            let c = char_info(index);
            for (i, (name, _, max)) in FIELDS.iter().enumerate() {
                assert!(c[0x26 + i] <= *max, "Mii {index}: {name} = {} > {max}", c[0x26 + i]);
            }
            // The eye and eyebrow heights have a minimum of 3.
            assert!(c[0x26 + 20] >= 3 && c[0x26 + 27] >= 3);
            assert_ne!(&c[0..16], &[0u8; 16]);
            assert_ne!(c[0x10], 0);
        }
    }

    #[test]
    fn profile_miis_are_in_range() {
        for look in 0..512u32 {
            let c = mii_of(b"swrc-local-user1", "A very long profile name", look.wrapping_mul(0x1234567), look);
            for (i, (name, _, max)) in FIELDS.iter().enumerate() {
                assert!(c[0x26 + i] <= *max, "look {look}: {name} = {} > {max}", c[0x26 + i]);
            }
            assert_eq!(c[0x24], 0, "ten characters and a terminator");
            assert_eq!(c[0x28], (look & 1) as u8);
        }
    }
}

impl Service for Database {
    fn name(&self) -> &str {
        "mii IDatabaseService"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // IsUpdated, IsFullDatabase, IsBrokenDatabaseWithClearFlag
            0 | 1 | 20 => Reply::ok().u32(0),
            // GetCount(source flag): the database (bit 0) has none or the
            // player's; the defaults (flag bit 1) are six.
            2 => {
                let f = req.arg_u32(0);
                Reply::ok().u32(if f & 1 != 0 { database_count() } else { 0 } + if f & 2 != 0 { 6 } else { 0 })
            }
            // Get / Get1 / Get2 / Get3 (source flag, out buffer) -> count:
            // the defaults only, when asked for.
            3 | 4 | 8 | 9 => {
                let f = req.arg_u32(0);
                let mine = f & 1 != 0 && profile_mii();
                if f & 2 == 0 && !mine {
                    return Reply::ok().u32(0);
                }
                // CharInfoElement (CharInfo + u32 source) for 3; CharInfo
                // for 4; the StoreData forms (8, 9) are left empty.
                let (elem, with_source) = match req.cmd {
                    3 => (0x5c, true),
                    4 => (0x58, false),
                    _ => return Reply::ok().u32(0),
                };
                let mut out = Vec::new();
                // Source: 0 the database, 1 the defaults.
                if mine {
                    out.extend_from_slice(&profile_char_info());
                    if with_source {
                        out.extend_from_slice(&0u32.to_le_bytes());
                    }
                }
                for i in (0..6).filter(|_| f & 2 != 0) {
                    out.extend_from_slice(&char_info(i));
                    if with_source {
                        out.extend_from_slice(&1u32.to_le_bytes());
                    }
                }
                let n = match write_out(ctx, req, 0, &out) {
                    Ok(n) => n / elem,
                    Err(e) => return Reply::err(e),
                };
                Reply::ok().u32(n as u32)
            }
            // UpdateLatest(CharInfo, flag) -> CharInfo: unchanged.
            5 => Reply::ok().with_data(req.args.get(..0x58).unwrap_or(&[0; 0x58])),
            // BuildRandom(age, gender, race) / BuildDefault(index)
            6 => Reply::ok().with_data(&char_info(req.arg_u32(4))),
            7 => Reply::ok().with_data(&char_info(req.arg_u32(0))),
            // FindIndex(create id, is special) / GetIndex(CharInfo): 0 for
            // the player's Mii, else -1.
            11 | 21 => {
                let mine = profile_mii() && req.args.get(..16) == Some(&profile_char_info()[..16]);
                Reply::ok().u32(if mine { 0 } else { u32::MAX })
            }
            // SetInterfaceVersion
            22 => Reply::ok(),
            c => unknown(ctx, "mii IDatabaseService", c),
        }
    }
}
