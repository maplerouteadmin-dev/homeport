//! Game-specific data patches, applied once the modules are mapped and
//! before the game runs. Each is keyed by program ID and checked against the
//! exact bytes it replaces, so a build it wasn't made for is left alone
//! (and the log says so). These belong in the per-game profile
//! (docs/roadmap.md); this is the code form until that exists.

use crate::kernel::Kernel;
use crate::loader::Layout;

/// Animal Crossing: New Horizons.
const ACNH: u64 = 0x0100_6F80_0232_6000;
/// Pokémon Sword and Shield.
const SWORD: u64 = 0x0100_ABF0_0896_8000;
const SHIELD: u64 = 0x0100_8DB0_08C2_C000;
/// The Legend of Zelda: Link's Awakening.
const LINKS_AWAKENING: u64 = 0x0100_6BB0_0C6F_0000;

/// Whether continuing a save presses A past the title by itself (input.rs,
/// AUTO_CONTINUE_AT: frames measured on Shield's opening). Other games'
/// openings differ, so it is off for them.
pub fn auto_continue(program_id: u64) -> bool {
    matches!(program_id, SWORD | SHIELD)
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
    if k.program_id == ACNH {
        acnh_budget(k, layout);
        // Its font engine (nn::fontll, no lock) raced between threads the
        // console keeps on one core; the recompiler now runs that library
        // one thread at a time (emit.rs SERIALIZED). Emulated core
        // scheduling, the first fix, made frames of 50-130 ms on the island.
    }
    if matches!(k.program_id, SWORD | SHIELD) {
        // Worked before npad style-set update events existed: keep them
        // quiet, so a module built before 2 December still starts (the
        // event ran a controller refresh through a switch those builds
        // never resolved).
        crate::input::quiet_style_events();
        k.log_line("[quirks] Pokémon Sword/Shield: npad style-set update events off".to_string());
    }
    if k.program_id == LINKS_AWAKENING && crate::sched::enable() {
        // Its job workers (0x93c62b0) reset a job (vtable slot 0x10) while
        // another thread still runs it (slot 0x38): on the console those
        // threads share a core and never overlap. Free-running, a long
        // session read a null pointer (frames 7560 and 48000 of two soaks);
        // with emulated cores 60000 frames ran clean at a steady 60 fps.
        k.log_line("[quirks] Link's Awakening: emulated core scheduling (SWRC_NO_CORES=1: off)".to_string());
    }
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
