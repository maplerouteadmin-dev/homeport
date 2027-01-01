//! Game-specific hook sites: instructions before which the generated code
//! asks the runtime first (`swrc_hle_try` with the site's address; nonzero:
//! the function returns there). A site is used only when the program's main
//! module has the build ID its table is for and the instruction there is the
//! one expected, so any other build is left as it is. The sites are listed
//! in `swrc_hle.json` under their names, and the runtime registers handlers
//! by those names (quirks.rs); entries whose names start with `data:` are
//! addresses the handlers need, not hooks.

use crate::image::Image;

/// One site: its offset in the main module, the instruction word expected
/// there, and the name the runtime's handler is registered under.
struct Site {
    offset: u64,
    word: u32,
    name: &'static str,
}

const fn site(offset: u64, word: u32, name: &'static str) -> Site {
    Site { offset, word, name }
}

/// The Legend of Zelda: Link's Awakening. Sites and their reading come from
/// LAS Recomp (github.com/peiikai/LASRecomp, MIT License, Copyright (c) 2026
/// Peiikai), issue #19 and its owner-call startup hang: see
/// swrc-runtime/src/la_jobs.rs.
const LA_V100: &[Site] = &[
    site(0x10cce50, 0xaa0003e1, "la:delegate_forwarder_28"),
    site(0x10cce30, 0xaa0003e1, "la:delegate_forwarder_30"),
    site(0x15780, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x15834, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x158e8, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x159b0, 0x910782b3, "la:frame_job_kickoff_x21"),
    site(0x1049f08, 0x9100e2a0, "la:owner_call_notify"),
];
/// 1.0.1 and 1.1.0 share one main program.
const LA_V101: &[Site] = &[
    site(0x10ccf20, 0xaa0003e1, "la:delegate_forwarder_28"),
    site(0x10ccf00, 0xaa0003e1, "la:delegate_forwarder_30"),
    site(0x15780, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x15834, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x158e8, 0x910782d3, "la:frame_job_kickoff_x22"),
    site(0x159b0, 0x910782b3, "la:frame_job_kickoff_x21"),
    site(0x1049fd8, 0x9100e2a0, "la:owner_call_notify"),
];
/// Animal Crossing: New Horizons 3.0.3: in the Nook Stop's purchase action,
/// between looking the price up and taking it from the player's Nook Miles
/// (swrc-runtime/src/acnh_miles.rs).
const ACNH_V303: &[Site] = &[site(0xce1848, 0x2a0003e1, "acnh:nook_stop_price")];

/// The frame job's vtable while it is live (both versions).
const LA_FRAME_JOB_VTABLE: u64 = 0x1c51308;

/// Super Mario Odyssey: sead::Heap's constructor, the instruction after the
/// `csel` that picks the heap's flags with or without its lock (the
/// constructor is at main+0x743eb8 in 1.0.0, by its symbol; the update has
/// no symbols). The sites are from Super Odyssey PC Recomp
/// (github.com/Simon3Sarkis/super-odyssey-pc-recomp, tools/odyssey_patches.py;
/// MIT License, Copyright (c) 2026 Peiikai, Power Moon Recomp contributors
/// and Super Odyssey PC Recomp contributors), which calls the update's build
/// 1.4.1 (its file says 1.3.0). See swrc-runtime/src/smo.rs.
// "smo:fog_read": in al::getF32FromLinearTextureF16, after the call that
// maps the texture's memory pool (the sites Super Odyssey PC Recomp's
// docs/FOG-READBACK.md gives for both builds; smo.rs).
const SMO_V100: &[Site] = &[site(0x743fa4, 0x7901b66a, "smo:heap_lock"), site(0xa2b86c, 0x1b155b09, "smo:fog_read")];
const SMO_V130: &[Site] = &[site(0x954ea8, 0x7901b66a, "smo:heap_lock"), site(0x7ac640, 0x1b155b09, "smo:fog_read")];

/// Metroid Dread 2.1.0: its movie player's decoders, after each is queued
/// for (or out of) the thread that waits on their events, that thread about
/// to park, the messages of the thread that feeds them, and the player's stop
/// (swrc-runtime/src/dread.rs).
const DREAD_V210: &[Site] = &[
    site(0x2247a4, 0x910022d6, "dread:decoder_added"),
    site(0x2248e4, 0x910022d6, "dread:decoder_removed"),
    site(0x222b9c, 0xa9437bfd, "dread:movie_thread_parks"),
    site(0x222f80, 0xaa1303e1, "dread:feeder_sent"),
    site(0x222fe0, 0xaa1303e1, "dread:feeder_sent"),
    site(0x223c0c, 0xf9401900, "dread:feeder_took"),
    site(0x223bd4, 0x91079268, "dread:feeder_done"),
    site(0x21ec34, 0xa9437bfd, "dread:player_stopped"),
];

/// The Legend of Zelda: Skyward Sword HD 1.0.1: after the software audio
/// catch-up divides its sample position into a ring-frame target. The game
/// reads two positions under separate locks; a host preemption between them
/// can pair opposite sides of a wrap and make the unsigned subtraction huge.
/// The runtime rejects a target outside the ring (quirks.rs).
const SSHD_V101: &[Site] = &[site(
    0x102f504,
    0xb9414a68,
    "sshd:audio_catchup_target",
)];

/// Golf Story 1.0.1: in LangData's constructor, where the new save's
/// language (w8: 0 English, 1 Japanese, 2 Chinese) is stored. The game never
/// asks the system for a language; the runtime puts the system language's
/// there, as the console's language would be (quirks.rs). See
/// GOLF_STORY_1_0_1_PATCHES for the default without the runtime's handler.
const GOLF_STORY_V101: &[Site] = &[site(0x274d64, 0xb9001008, "golf:new_save_language")];

/// The Legend of Zelda: Tears of the Kingdom 1.5.0: the seven sites of
/// nxnative's Ultrahand / Recall fix ("screen-pick model finalization
/// lifetime", github.com/seedds/nxnative, dm/games/0100F2C0115B6000/
/// patches.py; MIT License, Copyright (c) 2026 seedds), found in our dump
/// by the same instruction patterns (swrc-runtime/src/totk_pick.rs). The
/// fifth is an instruction patch (TOTK_1_5_0_PATCHES).
const TOTK_V150: &[Site] = &[
    // ModelComponent::tryFinalize: cmp w9, w8 (last drawn frame, now)
    site(0x2c3b70c, 0x6b08013f, "totk:pick_model_component"),
    // ModelUnit::isRenderFinished: cmp w8, w9
    site(0x294bb14, 0x6b09011f, "totk:pick_model_unit"),
    // InstancedModel::isRenderFinished: cmp w8, w9
    site(0x1ffbbd8, 0x6b09011f, "totk:pick_instanced_model"),
    // ScreenPicker::read: after ldr x1, [x21, #0x10]
    site(0x2a2db8, 0xf9400d08, "totk:pick_read"),
    // GameModelController::tryFinalize: ldr x8, [x0, #0x18]
    site(0xe36d80, 0xf9400c08, "totk:pick_controller_finalize"),
    // PreActorModelHandle::freeWrapper: mov x0, x20 before the free
    site(0x2c1d638, 0xaa1403e0, "totk:pick_wrapper_free"),
];
/// The SceneMgr pointer's GOT entry and nn::os::LockMutex / UnlockMutex
/// (their import stubs), for the scrub.
const TOTK_V150_DATA: &[(u64, &str)] = &[
    (0x3ac0c58, "data:totk:scene_mgr_got"),
    (0x2cce540, "data:totk:lock_mutex"),
    (0x2cce550, "data:totk:unlock_mutex"),
];

/// The Legend of Zelda: Breath of the Wild 1.9.0: the camera's stick input,
/// which every camera reads, and the two chase-like cameras' square of its
/// vertical part (CameraChase, CameraShieldSurfing), so the mouse turns the
/// camera without the stick's top speed (swrc-runtime/src/mousecam.rs). The
/// sites are Savage Wind's (github.com/Revivedx/SavageWindRecomp,
/// tools/game_sites.py cam_stick, cam_pitch_chase, cam_pitch_surf,
/// cam_reverse_x, cam_reverse_y; MIT License), found in our dump by the same
/// patterns.
const BOTW_V190: &[Site] = &[
    // sub sp, sp, #0x30: the function's entry
    site(0xd57fe0, 0xd100c3ff, "botw:cam_stick"),
    // fnmul s3, s0, s0 (after fmul s1, s0, s0)
    site(0xbf5334, 0x1e208803, "botw:cam_pitch"),
    site(0xc1a52c, 0x1e208803, "botw:cam_pitch"),
    // tbz w0, #0 right after the cameras' controller read the game's Camera
    // X-axis / Y-axis option (Inverted: CameraRLReverse, CameraUpDownReverse)
    // to turn its stick around (Savage Wind's cam_reverse_x / cam_reverse_y
    // calls; the site is the instruction after each, so w0 holds the flag)
    site(0xd17028, 0x36000080, "botw:cam_reverse_x"),
    site(0xd17040, 0x36000080, "botw:cam_reverse_y"),
];
/// CameraAiming's return address after its camera input (the bow).
const BOTW_V190_DATA: &[(u64, &str)] = &[(0xbf0a44, "data:botw:aim_cam_lr")];

/// (main module build ID, sites, data addresses: (offset, name)).
type Table = (&'static str, &'static [Site], &'static [(u64, &'static str)]);
const TABLES: &[Table] = &[
    (
        "AE16F71E002AF8CB059A9A74C4D90F34BA984892",
        LA_V100,
        &[(LA_FRAME_JOB_VTABLE, "data:la:frame_job_vtable")],
    ),
    (
        "909E904AF78AC1B8DEEFE97AB2CCDB51968F0EC7",
        LA_V101,
        &[(LA_FRAME_JOB_VTABLE, "data:la:frame_job_vtable")],
    ),
    ("FF1D1C05670DB6021C85B624A710B96300000000", ACNH_V303, &[]),
    ("646761F643AFEBB379EDD5E6A5151AF2CEF93DC1", DREAD_V210, &[]),
    ("3CA12DFAAF9C82DA064D1698DF79CDA100000000", SMO_V100, &[]),
    ("B424BE150A8E7D78701CBE7A439D9EBF00000000", SMO_V130, &[]),
    ("0F109066E62B8A469E88DBB785D649FC00000000", GOLF_STORY_V101, &[]),
    (
        "5441AF3C89F97E1D25A8CCF14C742BF82336D8A8",
        SSHD_V101,
        &[],
    ),
    ("E14FEFF36CC9362C59B5C36D4D51FCC95343AAEB", TOTK_V150, TOTK_V150_DATA),
    ("CD57B23FA4BBAD65803D9788C01821EE00000000", BOTW_V190, BOTW_V190_DATA),
];

/// Instruction patches: (offset in main, word expected, word written).
type Patch = (u64, u32, u32);

/// Super Smash Bros. Ultimate 13.0.5: the nu:: engine allocator (a static
/// constructor at main+0x37c9a20) reserves 62 GB of address space with
/// nn::os::AllocateAddressRegion(0xf80000000), more than our whole guest
/// reservation; these cut the region to 4 GB, with every constant derived
/// from its size (the node pool at 4 GB - 14 MB, the first free range, the
/// four bound checks). The application pool (3.2 GB) bounds what the game
/// commits anyway. Sites and words from nxnative
/// (github.com/seedds/nxnative, dm/games/01006A800016E000/patches.py; MIT
/// License); checked against our dump.
const SSBU_13_0_5_PATCHES: &[Patch] = &[
    (0x37c9a5c, 0xb26113e1, 0xd2c00021), // mov x1, #0xf80000000 -> #0x100000000
    (0x37c9a6c, 0xb27c7fe9, 0xd29ffe09), // node pool top, low: #0xffffffff0 -> #0xfff0
    (0x37c9a70, 0xd2afe40b, 0xd2bfe40b), // node pool start: #0x7f200000 -> #0xff200000
    (0x37c9a74, 0xf2afe409, 0xf2bfe409), // movk x9, #0x7f20, lsl 16 -> #0xff20
    (0x37c9a78, 0xf2c001eb, 0xf2c0000b), // movk x11, #0xf, lsl 32 -> #0
    (0x37c9a9c, 0xb26113e9, 0xd2c00029), // region end bound
    (0x37c9b98, 0x528fe401, 0x529fe401), // first free range (64 KB units) #0x7f20 -> #0xff20
    (0x37c9b9c, 0x72a001e1, 0x72a00001), // movk w1, #0xf, lsl 16 -> #0
    (0x37c9c50, 0xb26113e9, 0xd2c00029), // region end bound
    (0x37ca3cc, 0xb26113e8, 0xd2c00028), // region end bound (x8)
    (0x37caf68, 0xb26113e9, 0xd2c00029), // region end bound
];

/// Pokémon Violet 4.0.0: Trinity's per-frame rendezvous. Its completer
/// (main+0x2d0010c) sets the release flag with a plain `strb` and then reads
/// the main thread's state word with `ldar`; a load-acquire doesn't order an
/// earlier plain store (nor does x86: a store may pass a later load), so the
/// flag can land after main has read it, reset its state and parked, and
/// nothing wakes it: the picture stops while sound goes on. A `dmb ish`
/// between the two, in the word of `mov x29, sp` (nothing in the function
/// reads x29; backtraces skip its frame). The finding and the fix are
/// nxnative's (github.com/seedds/nxnative, docs/reference/threads.md,
/// issue #1250; MIT License), which gives Scarlet 4.0.0's completer at the
/// same offset; checked against our dump.
const VIOLET_4_0_0_PATCHES: &[Patch] = &[
    (0x2d00114, 0x910003fd, 0xf940f408), // mov x29, sp -> ldr x8, [x0, #0x1e8]
    (0x2d00118, 0xf940f408, 0x52800029), // -> mov w9, #1
    (0x2d0011c, 0x52800029, 0x39083109), // -> strb w9, [x8, #0x20c] (the release flag)
    (0x2d00120, 0x39083109, 0xd5033bbf), // -> dmb ish, before ldrb / ldar of the state word
];

/// Pokémon Legends: Arceus 1.1.1 has the same rendezvous (its completer at
/// main+0x2973068), with the same plain store before the load-acquire: the
/// same barrier.
///
/// And its start-up allocator (main+0x2b4fac0) reserves 32 GB of address
/// space, which the console's 64 GB alias region holds and our whole 64 GB
/// guest reservation doesn't beside everything else. It gets 16 GB: the
/// application pool bounds what it commits.
const ARCEUS_1_1_1_PATCHES: &[Patch] = &[
    (0x2973070, 0x910043fd, 0xf9410808), // add x29, sp, #0x10 -> ldr x8, [x0, #0x210]
    (0x2973074, 0xf9410808, 0x52800029), // -> mov w9, #1
    (0x2973078, 0x52800029, 0x39083109), // -> strb w9, [x8, #0x20c] (the release flag)
    (0x297307c, 0x39083109, 0xd5033bbf), // -> dmb ish, before ldrb / ldar of the state word
    (0x2b4faec, 0xd2c00102, 0xd2c00082), // mov x2, #0x800000000 -> #0x400000000
];

/// Unicorn Overlord 1.05: the memory of its seven NVN pools comes from
/// malloc, rounded up to 4 KB. It divides each pool by GPU address into
/// pieces at multiples of 64 KB, and sizes the pool for a start at such a
/// multiple, as a pool's GPU address is on the console. Ours is the memory's
/// own address: the last 32 MB piece of one pool missed by 28 KB, and the
/// first thing loaded into it (a new game) wrote near address 0. The memory
/// is rounded up to 64 KB here, with that much more asked for.
const UNICORN_1_05_PATCHES: &[Patch] = &[
    (0x5e2758, 0x5283ffe8, 0x52a00048), // mov w8, #0x1fff -> #0x20000
    (0x5e2768, 0x913ffc08, 0x91404008), // add x8, x0, #0xfff -> #0x10000
    (0x5e2774, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e286c, 0x5283ffe8, 0x52a00048), // mov w8, #0x1fff -> #0x20000
    (0x5e287c, 0x913ffc08, 0x91404008), // add x8, x0, #0xfff -> #0x10000
    (0x5e2888, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e2970, 0x113ffd16, 0x11404116), // add w22, w8, #0xfff -> #0x10000
    (0x5e297c, 0x913ffc08, 0x91404008), // add x8, x0, #0xfff -> #0x10000
    (0x5e2988, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e2a6c, 0x72a00400, 0x72a00420), // movk w0, #0x20, lsl 16 -> #0x21
    (0x5e2a7c, 0x913ffea8, 0x914042a8), // add x8, x21, #0xfff -> #0x10000
    (0x5e2a84, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e2b50, 0x5283ffe8, 0x52a00048), // mov w8, #0x1fff -> #0x20000
    (0x5e2b60, 0x913ffc08, 0x91404008), // add x8, x0, #0xfff -> #0x10000
    (0x5e2b6c, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e2c94, 0x5283ffe8, 0x52a00048), // mov w8, #0x1fff -> #0x20000
    (0x5e2ce4, 0x913ffc08, 0x91404008), // add x8, x0, #0xfff -> #0x10000
    (0x5e2ce8, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
    (0x5e2dd0, 0x321402c0, 0x114042c0), // orr w0, w22, #0x1000 -> add w0, w22, #0x10000
    (0x5e2de0, 0x913ffea8, 0x914042a8), // add x8, x21, #0xfff -> #0x10000
    (0x5e2de8, 0x9274cd08, 0x9270bd08), // and x8, x8, #~0xfff -> #~0xffff
];

/// Golf Story 1.0.1 (the release with Japanese and Chinese added): the game
/// never asks the system for a language. With no "Lang" file in the save it
/// makes a new LangData, whose constructor (main+0x274d5c) sets Lang to 1,
/// Japanese, and saves that; players change it under Settings > Change
/// Language, which they then have to find in Japanese. Here the default is
/// 0, English, and the hook site "golf:new_save_language" (GOLF_STORY_V101)
/// lets the runtime pick the system language's instead. A save that has a
/// Lang file keeps its language.
const GOLF_STORY_1_0_1_PATCHES: &[Patch] = &[
    (0x274d5c, 0x320003e8, 0x52800008), // orr w8, wzr, #1 -> mov w8, #0 (LangData.Lang)
];

/// Tears of the Kingdom 1.5.0: ScreenPicker::registerCallback starts a
/// callback's countdown at 3, not 2 (the fifth site of nxnative's
/// Ultrahand / Recall fix; see TOTK_V150).
const TOTK_1_5_0_PATCHES: &[Patch] = &[(0x526c44, 0x52800048, 0x52800068)]; // mov w8, #2 -> #3

/// Donkey Kong Country: Tropical Freeze 1.0.2: nn::fs's CommitSaveData
/// (FileSystemAccessor::Commit in the sdk module, main+0x6b9ded0) stops the
/// program when a file of the save data is still open for writing. The
/// game's first save (CSaveGameManager::HandleCreatingInitialResult) lets go
/// of the file and queues the commit in one go, but the file worker closes
/// it only once its write command has let go too; on a PC the game often got
/// there first, so the commit came before the close and the game stopped
/// after the logos. Homeport writes every change straight to the drive, so a
/// commit before the close loses nothing: the check is skipped (b.ne to the
/// open-file loop -> nop, on to the commit).
const DKC_TF_1_0_2_PATCHES: &[Patch] = &[(0x6b9ded0, 0x540000a1, 0xd503201f)];

/// Metroid Prime Remastered 1.0.0: after a save is written,
/// CSaveGameManager closes the file (CGameFile's destructor queues
/// NFileSystem::close_file_async with priority 2) and then commits the save
/// (CGameFile::AsyncFlushSaveData_NFS queues flush_save_data_async with
/// priority 1). Both go to the save device's one worker, whose
/// CFSQueuePriority pops the lowest priority number first: when the two
/// were queued before the worker woke, the commit ran while the file was
/// still open for writing and nn::fs::Commit aborted (2-6457,
/// WriteModeFileNotClosed). The commit's priority 2 keeps the two in the
/// order they were queued.
const MPR_1_0_0_PATCHES: &[Patch] = &[(0x9930, 0x52800021, 0x52800041)]; // mov w1, #1 -> #2

/// (main module build ID, patches): applied whole or not at all.
const PATCH_TABLES: &[(&str, &[Patch])] = &[
    ("0F109066E62B8A469E88DBB785D649FC00000000", GOLF_STORY_1_0_1_PATCHES),
    ("AEE8F150DDA1B5A838806E1A5EA6827AD9F3C51E", ARCEUS_1_1_1_PATCHES),
    ("C841FFE2717FF03A13990480C51DA73F091C04FA", UNICORN_1_05_PATCHES),
    ("21450C647B8C5940ED5B68218EA128FD3C5D597D", SSBU_13_0_5_PATCHES),
    ("709BFD66115298640155FCC4979DBA151C7CC79A", VIOLET_4_0_0_PATCHES),
    // Scarlet 4.0.0: the same code as Violet 4.0.0 but for one version
    // flag (main+0x149c9c8) and the build ID; the same patch.
    ("421C5411B487EB4D049DD065FEC9547773E8E598", VIOLET_4_0_0_PATCHES),
    ("E14FEFF36CC9362C59B5C36D4D51FCC95343AAEB", TOTK_1_5_0_PATCHES),
    ("F48BD40D89B529C114F17C7909FE6AA400000000", DKC_TF_1_0_2_PATCHES),
    ("67C9CA1428222752F951021464A7B3597EB98FEC", MPR_1_0_0_PATCHES),
];

/// Applies this program's instruction patches to the image (both the
/// analysed and the loaded bytes) before anything is lifted. Returns how
/// many were applied; none if any site holds something else.
pub fn patch(inputs: &[(String, &[u8])], img: &mut Image) -> usize {
    let Some((_, main)) = inputs.iter().find(|(n, _)| n == "main") else { return 0 };
    let Some(id) = build_id(main) else { return 0 };
    let Some(mbase) = img.modules.iter().find(|m| m.name == "main").map(|m| m.base) else { return 0 };
    let Some((_, table)) = PATCH_TABLES.iter().find(|(t, _)| *t == id) else { return 0 };
    let at = |img: &Image, o: u64| (mbase + o - img.base) as usize;
    let word = |b: &[u8], i: usize| b.get(i..i + 4).map(|w| u32::from_le_bytes(w.try_into().unwrap()));
    for &(o, old, _) in table.iter() {
        let i = at(img, o);
        if word(&img.raw, i) != Some(old) || word(&img.mem, i) != Some(old) {
            eprintln!("swrc-recomp: patch site main+0x{o:x} holds something else; this build gets no patches");
            return 0;
        }
    }
    for &(o, _, new) in table.iter() {
        let i = at(img, o);
        img.raw[i..i + 4].copy_from_slice(&new.to_le_bytes());
        img.mem[i..i + 4].copy_from_slice(&new.to_le_bytes());
    }
    table.len()
}

/// The main module's build ID (NSO header 0x40..0x54), as upper-case hex.
fn build_id(nso: &[u8]) -> Option<String> {
    if nso.get(0..4) != Some(b"NSO0") {
        return None;
    }
    Some(nso.get(0x40..0x54)?.iter().map(|b| format!("{b:02X}")).collect())
}

/// Hook sites and data addresses (guest address, name), and the sites that
/// did not match (address, word found) for the log.
pub type Sites = (Vec<(u64, String)>, Vec<(u64, u32)>);

/// Hook sites and data addresses for this program, plus any site that did
/// not match.
pub fn sites(inputs: &[(String, &[u8])], img: &Image) -> Sites {
    let mut out = Vec::new();
    let mut mismatched = Vec::new();
    let Some((_, main)) = inputs.iter().find(|(n, _)| n == "main") else {
        return (out, mismatched);
    };
    let Some(id) = build_id(main) else { return (out, mismatched) };
    let Some(m) = img.modules.iter().find(|m| m.name == "main") else {
        return (out, mismatched);
    };
    let Some((_, table, data)) = TABLES.iter().find(|(t, ..)| *t == id) else {
        return (out, mismatched);
    };
    for s in table.iter() {
        let a = m.base + s.offset;
        let at = (a - img.base) as usize;
        let word = img.raw.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        if word == Some(s.word) {
            out.push((a, s.name.to_string()));
        } else {
            mismatched.push((a, word.unwrap_or(0)));
        }
    }
    // Data addresses only with every site in place (a half-hooked build would
    // be worse than none).
    if mismatched.is_empty() {
        out.extend(data.iter().map(|(o, n)| (m.base + o, n.to_string())));
    } else {
        out.clear();
    }
    (out, mismatched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_build_id() {
        let mut nso = vec![0u8; 0x100];
        nso[0..4].copy_from_slice(b"NSO0");
        nso[0x40] = 0x90;
        nso[0x41] = 0x9e;
        assert!(build_id(&nso).unwrap().starts_with("909E"));
        assert_eq!(build_id(&[0u8; 0x100]), None);
    }
}
