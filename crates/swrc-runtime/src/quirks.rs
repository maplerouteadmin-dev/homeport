//! Game-specific data patches, applied once the modules are mapped and
//! before the game runs. Each is keyed by program ID and checked against the
//! exact bytes it replaces, so a build it wasn't made for is left alone
//! (and the log says so). These belong in the per-game profile
//! (docs/roadmap.md); this is the code form until that exists.

use crate::hle::{GuestCall, Hle};
use crate::kernel::Kernel;
use crate::loader::Layout;

/// Animal Crossing: New Horizons.
const ACNH: u64 = 0x0100_6F80_0232_6000;
/// Pokémon Sword and Shield.
const SWORD: u64 = 0x0100_ABF0_0896_8000;
const SHIELD: u64 = 0x0100_8DB0_08C2_C000;
/// The Legend of Zelda: Link's Awakening.
const LINKS_AWAKENING: u64 = 0x0100_6BB0_0C6F_0000;
/// The Legend of Zelda: Echoes of Wisdom.
const ECHOES: u64 = 0x0100_8CF0_1BAA_C000;
pub const TENNIS_ACES: u64 = 0x0100_bde0_0862_a000;
const GOLF_SUPER_RUSH: u64 = 0x0100_c9c0_0e25_c000;
/// The Legend of Zelda: Breath of the Wild.
pub const BREATH_OF_THE_WILD: u64 = 0x0100_7EF0_0011_E000;
/// The Legend of Zelda: Tears of the Kingdom.
pub const TEARS_OF_THE_KINGDOM: u64 = 0x0100_F2C0_115B_6000;
/// Super Mario Odyssey.
pub const ODYSSEY: u64 = 0x0100_0000_0001_0000;
/// Super Mario 3D World + Bowser's Fury.
const WORLD_3D: u64 = 0x0100_2860_0EBD_A000;
// Bayonetta (PlatinumGames, 1.1).
const BAYONETTA: u64 = 0x0100_76F0_049A_2000;
// Bayonetta 2 (PlatinumGames, 1.2).
const BAYONETTA_2: u64 = 0x0100_7960_049A_0000;
pub const SMASH: u64 = 0x0100_6A80_0016_E000;
pub const UNICORN_OVERLORD: u64 = 0x0100_6940_1ADB_8000;
pub const METROID_DREAD: u64 = 0x0100_9380_1237_C000;
pub const KIRBY_FORGOTTEN_LAND: u64 = 0x0100_4d30_0c5a_e000;
/// Kirby's Return to Dream Land Deluxe (HAL, 1.0.0).
pub const KIRBY_DREAM_LAND: u64 = 0x0100_6b60_1380_e000;
/// Pokémon Scarlet and Violet.
pub const SCARLET: u64 = 0x0100_A3D0_08C5_C000;
pub const VIOLET: u64 = 0x0100_8F60_08C5_E000;
/// Pokémon Legends: Z-A (Switch 1 edition): Scarlet and Violet's engine.
pub const LEGENDS_ZA: u64 = 0x0100_F430_08C4_4000;
/// Pokémon Legends: Arceus (the engine's step between Sword and Scarlet).
pub const ARCEUS: u64 = 0x0100_1F50_10DF_A000;
/// Pokémon: Let's Go, Pikachu! and Let's Go, Eevee! (one code base, a build
/// for each).
const LETS_GO_PIKACHU: u64 = 0x0100_03F0_03A3_4000;
const LETS_GO_EEVEE: u64 = 0x0100_1870_03A3_6000;
pub const TOKYO_MIRAGE: u64 = 0x0100_A940_0C9C_2000;
pub const MONSTER_HUNTER_GU: u64 = 0x0100_7700_08DD_8000;
/// Xenoblade Chronicles 3 (update 3.0.0).
pub const XENOBLADE_3: u64 = 0x0100_74F0_1326_2000;
/// Xenoblade Chronicles 2 (update 3.0.1, Torna ~ The Golden Country).
pub const XENOBLADE_2: u64 = 0x0100_E950_0403_8000;

/// Sid Meier's Civilization VII.
pub const CIVILIZATION_7: u64 = 0x0100_c360_1518_c000;
/// Mario Kart 8 Deluxe.
pub const MARIO_KART_8_DELUXE: u64 = 0x0100_1520_0002_2000;
/// Groove Coaster: Wai Wai Party!!!!
const GROOVE_COASTER: u64 = 0x0100_EB50_0D92_E000;
/// Jupiter's Picross games (Unity IL2CPP): S1-S9, the NAMCO legendary, KONAMI
/// ANTIQUES, Doraemon & F Characters, CAPCOM CLASSICS, SNK CLASSICS & NEOGEO
/// editions, CLIMAX, Kemono Friends Picross, Picross Lord of the Nazarick, the
/// GENESIS & Master System edition, Picross X: Picbits vs Uzboross, Juufuutei
/// Raden's Guide for Pixel Museum, Records of The Shield Hero and Logiart
/// Grimoire.
pub const PICROSS_S: &[u64] = &[
    0x0100_BA00_03EE_A000, 0x0100_C960_0A88_E000, 0x0100_7920_0D33_0000,
    0x0100_C250_115D_C000, 0x0100_AC30_133E_C000, 0x0100_2590_1432_A000,
    0x0100_9B20_1610_4000, 0x0100_2CE0_17D2_6000, 0x0100_21A0_197B_A000,
    0x0100_1510_1DEF_8000, 0x0100_D730_260E_4000, 0x0100_2B90_1FA7_4000,
    0x0100_6E80_27DA_E000, 0x0100_9AD0_23F9_0000, 0x0100_1220_2370_6000,
    0x0100_4B10_0BDA_2000, 0x0100_1210_0E8D_C000, 0x0100_8970_1567_A000,
    0x0100_F080_1884_0000, 0x0100_3D20_20AB_A000, 0x0100_4C60_2018_A000,
    0x0100_6150_1E5C_4000,
];
/// Sports Story (Unity).
const SPORTS_STORY: u64 = 0x0100_25B0_100D_0000;
const SUPER_MARIO_RPG: u64 = 0x0100_BC00_1813_8000;
/// Super Mario Galaxy (Nintendo Switch, 2025; update 1.3.1): Nintendo's Wii
/// emulator with the game's code compiled ahead of time, drawing through
/// Vulkan (vkhle.rs).
const SUPER_MARIO_GALAXY: u64 = 0x0100_99C0_22B9_6000;
/// Super Mario Galaxy 2 (Nintendo Switch, 2025; update 1.3.1): the same
/// emulator as Super Mario Galaxy.
const SUPER_MARIO_GALAXY_2: u64 = 0x0100_FD80_22DA_A000;
/// Super Mario 3D All-Stars (update 1.1.4): a launcher (...000) and three
/// programs, each an emulator drawing through Vulkan (vkhle.rs): Super Mario
/// 64 (...001), Super Mario Sunshine (...002, the Wii emulator's GameCube
/// side) and Super Mario Galaxy (...003, 32-bit).
const SM3DAS_LAUNCHER: u64 = 0x0100_4990_0F54_6000;
const SM3DAS_64: u64 = 0x0100_4990_0F54_6001;
const SM3DAS_SUNSHINE: u64 = 0x0100_4990_0F54_6002;
const SM3DAS_GALAXY: u64 = 0x0100_4990_0F54_6003;
/// Groove Coaster Future Performers (Unity; update 1.0.15).
const GROOVE_COASTER_FP: u64 = 0x0100_3F80_212D_8000;
/// Golf Story (Unity; update 1.0.1).
const GOLF_STORY: u64 = 0x0100_15E0_0A1F_8000;
/// Theatrhythm Final Bar Line (Unity; update 1.0.5).
const THEATRHYTHM_FBL: u64 = 0x0100_81B0_1777_C000;
const LUIGIS_MANSION_3: u64 = 0x0100_DCA0_064A_6000;
/// Mario Strikers: Battle League (update 1.3.2).
const MARIO_STRIKERS: u64 = 0x0100_1940_1051_C000;
/// Fire Emblem: Three Houses (update 1.2.0).
const FIRE_EMBLEM_THREE_HOUSES: u64 = 0x0100_55D0_09F7_8000;
/// Paper Mario: The Origami King.
const PAPER_MARIO_ORIGAMI_KING: u64 = 0x0100_A390_0C3E_2000;
/// Super Mario Bros. Wonder (update 1.2.1).
pub const MARIO_WONDER: u64 = 0x0100_1510_0B51_4000;
/// Super Mario Maker 2 (update 3.0.3).
pub const MARIO_MAKER_2: u64 = 0x0100_9B90_006D_C000;
/// Paper Mario: The Thousand-Year Door (2024; update 1.0.1).
const PAPER_MARIO_TTYD: u64 = 0x0100_ECD0_18EB_E000;
/// The Legend of Zelda: Skyward Sword HD (update 1.0.1).
pub const SKYWARD_SWORD_HD: u64 = 0x0100_2DA0_1348_4000;
/// KINGDOM HEARTS HD 1.5+2.5 ReMIX: a launcher (index 0) and its games
/// (1 KH Final Mix, 2 Re:Chain of Memories, 3 KH II Final Mix, 4 Birth by
/// Sleep Final Mix, 5 the theater), program ids base + index.
const KINGDOM_HEARTS_1525: u64 = 0x0100_90C0_2297_8000;
/// Pokémon Brilliant Diamond and Shining Pearl (one program, Unity).
const BRILLIANT_DIAMOND: u64 = 0x0100_0000_11D9_0000;
const SHINING_PEARL: u64 = 0x0100_18E0_11D9_2000;
/// Pokémon Mystery Dungeon: Rescue Team DX (Unity).
const RESCUE_TEAM_DX: u64 = 0x0100_3D20_0BAA_2000;
/// Fire Emblem Engage (Unity IL2CPP; base 1.0.0).
const FIRE_EMBLEM_ENGAGE: u64 = 0x0100_A630_1214_E000;

/// Fast & Furious: Arcade Edition (Unity 2022.3 IL2CPP; update v131072).
const FAST_FURIOUS_ARCADE: u64 = 0x0100_C9C0_22FC_2000;

/// One of the collection's programs.
fn kingdom_hearts_1525(program_id: u64) -> bool {
    program_id & !0xF == KINGDOM_HEARTS_1525
}
/// Final Fantasy XV Pocket Edition HD (Unity 5.6, NintendoSDK 3.5).
const FFXV_POCKET: u64 = 0x0100_68F0_0AA7_8000;
/// Pokémon FireRed and LeafGreen, any language (one emulator, NintendoSDK
/// 20.5).
fn firered_leafgreen(program_id: u64) -> bool {
    let t = format!("{program_id:016x}");
    swrc_profiles::support::FIRERED_LEAFGREEN.contains(&t.as_str())
}
/// Bayonetta 3 (update 1.1.0).
const BAYONETTA_3: u64 = 0x0100_4A40_10FE_A000;
/// An Unreal Engine 5 title (NintendoSDK 20.5).
const UE5_0100606026F12000: u64 = 0x0100_6060_26F1_2000;
/// Mario & Luigi: Brothership (Unreal Engine 4, NintendoSDK 12.3).
const MARIO_LUIGI_BROTHERSHIP: u64 = 0x0100_6D00_17F7_A000;
/// Ultra Street Fighter II: The Final Challengers (update 1.1.1, NintendoSDK 1.3.1).
const ULTRA_STREET_FIGHTER_2: u64 = 0x0100_7330_027E_E000;
/// Pikmin 4 (Unreal Engine 4, update 2.0.1; no hook here depends on the version).
const PIKMIN_4: u64 = 0x0100_B7C0_0933_A000;
/// Dragon Quest Monsters: The Withered World (Unreal Engine, NintendoSDK
/// 21.4, update 1.0.1). Started from Pikmin 4's Unreal fixes.
const DQM_WITHERED_WORLD: u64 = 0x0100_0F10_21FB_0000;
/// Dragon Ball FighterZ (Unreal Engine 4, update 1.50). Started from
/// Pikmin 4's Unreal fixes.
const DRAGON_BALL_FIGHTERZ: u64 = 0x0100_A250_097F_0000;
/// Donkey Kong Country: Tropical Freeze (Retro Studios' engine, NintendoSDK
/// 4.4, update 1.0.2).
pub const DKC_TROPICAL_FREEZE: u64 = 0x0100_C1F0_051B_6000;
/// Metroid Prime Remastered (Retro Studios' engine, NintendoSDK 12.3.1,
/// no update: 1.0.0).
pub const METROID_PRIME_REMASTERED: u64 = 0x0100_1210_1468_C000;

/// Tomodachi Life: Living the Dream (update 1.0.4).
pub const TOMODACHI_LIFE: u64 = 0x0100_51F0_207B_2000;
/// Splatoon 3 (update 12.0.1).
const SPLATOON_3: u64 = 0x0100_C250_0FC2_0000;
/// Its ground's uniform buffer starts with 160 rows of 256 bytes, one for
/// each kind of ground: colours, and the handles of its textures.
const TOMODACHI_GROUND_TABLE: u32 = 160 * 256 / 8;

/// The Unreal Engine games that share 0100606026F12000's fixes (its 62 GB
/// address region and the GPU settings in `apply`). Brothership and Pikmin 4:
/// SWRC_NO_UE_QUIRKS=1 leaves the GPU settings off, for testing.
/// The shader settings of `title` that change its shaders' cache keys, as
/// the game's quirks set them (below): for `swrc shaders`, whose
/// translations are found by those keys. Prepare set only the trimming for
/// its two games before, and the others' keys never matched: Unreal
/// Engine's (memory loads, predicated bindless handles), the Pokémon games'
/// skinning (transform feedback), Civilization VII's compute shaders.
pub fn set_shader_keys(title: u64) {
    // Tokyo Mirage Sessions' control sections are 0x850 bytes, followed in
    // memory by pointers the game relocated (offsets in its files).
    // Mario Tennis Aces' are 0x848 bytes (42,018 of its 49,797 programs),
    // followed by two pointers (at 0x848 and 0x860) that are offsets in its
    // files and addresses once loaded: the keys differed from Prepare's
    // and from one run to the next, so every match translated or copied
    // about 600 shaders again and none of its pipelines could be built
    // ahead.
    // Mario Golf: Super Rush (the same engine on a newer NVN): most of its
    // sections are the full 0x880 bytes, but those of its compute programs
    // and some pixel programs are 0x850, followed by three such pointers
    // (0x850, 0x860 or 0x868, 0x870): a different key in every run.
    if matches!(title, ODYSSEY | BREATH_OF_THE_WILD | TOKYO_MIRAGE | TENNIS_ACES | GOLF_SUPER_RUSH) {
        crate::vk::shader::set_trim_control(true);
    }
    // Mario Tennis Aces: its glare's source pixels stored as infinity on a
    // Steam Deck (black boxes after Special Shots); translated again with
    // values too big kept finite (vk::shader::set_uflt_max_keys).
    if title == TENNIS_ACES {
        crate::vk::shader::set_uflt_max_keys(true);
    }
    // Legends Z-A: its culling shaders' ballots were folded into the branch
    // one lane takes (trees and props blinking or missing); translated again
    // with ballots kept where they are (vk::shader::set_vote_keys).
    if title == LEGENDS_ZA {
        crate::vk::shader::set_vote_keys(true);
    }
    if unreal_engine(title) {
        crate::vk::shader::set_tex_from_images(true);
        crate::vk::shader::set_keep_memory_loads(true);
        crate::vk::shader::set_bindless_predicated(true);
    }
    if title == CIVILIZATION_7 {
        crate::vk::shader::set_tex_from_images(true);
    }
    if title == TOMODACHI_LIFE {
        crate::vk::shader::set_texture_table(TOMODACHI_GROUND_TABLE);
        // Its face paint editor's compute shaders in the Maxwell code's
        // order: folded, a Steam Deck ran them at 28 fps
        // (vk::shader::set_unfolded_compute). Linux only: on Windows (an
        // NVIDIA PC) they stay folded, as they were measured fine there.
        crate::vk::shader::set_unfolded_compute(cfg!(target_os = "linux"));
    }
    if matches!(title, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA | XENOBLADE_3 | XENOBLADE_2) && !crate::env_flag!("SWRC_SV_NO_FEEDBACK") {
        crate::vk::shader::set_feedback(true);
    }
}

fn unreal_engine(program_id: u64) -> bool {
    program_id == UE5_0100606026F12000
        || (matches!(program_id, MARIO_LUIGI_BROTHERSHIP | PIKMIN_4 | DQM_WITHERED_WORLD | DRAGON_BALL_FIGHTERZ) && !crate::env_flag!("SWRC_NO_UE_QUIRKS"))
}

/// Whether the player turned on the game's 60 fps setting (`swrc run
/// --fps60`; off by default). Kirby and the Forgotten Land and Echoes of
/// Wisdom have it.
static SIXTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_sixty(on: bool) {
    SIXTY.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Kirby and the Forgotten Land's 60 fps. Its engine steps by time, not by
/// frame, and already has the mode: the script that controls the stages'
/// frame rate (Scn.Step.PerformanceCtrl in basil/Scn.bin, HAL's scripts)
/// knows Fps30 and Fps60 and starts in Fps30. The game itself uses Fps60
/// while it is paused, and Fps30 again when the pause menu closes. Both
/// places set Fps60 here instead: one byte each, the constant's index. (A
/// figure looked at from the pause menu stays at the game's own 30.) That
/// this script decides was described by the nxnative project; the edits are
/// worked out from the scripts themselves.
///
/// Of the scripts, nearly all count time. Two count updates where a player
/// would see it: Shotzo's and Gigatzo's cannons turn towards Kirby in 30
/// updates, 1 s at 30 fps; that is 60 updates here.
///
/// The scripts are the same in 1.0.0 and 1.1.0. If the first isn't as
/// expected (another version, a mod), nothing is changed.
fn kirby_sixty(scn: &[u8]) -> Result<Vec<(usize, u8)>, String> {
    // _currentMode = constants[2] (0, Fps30); return.
    const SET: [u8; 16] = [0x0b, 0x02, 0x08, 0, 0x55, 0, 0x02, 0xff, 0x6a, 0xff, 0x04, 0, 0x11, 0xff, 0xff, 0];
    let find = |hay: &[u8], what: &[u8]| hay.windows(what.len()).position(|w| w == what);
    let word = |o: usize| scn.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let mut edits = Vec::new();
    // InfoHideAndWait: _modules.PerformanceCtrl._currentMode = constants[4]
    // (0, Fps30).
    const RESUME: [u8; 16] = [0x6a, 0xff, 0xa0, 0, 0x0b, 0x0a, 0x10, 0, 0x55, 0x0b, 0x0a, 0xff, 0x6a, 0xff, 0xa1, 0];
    let (mut found, mut resumes) = (false, false);
    let mut at = 0;
    while let Some(i) = scn.get(at + 1..).and_then(|rest| find(rest, b"XBIN4\x12\x02")) {
        at += 1 + i;
        // A script: its size, then where its name is (length, text).
        let (Some(size), Some(name)) = (word(at + 8), word(at + 0x10)) else { break };
        let name = at + name as usize;
        let Some(name) = word(name).and_then(|n| scn.get(name + 4..name + 4 + n as usize)) else { continue };
        // Its constants: their size, then each.
        let constants = |want: &[u32]| (0..want.len()).all(|i| word(at + 0x28 + 4 * i) == Some(want[i]));
        match name {
            b"Scn.Step.PerformanceCtrl" => {
                let code = scn.get(at..at + size as usize).ok_or("cut short")?;
                let set = find(code, &SET).filter(|i| find(&code[i + 1..], &SET).is_none() && constants(&[0x1c, 1, 2, 0, 30, 60]));
                let set = set.ok_or("another frame rate script")?;
                edits.push((at + set + 2, 0)); // constants[0]: 1, Fps60
                found = true;
            }
            b"Scn.Step.GamePause.Manager" => {
                let code = scn.get(at..at + size as usize).ok_or("cut short")?;
                let set = find(code, &RESUME).filter(|i| find(&code[i + 1..], &RESUME).is_none() && word(at + 0x3c) == Some(0) && word(at + 0x40) == Some(1));
                edits.push((at + set.ok_or("another pause menu")? + 6, 0x14)); // constants[5]: 1, Fps60
                resumes = true;
            }
            b"Scn.Step.Actor.Chara.Shotzo.StateAim" | b"Scn.Step.Actor.Chara.Gigatzo.StateAim" if constants(&[0x34, 1, 30]) => {
                edits.push((at + 0x30, 60));
            }
            _ => {}
        }
    }
    if found && resumes { Ok(edits) } else { Err("no frame rate script".into()) }
}

/// Registers handlers for the build-specific sites in swrc-recomp's
/// hooks.rs. A handler is inert unless that exact build supplied its site.
pub fn install_hooks(h: &mut Hle) {
    h.register_guest("sshd:audio_catchup_target", skyward_audio_catchup_target);
    h.register_guest("golf:new_save_language", golf_story_new_save_language);
}

/// Golf Story's language for a new save (LangData.Lang: 0 English,
/// 1 Japanese, 2 Chinese), from a system language: the game's closest, as
/// GetDesiredLanguage picks it from its control.nacp (English, Japanese,
/// Simplified Chinese).
pub fn golf_story_language(system: &str, supported: u32) -> u64 {
    match crate::services::set::desired_language(system, supported).0 {
        "ja" => 1,
        "zh-Hans" | "zh-Hant" => 2,
        _ => 0,
    }
}

/// Golf Story is about to store a new save's language (w8). The game never
/// asks the system (its release with Japanese and Chinese hard-codes
/// Japanese); it gets the system language's instead, English by default.
/// The constructor runs at every start, but a save's Lang file is read over
/// it afterwards: a save keeps its language (checked: a Japanese save stays
/// Japanese with the system in English).
fn golf_story_new_save_language(c: &mut GuestCall) {
    c.decline();
    let system = crate::services::set::system_language();
    let lang = golf_story_language(system, crate::services::applet::supported_languages());
    c.cpu.x[8] = lang;
    c.env.with_kernel(&mut |k| k.log_line(format!("[quirks] Golf Story: language for a save without one: {lang} (system {system})")));
}

/// Skyward Sword HD has just divided a sample position into the target ring
/// frame (w22). The current frame is [x19+0x148] and the ring has
/// [x19+0x144] frames. Its normal target is therefore always below the ring
/// size. If two separately locked stream-position reads straddle a wrap, an
/// unsigned subtraction makes the target enormous and the loop at 0x903352c
/// can never reach it because its current frame wraps at the ring size.
fn skyward_audio_catchup_target(c: &mut GuestCall) {
    c.decline(); // only adjust w22; the game's catch-up carries on
    let state = c.arg(19);
    if state == 0 {
        return;
    }
    if crate::env_flag!("SWRC_SSHD_STRMLOG") {
        let cur = c.r32(state + 0x148);
        let t = c.arg(22) as u32;
        if cur != t {
            eprintln!(
                "[strm] {:.3} s {state:x}: target {t} current {cur} ring {} block {} | 14c {} 150 {} 154 {} 158 {} 134 {} 138 {} 120 {} flags {:08x} {:08x}",
                crate::services::audren_engine::clock_us() as f64 / 1e6,
                c.r32(state + 0x144), c.r32(state + 0xf8), c.r32(state + 0x14c), c.r32(state + 0x150), c.r32(state + 0x154), c.r32(state + 0x158), c.r32(state + 0x134), c.r32(state + 0x138), c.r32(state + 0x120), c.r32(state + 0x110), c.r32(state + 0x118)
            );
        }
    }
    let target = c.arg(22) as u32;
    let frames = c.r32(state + 0x144);
    if frames != 0 && target < frames {
        return;
    }
    let current = c.r32(state + 0x148);
    // One past the end (seen many times a run) means the frame after the
    // last one: the ring's first frame, which the loop reaches by wrapping.
    // Taken literally it never matches, and the loop goes round the whole
    // ring. Anything bigger is a torn read: drop that catch-up.
    c.cpu.x[22] = if target == frames { 0 } else { current as u64 };
    if target == frames {
        static WRAPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !WRAPPED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            eprintln!("[sshd] audio catch-up target {target} is one past the ring's end: aiming at frame 0 (shown once)");
        }
        return;
    }
    static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
        eprintln!(
            "[sshd] discarded impossible audio catch-up target {target} (current {current}, ring {frames})"
        );
    }
}

/// Whether the account service lists the player among the users a program
/// left open for the one it starts next (nn::account::PopOpenUsers). The
/// console lists none unless a program stored them first. Given one,
/// Civilization VII takes its id but never keeps the handle, and crashes
/// using it. Bayonetta 3 takes a stored user as "the game restarted
/// itself" and starts in its Chapter Select (pc20) instead of the title, a
/// collage that never takes input. Other games get what they always got:
/// of those tried here only Breath of the Wild 1.9 asks.
pub fn lists_stored_users(program_id: u64) -> bool {
    !matches!(program_id, CIVILIZATION_7 | BAYONETTA_3)
}

/// Whether an asynchronous nn::friends call tells the program when it is done
/// (services/sdk.rs, FriendService), as on the console. Civilization VII
/// waits for its friend list before its first frame. Other games never got
/// the event: one that polls for it would go on to read an empty list.
pub fn completes_friend_calls(program_id: u64) -> bool {
    program_id == CIVILIZATION_7
}

/// Whether svcResetSignal says that an event was not signalled, as on the
/// console. nn::os::TryWaitSystemEvent asks nothing else of an event that
/// clears itself, so without it such an event always looks signalled:
/// Civilization VII saw the screen change size every frame, and takes no
/// controller for five seconds after that. Mario Kart 8 Deluxe saw its
/// add-on content list change every frame, so its start-up check of the
/// contents key began again every frame and the boot sequence, which waits
/// for one check to finish, mostly never saw it finish (title in ~1 start
/// in 5). Groove Coaster likewise saw its add-on list change, and asked
/// "DLC downloaded. Re-enter SELECT MUSIC?" each time its song list came
/// up. Bowser's Fury, handheld, runs its main loop twice per picture (30 fps
/// on the console) and holds each pass to a vsync with TryWaitSystemEvent on
/// the display's vsync event: always "signalled", it made two game steps per
/// 60 Hz present, and the game ran at double speed or more on the Steam Deck.
/// Pikmin 4 polls nn::audio's output-device notification
/// (AcquireAudioDeviceNotificationForOutput) every frame and, when it looks
/// signalled, has Wwise replace its output (AK::SoundEngine::ReplaceOutput):
/// a new audout output about 13 times a second, each living ~80 ms.
/// Other games were all brought up on the old answer.
pub fn tells_unsignaled_resets(program_id: u64) -> bool {
    matches!(program_id, CIVILIZATION_7 | MARIO_KART_8_DELUXE | GROOVE_COASTER | WORLD_3D | PIKMIN_4)
}

/// Whether continuing a save presses A past the title by itself (input.rs,
/// AUTO_CONTINUE_AT: frames measured on Shield's opening). Other games'
/// openings differ, so it is off for them.
pub fn auto_continue(program_id: u64) -> bool {
    matches!(program_id, SWORD | SHIELD)
}

/// The alias region's size for a process with a system resource size
/// (VAMM). Scarlet and Violet's nninitStartup sets up a StandardAllocator
/// over a 12 GB reservation (nn::os::AllocateAddressRegion, which the
/// SDK aligns to 1 GB for regions that big) and aborts if it doesn't fit:
/// the console's 64 GB alias region holds it, our 8 GB one didn't. They get
/// 16 GB (32 to 48 GB, still inside the reservation); the application pool
/// bounds what is committed (svcMapPhysicalMemory). Found by nxnative
/// (github.com/seedds/nxnative, dm/games/0100A3D008C5C000; MIT), which
/// caps the request instead.
pub fn vamm_alias_size(program_id: u64) -> u64 {
    if let Some(v) = crate::envs::var("SWRC_ALIAS_SIZE").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
        return v;
    }
    // Arceus: 16 GB for its start-up allocator (32 GB in the original code,
    // swrc-recomp's hooks.rs), and room beside it.
    if program_id == ARCEUS {
        return 0x6_0000_0000;
    }
    // 0100606026F12000 (Unreal Engine 5): its nnMain reserves 62 GB with
    // nn::os::AllocateAddressRegion (0xF_8000_0000 unless a host argument
    // sets the size) and calls exit(1) if that fails, before opening any
    // file. A console's alias region is 64 GB; so is this one (32 to 96 GB,
    // inside the 128 GB host reservation).
    // Mario & Luigi: Brothership (Unreal Engine 4) does the same
    // (FSwitchPlatformMemory::StaticInit: ResultOutOfVirtualAddressSpace,
    // then exit, in 8 GB).
    // Pikmin 4 (Unreal Engine 4), Dragon Quest Monsters: The Withered
    // World and Dragon Ball FighterZ (Unreal Engine 4) too.
    if matches!(program_id, UE5_0100606026F12000 | MARIO_LUIGI_BROTHERSHIP | PIKMIN_4 | DQM_WITHERED_WORLD | DRAGON_BALL_FIGHTERZ) {
        return 0x10_0000_0000;
    }
    // Paper Mario: The Origami King: nninitStartup starts a
    // StandardAllocator with no address and 0xF_8000_0000 bytes, which
    // reserves 62 GB of address space; in 8 GB the SDK's assertion stopped
    // the game before any service was used (StandardAllocator::Initialize).
    // Pokémon Legends: Z-A: nninitStartup's StandardAllocator has no
    // address and 12 GB (StandardAllocator::Initialize aborted in 8 GB).
    // Paper Mario: The Thousand-Year Door does as Origami King (its
    // aligned_alloc's first call starts the allocator; abort in 8 GB).
    if matches!(program_id, PAPER_MARIO_ORIGAMI_KING | PAPER_MARIO_TTYD | LEGENDS_ZA) {
        return 0x10_0000_0000;
    }
    // Xenoblade Chronicles 3: its own allocator (set up before nnMain)
    // reserves its address space with nn::os::AllocateAddressRegion and
    // doesn't check the result: in 8 GB the first block it committed was at
    // address 0, and the game stopped in memset before any picture.
    if program_id == XENOBLADE_3 {
        return 0x10_0000_0000;
    }
    // Mario Golf: Super Rush: nninitStartup sets up such an allocator too.
    // Civilization VII: its JavaScript engine (V8) reserves 4 GB aligned to
    // 4 GB for its heap, and stops if it can't. Mario Strikers: Battle
    // League starts one with no address and 10 GB at start-up.
    if matches!(program_id, SCARLET | VIOLET | GOLF_SUPER_RUSH | CIVILIZATION_7 | MARIO_STRIKERS) {
        0x4_0000_0000
    } else {
        crate::kernel::layout::VAMM_ALIAS_SIZE
    }
}

/// The language nn::oe::GetDesiredLanguage answers with: the console's
/// language if the game has it, else the closest one it has. Xenoblade
/// Chronicles 3 has British English only (its control data lists no
/// American English), and a console set to American English answers "en-GB"
/// for it; with "en-US" the game asked for menu/font/bf3_us.wisty, which
/// isn't in its archive, and stopped on the missing style before the title.
pub fn language_instead(program_id: u64, lang: &'static str) -> &'static str {
    if program_id == XENOBLADE_3 && lang == "en-US" { "en-GB" } else { lang }
}

/// The memory the process may use. Scarlet and Violet's start-up maps
/// all it can get, frees most of it and keeps the rest as cached pages,
/// which the SDK lets go of only when a map fails at the application
/// pool's real limit (nxnative's `app_pool 0xCD500000` with
/// `mem_map_limit on`, dm/games/0100A3D008C5C000; MIT).
/// SWRC_TOTAL_MEMORY=<hex> overrides it, for testing.
pub fn total_memory(program_id: u64) -> u64 {
    if let Some(v) = crate::envs::var("SWRC_TOTAL_MEMORY").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
        return v;
    }
    if matches!(program_id, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA) {
        0xCD50_0000
    } else {
        crate::kernel::layout::TOTAL_MEMORY
    }
}

/// The largest heap svcSetHeapSize grants (the heap region is 6 GB). Metroid
/// Prime Remastered's CMemory::InitHeap (0x8053bac) takes the largest heap
/// it can get (a search up to 6 GB), but its small-block allocator keeps
/// 32-bit offsets from the heap's start: with 6 GB it handed out a block
/// 4 GB up (0x201c00000) that a free then sent to the wrong heap. 3.125 GB
/// is about what a console leaves an application.
pub fn heap_limit(program_id: u64) -> u64 {
    if program_id == METROID_PRIME_REMASTERED { 0xC800_0000 } else { u64::MAX }
}

/// Whether several people take turns on one console in this game (each a
/// user of their own: Animal Crossing's residents and party play), so
/// Homeport asks who is playing at start even while there is one user.
pub fn multi_user(program_id: u64) -> bool {
    program_id == ACNH
}

/// The engine's memory budget table in `main` (u64 sizes: cSys, cGfx,
/// cRes, cSnd, cScene, cOthers; the last is "whatever is left"). On PC
/// the system budget (cSys) runs out during start-up, because host
/// threads don't run in the console's order: a heap is created with "the
/// rest" of cSys before another is trimmed. Moving 64 MiB from cOthers to
/// cSys fixes it. Found by Project Dodo (github.com/Nycolazs/ProjectDodo,
/// MIT, games/acnh/game.cpp), whose per-build table this is.
const ACNH_BUDGETS: &[(&str, u64, [u64; 6])] = &[
    ("1.0.0", 0x29d_4de0, [0xc0d_f000, 0xa00_0000, 0x422_71f8, 0x810_0000, 0x22c0_0000, 0x607b_2000]),
    ("2.0.7", 0x399_06a8, [0xa7d_f000, 0x990_0000, 0x4a2_71f8, 0x90_0000, 0x23d0_0000, 0x65e0_0000]),
    (
        "3.0.2/3.0.3",
        0x404_d658,
        [0xa8d_f000, 0x990_0000, 0x4a2_71f8, 0x90_0000, 0x23d0_0000, 0x65e0_0000],
    ),
];
const ACNH_SYS_EXTRA: u64 = 64 << 20;

/// Applies the patches for the program being started, and settles what
/// depends on the game's SDK version.
pub fn apply(k: &mut Kernel, layout: &Layout) {
    crate::nvn::set_api_version_for_sdk(sdk_version(k, layout));
    if k.program_id == MARIO_STRIKERS {
        // NintendoSDK 13.3, but it stops at start (a trap right after
        // nvnBootstrapLoader) unless the driver reports 55 and minor >= 12.
        crate::nvn::set_api_version_for_game((55, 15), "Mario Strikers: Battle League");
        // Its movie player holds back a movie until 7 pictures are decoded
        // ahead (and holds every one it takes until then). With 4 output
        // buffers that never happened: the loading screen after quitting a
        // lesson or a match waited on its movie for good.
        crate::movie::set_video_outputs(8);
        k.log_line("[quirks] Mario Strikers: Battle League: 8 movie output buffers".to_string());
    }
    if k.program_id == crate::services::ocw::SMM2 {
        // Mii textures packed as the console packs them (nvn/layout.rs).
        crate::nvn::layout::set_tight_alignment(true);
        k.log_line("[quirks] Super Mario Maker 2: textures aligned to 512 bytes".to_string());
    }
    if firered_leafgreen(k.program_id) {
        // Its shaders are GLSL, compiled at its start by its own GLSLC, which
        // makes GPU code 1.16. Above the 1.14 the table reports, the set-up
        // (main+0x62604) leaves the compiler object as it was allocated, and
        // the first compile read a wild pointer from it.
        crate::nvn::set_device_info_override(0x30, 16);
    }
    if k.program_id == BAYONETTA_3 {
        // NintendoSDK 13.3 (the SDK rule gives 53.313), but its start-up
        // wants NVN 55 with a minor version of 12 or more (0x8d1b6c8) and
        // otherwise skips its graphics set-up, then crashes shutting down
        // (a null read in 0x8b885a0).
        crate::nvn::set_api_version_for_game((55, 15), "Bayonetta 3 wants NVN 55");
        // Its shader binaries are newer than the GLSLC GPU code versions
        // the table reports (minor 5 to 14): every program was refused
        // (nvnProgramInitialize, then Finalize without SetShaders) and the
        // same crash followed. A wide range lets them load (the shaders
        // are translated, whatever the version).
        crate::nvn::set_device_info_override(0x30, 99);
        crate::nvn::set_device_info_override(0x31, 0);
        // Its scene is drawn by MultiDrawElementsIndirectCount with
        // arguments its culling compute shaders (DispatchComputeIndirect)
        // write: buffer copies and clears in GPU order, indirect dispatches
        // executed, instance counts read on the GPU.
        crate::vk::set_gpu_copies(true);
        crate::vk::set_gpu_indirect(true);
        // Some of its draws write images.
        crate::vk::set_storage_images(true);
        // Its exposure is worked out by draws with no target bound (their
        // fragment shaders write it to a storage buffer). Skipped, it stayed
        // 0 and the frame's composite (colour * 1/exposure) came out black.
        crate::vk::set_empty_targets(true);
        // Its colour-grading table is a 256x16 strip of 16 slices (one mip
        // level). With forced anisotropic filtering the dark parts of the
        // picture were full of red dots: the end of the slice before was
        // averaged in where two pixels read different slices.
        crate::vk::set_plain_flat_textures(true);
        k.log_line("[quirks] Bayonetta 3: GPU buffer copies, indirect dispatches and draws, storage images (SWRC_NO_GPU_COPIES=1 / SWRC_NO_GPU_INDIRECT=1 / SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        // Its depth pre-pass cuts leaves, hair and paper to shape; the colour
        // pass (depth EQUAL) draws the whole card and relies on the test.
        // Loosened, hedges, trees and the narration's clouds were solid cards.
        crate::nvn::exact_depth_equal();
        k.log_line("[quirks] Bayonetta 3: depth EQUAL kept exact".to_string());
        // Nearly all its textures are ASTC: decoded to RGBA8 they took 9 GB
        // on a PC after some minutes, and more than a Steam Deck may use.
        crate::vk::set_astc_bc7(true);
        k.log_line("[quirks] Bayonetta 3: ASTC textures kept as BC7 (SWRC_NO_ASTC_BC7=1: RGBA8)".to_string());
    }
    if k.program_id == ACNH {
        acnh_budget(k, layout);
        acnh_report_wait(k, layout);
        // Its font engine (nn::fontll, no lock) raced between threads the
        // console keeps on one core; the recompiler now runs that library
        // one thread at a time (emit.rs SERIALIZED). Emulated core
        // scheduling, the first fix, made frames of 50-130 ms on the island.
    }
    if unreal_engine(k.program_id) {
        // Unreal Engine's compute passes write images and texel buffers
        // (RWBuffer<>), and the CPU reads some results back (a count read
        // back after "New Game" went below zero and the game crashed
        // loading the opening; the copy order and fences below fixed that).
        crate::vk::set_storage_images(true);
        crate::vk::set_storage_on_demand(true);
        crate::vk::set_texel_buffers(true);
        crate::vk::set_import_written(true);
        // Copied guest memory (a Steam Deck): buffer copies the GPU should
        // do in order, after the passes before them, were done by the CPU
        // at once. The game read a value not written yet and crashed in
        // its own code (function 0x9653350, a read at guest 0x104) a few
        // hundred frames in; SWRC_NO_HOST_IMPORT=1 on a PC did the same.
        crate::vk::set_writes_imported(true);
        k.log_line("[quirks] 0100606026F12000: storage images and texel buffers (SWRC_NO_STORAGE_IMAGES=1, SWRC_NO_TEXEL_BUFFERS=1: off)".to_string());
        // Its font atlas is filled by buffer-to-texture copies. Done on the
        // GPU only, the texels never reached guest memory, and an image made
        // again from there later (after its first was parked and dropped)
        // showed the menu text as grey blocks.
        crate::nvn::set_texture_copies_to_memory(true);
        // It waits on syncs fenced inside its command buffers before reusing
        // its uniform ring: unsignalled, the ring was rewritten before the
        // queued work read it (a light grid shader looped ~1e9 times on
        // another shader's constants and the GPU was lost).
        crate::nvn::set_command_fences(true);
        // Buffer copies in GPU order: the CPU read back a copy of a compute
        // shader's results made before the shader ran.
        crate::vk::set_gpu_copies(true);
        // Its colour grading table (32x32x32) is drawn in one layered draw;
        // with layer 0 only, the picture in game came out grey and inverted
        // (dark where the scene was bright).
        crate::vk::set_layered_targets(true);
        crate::nvn::set_zero_layer_views_whole(true);
        // Its screen-space ray march (cs_b6871050) reads its texture
        // through a handle the translator could not trace, a 32-entry pool
        // array; bound empty, it drew hard-edged black blocks over the sky
        // and walls. The handle is separate texture and sampler slot 0.
        crate::vk::pipeline::set_pool_arrays_from_separate(!crate::env_flag!("SWRC_NO_POOL_SEPARATE"));
        // Its half-resolution scene colour (3 levels), which that ray march
        // samples, gets its smaller levels written by a compute shader
        // through views of one level each. Taken as the whole texture, every
        // view wrote level 0 and levels 1-2 stayed black.
        crate::vk::set_view_levels(!crate::env_flag!("SWRC_NO_VIEW_LEVELS"));
        // Compute shaders that fill 3D images query their size through the
        // image's own handle, which no table types: translated as 2D, the
        // Steam Deck's driver crashed on the 2D view of a 3D image bound for
        // it (vk::shader::set_tex_from_images).
        crate::vk::shader::set_tex_from_images(true);
        // Its GPU particles (Niagara) find each living particle's slot with
        // a scan over shared memory that loads four words and then stores
        // over them. The translator folded the later loads into their uses,
        // after the stores: the scan read its own results, the particles
        // landed in the wrong slots and the fires in the ground were not
        // drawn (vk::shader::set_keep_memory_loads).
        crate::vk::shader::set_keep_memory_loads(true);
        // It reads back what its compute passes write (a list of requests,
        // count first). Skipped while their shaders were translated in the
        // background (a first launch, no shaders cached), the list was never
        // written and the game crashed in its own code (function 0x9653350,
        // a read at guest 0x104) around frame 400 of loading a save:
        // compute dispatches wait for their shader (vk::shader::set_compute_waits).
        crate::vk::shader::set_compute_waits(true);
        k.log_line("[quirks] 0100606026F12000: compute dispatches wait for their shader (SWRC_NO_COMPUTE_WAITS=1: off)".to_string());
        k.log_line("[quirks] 0100606026F12000: shader memory loads kept in place (SWRC_NO_KEEP_MEMORY_LOADS=1: off)".to_string());
        // Niagara's mesh particles (the fire boards in the burning village's
        // pits) read their scale with bindless fetches whose handle is set
        // by predicated moves (float or half data). The translator dropped
        // those fetches (scale 0): in the depth pass every board was a
        // point, and the base pass, drawn where depth is equal, showed next
        // to nothing (vk::shader::set_bindless_predicated).
        crate::vk::shader::set_bindless_predicated(true);
        k.log_line("[quirks] 0100606026F12000: bindless handles through predicated moves (SWRC_NO_BINDLESS_PREDICATED=1: off)".to_string());
        // Its base pass draws over the depth its velocity pass laid down
        // with EQUAL, and leaves the cut-out to that test: the fire boards
        // in the burning village are cut into flame shapes (an alpha test
        // over scrolling noise) in the velocity pass only. Loosened to
        // GREATER_OR_EQUAL, every whole board in front of the ground was
        // drawn: blocky squares and red-orange slabs that flickered, and
        // round glowing blobs in the far pits. The two passes' depths are
        // the same here (LESS_OR_EQUAL had dropped the boards only because
        // depth is reversed), so EQUAL stays EQUAL.
        crate::nvn::exact_depth_equal();
        k.log_line("[quirks] 0100606026F12000: depth EQUAL kept exact".to_string());
        // Niagara writes the fire boards' draw arguments on the GPU each
        // frame, in slots handed out again every frame. Read when the draws
        // were recorded, they were another emitter's from a frame before:
        // a fire drew part of its mesh, or nothing (a third of the frames).
        crate::vk::set_gpu_indirect(true);
        k.log_line("[quirks] 0100606026F12000: indirect draws counted on the GPU (SWRC_NO_GPU_INDIRECT=1: off)".to_string());
        k.log_line("[quirks] 0100606026F12000: texture copies to memory, command buffer fences, GPU buffer copies, layered targets (SWRC_NO_LAYERED=1: off), pool arrays from separate slot 0 (SWRC_NO_POOL_SEPARATE=1: off)".to_string());
    }
    if matches!(k.program_id, SWORD | SHIELD) {
        // Worked before npad style-set update events existed: keep them
        // quiet, so a module built before 2 December still starts (the
        // event ran a controller refresh through a switch those builds
        // never resolved).
        crate::input::quiet_style_events();
        k.log_line("[quirks] Pokémon Sword/Shield: npad style-set update events off".to_string());
        // They take input from the console's own controls, docked too. With
        // those disconnected the SDK left the state unfilled: what was on
        // the stack played as random buttons (opening the map, saving) and
        // the controller's didn't count.
        crate::input::handheld_when_docked();
        k.log_line("[quirks] Pokémon Sword/Shield: the handheld controls stay connected when docked".to_string());
        // Their depth pre-pass cuts grass and leaves to shape; the colour
        // pass (depth EQUAL) draws the whole card and relies on the test.
        // Loosened, every plant was drawn as solid cards.
        crate::nvn::exact_depth_equal();
        k.log_line("[quirks] Pokémon Sword/Shield: depth EQUAL kept exact".to_string());
    }
    if matches!(k.program_id, LETS_GO_PIKACHU | LETS_GO_EEVEE) {
        // They take the console's own controls, a single Joy-Con or a Poké
        // Ball Plus (npad styles 0x5a), never a full controller or a pair:
        // docked, no controller was left.
        crate::input::handheld_when_docked();
        // They read the motion sensor all the time too.
        crate::input::motion_at_rest();
        k.log_line("[quirks] Pokémon: Let's Go: the handheld controls stay connected when docked, their motion sensor lies still".to_string());
    }
    if k.program_id == SPORTS_STORY {
        // Unity asks for each npad's vibration devices with its style set,
        // which nn::hid asserts holds one style (as Smash, below): with Pro
        // Controller and Joy-Con pair together it stopped at the title's
        // first A press.
        crate::input::single_style();
    }
    if k.program_id == SUPER_MARIO_GALAXY || k.program_id == SUPER_MARIO_GALAXY_2 {
        // Its emulator uploads textures as they get ready, also in the
        // middle of a render pass (barriers and vkCmdCopyImage between two
        // draws). The console's driver takes that; a PC's loses the device.
        crate::vkhle::set_split_passes(true);
        // Its vertex shaders pick one of four matrix buffers per vertex
        // (skinned models): marked NonUniform, or AMD's GPUs (the Steam
        // Deck) take the first vertex's buffer for 32 or 64 of them and
        // tear Mario and the Toads across the screen.
        crate::vkhle::nonuniform::set(true);
        // Its GX vertex data comes in SCALED and three-component 8/16-bit
        // formats. AMD's Windows driver on RX 7000/9000 lists most of them
        // but drew no level and a dark Mario (RX 9070 XT): there they are
        // read as four-component integers and converted in the shaders
        // (vkhle.rs `vfmt`; only AMD GPUs whose driver lacks some SCALED
        // formats, not NVIDIA or the Steam Deck).
        crate::vkhle::vfmt::set_amd_native(true);
        // The star pointer is aimed by turning the controller: a real
        // motion sensor turns it (gyro.rs: the Steam Deck's own, or a
        // controller's through SDL), and the mouse or a finger on the
        // screen; the right stick is the camera only (it turned both, and
        // the game played its "camera locked" sound). While L is held (not
        // used by the game) the right stick aims, for controllers without a
        // sensor, slowly enough to stop on a button: the picture is about 27
        // degrees wide for it. The game's R centres it.
        crate::input::star_pointer(0.07);
        k.log_line("[quirks] Super Mario Galaxy 1 and 2: render passes are split around the texture uploads inside them; matrix buffer arrays marked NonUniform; star pointer on the motion sensor, the mouse, or the right stick while L is held".to_string());
        // Its Wii threads all share one core (nn::os::CreateThread with no
        // core), and the Wii's OSDisableInterrupts is "raise my priority to
        // the highest" (G1 0x80420f0 -> ChangeThreadPriority(self, 0)): on
        // the console nothing else of that core runs until it's restored.
        // Display lists are built inside such a section through one global
        // writer (G1 guest 0xb31957c0), cleared when a list ends. Free-
        // running, another thread ended its list while a loader thread was
        // writing one, and the loader read through the null writer (guest
        // 0x10 in 0x8058480, a world's loading screen, 0.4.21).
        if crate::sched::enable() {
            k.log_line("[quirks] Super Mario Galaxy 1 and 2: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
        }
    }
    if PICROSS_S.contains(&k.program_id) {
        // Unity again: it asks for each npad's vibration devices with its
        // style set, which nn::hid asserts holds one style. With Pro
        // Controller and Joy-Con pair at once it stopped (svcBreak) right
        // after the graphics setup, before the first picture (Picross S9).
        crate::input::single_style();
        k.log_line("[quirks] Picross S: one npad style per controller".to_string());
        // The editions with a free trial open the trial's save to offer
        // carrying it over; an empty one made KONAMI ANTIQUES ask, then
        // hang on Yes. With no trial save the question isn't asked.
        crate::services::fs::set_foreign_saves_must_exist(true);
    }
    if k.program_id == GOLF_STORY {
        // Unity again: with a controller shown as Pro Controller and Joy-Con
        // pair at once it took no buttons at all (stuck on the title); in
        // handheld mode it played. One style per controller, as Sports Story.
        crate::input::single_style();
        k.log_line("[quirks] Golf Story: one npad style per controller".to_string());
    }
    if matches!(k.program_id, SM3DAS_64 | SM3DAS_SUNSHINE | SM3DAS_GALAXY) {
        // Each game starts its pause menu (a page of HTML, shown with -)
        // hidden when it starts and keeps it open; closed at once, it was
        // started again and again.
        if !crate::env_flag!("SWRC_SM3DAS_NO_HOLD") {
            crate::services::applet::set_held_page("launcher_pause_menu.htdocs/");
            k.log_line("[quirks] Super Mario 3D All-Stars: the pause menu page stays open, hidden (SWRC_SM3DAS_NO_HOLD=1: off)".to_string());
        }
    }
    if k.program_id == SM3DAS_LAUNCHER {
        // The launcher (NVN) draws its whole 1920x1080 window textures in
        // handheld mode too, with no window crop set: on a Steam Deck only
        // their top-left 1280x720 was shown (the title zoomed in).
        crate::nvn::set_whole_window(true);
        k.log_line("[quirks] Super Mario 3D All-Stars (launcher): the whole window texture is shown handheld".to_string());
    }
    if k.program_id == SM3DAS_64 {
        // Super Mario 64 records texture barriers into its setup command
        // buffer after ending and submitting it (vkhle.rs `recording`).
        crate::vkhle::set_rebegin(true);
    }
    if matches!(k.program_id, SM3DAS_SUNSHINE | SM3DAS_GALAXY) {
        // The Wii emulator of Super Mario Galaxy (2025), in its older form:
        // texture uploads inside render passes, as there.
        crate::vkhle::set_split_passes(true);
        // Skinned models pick their matrix buffer per vertex, as in Super
        // Mario Galaxy (2025): marked NonUniform, or a Steam Deck (RADV)
        // tears them across the screen (Mario and the gulls at Sunshine's
        // file select).
        crate::vkhle::nonuniform::set(true);
        k.log_line("[quirks] Super Mario 3D All-Stars (Sunshine, Galaxy): render passes are split around the texture uploads inside them; matrix buffer arrays marked NonUniform".to_string());
    }
    if k.program_id == SM3DAS_GALAXY {
        // GX vertex formats on AMD's Windows driver, as in Super Mario
        // Galaxy (2025).
        crate::vkhle::vfmt::set_amd_native(true);
        // The star pointer, as in Super Mario Galaxy (2025).
        crate::input::star_pointer(0.07);
        // Same thread model as Super Mario Galaxy (2025), which came from
        // this code: Wii threads made by nn::os::CreateThread with no core,
        // and OSDisableInterrupts (0x45eca4 in this 32-bit main) raises the
        // caller to priority 0 (restored by 0x45ecf4 / 0x45edbc). On the
        // console nothing else runs during such a section; free-running, two
        // threads can build display lists at once (the 2025 port's
        // loading-screen crash, 0.4.22).
        if crate::sched::enable() {
            k.log_line("[quirks] Super Mario 3D All-Stars (Galaxy): emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
        }
    }
    if k.program_id == DQM_WITHERED_WORLD {
        // Unreal Engine, as Pikmin 4: one npad style per controller (its
        // vibration handles), a millisecond timer for its frame pacing, and
        // command lists unused for 300 frames freed.
        crate::input::single_style();
        fine_timer();
        crate::nvn::set_stale_lists(300);
        k.log_line("[quirks] Dragon Quest Monsters: The Withered World: one npad style per controller, millisecond timer, command lists unused for 300 frames freed".to_string());
    }
    if k.program_id == DKC_TROPICAL_FREEZE {
        // Retro's CNXJoyCon_NPad::ReadPadState reads a second six-axis
        // handle whenever the style set has the Joy-Con pair's bit: with
        // Pro Controller and Joy-Con pair together nn::hid gave one handle
        // (Full Key's) and the empty second one stopped it (svcBreak in
        // GetSixAxisSensorStates) at its first controller poll, as Metroid
        // Prime Remastered.
        crate::input::single_style();
        // Its movies (movies/*.mp4, H.264 + AAC; the opening plays while the
        // first level loads): NMovie takes pictures until none is left.
        // Paced by the wall clock the same picture came back every time, so
        // the loop never ended and the game hung on a black screen.
        crate::movie::set_title_paced(true);
        // Its renderer (REV4) gives Aux effects in the older parameter
        // layout, on the final mix too: read as the newer one they had no
        // buffer and the whole game was silent, as Mario Kart 8 Deluxe.
        crate::services::audren_engine::set_old_aux_layout(true);
        k.log_line("[quirks] Donkey Kong Country: Tropical Freeze: one npad style per controller, movie pictures in order with their own times, Aux effects in the older layout".to_string());
    }
    if k.program_id == DRAGON_BALL_FIGHTERZ {
        // Unreal Engine 4, as Pikmin 4: one npad style per controller (its
        // vibration handles), a millisecond timer for its frame pacing, and
        // command lists unused for 300 frames freed.
        crate::input::single_style();
        fine_timer();
        crate::nvn::set_stale_lists(300);
        // Its texture uploads size each mip level's staging buffer from
        // nvnTextureGetViewOffset (the next level's offset less this one's).
        // With 0 for every level each buffer came out empty (a 16-byte heap
        // block) and the mip's texels were copied over the heap around it
        // (lock-free allocator and malloc free lists): host crashes in
        // 0x878aabc and 0x87dd360 before the first frame.
        crate::nvn::objects::set_view_offsets(true);
        // It copies cooked, already swizzled texels into sparse textures:
        // their blocks are at most one 64 KB sparse tile high (layout.rs).
        crate::nvn::layout::set_sparse_tiles(true);
        // Its characters are skinned from bone matrices in buffer textures
        // (RGBA32F): read as block-linear 2D textures, every fighter in
        // Training drew as a burst of spikes.
        crate::vk::set_buffer_textures(true);
        k.log_line("[quirks] Dragon Ball FighterZ: one npad style per controller, millisecond timer, command lists unused for 300 frames freed, texture view offsets, sparse texture tiles, linear buffer textures".to_string());
    }
    if k.program_id == METROID_PRIME_REMASTERED {
        // NintendoSDK 12.3 (the SDK rule gives 53.313), but its device set-up
        // (NVNManaged::CDevice::Init, 0x8103b48) wants NVN 55 with a minor
        // version over 7: otherwise its render thread quits and the main
        // thread waits for a frame token forever (no picture).
        crate::nvn::set_api_version_for_game((55, 15), "Metroid Prime Remastered wants NVN 55");
        // It takes two six-axis handles for a Joy-Con pair and reads the
        // second whenever the style set has the pair's bit: with Pro
        // Controller and Joy-Con pair together nn::hid gave one handle (Full
        // Key's) and the empty second one stopped it (svcBreak in
        // GetSixAxisSensorStates) at its first controller poll.
        crate::input::single_style();
        // Its movie player (NMovie) takes a fresh picture buffer for every
        // decoder output and keeps each until the picture's time comes:
        // handed the current picture again and again (about eight times a
        // frame) it kept them all, ran out of memory in the intro movie and
        // its NuCachedSource2 read a file into the null page it got.
        crate::movie::set_title_paced(true);
        // Its 3D world was black but for emissive bits (lamps, the HUD):
        // the lighting passes need storage images and the front faces the
        // other way round (as Xenoblade Chronicles 2's light-probe volumes);
        // and its sparse textures (virtual pools mapped 64 KB page by page,
        // Samus's suit among them) had no memory of their own (runs g3, x1-x3).
        crate::vk::set_storage_images(true);
        crate::nvn::FLIP_FRONT.store(true, std::sync::atomic::Ordering::Relaxed);
        crate::nvn::VIRTUAL_OWN_MEMORY.store(true, std::sync::atomic::Ordering::Relaxed);
        // Its reflection cube (128x128x6, R11G11B10) is drawn every frame
        // with one geometry-shader draw per level that picks the face with
        // gl_Layer, into a view of all six layers. Rendered as layer 0 only,
        // faces 1-5 kept whatever the image held, and the gunship and the
        // metal platforms shone white and rainbow (runs x6, e2; e3 fixed).
        crate::vk::set_layered_targets(true);
        k.log_line("[quirks] Metroid Prime Remastered: NVN 55, one npad style per controller, heap up to 3.125 GB, title-paced movie pictures, storage images, front faces flipped, virtual pools with memory of their own, layered render targets".to_string());
    }
    if k.program_id == PIKMIN_4 {
        // Unreal Engine asks for each npad's vibration devices with its
        // style set, which nn::hid asserts holds one style: with Pro
        // Controller and Joy-Con pair together it stopped (svcBreak in
        // GetVibrationDeviceHandles) a few frames after start.
        crate::input::single_style();
        // GPU-side writes (vk::side_writes, Pluckomp's memory model) are not
        // on for Pikmin: the blue screens they were tried for came from
        // leaked audio output threads (services::System::keep_output), and
        // they cost ~3 ms of write-watch polling a frame. Opt in with
        // SWRC_GPU_SIDE_WRITES=1.
        // Unreal paces its 30 fps frames with short sleeps (6-25 ms asked),
        // which overslept by 10-15 ms in our runs (20-23 fps); a millisecond
        // timer as for Kingdom Hearts. (Rust's sleep already uses a fine
        // timer; the oversleeps also came with a busy PC, so this may not be
        // what helped: 29 fps in later runs, with the list leak below fixed
        // too.)
        fine_timer();
        // It records its command lists into memory we never hear of (no
        // AddCommandMemory) and submits each once, so none was ever recorded
        // over and every list stayed: the Rust heap grew by 2.7 GB a minute
        // once play began (20 GB private after six minutes; twice the PC
        // stopped with a blue screen about ten minutes in). Lists unused for
        // 300 frames (10 s) go.
        crate::nvn::set_stale_lists(300);
        k.log_line("[quirks] Pikmin 4: one npad style per controller, millisecond timer, command lists unused for 300 frames freed".to_string());
        // It offers to import the demo's save (0100E0B019974000) when it
        // can open one, as Unicorn Overlord does: given an empty one, every
        // first start stopped at that question.
        crate::services::fs::set_foreign_saves_must_exist(true);
        k.log_line("[quirks] Pikmin 4: the demo's save is only found if there is one".to_string());
    }
    if k.program_id == THEATRHYTHM_FBL {
        // Unity again: it asks for each npad's vibration devices with its
        // style set, which nn::hid asserts holds one style. With both it
        // stopped (svcBreak) at its first frames, before the title.
        crate::input::single_style();
        // It offers to carry over the demo's save (01004C5018BC4000) when
        // it can open one: given an empty one, it said "Save data has been
        // corrupted" and asked again, as Unicorn Overlord does.
        crate::services::fs::set_foreign_saves_must_exist(true);
        // Its movies (Unity's VideoPlayer) keep their own clock. When the
        // game stalls (300 ms is enough) it seeks to the next keyframe and
        // takes no picture until one reaches its time: paced by the wall
        // clock, which starts at the first picture copied, none ever did
        // and the opening stopped on one picture (SWRC_MOVIE_HITCH shows it).
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Theatrhythm Final Bar Line: one npad style per controller; the demo's save is only found if there is one; movie pictures in order with their own times".to_string());
    }
    if k.program_id == SUPER_MARIO_RPG {
        // Unity again: it asks for each npad's vibration devices with its
        // style set, which nn::hid asserts holds one style. With both it
        // stopped right after the controller check at start-up.
        crate::input::single_style();
        k.log_line("[quirks] Super Mario RPG: one npad style per controller".to_string());
        // Reversed depth (Unity): its colour passes test EQUAL against a
        // depth pre-pass. Loosened to LESS_OR_EQUAL they failed: Mario's
        // Pad had no ground (sky under his feet), his house white walls.
        crate::nvn::follow_depth_direction();
        k.log_line("[quirks] Super Mario RPG: depth-equal passes follow reversed depth".to_string());
    }
    if k.program_id == SMASH {
        // It asks for each npad's vibration devices with the npad's style
        // set, which nn::hid asserts holds one style: a controller shows
        // up as a Pro Controller only (not also a Joy-Con pair), as on
        // the console.
        crate::input::single_style();
        // It takes every connected npad as a player of its own: in handheld
        // mode (a Steam Deck) player 1 written to the console's controls
        // too showed up as a second player moving with the first.
        crate::input::no_handheld();
        k.log_line("[quirks] Super Smash Bros. Ultimate: one npad style per controller, no separate console controls".to_string());
        // Its skinning runs in compute shaders writing storage buffers its
        // vertex shaders then read. Where guest memory is copied to the GPU
        // (AMD on Linux: a Steam Deck), those writes went to the copy and
        // were lost: stages drawn black, or as huge flat shapes. The pools
        // the GPU writes are imported there (vk/mod.rs).
        crate::vk::set_import_written(true);
    }
    if k.program_id == BRILLIANT_DIAMOND || k.program_id == SHINING_PEARL {
        // Unity reads player 1 as both a Pro Controller and a Joy-Con
        // pair when the npad reports both styles, and then takes no
        // buttons from it: docked, the menus never moved. One style per
        // controller, as on the console.
        crate::input::single_style();
        // Forced anisotropic filtering averaged its colour-grading strip
        // (one mip level) across slices: green and cyan speckles at bright
        // edges. Not for single-level textures here.
        crate::vk::set_plain_flat_textures(true);
        // Where guest memory is copied to the GPU (AMD on Linux: a Steam
        // Deck), the player and other skinned models weren't drawn and
        // lit windows stayed dark: GPU writes to storage buffers went to
        // the copy ("is a copy (not imported): writes to it are lost").
        // Importing only the written pools (Smash's way) stalled at the
        // first frame; importing all of guest memory draws them, at about
        // the same speed (median 28.6 fps in Twinleaf). No change on a PC.
        crate::vk::set_host_import(true);
        // Constants updated between draws ended the render pass every time
        // (536 passes of 555 draws a frame on Route 201).
        crate::vk::updates::set_kept_updates(true);
        k.log_line("[quirks] Pokémon Brilliant Diamond / Shining Pearl: one npad style per controller, no forced anisotropy on single-level textures, guest memory imported on a Steam Deck".to_string());
    }
    if k.program_id == RESCUE_TEAM_DX {
        // Unity, as Shining Pearl: one style per controller, and no forced
        // anisotropic filtering on single-level textures (colour-grading
        // strips).
        crate::input::single_style();
        crate::vk::set_plain_flat_textures(true);
        // Its dungeon floors are quads whose vertices it writes into a
        // ring buffer; imported in place, the GPU read that memory after
        // the game had moved on and the later quads were lost (black room
        // shapes, now and then a huge green triangle). Copied when the
        // draws are recorded, as a Steam Deck does, they are complete.
        crate::vk::set_copy_guest_memory(true);
        k.log_line("[quirks] Pokémon Mystery Dungeon: Rescue Team DX: one npad style per controller, no forced anisotropy on single-level textures, guest memory copied (SWRC_HOST_IMPORT=1: imported)".to_string());
    }
    if k.program_id == LUIGIS_MANSION_3 {
        // Dynamic resolution: its temporal anti-aliasing draws into a
        // 1920x1080 target and reads it back next frame as a smaller
        // texture at the same address. Made from guest memory, that texture
        // held no picture: the image went dark, then black for good.
        crate::vk::set_view_carry(true);
        k.log_line("[quirks] Luigi's Mansion 3: smaller textures of a target get its corner (SWRC_NO_VIEW_CARRY=1: off)".to_string());
    }
    let sixty = SIXTY.load(std::sync::atomic::Ordering::Relaxed) || crate::env_flag!("SWRC_FPS60");
    if sixty && k.program_id == KIRBY_FORGOTTEN_LAND {
        crate::services::fs::edit_file("/basil/Scn.bin", kirby_sixty);
        k.log_line("[quirks] Kirby and the Forgotten Land: 60 fps in the stages (the player's setting)".to_string());
    }
    if k.program_id == DQM_WITHERED_WORLD {
        dqm_frame_rate(k, layout, sixty);
    }
    if k.program_id == KIRBY_FORGOTTEN_LAND && crate::headroom::start(k.program_id, sixty) {
        k.log_line("[quirks] Kirby and the Forgotten Land: measuring whether 60 fps would hold (headroom.rs; nothing changes)".to_string());
    }
    if k.program_id == KIRBY_FORGOTTEN_LAND {
        // It too passes GetNpadStyleSet's result to
        // GetVibrationDeviceHandles, which aborts unless it is one style.
        crate::input::single_style();
        k.log_line("[quirks] Kirby and the Forgotten Land: one npad style per controller".to_string());
        // Compute shaders write its 3D scenes' images: without them every
        // scene after the opening movie was black.
        crate::vk::set_storage_images(true);
        k.log_line("[quirks] Kirby and the Forgotten Land: storage images (SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        // (Only the two fog volumes are ever bound so.)
        crate::vk::set_storage_on_demand(true);
        // Its tone mapping reads the picture it draws over: garbage tiles
        // on the Steam Deck.
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Kirby and the Forgotten Land: draws read copies of their own targets (SWRC_NO_SELF_READS=1: off)".to_string());
        // Its materials multiply by the vertex colour's fourth component
        // also for meshes without one: the world map's trees were black.
        crate::nvn::set_missing_input_w_one(true);
        k.log_line("[quirks] Kirby and the Forgotten Land: missing vertex inputs read 0, 0, 0, 1".to_string());
        // A first run (no pipelines built yet) skipped a few draws for a
        // frame or two while their pipelines were made (Steam Deck, empty
        // cache: 10 at the beach's first frame, 5 on the way into the
        // forest). Its shader libraries are all built at start, so a
        // waiting draw only links: no visible stall.
        if !crate::env_flag!("SWRC_KIRBY_ASYNC") {
            crate::vk::pipeline::set_draws_wait(true);
            k.log_line("[quirks] Kirby and the Forgotten Land: draws wait for their pipelines (SWRC_KIRBY_ASYNC=1: off)".to_string());
        }
        // "Use", at "Would you like to connect online?", shows an agreement,
        // a page only the player can accept. Closed, the game asks again.
        crate::services::applet::set_page_notice(
            "agreement.htdocs/",
            "Kirby's online features aren't available in Homeport: its online agreement can't be shown here. Choose Do Not Use to play.",
        );
    }
    if k.program_id == KIRBY_DREAM_LAND {
        // As Forgotten Land: GetNpadStyleSet's result goes to
        // GetVibrationDeviceHandles, which aborts unless it is one style
        // (it aborted at the first frames).
        crate::input::single_style();
        k.log_line("[quirks] Kirby's Return to Dream Land Deluxe: one npad style per controller".to_string());
        // Compute shaders write images (two each frame from the title on,
        // light clustering by the look of their work grids).
        crate::vk::set_storage_images(true);
        k.log_line("[quirks] Kirby's Return to Dream Land Deluxe: storage images (SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        // Two or three draws a frame, from the opening movie on, sample the
        // colour target they render into (PC run with SWRC_SELF_READS=1:
        // 2.0-3.0 a frame in place). Read in place without a feedback loop,
        // an AMD GPU (compressed targets; ROG Xbox Ally X on Windows) drew
        // coloured block noise over movies and stages; NVIDIA happened to
        // show the picture. As Forgotten Land and Wonder.
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Kirby's Return to Dream Land Deluxe: draws read their own targets in feedback loops or copies (SWRC_NO_SELF_READS=1: off)".to_string());
        // "Connect", at "Would you like to connect online?", shows an
        // agreement only the player can accept; closed, the game asks again.
        crate::services::applet::set_page_notice(
            "agreement.htdocs/",
            "Kirby's online features aren't available in Homeport: its online agreement can't be shown here. Choose Don't Connect to play.",
        );
    }
    if matches!(k.program_id, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA) {
        // They pass GetNpadStyleSet's result straight to
        // GetVibrationDeviceHandles, which aborts unless it is one style.
        crate::input::single_style();
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: one npad style per controller".to_string());
        // The player walks with the Handheld npad's stick only: docked, with
        // it unplugged, menus took the controller but the player stood
        // still (up alone moved a step).
        crate::input::handheld_when_docked();
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: handheld controls connected when docked".to_string());
        // Reversed depth: the second pass over a depth pre-pass (EQUAL,
        // loosened) tests GREATER_OR_EQUAL; LESS_OR_EQUAL left characters
        // and props see-through outdoors.
        crate::nvn::follow_depth_direction();
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: depth-equal passes follow reversed depth".to_string());
    }
    if k.program_id == CIVILIZATION_7 {
        // Its depth pre-pass cuts leaves to shape; the colour pass (depth
        // EQUAL) draws the whole card and relies on the test. Loosened,
        // leaves were pale solid cards (and, loosened the usual way, leaders
        // were missing: its depth is reversed).
        crate::nvn::exact_depth_equal();
        k.log_line("[quirks] Civilization VII: depth EQUAL kept exact".to_string());
        // The map's ground is made by compute shaders that write images.
        // (Its colours are an sRGB one.)
        crate::vk::set_storage_images(true);
        // SWRC_NO_SRGB_STORAGE / SWRC_NO_VIEW_LEVELS / SWRC_NO_STORAGE_ON_DEMAND:
        // each part off, to find what draws squares over water on a Deck.
        crate::vk::set_srgb_storage(!crate::env_flag!("SWRC_NO_SRGB_STORAGE"));
        // ... through views of one mip level, also to make the next levels.
        crate::vk::set_view_levels(!crate::env_flag!("SWRC_NO_VIEW_LEVELS"));
        // Compute shaders that fill 3D images query their size through the
        // image's own handle, which no table types: translated as 2D, the
        // Steam Deck's driver crashed on the 2D view of a 3D image bound for
        // it (vk::shader::set_tex_from_images).
        crate::vk::shader::set_tex_from_images(true);
        crate::vk::set_storage_on_demand(!crate::env_flag!("SWRC_NO_STORAGE_ON_DEMAND"));
        k.log_line("[quirks] Civilization VII: storage images".to_string());
        // It copies every object's place and look into one buffer at the
        // start of each frame. Copied early, the frame before it lost its
        // rocks, trees and animals: one picture in ten flashed.
        crate::vk::set_gpu_copies(true);
        k.log_line("[quirks] Civilization VII: buffer copies on the GPU (SWRC_NO_GPU_COPIES=1: off)".to_string());
        // Its shaders write storage buffers of 1 MB. Where guest memory is
        // copied to the GPU (AMD on Linux: a Steam Deck), each use made a
        // copy and lost what was written: 8 GB of copies in the first menu,
        // and the graphics driver hung.
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Civilization VII: pools the GPU writes imported where memory is copied".to_string());
        // Two of its compute shaders shuffle and vote across a warp: run
        // in groups of 64 (AMD, a Steam Deck), rivers and lakes showed sand-
        // coloured squares. SWRC_NO_WARP32=1: off.
        crate::vk::set_warp32(true);
        k.log_line("[quirks] Civilization VII: shaders run in subgroups of 32, indirect draws counted on the GPU (SWRC_NO_WARP32=1, SWRC_NO_GPU_INDIRECT=1: off)".to_string());
    }
    if matches!(k.program_id, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA | XENOBLADE_3 | XENOBLADE_2) && !crate::env_flag!("SWRC_SV_NO_FEEDBACK") {
        // They skin characters on the GPU with transform feedback: a
        // vertex-only draw under rasterizer discard captures the skinned
        // vertices into buffers the character draws then read. Captures are
        // emulated: the vertex shader stores its outputs (vk/shader.rs).
        // SWRC_SV_NO_FEEDBACK=1: not captured.
        crate::vk::shader::set_feedback(true);
        k.log_line("[quirks] transform feedback captured (SWRC_SV_NO_FEEDBACK=1: off)".to_string());
    }
    if k.program_id == XENOBLADE_2 {
        // Xenoblade Chronicles 3's engine, five years younger, and the same
        // fixes (see XENOBLADE_3 below for each one's story). Without the
        // exact depth EQUAL and stencil views every lit surface of the
        // opening was covered in maze-like moiré patterns (run fb1 against
        // fb2); kept updates order its bone-matrix writers, and the pools
        // the GPU writes are imported where memory is copied (a Steam Deck).
        crate::nvn::exact_depth_equal();
        crate::vk::set_stencil_views(true);
        crate::vk::updates::set_kept_updates(true);
        crate::vk::set_import_written(true);
        // Its ambient light picks each pixel's light probes from a buffer of
        // probe indices (R32G32_UINT) that the probe volumes fill: each
        // volume marks the stencil through its back faces, then writes its
        // index through its front faces, keeping count in a storage image
        // (imageLoad/imageStore). Every lit pass after it builds on that
        // light: without storage images those draws were skipped, and with
        // the front faces taken the wrong way round (nvn::FLIP_FRONT) no
        // pixel passed both; either way the whole 3D world was black but for
        // rim light.
        crate::vk::set_storage_images(true);
        crate::nvn::FLIP_FRONT.store(true, std::sync::atomic::Ordering::Relaxed);
        k.log_line("[quirks] Xenoblade Chronicles 2: depth EQUAL kept exact, stencil sampled through stencil views, updates kept back, pools the GPU writes imported where memory is copied, storage images, front faces flipped".to_string());
    }
    if k.program_id == XENOBLADE_3 {
        // Its deferred lighting is one full-screen triangle per material
        // type, drawn with depth EQUAL against a 16-bit buffer that holds
        // each pixel's material id. Loosened, every material's lighting ran
        // over every pixel: black and white stripes on all lit surfaces.
        crate::nvn::exact_depth_equal();
        // The draw that fills that buffer reads a stencil bit per pixel
        // through a stencil-mode texture: read from the depth instead, the
        // material ids (so the lighting) came out in moiré bands.
        crate::vk::set_stencil_views(true);
        // A vertex-only draw writes each character's blended bone matrices
        // to the start of one storage buffer, the character's draws read
        // them, and the next character's writer overwrites them, all in one
        // render pass. Unordered, every character but the last was drawn
        // with another's bones: bodies burst into shards wherever more than
        // one was in view. With updates kept back, the pass ends around
        // each writer (`Backend::order_storage`). SWRC_KEEP_UPDATES=0: off.
        crate::vk::updates::set_kept_updates(true);
        // Where guest memory is copied to the GPU (AMD on Linux: a Steam
        // Deck), those bone matrix buffers (~7 MB blocks, bound by each draw
        // from its own start to the same end) were copied per draw, twice:
        // ~300 MB a submission, and the 16 submission slots kept ~6 GB of
        // copies. Graphics memory went from 1 to 7.5 GB in the first world
        // frames of a save load and the Deck's guard closed the game (the
        // same on a PC with SWRC_NO_HOST_IMPORT=1: 13.6 GB of driver memory,
        // 12 fps). The writes to the copies were lost too. With the pools the
        // GPU writes imported (~65 MB here), the copies kept are 512 MB in
        // all and the world plays at 30 fps that way on a PC.
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Xenoblade Chronicles 3: depth EQUAL kept exact, stencil sampled through stencil views, updates kept back (bone matrix writers ordered), pools the GPU writes imported where memory is copied".to_string());
    }
    if matches!(k.program_id, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA) {
        // Their characters (the player, Mom) were invisible on the Deck:
        // where guest memory is copied (AMD on Linux), the storage buffers
        // the GPU writes for them were copies and the writes were lost.
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: pools the GPU writes imported where memory is copied".to_string());
    }
    if matches!(k.program_id, SCARLET | VIOLET | ARCEUS | LEGENDS_ZA) {
        // Their colour grading table (32x32x32, a 3D texture bound whole)
        // is one 32-instance draw whose vertex shader picks the slice with
        // gl_Layer. Rendered as one layer, the table stayed empty and the
        // tone-mapped world black (the HDR scene before it was right).
        crate::vk::set_layered_targets(true);
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: layered render targets (SWRC_NO_LAYERED=1: off)".to_string());
        // Their deferred lighting discards the pixels whose stencil has bit
        // 6 set, read through a stencil view of the depth buffer. Read as
        // depth, the bit came from the depth's mantissa: moiré stripes over
        // every lit surface.
        crate::vk::set_stencil_views(true);
        // Their screen-space reflections clear an R32 image and fill it with
        // imageAtomicMax from a pixel shader before resolving.
        crate::vk::set_storage_images(true);
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: storage images (SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        k.log_line("[quirks] Pokémon Scarlet/Violet/Arceus/Z-A: stencil texture views (SWRC_NO_STENCIL_VIEWS=1: off)".to_string());
    }
    if k.program_id == LINKS_AWAKENING {
        // Some of its models are written by compute shaders into storage
        // buffers that later draws read. Where guest memory is copied to
        // the GPU (AMD on Linux: a Steam Deck), those writes were lost:
        // BowWow drew only his chain. The pools the GPU writes are imported
        // there, as for Smash (vk/mod.rs).
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Link's Awakening: pools the GPU writes imported where memory is copied".to_string());
    }
    if k.program_id == BAYONETTA && !crate::env_flag!("SWRC_BAYO_ASYNC") {
        // Its shaders sit in its own archives, so `swrc shaders` prepares
        // none: every shader is first met in play. Skipped while being made,
        // over 2000 draws went missing at each new scene (black frames at
        // the intro's scene changes). Waiting cost a few frames there
        // (worst 120 frames 42 fps, 57.6 on average, empty cache).
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Bayonetta: draws wait for their shaders and pipelines (SWRC_BAYO_ASYNC=1: off)".to_string());
    }
    if k.program_id == BAYONETTA_2 && !crate::env_flag!("SWRC_BAYO_ASYNC") {
        // The same engine and the same problem: on an empty cache about
        // 3700 draws were left out while their shaders and pipelines were
        // made, most in the first frames of Verse 1 (missing objects and
        // black frames at each new scene).
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Bayonetta 2: draws wait for their shaders and pipelines (SWRC_BAYO_ASYNC=1: off)".to_string());
    }
    if k.program_id == BAYONETTA_3 {
        // Where guest memory is copied to the GPU (a Steam Deck), the
        // copies ran it out of graphics memory (8 GB) at the first fight's
        // loading ("Not enough memory for command submission", GPU lost),
        // and what its shaders write to storage buffers was lost. Imported
        // in place: 42-52 fps in that fight. No change on a PC.
        crate::vk::set_host_import(true);
        k.log_line("[quirks] Bayonetta 3: guest memory imported on a Steam Deck (SWRC_NO_HOST_IMPORT=1: off)".to_string());
    }
    if k.program_id == BAYONETTA_3 && !crate::env_flag!("SWRC_BAYO_ASYNC") {
        // The same engine again: its shaders sit in its own archives, so
        // none are made ahead of play.
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Bayonetta 3: draws wait for their shaders and pipelines (SWRC_BAYO_ASYNC=1: off)".to_string());
    }
    if matches!(k.program_id, ODYSSEY | BREATH_OF_THE_WILD) {
        // Docked they draw 900 rows at most (SWRC_SIZESTATS) and stretch
        // them to 1080.
        crate::graphics::set_scene_height(900);
    }
    if k.program_id == BREATH_OF_THE_WILD {
        // Around Link the game draws the ground's heights (256x256), its
        // materials and grass (128x128, 64x64) and the water's heights
        // (64x64) into linear images that the CPU reads. Without them every
        // height is 0: his feet follow the drawn ground, so he sinks in to
        // the knees where he stands.
        crate::nvn::set_linear_read_back(256 * 256);
        // A saved game's picture is drawn as sRGB and copied out as plain
        // RGBA8: it was black in the list of saves.
        crate::vk::set_format_aliases(true);
        // Its compute shaders write guest memory later draws read, and its
        // terrain reads the G-buffer target it draws to. First settings,
        // from Savage Wind Recomp's notes (github.com/Revivedx/
        // SavageWindRecomp, MIT); each to be confirmed here.
        crate::vk::set_import_written(true);
        crate::vk::set_storage_images(true);
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Breath of the Wild: storage images, written pools imported, draws read copies of their own targets".to_string());
        // Its light passes pick their pixels by material: EQUAL against the
        // material number in a 16-bit depth target. As LEQUAL (what other
        // games get) a later material painted black over the light.
        crate::nvn::exact_depth_equal();
        // Its cascaded shadow map is an R16_UNORM colour array sampled
        // with a shadow sampler, which Vulkan allows on depth formats only:
        // sampled from a D16 copy. An RX 9070 XT (Windows) lost the GPU
        // (page fault) the first frames it was used. AMD on Windows only
        // (vk backend twins_here).
        crate::vk::set_depth_twins(true);
        k.log_line("[quirks] Breath of the Wild: shadow samplers read depth copies of colour targets on AMD GPUs (Windows; SWRC_NO_DEPTH_TWINS=1: off)".to_string());
        // Tables and terrain tiles drawn once.
        crate::vk::pipeline::set_draws_wait(true);
        // Each frame it takes the longer of its CPU time and its GPU time
        // (main + 0xc4f73c: two counters' times), and after three frames in a
        // row over 1.9 refreshes (31.7 ms) goes from a present interval of 2
        // to 3, 20 frames a second (main + 0xc4f430). The queue thread's
        // clock gave it our recording time for the GPU's.
        crate::vk::counters::set(true);
        k.log_line("[quirks] Breath of the Wild: counters are the GPU's (SWRC_NO_GPU_COUNTERS=1: off)".to_string());
        // On a Steam Deck one burst of new shaders or streamed textures put
        // it at 20 fps for a while, most of the time spent turning the
        // camera: 20 fps only once it has been slow for a stretch
        // (nvn/objects.rs hold_thirty). SWRC_BOTW_HOLD30=<ms> sets the
        // stretch (and turns it on elsewhere), 0 turns it off.
        if crate::graphics::is_steam_deck() || crate::envs::var("SWRC_BOTW_HOLD30").is_some() {
            crate::nvn::objects::set_hold_thirty(true);
            k.log_line("[quirks] Breath of the Wild: 20 fps only when slow for a while (SWRC_BOTW_HOLD30=0: off)".to_string());
        }
        // Some 400 uniform buffer updates a frame between passes: recorded
        // after the pass before them, in its command buffer (vk/record.rs).
        crate::vk::record::set_tails(true);
        k.log_line("[quirks] Breath of the Wild: buffer updates recorded after their pass (SWRC_PASS_TAILS=0: off)".to_string());
        // Six submissions a frame, and the recording thread has the last
        // pass to end before each: it submits (as on Linux), the queue
        // thread goes on with the next frame.
        crate::vk::record::set_submits_here(true);
        k.log_line("[quirks] Breath of the Wild: the recording thread submits (SWRC_QUEUE_SUBMITS=1: off)".to_string());
        // Its heaps without locks are shared by the threads of one core.
        if crate::sched::enable() {
            k.log_line("[quirks] Breath of the Wild: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
        }
    }
    if k.program_id == TEARS_OF_THE_KINGDOM {
        // SWRC_TOTK_OFF=name,...: leave these settings out (finding which
        // one a picture depends on; debugging).
        let off_list = crate::envs::var("SWRC_TOTK_OFF").unwrap_or_default();
        let off = |n: &str| off_list.split(',').any(|o| o == n);
        // SWRC_AUX_PRIME=<frames> (testing, audren_engine.rs): its two Aux
        // effects miss their return about one frame in five; waiting for 2
        // frames changed nothing and for 4 never filled, so it stays off.
        if let Some(n) = crate::envs::var("SWRC_AUX_PRIME").and_then(|v| v.parse().ok()) {
            crate::services::audren_engine::set_aux_prime(n);
        }
        // Breath of the Wild's engine, grown: its settings to start with
        // (above, each with its reason). The first picture was tinted
        // magenta all over, as when a table drawn once is skipped while
        // its shader is made.
        // Seven compute programs were still being translated at their
        // first dispatch, so it was skipped (once-made tables stay unmade).
        if !off("compute_waits") { crate::vk::shader::set_compute_waits(true); }
        if !off("draws_wait") { crate::vk::pipeline::set_draws_wait(true); }
        if !off("linear_read_back") { crate::nvn::set_linear_read_back(256 * 256); }
        if !off("format_aliases") { crate::vk::set_format_aliases(true); }
        if !off("import_written") { crate::vk::set_import_written(true); }
        if !off("storage_images") { crate::vk::set_storage_images(true); }
        if !off("self_reads") { crate::vk::set_self_reads(true); }
        if !off("exact_equal") { crate::nvn::exact_depth_equal(); }
        if !off("depth16_float") { crate::vk::target::set_depth16_float(true); }
        k.log_line("[quirks] Tears of the Kingdom: draws wait for their shaders, linear images read back, storage images, written pools imported, draws read copies of their own targets".to_string());
        // Its resolution follows its frame times, the GPU's from counters
        // (as in Breath of the Wild).
        if !off("counters") { crate::vk::counters::set(true); }
        if !off("mask_unwritten") { crate::vk::shader::set_mask_unwritten(true); }
        if !off("copy_uniforms") { crate::vk::draw::set_copy_uniforms(true); }
        if !off("resident_storage") { crate::vk::backend::set_resident_storage(true); }
        // Its cave ambient light comes from a draw with no target bound
        // (the fragment shader samples the 64x64 cube map into a storage buffer).
        if !off("empty_targets") { crate::vk::set_empty_targets(true); }
        // Its grass map is sampled with a (0.5, 0.5, 0.5, 0.5) border.
        if !off("custom_borders") { crate::vk::set_custom_borders(true); }
        // Flat values from the last vertex, as on the console.
        if !off("last_vertex") { crate::vk::set_last_vertex(true); }
        // Its streamed textures' mip levels are copied to where their views
        // start (0 left every level past the first zero: magenta).
        crate::nvn::objects::set_view_offsets(true);
        if !off("tails") { crate::vk::record::set_tails(true); }
        if !off("submits_here") { crate::vk::record::set_submits_here(true); }
        // Its models' command lists lie in blocks that fit them exactly:
        // by our count of their memory one reached into the next, which was
        // dropped past 60,000 lists (Link's body without its bones a minute
        // and a half into a session).
        if !off("called_lists_stay") {
            crate::nvn::set_called_lists_stay(true);
            k.log_line("[quirks] Tears of the Kingdom: command lists still called are kept (SWRC_NO_CALLED_LISTS_STAY=1: off)".to_string());
        }
        if crate::sched::enable() {
            k.log_line("[quirks] Tears of the Kingdom: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
        }
    }
    if (k.program_id == ARCEUS && !crate::env_flag!("SWRC_NO_CAPTURE_RUNS")) || crate::env_flag!("SWRC_CAPTURE_RUNS") {
        // Jubilife Village skins its people in some 200 captures a frame;
        // a barrier after each cost more GPU time than drawing the village.
        crate::nvn::set_capture_runs(true);
        k.log_line("[quirks] captures in a row share a barrier (on for Legends: Arceus; SWRC_NO_CAPTURE_RUNS=1: off)".to_string());
    }
    if k.program_id == ARCEUS && !crate::env_flag!("SWRC_NO_SCREEN_PICTURES") {
        // Its menu keeps one blurred copy of the scene, drawn as it opens
        // (1920x1080). The first menu ever opened was black behind: that
        // draw was skipped while its shader was being made.
        crate::vk::pipeline::set_screen_pictures(true);
        k.log_line("[quirks] Pokémon Legends: Arceus: draws into new screen-sized pictures wait for their shaders (SWRC_NO_SCREEN_PICTURES=1: off)".to_string());
    }
    if k.program_id == WORLD_3D {
        // Bowser's Fury draws its colour grading table (8x8x8) once, as its
        // world loads. Skipped while its pipeline was being made, the table
        // stayed empty and the whole world black behind the score.
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Super Mario 3D World: draws wait for their shaders and pipelines".to_string());
        // Handheld it draws at 1280x720, then scales that to its whole
        // 1920x1080 window textures, with no window crop set.
        crate::nvn::set_whole_window(true);
        k.log_line("[quirks] Super Mario 3D World: the whole window texture is shown handheld".to_string());
        // Saving (guest 0x88d1550) posts the job to the save thread, then
        // clears the job's done flag. On the console that thread shares the
        // main thread's core and runs after it. Free-running on a busy PC
        // it finished first, the flag was cleared after that, and the game
        // waited at "Saving..." for good (within 3 and 6 saves on two CPUs;
        // none in 40 with emulated cores).
        if crate::sched::enable() {
            k.log_line("[quirks] Super Mario 3D World: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
        }
    }
    if k.program_id == ECHOES {
        // Compute shaders write images its scenes are lit with; without
        // them the dispatches were skipped.
        crate::vk::set_storage_images(true);
        crate::vk::set_storage_on_demand(true);
        k.log_line("[quirks] Echoes of Wisdom: storage images (SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        // The rifts' edges are cut out with the scene's stencil, read
        // through a stencil view of the depth buffer.
        crate::vk::set_stencil_views(true);
        k.log_line("[quirks] Echoes of Wisdom: stencil texture views (SWRC_NO_STENCIL_VIEWS=1: off)".to_string());
        // Compute shaders pick the trees (and more) in view and count them in
        // the draws' arguments: read when the draws were recorded, before
        // those shaders ran, the counts were often 0 and the trees missing.
        crate::vk::set_gpu_indirect(true);
        k.log_line("[quirks] Echoes of Wisdom: indirect draws counted on the GPU (SWRC_NO_GPU_INDIRECT=1: off)".to_string());
        // Compute shaders also write buffers later draws read (the engine is
        // Link's Awakening's): imported where memory is copied (AMD on Linux).
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Echoes of Wisdom: pools the GPU writes imported where memory is copied".to_string());
        // It runs at 60 or 30 by itself: a frame over 1/60 s, by the longer
        // of its CPU and GPU time, shows every picture twice for at least
        // the next 12 frames. The GPU time is the difference of two time
        // stamps; with the queue thread's clock that was the time our
        // recording waited for the game too, and play stayed at 30.
        crate::vk::counters::set(true);
        k.log_line("[quirks] Echoes of Wisdom: counters are the GPU's (SWRC_NO_GPU_COUNTERS=1: off)".to_string());
        // It picks 60 or 30 itself, frame by frame (pacing object, main +
        // 0x834bda0 in 1.1.0: 30 for at least 12 frames after one over
        // 1/60 s; its time step is the real time a frame took, clamped to
        // 1/30 s). Where frames take close to 1/60 s that flipped between
        // the two many times a second. Homeport holds one rate for the
        // whole session instead: 30, or 60 with the player's 60 fps
        // setting (offered once where this computer would hold it:
        // headroom.rs). SWRC_ECHOES_OWN_RATE=1: the game's own choice.
        let own = crate::env_flag!("SWRC_ECHOES_OWN_RATE");
        if sixty {
            // Its CPU time is the frame's time less the time acquiring the
            // window texture took (pacing object + 0x3a8): our wait for the
            // next refresh was in present, inside that time, so every frame
            // looked over 1/60 s and it asked for 30.
            crate::nvn::set_pace_at_acquire(true);
            if !own {
                crate::nvn::objects::set_held_interval(1);
            }
            k.log_line("[quirks] Echoes of Wisdom: 60 fps held (the player's setting; frames paced at acquire)".to_string());
        } else {
            if !own {
                crate::nvn::objects::set_held_interval(2);
            }
            k.log_line("[quirks] Echoes of Wisdom: 30 fps held (SWRC_FPS60=1: 60, SWRC_ECHOES_OWN_RATE=1: its own choice)".to_string());
            // Its menus ask for 60; frames there aren't play.
            crate::headroom::set_play_by_asked(true);
            if crate::headroom::start(k.program_id, false) {
                k.log_line("[quirks] Echoes of Wisdom: measuring whether 60 fps would hold (headroom.rs; nothing changes)".to_string());
            }
        }
    }
    if k.program_id == GOLF_SUPER_RUSH {
        // A hole's height map is drawn once, as the hole loads, into three
        // 1024x1024 layers; with those draws skipped while their shaders
        // compiled, the ground was missing for the whole hole.
        crate::vk::pipeline::set_draws_wait(true);
        // Its lists for single objects go into blocks of a few hundred bytes.
        crate::nvn::set_count_small_blocks(true);
        // The map of a hole's surfaces is drawn into a linear 320x480 image
        // that the CPU reads, its size taken from past the end of a bound
        // storage buffer: without either every place was out of bounds for
        // the computer's players, who then hit 80 yards and gave up.
        crate::nvn::set_linear_read_back(320 * 480);
        crate::vk::draw::set_storage_past_size(0x20);
        k.log_line("[quirks] Mario Golf: draws wait for their shaders and pipelines, small command memory is counted whole, linear targets are written back".to_string());
        // It draws the course at a resolution it chooses from its GPU time
        // (two time stamps a frame): with the queue thread's clock that was
        // our recording time, 12 to 20 ms, and the course was drawn at as
        // little as 512x288 in handheld mode (SWRC_SIZESTATS), the players
        // blurred and grainy. With the GPU's own times it stays at 1280x720
        // where the GPU keeps up.
        crate::vk::counters::set(true);
        k.log_line("[quirks] Mario Golf: counters are the GPU's (SWRC_NO_GPU_COUNTERS=1: off)".to_string());
        // Golf Adventure needs a Mii of the player's own, made in the Mii
        // editor (an applet there is none of here): the console's Mii
        // database holds one made from the Homeport profile playing.
        crate::services::mii::set_profile_mii(true);
        k.log_line("[quirks] Mario Golf: the Mii database holds the player's Mii, made from their profile".to_string());
        // Golf Adventure's opening movie starts 131.7 s into its file and
        // the game takes frames without copying them until their times move
        // on: with the clock waiting for a copy, the screen stayed black
        // for good on a new adventure.
        crate::movie::set_clock_on_acquire(true);
        k.log_line("[quirks] Mario Golf: movie clocks start when frames are taken".to_string());
    }
    if k.program_id == FIRE_EMBLEM_THREE_HOUSES {
        // Its 3D picture is tone-mapped into the window texture through an
        // sRGB view, and the menus are then drawn into the same texture as
        // plain RGBA8. As two images the menus never saw the 3D picture (a
        // black screen behind Sothis's talk) and nothing cleared them: every
        // menu stayed on screen as a trail of copies.
        crate::vk::set_format_aliases(true);
        k.log_line("[quirks] Fire Emblem: Three Houses: targets keep their texels across formats (SWRC_NO_FORMAT_ALIASES=1: off)".to_string());
        // Its textures reach the GPU only by buffer-to-texture copies: their
        // guest memory stayed zero, and each image made again from there
        // (the CPU wrote elsewhere in the same pages, or the image was
        // parked) lost its texels. The ground and every unit drew a black
        // albedo, so scenes were black with only rim lights.
        crate::nvn::set_texture_copies_to_memory(true);
        // It adds its 16 MB of command memory once and records 2.5 MB of
        // lists a frame into it: they were all kept (the process grew by
        // 75 MB a second and ran the PC out of memory in the first battle).
        crate::nvn::set_command_memory_wraps(true);
        // Its skinning and battle effects fetch from buffer textures (bone
        // matrices, particle data). Read as block-linear 2D textures their
        // texels came out scrambled, and the effects when a unit falls in
        // battle hung the GPU (device lost) on the garbage.
        crate::vk::set_buffer_textures(true);
    }
    if k.program_id == ULTRA_STREET_FIGHTER_2 {
        // Its renderer (REV2) gives Aux effects in the older parameter
        // layout too, and it has one on the final mix, all six buffers in
        // place: the whole game's sound goes through it. Read as the newer
        // layout the effect had no buffer, never answered, and the final
        // mix was silenced every frame (no sound at all, 0.4.15-0.4.16).
        crate::services::audren_engine::set_old_aux_layout(true);
        // Its opening movie (movie/advertise.mp4, H.264 + AAC) goes through
        // SDK 1.3's decoder, taken over since 0.4.22 (its recompile
        // settings). Its player copies every picture it is handed into a
        // ring of 70 and shows them by the audio's clock: handed the
        // wall-clock picture again and again, the ring filled with repeats
        // in a second and the movie (and its sound) stopped on black.
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Ultra Street Fighter II: Aux effects in the older layout, movie pictures in order with their own times".to_string());
    }
    if k.program_id == MARIO_KART_8_DELUXE {
        // Its renderer (REV4) gives Aux effects in the older parameter
        // layout: read as the newer one they had no buffer, and the six
        // buffers of the sound mix they process stayed silent all game.
        crate::services::audren_engine::set_old_aux_layout(true);
        // The menus' preview clips: it keeps its own clock and takes the
        // picture whose time is exactly its next one, giving back the
        // others. Paced by the wall clock, no time ever matched: every
        // picture went back uncopied and the main menu stopped taking A.
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Mario Kart 8 Deluxe: Aux effects in the older layout, movie pictures in order with their own times".to_string());
    }
    if k.program_id == LEGENDS_ZA {
        // Its depth buffer is bound as one level for the lighting and as an
        // 11-level texture for its depth pyramid. Taken as two textures, the
        // one the lighting read was never drawn into: depth 0, "infinitely
        // far", and the whole city under the distance fog's pale blue.
        crate::vk::set_view_levels(!crate::env_flag!("SWRC_NO_VIEW_LEVELS"));
        k.log_line("[quirks] Pokémon Legends: Z-A: texture views of part of a mip chain (SWRC_NO_VIEW_LEVELS=1: off)".to_string());
        // Its depth pyramid (for hiding what is out of sight) is made with
        // a min sampler; averaged, the far depths came out too near.
        crate::vk::set_minmax_samplers(!crate::env_flag!("SWRC_NO_MINMAX"));
        // Character creation's picture of the player is drawn as sRGB and
        // read by the menu as plain RGBA8: as two images the menu read an
        // empty one, and the player was missing beside the hair colours.
        crate::vk::set_format_aliases(true);
        // Programs with ballots under their newer keys (as set_shader_keys):
        // its culling's counts made again with the ballots where they are.
        crate::vk::shader::set_vote_keys(true);
        // Its culling shaders count the lanes of a ballot's first 32 bits (a
        // Maxwell warp): in subgroups of 64 (AMD, a Steam Deck) the upper
        // half's trees and props were not counted.
        // (Steam Deck, Lumiose City: without it the pots by the doors were
        // there in 7 of 60 frames, with it in 60 of 60.)
        crate::vk::set_warp32(true);
        // The draws of what is in view take their instance counts on the
        // GPU, after the culling shaders that write them (read when the
        // draws were recorded, they were an earlier frame's). A standing
        // check showed no difference, but a player on a Steam Deck still saw
        // trees and props flicker while moving until both were on (0.4.21).
        crate::vk::set_gpu_indirect(true);
        crate::vk::set_gpu_indirect_all(true);
        k.log_line("[quirks] Pokémon Legends: Z-A: ballots kept in place (new keys), subgroups of 32, indirect draws counted on the GPU (SWRC_NO_WARP32=1, SWRC_NO_GPU_INDIRECT=1: off)".to_string());
    }
    if k.program_id == GROOVE_COASTER {
        // The score shown while a song plays is one mesh of nine characters
        // whose digits its vertex shader reads from the end of a uniform
        // block bound 0x18 bytes short (0x15c of 0x174). The console reads
        // past the bound size; Vulkan gave zeros past 0x160, so the upper
        // five characters drew as "0" and 232,197 showed as "0,000,197".
        crate::vk::draw::set_uniform_past_size(0x200);
        k.log_line("[quirks] Groove Coaster: uniform buffers bound short reach 0x200 bytes".to_string());
    }
    if k.program_id == FFXV_POCKET {
        // Docked, it takes buttons from player 1 but the left stick from the
        // console's own controls (the Handheld npad): Noctis never walked.
        crate::input::handheld_when_docked();
        // Unity's colour-grading strip (one mip level), as in Pokémon BD/SP:
        // forced anisotropic filtering averaged it across slices: red and
        // orange speckles along edges, on a Steam Deck (AMD) already at 4x,
        // on NVIDIA at 16x (the PC's default) but not at 4x.
        crate::vk::set_plain_flat_textures(true);
        k.log_line("[quirks] FF XV Pocket Edition: the handheld controls stay connected when docked, no forced anisotropy on single-level textures".to_string());
    }
    if k.program_id == FIRE_EMBLEM_ENGAGE {
        // Unity (IL2CPP), as Theatrhythm and Shining Pearl: one npad style
        // per controller (it asks for vibration devices with the style
        // set), and no forced anisotropy on single-level textures (its
        // colour-grading strips).
        crate::input::single_style();
        crate::vk::set_plain_flat_textures(true);
        // Its opening movie (Unity's VideoPlayer, VP9) keeps its own clock,
        // as Theatrhythm's: after a stall it flushed, sought to the next
        // keyframe (3.5 s) and took no picture again; the game stopped on
        // the ring at frame ~395. Pictures in order with their own times.
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Fire Emblem Engage: one npad style per controller, no forced anisotropy on single-level textures, movie pictures in order with their own times".to_string());
    }
    if k.program_id == FAST_FURIOUS_ARCADE {
        // Unity (IL2CPP), as Fire Emblem Engage: one npad style per
        // controller, no forced anisotropy on single-level textures (its
        // colour-grading strips). Its title movie (Unity's VideoPlayer)
        // flushes and seeks at the start and then waits forever for a
        // picture unless they come in order with their own times, as in
        // Fire Emblem Engage.
        crate::input::single_style();
        crate::vk::set_plain_flat_textures(true);
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Fast & Furious: Arcade Edition: one npad style per controller, no forced anisotropy on single-level textures, movie pictures in order".to_string());
    }
    if k.program_id == GROOVE_COASTER_FP {
        // Unity asks for each npad's vibration devices with its style set,
        // which nn::hid asserts holds one style (Sports Story, also Unity,
        // stopped there at its first A press).
        crate::input::single_style();
        k.log_line("[quirks] Groove Coaster Future Performers: one npad style".to_string());
    }
    if k.program_id == SKYWARD_SWORD_HD {
        // It passes GetNpadStyleSet's result to GetVibrationDeviceHandles,
        // which aborts unless it is one style (right after its controller
        // screen, before the title).
        crate::input::single_style();
        // Each frame it reads the console's controls (unplugged when
        // docked) and takes any button there as the player switching to
        // them: their lifo needs samples, or it read garbage.
        crate::input::idle_handheld_samples();
        // In handheld mode (a Steam Deck) player 1 was also written to the
        // console's controls: every press came from two controllers at
        // once, it opened the one-controller applet (a short freeze), the
        // answer named No1, and the press was lost; the title screen never
        // went on. Player 1 is No1 only, as docked (SWRC_SSHD_HANDHELD=1:
        // as before).
        if !crate::env_flag!("SWRC_SSHD_HANDHELD") {
            crate::input::no_handheld();
        }
        // Its software audio reads the renderer and producer positions under
        // separate locks. If a host preemption makes those reads straddle a
        // ring wrap, the unsigned delta becomes huge and its catch-up holds
        // the sound mutex for minutes. Prepared 1.0.1 builds reject only a
        // target outside the catch-up ring (the hook is build-ID checked).
        // Its sound layer (the Wii's, kept) queues each stream voice's
        // sound 40 ms at a time and takes a voice that played all of it as
        // ended: after one hitch of a tenth of a second (a slow processor or disk,
        // the driver building shaders) the music or the cutscene's sound
        // stayed off until the next one started. The renderer waits for
        // its sound thread instead of playing such a voice out
        // (SWRC_AUDIO_WAIT_FRAMES=0: as before).
        crate::services::audren::set_waits_for_updates(2);
        // It keeps every voice at 32 kHz and plays its chimes and jingles
        // (the menu's A, a rupee, a chest) as notes pitched up to 3.6
        // times: converted with straight lines between samples, their top
        // folded back down as harsh inharmonic tones ("distorted"). Voices
        // played above their rate are band-limited (SWRC_AUDIO_BANDLIMIT=0:
        // as before).
        crate::services::audren_engine::set_band_limited(true);
        // Opening its file select decodes ~800 ASTC texture levels in two
        // frames (GPUs without ASTC): 200-470 ms hitches on a 4-core PC with
        // the default 4 unpack threads. All processors but one, below the
        // game's threads (SWRC_NO_WIDE_UNPACK=1: as before).
        crate::vk::set_wide_unpack(true);
        k.log_line("[quirks] Skyward Sword HD: one npad style per controller, idle handheld samples, player 1 not also the console's controls, invalid audio catch-up targets discarded when hooked, the audio renderer waits for a late sound thread, band-limited voice pitch, texture unpacking on all processors but one".to_string());
    }
    if kingdom_hearts_1525(k.program_id) {
        // Every frame it reads the console's controls (the Handheld npad)
        // beside player 1's: with no samples there its own stack garbage
        // read as a direction held, and the menus' cursors never moved
        // (A still worked). It also passes GetNpadStyleSet's result on to
        // GetVibrationDeviceHandles, as Skyward Sword HD does.
        crate::input::single_style();
        crate::input::idle_handheld_samples();
        // Its games pace their frames with the SDK's periodic timer event: a
        // wait with a deadline 16.7 ms away, which Windows' default 15.6 ms
        // timer rounds up to 31 ms, so Kingdom Hearts played at 30 fps.
        fine_timer();
        // Its movies (KH1's opening in the theater) keep their own clock and
        // wait for each picture's time. Handed pictures timed by the wall
        // clock, ahead of the decoder when it fell behind, the opening froze
        // on one picture for two minutes while its music played on.
        crate::movie::set_title_paced(true);
        k.log_line("[quirks] Kingdom Hearts HD 1.5+2.5 ReMIX: one npad style per controller, idle handheld samples, 1 ms timer, movie pictures in order with their own times".to_string());
    }
    if k.program_id == PAPER_MARIO_ORIGAMI_KING {
        // Its deferred lighting is a compute pass that stores the lit scene
        // into an image: skipped, every scene but the title's sky was black.
        crate::vk::set_storage_images(true);
        crate::vk::set_storage_on_demand(true);
        // The 1,000-Fold Arms are aimed by tilting the controller: the right
        // stick turns it (input.rs stick_gyro); the game's R puts them back.
        crate::input::stick_gyro();
        k.log_line("[quirks] Paper Mario: The Origami King: storage images, the right stick tilts the controller".to_string());
    }
    if k.program_id == SPLATOON_3 {
        // Aimed by tilting the controller (motion controls are on by default,
        // and the first lesson waits for the reticle to reach the Smallfry):
        // the right stick turns it (input.rs stick_gyro), for pads without a
        // motion sensor. Slower than other games': its aim multiplies the
        // turn (at 0.35 turns a second a tap swung it off the screen).
        crate::input::stick_gyro_at(0.08);
        k.log_line("[quirks] Splatoon 3: the right stick tilts the controller (0.08 turns a second)".to_string());
        // What a character stands on it asks the GPU: how many pixels of
        // three small draws into its ink map pass a stencil test, for its
        // own team's ink, the other's, and none; the ink map's stencil holds
        // whose ink lies where. With "one sample passed" for each (what other
        // titles get) there was ink of both teams everywhere: the squid never
        // sank into its own ink and could not swim up an inked wall.
        crate::vk::counters::set(true);
        k.log_line("[quirks] Splatoon 3: counters are the GPU's (SWRC_NO_GPU_COUNTERS=1: off)".to_string());
        // And its engine clears a target only when asked (nvn/cmd.rs): the
        // clear every frame that other titles get wiped that stencil around
        // the character, and the counts said "no ink".
        crate::nvn::set_exact_conditions(true);
        k.log_line("[quirks] Splatoon 3: conditions are tested as written (SWRC_NO_EXACT_CONDITIONS=1: off)".to_string());
    }
    if k.program_id == PAPER_MARIO_TTYD {
        // Its lighting is a compute pass storing into an image, as in
        // Origami King: skipped, every 3D scene but its sky and characters
        // was black (Rogueport in the opening).
        crate::vk::set_storage_images(true);
        crate::vk::set_storage_on_demand(true);
        k.log_line("[quirks] Paper Mario: The Thousand-Year Door: storage images".to_string());
    }
    if matches!(k.program_id, TENNIS_ACES | GOLF_SUPER_RUSH) {
        // (One engine: what goes for Tennis goes for Golf.)
        // The finished 3D picture is rendered as sRGB and read back as plain
        // RGBA8 by the anti-aliasing pass: without its texels every court
        // and the adventure map were black behind the menus.
        crate::vk::set_format_aliases(true);
        k.log_line("[quirks] Mario Tennis/Golf: targets keep their texels across formats (SWRC_NO_FORMAT_ALIASES=1: off)".to_string());
        // Compute shaders writing images.
        crate::vk::set_storage_images(true);
        crate::vk::set_storage_on_demand(true);
        k.log_line("[quirks] Mario Tennis/Golf: storage images (SWRC_NO_STORAGE_IMAGES=1: off)".to_string());
        // Buffers compute shaders write stay the title's own memory where
        // memory is copied (AMD on Linux).
        crate::vk::set_import_written(true);
        k.log_line("[quirks] Mario Tennis/Golf: pools the GPU writes imported where memory is copied".to_string());
    }
    if k.program_id == TENNIS_ACES {
        // Where memory is imported (a PC): its match heap's 1 GiB chunk is
        // imported in the background when its pools appear (during the
        // load), not in the frame that first draws from them (196 ms, ~150
        // frames later). SWRC_NO_CHUNK_PREIMPORT=1: off.
        crate::vk::draw::set_chunk_preimport(true);
        // A scene load makes ~650 textures in one frame, one or two per
        // draw: each set up first in the submission, not between passes
        // that it ended (every draw had become a pass of its own: ~1,280
        // passes, a 1-second frame on a Steam Deck). SWRC_NO_PRE_UPLOADS=1: off.
        crate::vk::set_pre_uploads(true);
        k.log_line("[quirks] Mario Tennis: the match heap imported ahead (PC), new textures loaded first in their submission (SWRC_NO_CHUNK_PREIMPORT=1, SWRC_NO_PRE_UPLOADS=1: off)".to_string());
        // One of its effect draws (ps_9a348200) samples the HDR
        // picture it renders into. Read in place, the Steam Deck (a
        // compressed target) gave small garbage tiles with values up to
        // the format's maximum around the players, which its bokeh and
        // glare spread into huge white glows at the top of the screen
        // while receiving or aiming a Special Shot (PC: the picture).
        // SWRC_NO_SELF_READS=1: off.
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Mario Tennis: draws that sample their own target read it safely (SWRC_NO_SELF_READS=1: off)".to_string());
        // Its crowd is drawn from small pictures it renders again whenever
        // the camera turns (each crowd mesh into three 32x32 targets in
        // turn, 96x96, 48x48, 16x16): some 1,400 passes a frame in a
        // match's opening zoom, with a barrier between most. Recorded after
        // the pass before them, in its command buffer, as Breath of the
        // Wild's updates (vk/record.rs). SWRC_PASS_TAILS=0: off.
        crate::vk::record::set_tails(true);
        // Some 4 submissions a frame and up to ~1,400 passes: the recording
        // thread submits (as on Linux) and the queue thread goes on, rather
        // than waiting for it to finish the passes and making the call
        // (8% of the queue thread's time on a PC). SWRC_QUEUE_SUBMITS=1: off.
        crate::vk::record::set_submits_here(true);
        // Those crowd pictures in a match's opening zoom (~1,360 draws a
        // frame, each a pass of its own, for ~18 frames after the load): on
        // a Steam Deck, in frames of 1,100 draws or more (or after one), in
        // pieces of 200 draws rather than 1,000, so the GPU starts on them
        // sooner and the recording thread's pieces stay short (frames
        // 6887-6904 of a match load ~2.9 s -> ~1.5 s). Not in play (~750
        // draws a frame: pieces of 200 there cost the queue thread ~2.5%
        // more). Linux only (not measured on a PC). SWRC_CHUNK_LATER=N
        // overrides.
        if cfg!(target_os = "linux") {
            crate::vk::draw::set_chunk_later(200, 1100);
        }
        // Those crowd pictures' depth targets (88x88, 96x96, ...) are never
        // cleared: each frame draws nearer than the last with a LESS test,
        // and the 88 and 96 targets share memory. As separate images an
        // older or new one held depths nearer than the step (a new one:
        // zero on a Steam Deck) and parts of the crowd vanished, flickering
        // in and out in the opening zoom and as the camera moved. Such a
        // target starts at the far plane whenever it isn't the image last
        // drawn over its memory (a clue from another native port's tracker).
        crate::vk::set_fresh_depth_clears(true);
        k.log_line("[quirks] Mario Tennis: small depth targets start at the far plane when new over their memory (SWRC_NO_FRESH_DEPTH_CLEARS=1: off)".to_string());
        // Golf's engine picks its render size from its GPU time the same
        // way (two time stamps a frame): with the queue thread's clock it
        // read our recording time and a handheld match on the Steam Deck
        // was drawn below 720 rows, blurred but for the players.
        crate::vk::counters::set(true);
        // With the GPU's real times it still went below 720 rows on a
        // Steam Deck where the GPU fell behind for a while: the match
        // intro after a load, and at the 1080p setting (2.25 times the
        // pixels) whole serve views (54 fps). The size the player chose
        // decides how much a frame costs here, not the title: a frame is
        // reported as 8 ms of GPU time at most, so it keeps 1280x720.
        crate::vk::counters::set_frame_cap_us(8_000);
        k.log_line("[quirks] Mario Tennis: counters are the GPU's, at most 8 ms a frame (SWRC_NO_GPU_COUNTERS=1: off, SWRC_GPU_FRAME_CAP_US=0: no limit)".to_string());
        // Its unsigned float target variants under their newer keys (as
        // set_shader_keys): the glare's source kept finite on a Steam Deck.
        crate::vk::shader::set_uflt_max_keys(true);
        // Handheld (the Steam Deck) with a second controller, it saw the
        // console's own controls and another controller connected at once
        // and asked for controllers every few seconds (one player: the
        // one-controller applet, 44 times in 7 minutes; two players: the
        // Connect controllers screen over the match). The applet's answer
        // now leaves only the chosen controllers connected, as a console's.
        if !crate::env_flag!("SWRC_APPLET_KEEP_ALL") {
            crate::input::applet_choice_connects();
            k.log_line("[quirks] Mario Tennis: the controller applet's answer decides which controllers stay connected (SWRC_APPLET_KEEP_ALL=1: off)".to_string());
        }
        // Special and Zone Shots are aimed by tilting the controller (the
        // stick aims too). With no motion samples nn::hid left the game's
        // sensor state unfilled: the aiming camera turned black and every
        // scene after it stayed black or empty sky until a restart (the
        // Temple of Bask Zone Shot lesson could not be passed). The sensors
        // now report a controller held still. SWRC_NO_TENNIS_MOTION=1: off.
        if !crate::env_flag!("SWRC_NO_TENNIS_MOTION") {
            crate::input::motion_at_rest_everywhere();
            k.log_line("[quirks] Mario Tennis: every controller's motion sensor reports it held still".to_string());
            // A real sensor (the Steam Deck's, a controller's through
            // SDL) turns them: tilting aims the shots as on a console.
            if !crate::env_flag!("SWRC_NO_TENNIS_GYRO") {
                crate::input::real_motion();
                k.log_line("[quirks] Mario Tennis: a real motion sensor turns them (SWRC_NO_TENNIS_GYRO=1: off)".to_string());
            }
        }
    }
    if k.program_id == ODYSSEY && !crate::env_flag!("SWRC_SMO_ASYNC") {
        // It renders its colour grading table (8x8x8, one draw into eight
        // layers) and its environment cube maps once, when a scene loads.
        // A draw skipped while its shader or pipeline is still being made
        // in the background leaves the table empty, and every frame after
        // it black: its draws wait instead. SWRC_SMO_ASYNC=1: as other
        // titles (to see it, or to measure the hitches the wait costs).
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Super Mario Odyssey: draws wait for their shaders and pipelines (SWRC_SMO_ASYNC=1: off)".to_string());
    }
    if matches!(k.program_id, ODYSSEY | BREATH_OF_THE_WILD | TOKYO_MIRAGE | TENNIS_ACES | GOLF_SUPER_RUSH) {
        // Its shaders' cache keys match the ones `swrc shaders` prepares
        // (which sets this for the title too). Breath of the Wild's were
        // also different in every run for the shaders it streams in.
        // Tokyo Mirage Sessions' tails hold pointers it relocated, Mario
        // Tennis Aces' too, and those of Mario Golf: Super Rush's 0x850-byte
        // sections (set_shader_keys).
        crate::vk::shader::set_trim_control(true);
    }
    if k.program_id == ODYSSEY && !crate::env_flag!("SWRC_SMO_LATE_SAMPLERS") {
        // It registers a sampler again, with other settings, for each use
        // of it: the six samplers its blur passes bind are set to clamp to
        // the edge for the pass and to clamp to the border (or to repeat)
        // by their next user, a frame later. A console's GPU has drawn the
        // pass by then; our GPU thread, when it is behind (a scene just
        // loaded), read the later settings. The Cap Kingdom's ground fog
        // takes its height from a top-down depth picture blurred once when
        // the scene starts: blurred with a white border, the fog rose over
        // the hills around the start (a white ground after a fall, two
        // restarts in three). Sampler settings are read when a texture is
        // bound instead. SWRC_SMO_LATE_SAMPLERS=1: as other titles.
        crate::nvn::set_sampler_snapshot(true);
        k.log_line("[quirks] Super Mario Odyssey: samplers read when bound (SWRC_SMO_LATE_SAMPLERS=1: off)".to_string());
    }
    if k.program_id == ODYSSEY && crate::envs::var("SWRC_SMO_OCCLUSION").is_none_or(|v| v != "0") {
        // It tests each object's bounding box for visible samples and draws
        // the object under a render condition on the result: in the Cap
        // Kingdom's town about 490 of 1,250 draws a frame. Recording those
        // draws is what held the GPU thread at 15 ms a frame; occlusion
        // queries read back a frame late skip the hidden ones
        // (vk/occlusion.rs). SWRC_SMO_OCCLUSION=0: all drawn.
        crate::nvn::set_occlusion(true);
        k.log_line("[quirks] Super Mario Odyssey: occlusion tests skip hidden objects' draws (SWRC_SMO_OCCLUSION=0: off)".to_string());
    }
    if k.program_id == ODYSSEY && crate::graphics::is_steam_deck() && !crate::env_flag!("SWRC_SMO_DECK_FULL") {
        // On a Steam Deck the GPU thread holds it at 53-58 fps in the Cap
        // Kingdom (~1,080 draws: 4.5 ms waiting on the GPU and 5 ms
        // recording a frame), handheld at 1x or docked. Docked at 0.75x
        // (its 1600x900 picture drawn at 1200x675, about the Deck's
        // screen) holds 60; 0.85x does not (54-59). Handheld at 0.75x
        // (960x540) breaks its picture: the ground goes dark and speckled.
        // So it is told it is docked. A cap at 30 is no way out: its logic
        // runs per frame, so it would play at half speed.
        // SWRC_SMO_DECK_FULL=1: the settings as they are.
        crate::graphics::force_docked();
        crate::graphics::set_game_scale(0.75);
        k.log_line("[quirks] Super Mario Odyssey on a Steam Deck: docked, drawn at 675p, for 60 fps (SWRC_SMO_DECK_FULL=1: off)".to_string());
    }
    if k.program_id == TOKYO_MIRAGE {
        // Where guest memory is copied to the GPU (a Steam Deck), loading a
        // save's field grew the per-draw copies to 13.5 GB of staging memory
        // (848 chunks of 16 MB; SWRC_NO_HOST_IMPORT=1 on a PC, frames
        // 1920-2100), and the Deck ran out of graphics memory (GTT 7.5 GB).
        // Imported in place, as Bayonetta 3: 256 MB. No change on a PC.
        crate::vk::set_host_import(true);
        k.log_line("[quirks] Tokyo Mirage Sessions: guest memory imported on a Steam Deck (SWRC_NO_HOST_IMPORT=1: off)".to_string());
    }
    if k.program_id == TOKYO_MIRAGE && crate::sched::enable() {
        // Its start-up (main 0x560540) starts a thread with its argument on
        // the starting function's stack (sp + 0x50: a value and a system
        // event) and returns: on the console the new thread runs first. Free-
        // running it read the argument after the stack was reused and aborted
        // in WaitSystemEvent (one run in three).
        k.log_line("[quirks] Tokyo Mirage Sessions: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
    }
    if k.program_id == ODYSSEY && crate::sched::enable() {
        // It leans on a core running one thread at a time: a helper thread
        // of the main thread's core, at a lower priority, deletes a scene
        // while the main thread updates the audio (the reason Super Odyssey
        // PC Recomp gates its cores, runtime/kernel.c; MIT). Free-running,
        // one load in eight from the title into the game read a null
        // pointer in that update (guest 0x858b530 in the update's build);
        // with emulated cores 14 loads in a row ran clean.
        k.log_line("[quirks] Super Mario Odyssey: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
    }
    if k.program_id == MARIO_WONDER {
        // About nine draws a frame sample the colour target they render
        // into. Read in place without a feedback loop, the Steam Deck
        // (compressed targets) drew coloured 4x4/8x8 tiles over the courses
        // and red blocks in the pillars; NVIDIA happened to show the picture.
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Super Mario Bros. Wonder: draws read their own targets in feedback loops or copies (SWRC_NO_SELF_READS=1: off)".to_string());
        // A compute pass (from the save's world map on) samples an R32_SFLOAT
        // colour image with a shadow sampler, which Vulkan allows on depth
        // formats only (validation: vkCmdDispatch-None-06479): sampled from a
        // D32 copy, as Breath of the Wild's shadow map. An RX 9070 XT
        // (Windows) stopped within a minute of the title (a lost GPU reads
        // "homeport stopped" in game stats), as it lost the GPU on BotW's.
        // AMD on Windows only (vk backend twins_here).
        crate::vk::set_depth_twins(true);
        k.log_line("[quirks] Super Mario Bros. Wonder: shadow samplers read depth copies of colour targets on AMD GPUs (Windows; SWRC_NO_DEPTH_TWINS=1: off)".to_string());
    }
    if k.program_id == MARIO_MAKER_2 {
        // Its Super Mario 3D World style has up to nine draws a frame that
        // sample the colour target they render into. Read in place without
        // a feedback loop, the Steam Deck lit Mario in a bright red, blue,
        // green or white glow (with bloom) where he jumped, landed or
        // skimmed water; NVIDIA happened to show the picture.
        crate::vk::set_self_reads(true);
        k.log_line("[quirks] Super Mario Maker 2: draws read their own targets in feedback loops or copies (SWRC_NO_SELF_READS=1: off)".to_string());
    }
    if k.program_id == UNICORN_OVERLORD {
        // It offers to load the demo's save when it can open one: given an
        // empty one, every start without a save stopped at that question.
        crate::services::fs::set_foreign_saves_must_exist(true);
        k.log_line("[quirks] Unicorn Overlord: the demo's save is only found if there is one".to_string());
    }
    if k.program_id == MONSTER_HUNTER_GU {
        // The hunter's name is typed with the keyboard that runs beside the
        // game (made at start, shown on the name screen).
        crate::services::inline_keyboard::set(true);
        // Its renderer (REV4) gives Aux effects in the older parameter
        // layout, as Mario Kart 8 Deluxe's: it mixes the whole game itself
        // and returns it through the one on the final mix (no voices), which
        // read as the newer layout had no buffer: no sound at all.
        crate::services::audren_engine::set_old_aux_layout(true);
        k.log_line("[quirks] Monster Hunter Generations Ultimate: inline keyboard, Aux effects in the older layout".to_string());
    }
    if k.program_id == TOMODACHI_LIFE {
        // It offers to transfer the demo's save when it can open one, as
        // Unicorn Overlord does.
        crate::services::fs::set_foreign_saves_must_exist(true);
        // Names are typed with the keyboard that runs beside the game; with
        // the other form's answer it started one again every frame.
        crate::services::inline_keyboard::set(true);
        k.log_line("[quirks] Tomodachi Life: the demo's save is only found if there is one; inline keyboard".to_string());
    }
    if k.program_id == TOMODACHI_LIFE {
        // The island's ground picks its textures from a table of handles in
        // the ground's uniform buffer; without them the island was black.
        crate::vk::pipeline::set_uniform_handles(true);
        crate::vk::shader::set_texture_table(TOMODACHI_GROUND_TABLE);
        // (As set_shader_keys: the face paint editor's compute shaders.)
        crate::vk::shader::set_unfolded_compute(cfg!(target_os = "linux"));
        // Each Mii's face is drawn as plain RGBA8 and worn as sRGB, one
        // texture seen in two formats; without its texels it was black.
        crate::vk::set_format_aliases(true);
        // What the cursor points at is drawn: each object in a colour of its
        // own, and the 63x63 pixels around the cursor copied to a linear
        // picture the CPU reads. Unread, nothing on the island could be
        // chosen (A over the food mart did nothing).
        crate::nvn::set_linear_read_back(256 * 256);
        // The face paint editor's compute shaders write storage buffers the
        // game waits for. Where guest memory is copied to the GPU (AMD on
        // Linux: a Steam Deck) those writes went to the copy and were lost:
        // opening the editor ran 2,002 submissions with a queue finish each
        // instead of 80, 45 s in one frame. The pools the GPU writes are
        // imported there (vk/mod.rs; SWRC_NO_IMPORT_WRITTEN=1: off).
        crate::vk::set_import_written(true);
        // Those compute shaders are a small neural network run every other
        // frame in the editor (about 40 dispatches of few workgroups). On a
        // PC, where the GPU reads their storage buffers from the computer's
        // memory, they took 28 ms of GPU time a frame (27 fps in the
        // editor): the buffers are copied into GPU memory around each
        // dispatch (vk/mod.rs; SWRC_NO_COMPUTE_SHADOW=1: off). A Steam Deck
        // is left as it was (its shaders are unfolded instead).
        crate::vk::set_compute_shadow(true);
        k.log_line("[quirks] Tomodachi Life: small linear targets read back (what the cursor points at); texture handles read from the game's uniform buffers; pictures keep their texels across formats; pools the GPU writes imported; compute storage buffers copied to GPU memory per dispatch where all guest memory is imported (a PC; not where it is copied, as on a Steam Deck)".to_string());
    }
    if k.program_id == TOMODACHI_LIFE {
        // Cut-out models (a Mii's face, food in the hand, the ring at a
        // door): a depth pre-pass drops the texels outside the shape, and
        // the colour pass (depth EQUAL) draws the whole card and relies on
        // the test. Loosened to LESS_OR_EQUAL, each Mii in a menu had a
        // black plate behind its head and an apple a white one.
        crate::nvn::exact_depth_equal();
        k.log_line("[quirks] Tomodachi Life: depth EQUAL kept exact".to_string());
    }
    if k.program_id == TOMODACHI_LIFE && !crate::env_flag!("SWRC_TOMO_ASYNC") {
        // The island's ground map (1952x1312) and each Mii's face are drawn
        // once, then kept; skipped while their shaders are being made they
        // would stay empty (2,048 draws were left out on the first start).
        crate::vk::pipeline::set_draws_wait(true);
        k.log_line("[quirks] Tomodachi Life: draws wait for their shaders and pipelines (SWRC_TOMO_ASYNC=1: off)".to_string());
    }
    if k.program_id == LINKS_AWAKENING && crate::sched::enable() {
        // Its job workers (0x93c62b0) reset a job (vtable slot 0x10) while
        // another thread still runs it (slot 0x38): on the console those
        // threads share a core and never overlap. Free-running, a long
        // session read a null pointer (frames 7560 and 48000 of two soaks);
        // with emulated cores 60000 frames ran clean at a steady 60 fps.
        k.log_line("[quirks] Link's Awakening: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
    }
    // Last, so a player's patch wins over a game's own held rate above.
    sdk_swap_interval_patch(k, layout);
}

/// Dragon Quest Monsters: The Withered World 1.0.1 runs at 30 on the Switch
/// (its Switch 2, PS5 and PC versions at 60 or more, same engine code). It
/// asks for present interval 2, and Unreal's own limiter holds it to 30 as
/// well: UEngine::GetMaxTickRate (main + 0x344cde0) returns t.MaxFPS when
/// it is over 0; the console variable's data pointer is at main + 0xa7aaa90
/// (two floats: game and render thread). With the player's 60 fps setting
/// (prototype, off by default) Homeport holds interval 1 and, once the
/// config has set t.MaxFPS, raises it to 60. While a movie plays (the
/// storybook opening is a 4K VP9 movie) it holds the Switch's 30 instead:
/// at 60 the title flushes the movie after a few dozen pictures and its
/// picture stays on the first page while the narration goes on (Dec 31,
/// t15). SWRC_DQM_FPS_LOG=1 logs the values either way. Otherwise
/// headroom.rs measures whether 60 would hold.
fn dqm_frame_rate(k: &mut Kernel, layout: &Layout, sixty: bool) {
    const READ_SITE: u64 = 0x344_cf70; // ldr x20, [x19, #0xa90]
    const READ_WORD: u32 = 0xf945_4a74;
    const DATA_PTR: u64 = 0xa7a_aa90;
    const SYNC_PTR: u64 = 0xa65_da20; // rhi.SyncInterval's data
    let log = crate::env_flag!("SWRC_DQM_FPS_LOG");
    if !sixty {
        if crate::headroom::start(k.program_id, false) {
            k.log_line("[quirks] Dragon Quest Monsters: The Withered World: measuring whether 60 fps would hold (headroom.rs; nothing changes)".to_string());
        }
        if !log {
            return;
        }
    }
    let Some(main) = layout.modules.iter().find(|m| m.name == "main") else { return };
    let mut word = [0u8; 4];
    if k.mem.read(main.base + READ_SITE, &mut word).is_err() || u32::from_le_bytes(word) != READ_WORD {
        k.log_line("[quirks] Dragon Quest Monsters: The Withered World: not build 1.0.1's code; 60 fps left off".to_string());
        return;
    }
    if sixty {
        crate::nvn::objects::set_held_interval(1);
        k.log_line("[quirks] Dragon Quest Monsters: The Withered World: 60 fps (the player's setting; prototype): interval 1, t.MaxFPS 60".to_string());
    }
    // Raw reads through the host mapping: the variable's data is allocated
    // on the heap after this point, which a memory view taken now wouldn't
    // know. The pointer is only followed once the game has written it, into
    // memory the game itself uses.
    let base = k.mem.host_base() as usize;
    let at = main.base + DATA_PTR;
    let main_base = main.base;
    let _ = std::thread::Builder::new().name("swrc-dqm-fps".into()).spawn(move || {
        let mut last = [u32::MAX; 2];
        let mut last_sync = [u32::MAX; 2];
        let mut was_movie = false;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            // The Switch's rate while a movie plays (the config's 30 and 2).
            let movie = sixty && crate::movie::video_playing();
            if movie != was_movie {
                crate::nvn::objects::set_held_interval(if movie { 2 } else { 1 });
                if log {
                    eprintln!("[dqm] movie {}: {} fps (frame {})", if movie { "playing" } else { "over" }, if movie { 30 } else { 60 }, crate::input::presented());
                }
                was_movie = movie;
            }
            let (fps, interval) = if movie { (30.0f32, 2) } else { (60.0f32, 1) };
            let data = unsafe { std::ptr::read_volatile((base + at as usize) as *const u64) };
            if data == 0 || data % 4 != 0 || data >= crate::memory::RESERVED {
                continue;
            }
            let f = (base + data as usize) as *mut f32;
            let now = unsafe { [std::ptr::read_volatile(f), std::ptr::read_volatile(f.add(1))] };
            if log && now.map(f32::to_bits) != last {
                eprintln!("[dqm] t.MaxFPS game {} render {} (frame {})", now[0], now[1], crate::input::presented());
                last = now.map(f32::to_bits);
            }
            if sixty && now.iter().any(|v| *v > 0.0 && *v != fps) {
                unsafe {
                    std::ptr::write_volatile(f, fps);
                    std::ptr::write_volatile(f.add(1), fps);
                }
            }
            // rhi.SyncInterval (int, default 1): the RHI's own wait for
            // that many refreshes a frame.
            let sync = unsafe { std::ptr::read_volatile((base + (main_base + SYNC_PTR) as usize) as *const u64) };
            if sync != 0 && sync % 4 == 0 && sync < crate::memory::RESERVED {
                let q = (base + sync as usize) as *mut i32;
                let now = unsafe { [std::ptr::read_volatile(q), std::ptr::read_volatile(q.add(1))] };
                if log && now.map(|v| v as u32) != last_sync {
                    eprintln!("[dqm] rhi.SyncInterval game {} render {} (frame {})", now[0], now[1], crate::input::presented());
                    last_sync = now.map(|v| v as u32);
                }
                if sixty && now.iter().any(|v| *v > 0 && *v != interval) {
                    unsafe {
                        std::ptr::write_volatile(q, interval);
                        std::ptr::write_volatile(q.add(1), interval);
                    }
                }
            }
        }
    });
}

/// The SDK's Surface::queueBuffer (android libgui inside nnSdk) copies the
/// surface's swap interval (`ldr w11, [x21, #0xf24]`) into each queued
/// buffer; the words around it are the same in nnSdk builds from 2020 on
/// (Animal Crossing 3.0.3, Breath of the Wild, Echoes of Wisdom, Unicorn
/// Overlord, Civilization VII).
const QUEUE_BUFFER_BEFORE: [u32; 4] = [0xb94f_02a9, 0xb94f_06aa, 0xf81e_03bf, 0x381e_83bf];
const QUEUE_BUFFER_AFTER: [u32; 3] = [0x321d_0108, 0xa97f_37ac, 0xf900_07f9];
const QUEUE_BUFFER_LOAD: u32 = 0xb94f_26ab;

/// The interval a code patch put in place of that load: `mov w11, #n`
/// (movz, or orr from wzr for 1), n from 1 to 4.
fn patched_swap_interval(word: u32) -> Option<u32> {
    let n = match word {
        0x3200_03eb => 1,
        w if w & 0xffe0_001f == 0x5280_000b => (w >> 5) & 0xffff,
        _ => return None,
    };
    (1..=4).contains(&n).then_some(n)
}

/// Where Surface::queueBuffer loads the swap interval in an SDK module's
/// code (its words, from the module's start), and what is there now.
fn find_swap_interval_site(text: &[u8]) -> Option<(usize, u32)> {
    let words: Vec<u32> = text.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
    let n = QUEUE_BUFFER_BEFORE.len();
    words.windows(n + 1 + QUEUE_BUFFER_AFTER.len()).position(|w| w[..n] == QUEUE_BUFFER_BEFORE && w[n + 1..] == QUEUE_BUFFER_AFTER).map(|i| ((i + n) * 4, words[i + n]))
}

/// A code patch for the SDK that fixes the swap interval of every queued
/// frame (Animal Crossing 3.0.3's "60 FPS" enabler_sdk.pchtxt: 2 -> 1).
/// Homeport draws and presents NVN itself, so the SDK's window code never
/// runs and the patch changed nothing: its value becomes the present
/// interval Homeport holds instead, as the console would show frames.
fn sdk_swap_interval_patch(k: &mut Kernel, layout: &Layout) {
    let Some(sdk) = layout.modules.iter().find(|m| m.name == "sdk" && !m.late) else {
        return;
    };
    let (from, to) = sdk.text;
    let mut text = vec![0u8; to.saturating_sub(from) as usize];
    if text.is_empty() || k.mem.read(from, &mut text).is_err() {
        return;
    }
    let Some((at, word)) = find_swap_interval_site(&text) else { return };
    if word == QUEUE_BUFFER_LOAD {
        return;
    }
    let Some(n) = patched_swap_interval(word) else {
        k.log_line(format!("[quirks] SDK swap interval at sdk+{:#x} is patched with {word:#010x}, not understood: left to the game", from - sdk.base + at as u64));
        return;
    };
    crate::nvn::objects::set_held_interval(n);
    k.log_line(format!("[quirks] a code patch sets the swap interval of every frame to {n} (sdk+{:#x}): present interval {n} held, {} fps", from - sdk.base + at as u64, 60 / n));
}

/// The NintendoSDK version the game was built with, from the
/// "NintendoSdk_nnSdk-9_3_1-Release" string in its sdk module.
fn sdk_version(k: &Kernel, layout: &Layout) -> Option<(u32, u32)> {
    let sdk = layout.modules.iter().find(|m| m.name == "sdk")?;
    let (from, to) = sdk.rodata;
    let mut bytes = vec![0u8; (to - from) as usize];
    k.mem.read(from, &mut bytes).ok()?;
    let tag = b"NintendoSdk_nnSdk-";
    let at = bytes.windows(tag.len()).position(|w| w == tag)? + tag.len();
    let rest: String = bytes[at..]
        .iter()
        .take(16)
        .take_while(|b| b.is_ascii_digit() || **b == b'_')
        .map(|b| *b as char)
        .collect();
    let mut parts = rest.split('_').filter_map(|p| p.parse().ok());
    Some((parts.next()?, parts.next().unwrap_or(0)))
}

fn acnh_budget(k: &mut Kernel, layout: &Layout) {
    let Some(main) = layout.modules.iter().find(|m| m.name == "main") else {
        return;
    };
    for (version, offset, values) in ACNH_BUDGETS {
        let at = main.base + offset;
        if offset + 48 > main.size {
            continue;
        }
        let mut now = [0u8; 48];
        if k.mem.read(at, &mut now).is_err() {
            continue;
        }
        let now: Vec<u64> = now.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect();
        if now != values {
            continue;
        }
        let mut patched = *values;
        patched[0] += ACNH_SYS_EXTRA;
        patched[5] -= ACNH_SYS_EXTRA;
        let bytes: Vec<u8> = patched.iter().flat_map(|v| v.to_le_bytes()).collect();
        if k.mem.write(at, &bytes).is_ok() {
            eprintln!(
                "[quirks] Animal Crossing {version}: system memory budget {:#x} -> {:#x} (from the leftover budget)",
                values[0], patched[0]
            );
        }
        return;
    }
    eprintln!("[quirks] Animal Crossing: this build's memory budget table isn't known; left as it is");
}

/// Animal Crossing 3.0.3 (main+0x3e26e50) waits for its play-report thread
/// to hand the reports of a save or island update on to nn::prepo: it asks
/// the thread to go ("save"), then sleeps 0.5 s before it looks again. The
/// hand-off takes a few tens of milliseconds, so each wait cost the whole
/// 0.5 s: 13 of them (6.5 s) before the title, more as the island loads (Project
/// Dodo, github.com/Nycolazs/ProjectDodo, MIT, games/acnh/play_report_wait.cpp,
/// counted 17). The console pays them too; it's the game's poll interval.
/// That one sleep (its return address, checked against the code around it)
/// becomes 1 ms; the loop, its queue checks and its 5 s limit stay the
/// game's. SWRC_NO_REPORT_POLL=1: the game's 0.5 s.
const ACNH_REPORT_SLEEP: (u64, [u32; 5]) = (
    0x3e2_6f00,
    // mov x0, x21; bl ConvertToTimeSpan; bl nn::os::SleepThread;
    // ldr x8, [x19, #8]; cbz x8, (done)
    [0xaa15_03e0, 0x9403_71ef, 0x9403_7732, 0xf940_0668, 0xb400_0708],
);

/// The return address of the play-report wait's sleep (0: none), and what
/// it sleeps instead.
pub static REPORT_SLEEP_RETURN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub const REPORT_SLEEP_NS: i64 = 1_000_000;

fn acnh_report_wait(k: &mut Kernel, layout: &Layout) {
    let Some(main) = layout.modules.iter().find(|m| m.name == "main") else {
        return;
    };
    let (offset, words) = ACNH_REPORT_SLEEP;
    if offset + 20 > main.size {
        return;
    }
    let mut now = [0u8; 20];
    if k.mem.read(main.base + offset, &mut now).is_err() {
        return;
    }
    let found: Vec<u32> = now.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect();
    if found != words {
        eprintln!("[quirks] Animal Crossing: play-report wait not at main+{offset:#x} in this build; its 0.5 s polls stay");
        return;
    }
    if crate::env_flag!("SWRC_NO_REPORT_POLL") {
        eprintln!("[quirks] Animal Crossing 3.0.3: play-report wait left at 0.5 s polls (SWRC_NO_REPORT_POLL)");
        return;
    }
    // Return address of the bl to SleepThread (third word).
    REPORT_SLEEP_RETURN.store(main.base + offset + 12, std::sync::atomic::Ordering::Relaxed);
    eprintln!("[quirks] Animal Crossing 3.0.3: play-report wait polls every 1 ms (was 0.5 s; SWRC_NO_REPORT_POLL=1: off)");
}

/// The sleep a SleepThread from `return_address` of `ns` really takes.
pub fn sleep_ns(return_address: u64, ns: i64) -> i64 {
    let at = REPORT_SLEEP_RETURN.load(std::sync::atomic::Ordering::Relaxed);
    if at != 0 && return_address == at && ns > REPORT_SLEEP_NS {
        static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n == 1 || n.is_power_of_two() {
            eprintln!("[quirks] Animal Crossing: play-report wait poll {n} ({} ms asked, 1 ms slept)", ns / 1_000_000);
        }
        REPORT_SLEEP_NS
    } else {
        ns
    }
}

/// Timed waits as fine as a millisecond (Windows rounds them to its 15.6 ms
/// timer tick otherwise; each process sets its own since Windows 10 2004).
/// SWRC_COARSE_TIMER=1 leaves the default (comparing).
fn fine_timer() {
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(period: u32) -> u32;
        }
        if !crate::env_flag!("SWRC_COARSE_TIMER") {
            unsafe { timeBeginPeriod(1) };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn golf_story_new_save_follows_the_system_language() {
        // Golf Story 1.0.1's control.nacp: English (US), Japanese, Simplified Chinese.
        const FLAGS: u32 = 0x4005;
        let lang = super::golf_story_language;
        assert_eq!(lang("en-US", FLAGS), 0);
        assert_eq!(lang("en-GB", FLAGS), 0);
        assert_eq!(lang("de", FLAGS), 0);
        assert_eq!(lang("ja", FLAGS), 1);
        assert_eq!(lang("zh-Hans", FLAGS), 2);
        assert_eq!(lang("zh-Hant", FLAGS), 2);
        // No control data: still English unless the system is Japanese or Chinese.
        assert_eq!(lang("fr", 0), 0);
        assert_eq!(lang("ja", 0), 1);
    }

    /// The words of Animal Crossing 3.0.3's sdk at 0x19cfe0.., with the
    /// swap interval load (or a patch's word) in the middle.
    fn queue_buffer(word: u32) -> Vec<u8> {
        let mut words = vec![0xd503_201f; 7];
        words.extend(super::QUEUE_BUFFER_BEFORE);
        words.push(word);
        words.extend(super::QUEUE_BUFFER_AFTER);
        words.push(0xd65f_03c0);
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn sdk_swap_interval_patch_is_found_and_read() {
        use super::{QUEUE_BUFFER_LOAD, find_swap_interval_site, patched_swap_interval};
        assert_eq!(find_swap_interval_site(&queue_buffer(QUEUE_BUFFER_LOAD)), Some((44, QUEUE_BUFFER_LOAD)));
        // enabler_sdk.pchtxt (Animal Crossing 3.0.3 60 FPS): 0019CFF0 2B008052.
        let word = u32::from_le_bytes([0x2b, 0x00, 0x80, 0x52]);
        assert_eq!(find_swap_interval_site(&queue_buffer(word)), Some((44, word)));
        assert_eq!(patched_swap_interval(word), Some(1));
        assert_eq!(patched_swap_interval(0x5280_004b), Some(2), "mov w11, #2");
        assert_eq!(patched_swap_interval(0x3200_03eb), Some(1), "orr w11, wzr, #1");
        for other in [QUEUE_BUFFER_LOAD, 0x5280_000b, 0x5280_00ab, 0x5280_002a, 0x52a0_002b, 0xd503_201f] {
            assert_eq!(patched_swap_interval(other), None, "{other:#x}");
        }
        let mut moved = queue_buffer(QUEUE_BUFFER_LOAD);
        moved[28] ^= 1;
        assert_eq!(find_swap_interval_site(&moved), None, "another SDK's code");
    }

    /// A script as HAL's archives hold it: header, constants, code, name.
    fn script(name: &str, constants: &[u32], code: &[u8]) -> Vec<u8> {
        let mut u = b"XBIN4\x12\x02\0".to_vec();
        u.resize(0x28, 0);
        u.extend((4 * constants.len() as u32).to_le_bytes());
        u.extend(constants.iter().flat_map(|c| c.to_le_bytes()));
        u.extend(code);
        let at = u.len() as u32;
        u[0x10..0x14].copy_from_slice(&at.to_le_bytes());
        u.extend((name.len() as u32).to_le_bytes());
        u.extend(name.as_bytes());
        u.resize(u.len().next_multiple_of(4), 0);
        let size = u.len() as u32;
        u[8..12].copy_from_slice(&size.to_le_bytes());
        u
    }

    #[test]
    fn kirby_sixty_changes_only_the_frame_rate_and_the_cannons() {
        const SET: [u8; 16] = [0x0b, 0x02, 0x08, 0, 0x55, 0, 0x02, 0xff, 0x6a, 0xff, 0x04, 0, 0x11, 0xff, 0xff, 0];
        let rate = script("Scn.Step.PerformanceCtrl", &[1, 2, 0, 30, 60, 0x4040_0000, 4], &SET);
        let mut cannon = vec![1, 30];
        cannon.resize(13, 0);
        let shotzo = script("Scn.Step.Actor.Chara.Shotzo.StateAim", &cannon, &[]);
        let resume = [0x6a, 0xff, 0xa0, 0, 0x0b, 0x0a, 0x10, 0, 0x55, 0x0b, 0x0a, 0xff, 0x6a, 0xff, 0xa1, 0];
        let pause = script("Scn.Step.GamePause.Manager", &[256, 2, 3, 4, 0, 1], &resume);
        let other = script("Scn.Step.Actor.Chara.Other.StateAim", &cannon, &[]);
        let scn = [vec![0u8; 16], other.clone(), shotzo, pause.clone(), rate.clone()].concat();
        let edits = super::kirby_sixty(&scn).unwrap();
        let mut now = scn.clone();
        for (i, b) in &edits {
            now[*i] = *b;
        }
        assert_eq!(edits.len(), 3);
        let paused = scn.len() - rate.len() - pause.len();
        assert_eq!(now[paused + 0x44..paused + 0x4c], [0x6a, 0xff, 0xa0, 0, 0x0b, 0x0a, 0x14, 0]);
        assert_eq!(now[16 + other.len() + 0x30], 60);
        let rate_at = scn.len() - rate.len();
        assert_eq!(now[rate_at + 0x48..rate_at + 0x4c], [0x0b, 0x02, 0, 0]);
        // Another version's script, or none: nothing changes.
        let another = script("Scn.Step.PerformanceCtrl", &[1, 2, 0, 20, 60, 0x4040_0000, 4], &SET);
        assert!(super::kirby_sixty(&another).is_err());
        assert!(super::kirby_sixty(&other).is_err());
        assert!(super::kirby_sixty(&rate).is_err());
    }
}
