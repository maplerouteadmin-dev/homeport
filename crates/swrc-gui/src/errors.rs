//! What kind of failure a step had, from its exit code and what it said
//! (the words the player reads are in advice.rs), and the scrubbing of
//! the clipboard report.

pub const DISCORD_ERROR_CHANNEL_URL: &str = "https://discord.com/channels/1583139524119109725/1584604422930178279";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Explanation {
    pub what: &'static str,
    pub reason: &'static str,
    pub suggestions: &'static [&'static str],
}

const DISK: Explanation = Explanation {
    what: "Homeport ran out of room while making the game.",
    reason: "The drive holding the game's working folder is probably full.",
    suggestions: &["Free some space on that drive.", "Then press Prepare game again."],
};
const MEMORY: Explanation = Explanation {
    what: "Homeport ran out of memory and had to stop.",
    reason: "Preparing or playing this game needed more memory than was available.",
    suggestions: &["Close other large apps and try again.", "Restart the computer if memory is still low."],
};
pub const GRAPHICS_MEMORY: Explanation = Explanation {
    what: "The game was closed because graphics memory was nearly full.",
    reason: "On this device a game that uses up its graphics memory can freeze the whole device until it is restarted, so Homeport closed the game just before that. A save that was being written was finished first; what was played since the last save is lost.",
    suggestions: &[
        "Close other games and programs, then start the game again.",
        "If you raised Resolution on the Graphics page of the in-game menu, set it lower again.",
        "Restart the device if it happens again right away.",
    ],
};
/// The graphics card refused memory and the runtime couldn't go on (the
/// start of swrc_runtime::panics::GPU_OUT).
pub const GRAPHICS_MEMORY_OUT: Explanation = Explanation {
    what: "The game stopped because the graphics card ran out of memory.",
    reason: "The game asked the graphics card for more memory than it had free. Other programs that use the graphics card, and a higher Resolution, take some of it.",
    suggestions: &[
        "Close other games and programs, then start the game again.",
        "If you raised Resolution on the Graphics page of the in-game menu, set it lower again.",
        "Restart the device if it happens again right away.",
    ],
};
const KEYS: Explanation = Explanation {
    what: "Homeport could not open the game with the selected keys.",
    reason: "The keys file may be missing, old, or from a different console setup.",
    suggestions: &["Choose your prod.keys file again.", "If needed, dump fresh keys from your own console, then press Prepare game again."],
};
const DUMP: Explanation = Explanation {
    what: "This game dump does not match what Homeport expected.",
    reason: "Its files are damaged, or the game and its update don't belong together (advice.rs says which).",
    suggestions: &["Check that the base game dump and its updates belong together.", "Use the supported game version, then press Prepare game again."],
};
const NOT_SUPPORTED: Explanation = Explanation {
    what: "Homeport doesn't prepare this game, or this version of it.",
    reason: "Each game, and each update of it, needs its own work before it plays. The details say which version it needs.",
    suggestions: &[
        "If the details name an update, add that update file and press Prepare game again.",
        "For a game Homeport doesn't support yet, ask for it in #game-requests on our Discord (or give it a thumbs-up there). #supported-games lists every game and the update it needs.",
    ],
};
const COMPILER_MISSING: Explanation = Explanation {
    what: "Homeport could not find the tools it needs to build the game.",
    reason: "The compiler setup may not have finished or may have been removed.",
    suggestions: &["Press Prepare game again and allow the compiler setup to finish.", "Update Homeport if setup keeps stopping."],
};
const COMPILER_FAILED: Explanation = Explanation {
    what: "Homeport could not finish building the game.",
    reason: "The compiler stopped before the game program was ready.",
    suggestions: &["Press Prepare game again.", "Check that the drive has plenty of free space.", "Update Homeport if it fails again."],
};
pub const PREPARE_AGAIN: Explanation = Explanation {
    what: "The game reached a part Homeport had not prepared yet.",
    reason: "Homeport learned about that part while the game was running.",
    suggestions: &["Press Prepare game again, then retry the same place."],
};
const GAME_CRASH: Explanation = Explanation {
    what: "The game stopped unexpectedly.",
    reason: "The game or Homeport hit a problem while it was running.",
    suggestions: &["Press Prepare game again.", "Update Homeport, then try once more."],
};
const NO_ROOM: Explanation = Explanation {
    what: "There isn't enough free space on the drive to prepare this game.",
    reason: "Homeport checks before it writes anything; the details say how much the game needs and how much is free.",
    suggestions: &["Free up the space the details name, or choose a games folder on a drive with more room.", "Then press Prepare game again."],
};
const DUMP_MISSING: Explanation = Explanation {
    what: "Homeport couldn't open the game's file.",
    reason: "It may have been moved or renamed, or it is on a drive or SD card that isn't there right now.",
    suggestions: &["Check that the drive or card with the game is in, or choose the game file again.", "Then press Prepare game again."],
};
// The console fonts step (swrc fonts says which of these it was).
pub const FONTS_NO_FIRMWARE: Explanation = Explanation {
    what: "Homeport couldn't find your console's firmware to take the fonts from.",
    reason: "Games need the Switch's own fonts, and Homeport takes them from console firmware installed in an emulator (Ryujinx or a yuzu-family one), or from a folder you chose.",
    suggestions: &[
        "Install your console's firmware in Ryujinx or a yuzu-family emulator.",
        "Or choose the firmware folder (or a folder of .bfttf fonts) in Troubleshooting tools, then press Prepare game again.",
    ],
};
pub const FONTS_KEYS: Explanation = Explanation {
    what: "Homeport couldn't open the console firmware with your keys.",
    reason: "The firmware is probably newer than your prod.keys file.",
    suggestions: &["Dump fresh keys from your own console (or install the firmware that matches your keys).", "Then press Prepare game again."],
};
pub const FONTS_NONE: Explanation = Explanation {
    what: "Homeport found console firmware, but no fonts in it.",
    reason: "The folder may hold only part of the firmware, or not the console's system files.",
    suggestions: &["Install the whole firmware again in your emulator.", "Or choose a folder of .bfttf fonts in Troubleshooting tools, then press Prepare game again."],
};
pub const FONTS_UNREADABLE: Explanation = Explanation {
    what: "Homeport couldn't read the fonts in your console firmware.",
    reason: "A firmware file may be damaged, or of a newer kind Homeport can't read yet.",
    suggestions: &["Install the firmware again in your emulator.", "Update Homeport if it happens again."],
};
pub const FONTS_NO_ACCESS: Explanation = Explanation {
    what: "Homeport isn't allowed to open your console firmware's files.",
    reason: "The firmware's files may belong to another user (an emulator once run as administrator or root), or a sandbox (Flatpak, Snap) may hide them.",
    suggestions: &["Give your user read access to the emulator's firmware folder, or choose a firmware folder you can read in Troubleshooting tools.", "Then press Prepare game again."],
};
pub const FONTS_COPY: Explanation = Explanation {
    what: "Homeport couldn't copy the fonts into the game's folder.",
    reason: "The folder may be read-only, or another program may hold it.",
    suggestions: &["Check that the game's folder can be written to.", "Then press Prepare game again."],
};
/// What Homeport says when it looked for firmware itself and found none
/// (before Prepare starts).
pub const NO_FIRMWARE_MESSAGE: &str = "Homeport needs your console's fonts, and couldn't find console firmware to take them from. \
                        Install your console's firmware in Ryujinx or a yuzu-family emulator, or choose the firmware \
                        folder (or a folder of .bfttf fonts) in Troubleshooting tools.";
const UNKNOWN: Explanation = Explanation {
    what: "Homeport couldn't finish this step, and doesn't know why.",
    reason: "Nothing Homeport recognises stopped it, so it won't guess (advice.rs says what it does know).",
    suggestions: &["Press Prepare game again once.", "If it stops at the same place again, send us the log."],
};

/// The explanation's kind, for game stats (none of its words).
pub fn kind(e: &Explanation) -> swrc_profiles::gamestats::PrepareError {
    use swrc_profiles::gamestats::PrepareError as P;
    match *e {
        DISK => P::Disk,
        MEMORY => P::Memory,
        KEYS => P::Keys,
        DUMP => P::Dump,
        NOT_SUPPORTED => P::NotSupported,
        COMPILER_MISSING => P::NoCompiler,
        COMPILER_FAILED => P::CompilerFailed,
        NO_ROOM => P::NotEnoughSpace,
        DUMP_MISSING => P::DumpNotFound,
        FONTS_NO_FIRMWARE => P::NoFirmware,
        FONTS_KEYS => P::Keys,
        FONTS_NONE => P::NoFonts,
        FONTS_UNREADABLE | FONTS_NO_ACCESS => P::FirmwareUnreadable,
        FONTS_COPY => P::CopyFailed,
        _ => P::Other,
    }
}

/// Why a step failed, for game stats: fixed words only (`swrc_profiles::
/// gamestats`), never the log's text. `game`: the title ID and version
/// swrc's version check found, when it refused the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reason {
    pub step: swrc_profiles::gamestats::Step,
    pub error: swrc_profiles::gamestats::PrepareError,
    pub code: Option<swrc_profiles::gamestats::Code>,
    /// The step's exit code (`exit_code`).
    pub exit: Option<i32>,
    pub game: Option<(u64, u32)>,
}

/// Letters and digits of a support code: none that read alike (0 O, 1 I L).
const SUPPORT_LETTERS: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

/// A support code (B15): six random letters and digits, new for each
/// report. It links a post in #help to the log sent with it, and to
/// nothing else (no player, computer or earlier report).
pub fn support_code() -> String {
    use rand::Rng;
    let mut r = rand::rngs::OsRng;
    (0..6).map(|_| SUPPORT_LETTERS[r.gen_range(0..SUPPORT_LETTERS.len())] as char).collect()
}

/// The line a sent log starts with.
pub fn support_line(code: &str) -> String {
    format!("Support code: {code}")
}

/// A step's exit code as a shell gives it: on Linux a signal is 128 plus
/// its number (SIGKILL 137), so it isn't lost as "no code".
pub fn exit_code(s: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = s.signal() {
            return Some(128 + sig);
        }
    }
    s.code()
}

/// How often a build that ran out of memory is run again by itself.
pub const MEMORY_RETRIES: u32 = 2;

/// Whether a failed Build step failed for memory, so that running it again
/// (with fewer compilers) is worth it: swrc left its note beside the C
/// files in `recomp` (compile.rs LOW_MEMORY_FILE: it stopped compilers
/// for memory, or failed for it), or swrc itself was killed (137: the
/// system's out-of-memory guard). Some(Some(n)): and with n compilers at
/// once, where swrc doesn't know to (it was killed before it could note
/// anything); Some(None): swrc lowers them itself.
pub fn build_lost_to_memory(exit: Option<i32>, recomp: Option<&std::path::Path>) -> Option<Option<u32>> {
    let note = recomp.and_then(|r| std::fs::read_to_string(r.join(swrc_recomp::compile::LOW_MEMORY_FILE)).ok());
    // Killed: any note counts (compilers were stopped for memory before).
    // Failed by itself: only when swrc says memory was why.
    let noted = match exit {
        Some(137) if cfg!(unix) => note.is_some(),
        _ => note.is_some_and(|n| n.contains(swrc_recomp::compile::LOW_MEMORY_FAILED)),
    };
    match exit {
        Some(137) if cfg!(unix) && !noted => Some(Some(2)),
        Some(137) if cfg!(unix) => Some(None),
        Some(_) if noted => Some(None),
        _ => None,
    }
}

/// What the log says before such a run (`again`: 1 or 2).
pub fn memory_retry_line(again: u32) -> String {
    format!(
        "Memory was full during the build. Building again with fewer files at once (try {} of {}): the files already built are kept.",
        again + 1,
        MEMORY_RETRIES + 1
    )
}

/// The system's word for an exit code, if it is one we know.
pub fn code_of(exit_code: Option<i32>) -> Option<swrc_profiles::gamestats::Code> {
    use swrc_profiles::gamestats::Code as C;
    let code = exit_code? as u32;
    Some(match code {
        1 => C::Exit1,
        2 => C::Exit2,
        101 => C::Panic,
        0xC000_0005 => C::AccessViolation,
        0xC000_00FD => C::StackOverflow,
        0xC000_001D => C::IllegalInstruction,
        0xC000_0094 => C::Division,
        0xC000_0409 => C::Abort,
        0xC000_0374 => C::HeapCorruption,
        0xC000_0017 => C::NoMemory,
        0xC000_013A | 0x4001_0004 => C::CtrlC,
        // Linux signals, 128 + the number (`exit_code`).
        _ if cfg!(unix) => match code.checked_sub(128).map(|s| s as i32) {
            #[cfg(unix)]
            Some(libc::SIGKILL) => C::Sigkill,
            #[cfg(unix)]
            Some(libc::SIGTERM) => C::Sigterm,
            #[cfg(unix)]
            Some(libc::SIGHUP) => C::Sighup,
            #[cfg(unix)]
            Some(libc::SIGINT) => C::Sigint,
            #[cfg(unix)]
            Some(libc::SIGSEGV | libc::SIGBUS) => C::AccessViolation,
            #[cfg(unix)]
            Some(libc::SIGILL) => C::IllegalInstruction,
            #[cfg(unix)]
            Some(libc::SIGFPE) => C::Division,
            #[cfg(unix)]
            Some(libc::SIGABRT) => C::Abort,
            _ => return None,
        },
        _ => return None,
    })
}

/// Why `step` failed, for game stats: `classify`'s kind, made more exact
/// from the exit code and what the steps said.
pub fn reason(step: &str, exit_code: Option<i32>, log: &str) -> Reason {
    use swrc_profiles::gamestats::{Code as C, PrepareError as P, Step as S};
    let explanation = classify(step, exit_code, log);
    let mut error = kind(&explanation);
    let mut code = code_of(exit_code);
    let mut stage = step_of(step);
    let mut game = None;
    let text = log.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    // The system's file errors count only in what the failed step itself
    // said: an earlier step's warning isn't why this one failed.
    let own = step_section(log, step).to_ascii_lowercase();
    let own_has = |words: &[&str]| words.iter().any(|w| own.contains(w));
    let crashed = matches!(code, Some(C::AccessViolation | C::StackOverflow | C::IllegalInstruction | C::Division | C::Abort | C::HeapCorruption | C::Panic))
        || has(&["panicked at", "segmentation fault", "host stack overflow"]);
    // Prepare's version check refused the game (swrc says which, and the
    // version it found); in the disk space or extract step.
    if let Some((word, title, version)) = swrc_profiles::support::read_refusal_line(log).filter(|_| explanation == NOT_SUPPORTED) {
        error = match word {
            "missing update" => P::MissingUpdate,
            "wrong update" => P::WrongUpdate,
            "wrong build" => P::WrongBuild,
            _ => P::NotSupported,
        };
        stage = S::Version;
        game = Some((title, version));
        code = None;
    } else if explanation == NOT_SUPPORTED {
        stage = S::Version;
        code = None;
    } else if matches!(error, P::Disk | P::NotEnoughSpace | P::DumpNotFound | P::Keys) || stage == S::Fonts && error != P::Other {
        // Already exact.
    } else if error == P::Memory {
        if code.is_none() && has(&["memory allocation of"]) {
            code = Some(C::Abort);
        }
    } else if stage == S::Compiler && own_has(&[UNREADABLE_WORDS, READ_ONLY_WORDS, DENIED_WORDS].concat()) {
        // The compiler check reads none of the game's files and writes
        // nothing in the games folder (its test file is in the system's
        // temporary folder; on SteamOS the compiler box lives in the home
        // folder): a file error there is the compiler (or its box) not
        // starting, not a failing drive or the games folder's rights.
        // Game stats, 0.4.6: Smash on a SteamOS handheld, "compiler: file
        // unreadable (io error)", told to check the drive.
        error = P::CompilerSetup;
        code = Some(if own_has(CRC_WORDS) {
            C::Crc
        } else if own_has(UNREADABLE_WORDS) {
            C::Io
        } else if own_has(READ_ONLY_WORDS) {
            C::ReadOnly
        } else {
            C::Denied
        });
    } else if own_has(UNREADABLE_WORDS) {
        error = P::Unreadable;
        code = Some(if own_has(CRC_WORDS) { C::Crc } else { C::Io });
    } else if matches!(stage, S::Space | S::Extract | S::Other) && has(&["failed to fill whole buffer", "unexpected end of file", "unexpected eof"]) {
        error = P::DumpDamaged;
        code = Some(C::CutShort);
    } else if error == P::Dump && has(&["do not match the dump's hashes", "the dump is damaged", "invalid nca", "bad nca"]) {
        error = P::DumpDamaged;
    } else if error == P::Dump
        && has(&["not this game", "not the base game", "is dlc for another game", "has no add-on content", "has no update program", "not an .nsp or .xci dump", "not a game dump", "contains no program"])
    {
        error = P::WrongFile;
    } else if own_has(READ_ONLY_WORDS) {
        error = P::NoWriteAccess;
        code = Some(C::ReadOnly);
    } else if !crashed && own_has(DENIED_WORDS) && error != P::Dump {
        error = P::NoWriteAccess;
        code = Some(C::Denied);
    } else if has(&["couldn't install microsoft's c++ build tools"]) || stage == S::Compiler && own_has(&["homeport couldn't set up its compiler"]) {
        // Homeport's own setup failed (Windows' Build Tools; on a Steam
        // Deck or Linux the compiler box and the portable compiler): not
        // "no compiler", which is left for a compiler the player chose or
        // a setup they turned off. Game stats, 0.4.10: a Steam Deck's
        // failed setup was counted, and answered, as "no compiler".
        error = P::CompilerSetup;
    } else if has(&[
        "clang frontend command failed due to signal",
        "clang: error: unable to execute command",
        "please submit a bug report",
        "internal compiler error",
        "cc1: out of memory",
        "killed signal terminated program cc1",
    ]) {
        error = if has(&["cc1: out of memory", "killed signal terminated program cc1"]) { P::Memory } else { P::CompilerCrashed };
    } else if crashed {
        error = P::HomeportCrashed;
    } else if matches!(code, Some(C::Sigterm | C::Sighup | C::Sigint | C::CtrlC)) {
        error = P::Killed;
    }
    // A step after a version check that let the game through (a damaged
    // dump at Extract): the game and version it passed with, which the
    // folder doesn't say yet (no meta.json), so not "other".
    let game = game.or_else(|| swrc_profiles::support::read_passed_line(log));
    let mut exit = exit_code.filter(|c| *c != 0 && stage != S::Version);
    // The Build Tools install failed: its installer's own exit code, not
    // swrc's (which is always 1 then), in the fields game stats already
    // have (the number in `exit`; `code` only when it is one of its words).
    if error == P::CompilerSetup
        && let Some(c) = swrc_recomp::compile::installer_exit(step_section(log, step))
    {
        exit = Some(c);
        code = code_of(Some(c));
    }
    // Which part of the automatic setup failed (0.4.10 on: swrc says it):
    // the code, so game stats tell the causes apart (0.4.9 sent only
    // "exit 1" for all of them).
    if error == P::CompilerSetup
        && let Some(why) = swrc_recomp::compile::setup_reason(step_section(log, step))
    {
        code = setup_code(why);
    }
    Reason { step: stage, error, code, exit, game }
}

/// Game stats' word for the part of the compiler setup that failed (the
/// same words: swrc_recomp's `SetupFail::word`).
pub fn setup_code(why: swrc_recomp::compile::SetupFail) -> Option<swrc_profiles::gamestats::Code> {
    swrc_profiles::gamestats::Code::ALL.iter().copied().find(|c| c.text() == why.word())
}

/// What the system says of a file it couldn't read (CRC or I/O error).
pub const UNREADABLE_WORDS: &[&str] = &["cyclic redundancy", "(os error 23)", "(os error 1117)", "i/o device error", "input/output error"];
const CRC_WORDS: &[&str] = &["cyclic redundancy", "(os error 23)"];
/// A file system mounted read-only.
pub const READ_ONLY_WORDS: &[&str] = &["read-only file system", "(os error 30)"];
/// Not allowed to open or write a file.
pub const DENIED_WORDS: &[&str] = &["permission denied", "access is denied", "(os error 13)"];

/// What the step `step` said: the log from its last heading ("── Build ──")
/// on, or all of it when there is no heading.
pub fn step_section<'a>(log: &'a str, step: &str) -> &'a str {
    let heading = format!("── {step} ──");
    log.rfind(&heading).map_or(log, |at| &log[at..])
}

/// The last line of `text` with one of `words` (in small letters), trimmed
/// and at most 200 characters.
pub fn line_with(text: &str, words: &[&str]) -> Option<String> {
    let line = text.lines().rev().find(|l| {
        let l = l.to_ascii_lowercase();
        words.iter().any(|w| l.contains(w))
    })?;
    let line = line.trim();
    let line = line.strip_prefix("error: ").unwrap_or(line);
    Some(if line.chars().count() > 200 { format!("{}…", line.chars().take(200).collect::<String>()) } else { line.to_owned() })
}

/// A step's heading (as the log shows it) as a word of game stats.
pub fn step_of(title: &str) -> swrc_profiles::gamestats::Step {
    use swrc_profiles::gamestats::Step as S;
    match title {
        "Extract" => S::Extract,
        "Recompile" => S::Recompile,
        "Build" => S::Build,
        "Console fonts" => S::Fonts,
        "C compiler" => S::Compiler,
        "Disk space" => S::Space,
        "Shaders" => S::Shaders,
        "Code modules" => S::Modules,
        "Tidy up" => S::TidyUp,
        _ => S::Other,
    }
}

/// Turns exit information and familiar log messages into a short explanation.
pub fn classify(step: &str, exit_code: Option<i32>, log: &str) -> Explanation {
    let text = log.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    let code = exit_code.map(|c| c as u32);

    // The disk space step's own check, before anything is written.
    if has(&["to prepare this game: it needs about"]) {
        NO_ROOM
    } else if has(&["no space left", "disk full", "not enough space", "not enough free space", "out of disk space"]) || code == Some(112) {
        DISK
    } else if has(&["graphics memory was nearly full"]) {
        GRAPHICS_MEMORY
    } else if has(&["error: the graphics card ran out of memory"]) {
        GRAPHICS_MEMORY_OUT
    } else if has(&["out of memory", "cannot allocate memory", "memory allocation", "not enough memory", "bad_alloc", "out of heap space", "fatal error c1060", "fatal error c1002"])
        || matches!(code, Some(137 | 0xC000_0017))
    {
        MEMORY
    } else if let Some(e) = fonts(step, &text) {
        e
    } else if dump_missing(step, &text) {
        DUMP_MISSING
    } else if has(&["only prepares the games"]) {
        NOT_SUPPORTED
    } else if has(&[
        "prod.keys",
        "missing key",
        "key not found",
        "failed to decrypt",
        "title key",
        "key area key",
    ]) {
        KEYS
    } else if has(&[
        "unsupported game version",
        "unsupported version",
        "select your own dumped game",
        "not a game dump",
        "dump does not match",
        "doesn't match the game",
        "invalid nca",
        "bad nca",
        "title id mismatch",
        // What swrc says of a damaged dump, and of a file of another kind or
        // another game.
        "do not match the dump's hashes",
        "the dump is damaged",
        "not this game",
        "not the base game",
        "is dlc for another game",
        "has no add-on content",
        "has no update program",
        "contains no program",
        "not an .nsp or .xci dump",
        "can't work out the game's size from the dump",
    ]) {
        DUMP
    } else if has(&[
        "compiler not found",
        "could not find a compiler",
        "no c compiler",
        "cl.exe was not found",
        "clang: command not found",
        "cmake: command not found",
    ]) || step.eq_ignore_ascii_case("C compiler")
    {
        COMPILER_MISSING
    } else if step.eq_ignore_ascii_case("Build") || has(&["compiler failed", "linker command failed", "link.exe", "lld-link"]) {
        COMPILER_FAILED
    } else if has(&["no recompiled function", "unrecompiled function"]) {
        PREPARE_AGAIN
    } else if step.eq_ignore_ascii_case("Play") || has(&["host crash", "segmentation fault", "panicked at"]) {
        GAME_CRASH
    } else {
        UNKNOWN
    }
}

/// The steps that open the dump (`swrc check-space` and `extract`) said a
/// file of it isn't there or can't be opened ("opening <file>: ...").
fn dump_missing(step: &str, text: &str) -> bool {
    let steps = ["Disk space", "Extract", "Prepare"];
    if !steps.iter().any(|s| step.eq_ignore_ascii_case(s)) {
        return false;
    }
    text.lines().any(|l| {
        let l = l.trim_start();
        let l = l.strip_prefix("error: ").unwrap_or(l);
        l.starts_with("opening ")
            && ["(os error 2)", "(os error 3)", "(os error 5)", "(os error 13)", "no such file", "cannot find the", "permission denied", "access is denied"].iter().any(|w| l.contains(w))
    })
}

/// Why the console fonts step failed, from what it said (the log from its
/// heading on; `text` in small letters).
fn fonts(step: &str, text: &str) -> Option<Explanation> {
    if !step.eq_ignore_ascii_case("Console fonts") {
        return None;
    }
    let said = text.rfind("── console fonts ──").map_or(text, |at| &text[at..]);
    let has = |w: &str| said.contains(w);
    let denied = has("permission denied") || has("access is denied") || has("(os error 13)");
    Some(if has("no console firmware: can't read the folder") && denied {
        FONTS_NO_ACCESS
    } else if has("couldn't find console firmware") || has("no console firmware") {
        FONTS_NO_FIRMWARE
    } else if has("none of the firmware's files open") || has("the firmware needs newer keys") {
        FONTS_KEYS
    } else if has("can't read the keys file") {
        KEYS
    } else if has("can't open the firmware's files") {
        FONTS_NO_ACCESS
    } else if has("no font archives") {
        FONTS_NONE
    } else if has("can't read the firmware's") {
        FONTS_UNREADABLE
    } else if has("couldn't write the fonts") || has("copying the fonts") {
        FONTS_COPY
    } else {
        return None;
    })
}

pub fn game_log_failed(log: &str) -> bool {
    let log = log.to_ascii_lowercase();
    ["host crash", "host stack overflow", "panicked at", "program stopped:", "no recompiled function", "segmentation fault"]
        .iter()
        .any(|sign| log.contains(sign))
}

pub struct Details<'a> {
    pub title_id: Option<&'a str>,
    pub game_version: Option<&'a str>,
    pub os: &'a str,
    pub gpu: Option<&'a str>,
    pub log: &'a str,
}

/// The program's own last word on why it stopped (its "error: …" line), to
/// show under the explanation.
pub fn cause(log: &str) -> Option<String> {
    log.lines().rev().find_map(|l| l.trim().strip_prefix("error: ")).map(|l| l.trim().to_owned()).filter(|l| !l.is_empty())
}

pub fn last_lines(text: &str, count: usize) -> String {
    let lines = text.lines().rev().take(count).collect::<Vec<_>>();
    lines.into_iter().rev().collect::<Vec<_>>().join("\n")
}

/// Returns a GPU name only when the app's log already named one.
pub fn gpu_name(log: &str) -> Option<String> {
    log.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let at = lower.find("rendering with")?;
        Some(line[at + "rendering with".len()..].trim_matches([' ', ':', '-']).to_owned()).filter(|s| !s.is_empty())
    })
}

/// Removes common personal or secret-looking data from clipboard reports.
pub fn scrub(text: &str) -> String {
    let mut out = text.to_owned();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home = home.to_string_lossy();
        if home.len() >= 3 {
            for form in [home.to_string(), home.replace('\\', "/"), home.replace('\\', "\\\\")] {
                out = replace_ascii_case(&out, &form, "~");
            }
        }
    }
    if let Some(user) = std::env::var_os("USERNAME").or_else(|| std::env::var_os("USER")) {
        let user = user.to_string_lossy();
        if user.len() >= 2 {
            out = replace_ascii_case(&out, &user, "<user>");
        }
    }
    out = redact_tokens(&out);
    shorten_paths(&out)
}

fn replace_ascii_case(text: &str, needle: &str, replacement: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(relative) = lower[from..].find(&needle) {
        let at = from + relative;
        out.push_str(&text[from..at]);
        out.push_str(replacement);
        from = at + needle.len();
    }
    out.push_str(&text[from..]);
    out
}

fn redact_tokens(text: &str) -> String {
    let text = redact_emails(text);
    let text = redact_ipv4_runs(&text);
    let text = redact_hex_runs(&text);
    let mut out = String::with_capacity(text.len());
    for part in text.split_inclusive(char::is_whitespace) {
        let end = part.trim_end_matches(char::is_whitespace);
        let spacing = &part[end.len()..];
        let (lead, token, tail) = trim_token(end);
        out.push_str(lead);
        if is_long_hex(token) || is_email(token) || is_ip(token) {
            out.push_str("<redacted>");
        } else {
            out.push_str(token);
        }
        out.push_str(tail);
        out.push_str(spacing);
    }
    out
}

fn redact_hex_runs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_hexdigit() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_hexdigit() {
                at += 1;
            }
            if at - start >= 32 {
                out.push_str(&text[copied..start]);
                out.push_str("<redacted>");
                copied = at;
            }
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_ipv4_runs(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let boundary = at == 0 || (!bytes[at - 1].is_ascii_digit() && bytes[at - 1] != b'.');
        if boundary && bytes[at].is_ascii_digit() {
            let start = at;
            while at < bytes.len() && (bytes[at].is_ascii_digit() || bytes[at] == b'.') {
                at += 1;
            }
            let address = &text[start..at];
            if is_ipv4(address) {
                if at < bytes.len() && bytes[at] == b':' {
                    let port = at + 1;
                    let mut end = port;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end > port {
                        at = end;
                    }
                }
                out.push_str(&text[copied..start]);
                out.push_str("<redacted>");
                copied = at;
            }
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn redact_emails(text: &str) -> String {
    let bytes = text.as_bytes();
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"._%+-".contains(&byte);
    let host = |byte: u8| byte.is_ascii_alphanumeric() || b".-".contains(&byte);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'@' {
            at += 1;
            continue;
        }
        let mut start = at;
        while start > copied && allowed(bytes[start - 1]) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < bytes.len() && host(bytes[end]) {
            end += 1;
        }
        let candidate = &text[start..end];
        if is_email(candidate) {
            out.push_str(&text[copied..start]);
            out.push_str("<redacted>");
            copied = end;
            at = end;
        } else {
            at += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn trim_token(token: &str) -> (&str, &str, &str) {
    let start = token.find(|c: char| c.is_ascii_alphanumeric() || "/~".contains(c)).unwrap_or(token.len());
    let end = token.rfind(|c: char| c.is_ascii_alphanumeric()).map_or(start, |i| i + 1);
    (&token[..start], &token[start..end], &token[end..])
}

fn is_long_hex(token: &str) -> bool {
    let token = token.strip_prefix("0x").unwrap_or(token);
    token.len() >= 32 && token.chars().all(|c| c.is_ascii_hexdigit())
}

fn is_email(token: &str) -> bool {
    let Some((name, host)) = token.split_once('@') else { return false };
    !name.is_empty() && host.contains('.') && !host.ends_with('.') && !host.contains('@')
}

fn is_ipv4(token: &str) -> bool {
    let address = token.split_once(':').map_or(token, |(address, port)| if port.parse::<u16>().is_ok() { address } else { token });
    let parts = address.split('.').collect::<Vec<_>>();
    parts.len() == 4 && parts.iter().all(|part| !part.is_empty() && part.len() <= 3 && part.parse::<u8>().is_ok())
}

fn is_ip(token: &str) -> bool {
    is_ipv4(token)
        || token.parse::<std::net::IpAddr>().is_ok()
        || token
            .strip_prefix('[')
            .and_then(|token| token.split_once(']'))
            .is_some_and(|(address, tail)| address.parse::<std::net::Ipv6Addr>().is_ok() && (tail.is_empty() || tail.starts_with(':')))
}

fn shorten_paths(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let windows = bytes.get(at).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(at + 1) == Some(&b':')
            && bytes.get(at + 2).is_some_and(|c| *c == b'\\' || *c == b'/');
        let unix = bytes[at] == b'/' && bytes.get(at + 1).is_some_and(|c| *c != b'/');
        if !windows && !unix {
            at += 1;
            continue;
        }
        let quote = at.checked_sub(1).and_then(|i| matches!(bytes[i], b'\'' | b'"').then_some(bytes[i]));
        let mut end = at;
        while end < bytes.len()
            && match quote {
                Some(quote) => bytes[end] != quote && bytes[end] != b'\r' && bytes[end] != b'\n',
                None => !bytes[end].is_ascii_whitespace() && !b"\"'<>|)]]}".contains(&bytes[end]),
            }
        {
            end += 1;
        }
        let candidate = &text[at..end];
        if let Some(name) = candidate.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()) {
            out.push_str(&text[copied..at]);
            out.push_str(name);
            copied = end;
        }
        at = end.max(at + 1);
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    /// Game stats, 0.4.9: Animal Crossing 3.0.3 on a Steam Deck, free
    /// memory at 0, "build: compiler failed (exit 1)", told "cause unknown".
    /// swrc now says when memory was why (its own words first), and a
    /// build lost to memory is run again by Homeport itself.
    #[test]
    fn a_build_out_of_memory_is_said_and_run_again() {
        use swrc_profiles::gamestats::{Code as C, PrepareError as P, Step as S};
        let log = "── Build ──\nCompiler: clang 18.1\nMemory is full (0.1 GB free): stopping swrc_funcs_31.c to free some; it is built again when there is room, and 6 files are compiled at once from here on\nerror: C build failed: The computer ran out of memory while compiling (free memory fell to 0.0 GB of 14.5 GB), and trying again with nothing else compiling didn't help. Close other programs and press Prepare game again: the files already built are kept, and fewer are compiled at once.\nswrc_funcs_422_p30.c: Error: crun: something\nthe compiler was killed (exit status: 137): probably out of memory\n";
        let r = super::reason("Build", Some(1), log);
        assert_eq!((r.step, r.error, r.code), (S::Build, P::Memory, Some(C::Exit1)));
        // What swrc says while it recovers isn't a reason by itself: a
        // real error in the code after it is still a compiler error.
        let log = "── Build ──\nThe last build was short of memory: compiling 3 files at once this time\nMemory is full (0.1 GB free): stopping swrc_funcs_31.c to free some; it is built again when there is room, and 2 files are compiled at once from here on\nswrc_funcs_9.c: the compiler stopped while memory was short (0.1 GB free at the least): building it again on its own after the others\nerror: C build failed: swrc_funcs_3.c:10: error: use of undeclared identifier\n";
        assert_eq!(super::reason("Build", Some(1), log).error, P::CompilerFailed);

        let dir = std::env::temp_dir().join(format!("hp-lowmem-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let note = dir.join(swrc_recomp::compile::LOW_MEMORY_FILE);
        // No note: an ordinary failure isn't run again; swrc killed is (on
        // Linux), with two compilers and then one.
        assert_eq!(super::build_lost_to_memory(Some(1), Some(&dir)), None);
        assert_eq!(super::build_lost_to_memory(Some(137), Some(&dir)), if cfg!(unix) { Some(Some(2)) } else { None });
        // Compilers were stopped for memory, then the code didn't compile:
        // not run again. Killed after that: run again, swrc knows how many.
        std::fs::write(&note, "3\n").unwrap();
        assert_eq!(super::build_lost_to_memory(Some(1), Some(&dir)), None);
        assert_eq!(super::build_lost_to_memory(Some(137), Some(&dir)), if cfg!(unix) { Some(None) } else { None });
        // swrc failed for memory.
        std::fs::write(&note, "1 failed\n").unwrap();
        assert_eq!(super::build_lost_to_memory(Some(1), Some(&dir)), Some(None));
        assert_eq!(super::build_lost_to_memory(None, Some(&dir)), None);
        assert_eq!(super::build_lost_to_memory(Some(1), None), None);
        assert!(super::memory_retry_line(1).contains("try 2 of 3"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every Prepare failure in fixed words: the step it happened in, the
    /// reason, the system's code; "other" only for what nothing names.
    #[test]
    fn reasons_for_game_stats() {
        use swrc_profiles::gamestats::{Code as C, PrepareError as P, Step as S};
        let r = |step: &str, code: Option<i32>, log: &str| {
            let r = reason(step, code, log);
            (r.step, r.error, r.code)
        };
        // Smash on Linux, 0.4.4: the recompile killed by the out-of-memory
        // killer was "recompile: other" (no exit code for a signal).
        assert_eq!(r("Recompile", Some(137), "Recompiling rtld, main, subsdk0, sdk..."), (S::Recompile, P::Memory, if cfg!(unix) { Some(C::Sigkill) } else { None }));
        assert_eq!(r("Recompile", Some(0xC000_0017u32 as i32), ""), (S::Recompile, P::Memory, Some(C::NoMemory)));
        assert_eq!(r("Build", Some(1), "memory allocation of 4096 bytes failed"), (S::Build, P::Memory, Some(C::Exit1)));
        assert_eq!(r("Build", Some(1), "cc1: out of memory allocating 65536 bytes"), (S::Build, P::Memory, Some(C::Exit1)));
        // MSVC out of its heap (too many compilers at once for the memory).
        assert_eq!(r("Build", Some(1), "swrc_funcs_257.c(1): fatal error C1060: compiler is out of heap space"), (S::Build, P::Memory, Some(C::Exit1)));
        // Bayonetta 3 on the Deck, 0.4.4: "space: not supported" without its
        // version. swrc's version check names the refusal and the version.
        let refused = "Version check: wrong update, title 01004a4010fea000, version 65536\nerror: Bayonetta 3 needs update 1.2.0; your files are update 1.1.0.\n(Homeport only prepares the games and game versions it supports.)";
        let why = reason("Disk space", Some(1), refused);
        assert_eq!((why.step, why.error, why.code, why.game), (S::Version, P::WrongUpdate, None, Some((0x01004a4010fea000, 65536))));
        assert_eq!(r("Extract", Some(1), &refused.replace("wrong update", "missing update")), (S::Version, P::MissingUpdate, None));
        assert_eq!(r("Disk space", Some(1), &refused.replace("wrong update", "wrong build")), (S::Version, P::WrongBuild, None));
        assert_eq!(r("Disk space", Some(1), &refused.replace("wrong update", "not supported")), (S::Version, P::NotSupported, None));
        // An older swrc without the line: still the version check.
        assert_eq!(r("Disk space", Some(1), "error: x\n(Homeport only prepares the games and game versions it supports.)"), (S::Version, P::NotSupported, None));
        // The dump.
        assert_eq!(r("Extract", Some(1), "error: the files do not match the dump's hashes"), (S::Extract, P::DumpDamaged, Some(C::Exit1)));
        assert_eq!(r("Extract", Some(1), "error: reading section 1: failed to fill whole buffer"), (S::Extract, P::DumpDamaged, Some(C::CutShort)));
        assert_eq!(r("Disk space", Some(1), "error: this file is not the base game"), (S::Space, P::WrongFile, Some(C::Exit1)));
        assert_eq!(r("Extract", Some(1), "error: reading the romfs: Data error (cyclic redundancy check). (os error 23)"), (S::Extract, P::Unreadable, Some(C::Crc)));
        assert_eq!(r("Extract", Some(1), "error: reading the romfs: Input/output error (os error 5)"), (S::Extract, P::Unreadable, Some(C::Io)));
        assert_eq!(r("Disk space", Some(1), "error: opening /run/media/deck/card/game.nsp: No such file or directory (os error 2)"), (S::Space, P::DumpNotFound, Some(C::Exit1)));
        assert_eq!(r("Disk space", Some(1), "error: Not enough free space on drive D: to prepare this game: it needs about 40.2 GB"), (S::Space, P::NotEnoughSpace, Some(C::Exit1)));
        // Writing.
        assert_eq!(r("Extract", Some(1), "error: creating romfs/a: Read-only file system (os error 30)"), (S::Extract, P::NoWriteAccess, Some(C::ReadOnly)));
        assert_eq!(r("Shaders", Some(1), "error: writing shader_cache/x: Access is denied. (os error 5)"), (S::Shaders, P::NoWriteAccess, Some(C::Denied)));
        // Crashes: Homeport's own steps, the compiler.
        assert_eq!(r("Recompile", Some(0xC000_0005u32 as i32), ""), (S::Recompile, P::HomeportCrashed, Some(C::AccessViolation)));
        assert_eq!(r("Recompile", Some(101), "thread 'main' panicked at crates/swrc-recomp/src/lift.rs:1:1"), (S::Recompile, P::HomeportCrashed, Some(C::Panic)));
        assert_eq!(r("Shaders", Some(0xC000_00FDu32 as i32), ""), (S::Shaders, P::HomeportCrashed, Some(C::StackOverflow)));
        assert_eq!(r("Build", Some(1), "clang: error: clang frontend command failed due to signal (use -v to see invocation)"), (S::Build, P::CompilerCrashed, Some(C::Exit1)));
        assert_eq!(r("Build", Some(1), "swrc_funcs_3.c:10: error: use of undeclared identifier"), (S::Build, P::CompilerFailed, Some(C::Exit1)));
        assert_eq!(r("C compiler", Some(1), "Homeport couldn't install Microsoft's C++ Build Tools: winget failed."), (S::Compiler, P::CompilerSetup, Some(C::Exit1)));
        assert_eq!(r("C compiler", Some(1), "SteamOS or this Linux installation has no working C compiler."), (S::Compiler, P::NoCompiler, Some(C::Exit1)));
        // The installer's own exit code (A13), not swrc's 1: in `exit`, and in
        // `code` only as one of its words.
        let failed = |code: i32| format!("── C compiler ──\nBuild Tools installer exit code: {code} (0x{:08X})\nerror: Homeport couldn't install Microsoft's C++ Build Tools: the installer stopped", code as u32);
        let w = reason("C compiler", Some(1), &failed(1602));
        assert_eq!((w.error, w.code, w.exit), (P::CompilerSetup, None, Some(1602)));
        let w = reason("C compiler", Some(1), &failed(2));
        assert_eq!((w.code, w.exit), (Some(C::Exit2), Some(2)));
        let w = reason("C compiler", Some(1), &failed(0xC000_013Au32 as i32));
        assert_eq!(w.code, Some(C::CtrlC));
        // An earlier step's line doesn't count.
        let w = reason("C compiler", Some(1), &format!("Build Tools installer exit code: 5\n{}", "── C compiler ──\nerror: Homeport couldn't install Microsoft's C++ Build Tools: winget didn't start"));
        assert_eq!((w.code, w.exit), (Some(C::Exit1), Some(1)));
        // 0.4.10: swrc names the part of the setup that failed; game stats
        // get it as the code (0.4.9's two Wonder reports: only "exit 1").
        for f in swrc_recomp::compile::SetupFail::ALL {
            let code = setup_code(*f).unwrap_or_else(|| panic!("game stats has no word for {f:?}"));
            let log = format!("── C compiler ──\n{}{}\nerror: Homeport couldn't install Microsoft's C++ Build Tools: x.\n\nCompiler check before the install: Access is denied. (os error 5)", swrc_recomp::compile::SETUP_REASON, f.word());
            assert_eq!(r("C compiler", Some(1), &log), (S::Compiler, P::CompilerSetup, Some(code)), "{f:?}");
        }
        let log = format!("── C compiler ──\n{INSTALLER}{}setup installer failed\nerror: Homeport couldn't install Microsoft's C++ Build Tools: the installer stopped (exit code 5007)", swrc_recomp::compile::SETUP_REASON, INSTALLER = "Build Tools installer exit code: 5007 (0x0000138F)\n");
        let w = reason("C compiler", Some(1), &log);
        assert_eq!((w.code, w.exit), (Some(C::SetupInstaller), Some(5007)));
        // A file error at the compiler check is the compiler (or its box)
        // not starting: it reads no game file (game stats 0.4.6, Smash on
        // a SteamOS handheld, "compiler: file unreadable (io error)").
        let boxed = "── C compiler ──\nError: creating container storage: open /home/deck/.local/share/containers/storage/overlay/l/ABC: input/output error\nerror: Homeport couldn't set up its compiler box while creating the Ubuntu 24.04 container: exit status: 125.";
        assert_eq!(r("C compiler", Some(1), boxed), (S::Compiler, P::CompilerSetup, Some(C::Io)));
        assert_eq!(r("C compiler", Some(1), "error: could not start /usr/bin/clang: Input/output error (os error 5)"), (S::Compiler, P::CompilerSetup, Some(C::Io)));
        assert_eq!(r("C compiler", Some(1), "error: could not write the compiler check: Read-only file system (os error 30)"), (S::Compiler, P::CompilerSetup, Some(C::ReadOnly)));
        assert_eq!(r("C compiler", Some(1), "Error: cannot set up namespace using \"/usr/bin/newuidmap\": Permission denied\nerror: Homeport couldn't set up its compiler box while checking for homeport-build: exit status: 125."), (S::Compiler, P::CompilerSetup, Some(C::Denied)));
        // A Steam Deck's own compiler setup that failed is a failed setup,
        // not "no compiler" (game stats, 0.4.10, Wonder, twice).
        let both = "── C compiler ──\nerror: Homeport couldn't set up its compiler: the download stopped (exit status: 6: curl: (6) Could not resolve host). Check the internet connection, then press Prepare game again.\n\nThe compiler box was tried first: Homeport couldn't set up its compiler box while creating the Ubuntu 24.04 container: Error: toomanyrequests (exit status: 125). Check the internet connection and that Podman works, then press Prepare game again.";
        assert_eq!(r("C compiler", Some(1), both), (S::Compiler, P::CompilerSetup, Some(C::Exit1)));
        assert_eq!(r("C compiler", Some(1), "error: Homeport couldn't set up its compiler box while creating the Ubuntu 24.04 container: Error: toomanyrequests (exit status: 125)."), (S::Compiler, P::CompilerSetup, Some(C::Exit1)));
        // A compiler the player chose that doesn't work stays "no compiler".
        assert_eq!(r("C compiler", Some(1), "error: SteamOS or this Linux installation has no working C compiler. The compiler selected by CC or SWRC_CC did not work, and Homeport will not replace a compiler you chose."), (S::Compiler, P::NoCompiler, Some(C::Exit1)));
        // Only what the failed step said counts: an earlier step's I/O
        // warning doesn't make a build error a drive error.
        let full = "── Disk space ──\nwarning: reading the icon: Input/output error (os error 5)\n── Build ──\nswrc_funcs_3.c:10: error: use of undeclared identifier";
        assert_eq!(r("Build", Some(1), full), (S::Build, P::CompilerFailed, Some(C::Exit1)));
        let full = "── Disk space ──\nok\n── Extract ──\nerror: reading the romfs: Input/output error (os error 5)";
        assert_eq!(r("Extract", Some(1), full), (S::Extract, P::Unreadable, Some(C::Io)));
        assert_eq!(r("Build", Some(1), "── Build ──\nerror: reading swrc_funcs_1.c: Input/output error (os error 5)"), (S::Build, P::Unreadable, Some(C::Io)));
        assert_eq!(step_section("a\n── Build ──\nb", "Build"), "── Build ──\nb");
        assert_eq!(step_section("a", "Build"), "a");
        // Stopped from outside.
        assert_eq!(r("Recompile", Some(0xC000_013Au32 as i32), ""), (S::Recompile, P::Killed, Some(C::CtrlC)));
        #[cfg(unix)]
        {
            assert_eq!(r("Build", Some(128 + libc::SIGTERM), ""), (S::Build, P::Killed, Some(C::Sigterm)));
            assert_eq!(r("Recompile", Some(128 + libc::SIGSEGV), ""), (S::Recompile, P::HomeportCrashed, Some(C::AccessViolation)));
        }
        // The fonts' own words stay.
        assert_eq!(r("Console fonts", Some(1), "── Console fonts ──\nerror: no font archives in the firmware"), (S::Fonts, P::NoFonts, Some(C::Exit1)));
        // Nothing known: other, with what the system said.
        assert_eq!(r("Shaders", Some(7), "surprise"), (S::Shaders, P::Other, None));
        assert_eq!(r("Tidy up", Some(2), "surprise"), (S::TidyUp, P::Other, Some(C::Exit2)));
    }

    #[test]
    fn cause_is_the_last_error_line() {
        assert_eq!(super::cause("a\nerror: first\nb\n  error: missing game file x/swrc_image.bin\nc").as_deref(), Some("missing game file x/swrc_image.bin"));
        assert_eq!(super::cause("no errors here"), None);
    }

    use super::*;

    #[test]
    fn a_game_closed_for_graphics_memory_is_explained() {
        // (The start of vk::room::CLOSED in the runtime.)
        let log = "[vk] 7600 of 8192 MB\nerror: graphics memory was nearly full, so the game was closed\n";
        let e = classify("Play", Some(1), log);
        assert!(e.what.contains("graphics memory"));
        assert!(cause(log).unwrap().starts_with("graphics memory was nearly full"));
    }

    #[test]
    fn a_runtime_panic_and_running_out_of_graphics_memory_are_explained() {
        // (What swrc_runtime::panics writes.)
        let log = "thread 'gpu-queue' panicked at crates/swrc-runtime/src/vk/backend.rs:1:1:\nvkAllocateMemory: ERROR_OUT_OF_DEVICE_MEMORY\n[panic] backtrace\nerror: the graphics card ran out of memory, so the game can't go on (x, in the gpu-queue thread). Close other games\n";
        assert_eq!(classify("Play", Some(101), log), GRAPHICS_MEMORY_OUT);
        assert!(cause(log).unwrap().starts_with("the graphics card ran out of memory"));
        let log = "thread 'audio' panicked at a.rs:1:1:\nboom\nerror: Homeport's runtime failed in the audio thread and the game can't go on (boom). This is a bug in Homeport, not something you did\n";
        assert_eq!(classify("Play", Some(101), log), GAME_CRASH);
        assert_eq!(reason("Play", Some(101), log).error, swrc_profiles::gamestats::PrepareError::HomeportCrashed);
        assert!(game_log_failed(log));
    }

    #[test]
    fn maps_known_failures_and_has_a_friendly_fallback() {
        assert_eq!(classify("Extract", Some(1), "write failed: No space left on device"), DISK);
        assert_eq!(classify("Extract", None, "failed to decrypt NCA: missing key"), KEYS);
        assert_eq!(classify("Build", Some(1), "linker stopped"), COMPILER_FAILED);
        assert_eq!(classify("Play", Some(1), ""), GAME_CRASH);
        assert_eq!(classify("Shaders", Some(7), "surprise"), UNKNOWN);
        // Linux's out-of-memory killer (SIGKILL, passed on as 137): a recompile
        // stopped this way said "other" in 0.4.4.
        assert_eq!(kind(&classify("Recompile", Some(137), "Recompiling rtld, main, subsdk0, sdk...")), swrc_profiles::gamestats::PrepareError::Memory);
        // The fonts step: each of swrc fonts' errors its own kind, and an
        // earlier step's words don't count.
        use swrc_profiles::gamestats::PrepareError as P;
        let fonts = |said: &str| kind(&classify("Console fonts", Some(1), &format!("── Extract ──\nno font archives here\n── Console fonts ──\nerror: {said}")));
        assert_eq!(fonts("no console firmware: can't read the folder X: not found"), P::NoFirmware);
        assert_eq!(fonts("no console firmware in X: it has no firmware files (.nca)"), P::NoFirmware);
        assert_eq!(fonts("none of the firmware's files open with these keys (40 in X): the firmware is perhaps newer than prod.keys"), P::Keys);
        assert_eq!(fonts("no font archives found in X (is it a firmware folder, and are these the matching keys?)"), P::NoFonts);
        assert_eq!(fonts("can't read the firmware's archive 0100000000000810 (X): bad section"), P::FirmwareUnreadable);
        assert_eq!(fonts("couldn't write the fonts: X: Access is denied. (os error 5)"), P::CopyFailed);
        assert_eq!(fonts("couldn't write the fonts: X: No space left on device (os error 28)"), P::Disk);
        assert_eq!(fonts("something else"), P::Other);
        // Some of the firmware's files open, but the fonts' need a newer key
        // generation (0.4.3 said "no font archives": "other" in game stats).
        assert_eq!(fonts("the firmware needs newer keys: 104 of its 238 files in X need keys that prod.keys doesn't have"), P::Keys);
        assert_eq!(fonts("can't read the keys file /home/a/keys.txt: No such file or directory (os error 2)"), P::Keys);
        assert_eq!(fonts("can't open the firmware's files (238 in X): X/a.nca/00: Permission denied (os error 13)"), P::FirmwareUnreadable);
        assert_eq!(fonts("no console firmware in X: it has no firmware files (.nca); it has a .zip: unzip the firmware first"), P::NoFirmware);
        assert_eq!(fonts("couldn't write the fonts: X: Read-only file system (os error 30)"), P::CopyFailed);
        assert_eq!(fonts("no console firmware: can't read the folder X: Permission denied (os error 13)"), P::FirmwareUnreadable);
        assert_eq!(kind(&classify("Console fonts", None, NO_FIRMWARE_MESSAGE)), P::NoFirmware);
        // The disk space step: too little room, a dump not there, a dump
        // that can't be sized; a write that failed is still "disk full".
        let space = |said: &str| kind(&classify("Disk space", Some(1), &format!("── Disk space ──\nerror: {said}")));
        assert_eq!(space("Not enough free space on /run/media/x to prepare this game: it needs about 40.2 GB (game files 30.0 GB), and /run/media/x has 12.1 GB free. Free up 28.1 GB there"), P::NotEnoughSpace);
        assert_eq!(space("opening /run/media/x/Game.nsp: No such file or directory (os error 2)"), P::DumpNotFound);
        assert_eq!(space("opening D:\\Games\\Game.nsp: The system cannot find the file specified. (os error 2)"), P::DumpNotFound);
        assert_eq!(space("can't work out the game's size from the dump: section 1 is cut short"), P::Dump);
        assert_eq!(space("write failed: No space left on device"), P::Disk);
        assert_eq!(space("something else"), P::Other);
        assert_eq!(kind(&classify("Build", Some(1), "opening x.c: No such file or directory (os error 2)")), P::CompilerFailed);
        // What swrc prints (space.rs, main.rs).
        let space = "error: Not enough free space on D: to prepare this game: it needs about 40.2 GB (game files 14.8 GB, converted code about 9.0 GB, 2.0 GB to spare), and D: has 12.0 GB free. Free up 28.2 GB there, or choose a games folder on a drive with more room. Nothing was written.";
        assert_eq!(classify("Disk space", Some(1), space), NO_ROOM);
        // With the room the compiler setup takes (space::compiler_shortfall).
        for with_compiler in [
            "error: Not enough free space on C: to prepare this game: it needs about 23.0 GB (the game 14.0 GB, and 9.0 GB for Microsoft's C++ Build Tools), and C: has 15.0 GB free. Free up 8.0 GB there, or choose a games folder on another drive (the compiler still needs its 9.0 GB on C:). Nothing was written.",
            "error: Not enough free space on C: to prepare this game: it needs about 9.0 GB there for Microsoft's C++ Build Tools, and C: has 3.0 GB free. Free up 6.0 GB on C:. Nothing was written.",
        ] {
            assert_eq!(classify("Disk space", Some(1), with_compiler), NO_ROOM, "{with_compiler}");
        }
        for dump in [
            "error: the game's files do not match the dump's hashes (first difference at 0x4000): the dump is damaged, or the update is for another version of the game",
            "error: reading the update's ExeFS: hash level 2 does not match at 0x4000: the dump is damaged or the wrong keys were used",
            "error: the updated game's files do not match the dump's hashes (first difference at 0x10000, in data the update takes from the base game): the base game file is damaged (its own hashes fail there); dump the base game again (base program a.nca, update program b.nca)",
            "error: the updated game's files do not match the dump's hashes (first difference at 0x10000, in the update's own data): the update file is damaged; dump the update again (base program a.nca, update program b.nca)",
            "error: D:\\a.nsp has no update program for this game's program 0100abcd12345000",
            "error: D:\\a.nsp is an update for 0100abcd12340000, not this game (0100abcd12345000)",
            "error: D:\\a.nsp is an update, not the base game: choose the base game, and this as its update",
            "error: D:\\a.nsp is DLC for another game (0100abcd12345000)",
            "error: D:\\a.nsp contains no program",
            "error: reading D:\\a.nsp: not an .nsp or .xci dump: bad magic",
        ] {
            assert_eq!(classify("Extract", Some(1), dump), DUMP, "{dump}");
        }
        let refused = "error: Pokémon Sword needs update 1.3.2; your files are 1.0.0 (no update). Add the 1.3.2 update file and press Prepare game again.\n(Homeport only prepares the games and game versions it supports.)";
        assert_eq!(classify("Prepare", Some(1), refused), NOT_SUPPORTED);
    }

    #[test]
    fn scrubs_secrets_contacts_addresses_and_full_paths() {
        let input = "key aabbccddeeff00112233445566778899 at C:\\work\\private\\build.log /opt/homeport/cache/error.txt 192.168.1.42:7777 2001:db8::1 me@example.com";
        let got = scrub(input);
        assert!(!got.contains("aabbccdd"));
        assert!(!got.contains("192.168"));
        assert!(!got.contains("2001:db8"));
        assert!(!got.contains("example.com"));
        assert!(!got.contains("private"));
        assert!(!got.contains("/opt/homeport"));
        assert!(got.contains("build.log"));
        assert!(got.contains("error.txt"));
        assert_eq!(got.matches("<redacted>").count(), 4);
    }

    #[test]
    fn support_codes_are_six_plain_characters_and_differ() {
        let codes: Vec<String> = (0..200).map(|_| support_code()).collect();
        for c in &codes {
            assert!(c.len() == 6 && c.bytes().all(|b| SUPPORT_LETTERS.contains(&b)), "{c}");
        }
        let mut unique = codes.clone();
        unique.sort();
        unique.dedup();
        assert!(unique.len() >= 195, "random codes repeat: {}", 200 - unique.len());
        assert_eq!(support_line("K7Q2MX"), "Support code: K7Q2MX");
    }
}
