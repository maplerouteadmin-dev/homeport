//! What a player is told when something fails: what happened, the cause
//! with the real numbers (versions, memory, sizes, files), numbered steps
//! for their system (Windows, Linux, Steam Deck), and when to ask for help.
//!
//! errors.rs decides what kind of failure it was (and game stats' words);
//! this says it to the player. Never a guess passed off as the cause: when
//! Homeport doesn't know, it says so and asks for the log. Every advice
//! names a section of docs/troubleshooting.md with the same steps.

use crate::errors::{self, Explanation};
use swrc_profiles::gamestats::{Code as C, PrepareError as P};

/// Where players ask for help (Discord).
pub const HELP: &str = "#help on our Discord (discord.gg/J3yEhxJBUa)";
/// The troubleshooting guide (its sections are `Advice::anchor`).
pub const DOCS: &str = "https://github.com/maplerouteadmin-dev/homeport/blob/main/docs/troubleshooting.md";

/// The system the steps are written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    /// A Steam Deck (SteamOS); `game_mode`: Steam's Game Mode (no desktop,
    /// no browser, no file manager).
    Deck { game_mode: bool },
}

impl Platform {
    pub fn here() -> Platform {
        if crate::steam_deck() {
            Platform::Deck { game_mode: crate::game_mode() }
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// What Homeport measured itself while the step ran (bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measured {
    /// The computer's memory.
    pub memory_total: Option<u64>,
    /// The least free memory while the step ran.
    pub memory_lowest_free: Option<u64>,
    /// The most memory the step's own program used.
    pub step_peak: Option<u64>,
    /// Free space on the drive of the game's folder now.
    pub disk_free: Option<u64>,
    /// The newest key generation in the chosen prod.keys (its names only).
    pub keys_generation: Option<u8>,
}

impl Measured {
    /// What can be measured here and now (`folder`: the game's folder,
    /// `keys`: the chosen prod.keys).
    pub fn now(folder: &std::path::Path, keys: &std::path::Path) -> Measured {
        let (lowest, peak) = crate::gamestats::step_memory();
        Measured {
            memory_total: swrc_recomp::compile::memory_status().map(|(t, _)| t),
            memory_lowest_free: lowest,
            step_peak: peak,
            disk_free: folder.ancestors().find(|p| p.exists()).and_then(crate::library::free_space).map(|(f, _)| f),
            keys_generation: std::fs::read_to_string(keys).ok().as_deref().and_then(keys_generation),
        }
    }
}

/// What the player is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    /// What happened, one sentence.
    pub what: String,
    /// The specific cause, with the numbers Homeport has. When `known` is
    /// false, what Homeport does know (and that it doesn't know why).
    pub cause: String,
    /// The cause is known (from what the step said or Homeport measured).
    pub known: bool,
    /// A problem in Homeport itself, not in what the player did.
    pub ours: bool,
    /// Numbered steps, for this system.
    pub steps: Vec<String>,
    /// The section of docs/troubleshooting.md with the same steps.
    pub anchor: &'static str,
}

impl Advice {
    /// When (and how) to ask for help.
    pub fn help(&self) -> String {
        if self.ours || !self.known {
            format!(
                "This needs us: press Send the log (with game stats on) or Copy details, and post it in {HELP}. The log tells us what happened."
            )
        } else {
            format!("Still stuck after these steps? Press Copy details and ask in {HELP}.")
        }
    }

    /// Its section of the troubleshooting guide.
    pub fn link(&self) -> String {
        format!("{DOCS}#{}", self.anchor)
    }

    /// The whole advice as text (the game's page, the clipboard).
    pub fn text(&self) -> String {
        let steps = self.steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect::<Vec<_>>().join("\n");
        format!("{}\n\nWhy: {}\n\nWhat to do:\n{steps}\n\n{}\nMore help: {}", self.what, self.cause, self.help(), self.link())
    }
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// The newest key generation a prod.keys has (master_key_XX), from the
/// names of its keys only.
pub fn keys_generation(text: &str) -> Option<u8> {
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("master_key_"))
        .filter_map(|rest| u8::from_str_radix(rest.split(|c: char| c.is_whitespace() || c == '=').next()?, 16).ok())
        .max()
}

/// The key generation a "missing key `…_XX`" names.
fn missing_generation(text: &str) -> Option<u8> {
    let at = text.find("missing key `")? + "missing key `".len();
    let name = &text[at..at + text[at..].find('`')?];
    let suffix = name.rsplit('_').next()?;
    (suffix.len() == 2).then(|| u8::from_str_radix(suffix, 16).ok()).flatten()
}

/// The part of a line after `start` up to `end` (first of each).
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let at = text.find(start)? + start.len();
    let rest = &text[at..];
    Some(rest[..rest.find(end).unwrap_or(rest.len())].trim())
}

/// The last "error: " line, or the last line.
fn said(log: &str) -> String {
    errors::cause(log).unwrap_or_default()
}

/// A file named in a message, as its name only (no folders: shown and
/// copied).
fn file_name(path: &str) -> &str {
    path.trim().trim_matches(['"', '\'']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The step's name in a sentence.
fn step_words(step: &str) -> String {
    match step {
        "Disk space" => "the disk space check".into(),
        "C compiler" => "the C compiler check".into(),
        "Console fonts" => "the console fonts step".into(),
        "Code modules" => "the code modules step".into(),
        "Tidy up" => "the tidy-up step".into(),
        "Play" => "the game".into(),
        "" | "Prepare" => "Prepare".into(),
        s => format!("the {s} step"),
    }
}

/// How a step's program ended, in words ("exit code 1", "signal 9 (killed)").
fn exit_words(exit: Option<i32>) -> String {
    let Some(e) = exit else { return "no exit code".into() };
    let named = match errors::code_of(Some(e)) {
        Some(C::AccessViolation) => " (an access violation: a crash)",
        Some(C::StackOverflow) => " (a stack overflow: a crash)",
        Some(C::IllegalInstruction) => " (an illegal instruction: a crash)",
        Some(C::Abort) => " (the program aborted)",
        Some(C::HeapCorruption) => " (heap corruption: a crash)",
        Some(C::Panic) => " (Homeport's own error)",
        Some(C::Sigkill) => " (killed)",
        Some(C::Sigterm) => " (asked to stop)",
        Some(C::NoMemory) => " (out of memory)",
        Some(C::CtrlC) => " (Ctrl+C or the window closing)",
        _ => "",
    };
    if cfg!(unix) && (129..=192).contains(&e) {
        format!("signal {}{named}", e - 128)
    } else if e as u32 >= 0xC000_0000 {
        format!("exit code 0x{:08X}{named}", e as u32)
    } else {
        format!("exit code {e}{named}")
    }
}

/// The advice for a step that failed: `step` its heading, `exit` its exit
/// code (`errors::exit_code`), `log` what the steps said.
pub fn advise(step: &str, exit: Option<i32>, log: &str, m: &Measured, p: Platform) -> Advice {
    let e = errors::classify(step, exit, log);
    let r = errors::reason(step, exit, log);
    let text = log.to_ascii_lowercase();
    let last = said(log);
    if step == "Play" || e == errors::GRAPHICS_MEMORY || e == errors::GRAPHICS_MEMORY_OUT || e == errors::PREPARE_AGAIN {
        if let Some(a) = play(step, exit, &e, r.error, log, &text, &last, m, p) {
            return a;
        }
    }
    if let Some(a) = fonts(&e, &text, &last, m, p) {
        return a;
    }
    match r.error {
        P::NotEnoughSpace => not_enough_space(&last, p),
        P::Disk => disk_full(step, m, p),
        P::Memory => memory(step, r.code, m, p),
        P::MissingUpdate | P::WrongUpdate | P::NotSupported | P::WrongBuild => version(r.error, &last),
        P::DumpNotFound => dump_not_found(&last, p),
        P::DumpDamaged => dump_damaged(&text, &last),
        P::WrongFile => wrong_file(&text),
        P::Dump => dump(&last),
        P::Keys => keys(&text, m),
        P::Unreadable => unreadable(r.code, &last, p),
        P::NoWriteAccess => no_write_access(r.code, p),
        P::CompilerSetup if matches!(r.code, Some(C::Io | C::Crc | C::ReadOnly | C::Denied)) => compiler_broken(r.code, errors::step_section(log, step), p),
        P::CompilerSetup if p == Platform::Windows || swrc_recomp::compile::setup_reason(errors::step_section(log, step)).is_some() => compiler_setup(errors::step_section(log, step), &last),
        P::NoCompiler | P::CompilerSetup => compiler_missing(&last, p),
        P::CompilerCrashed => compiler_crashed(&text, m),
        P::CompilerFailed => compiler_failed(&text, exit),
        P::HomeportCrashed => homeport_crashed(step, exit),
        P::Killed => killed(step, exit, p),
        _ => unknown(step, exit, &last),
    }
}

/// What the player is told when Homeport couldn't start a step at all
/// (`message`: Homeport's own reason, which says what is missing).
pub fn before_start(message: &str) -> Advice {
    let lower = message.to_ascii_lowercase();
    let again = "Then press Prepare game again.".to_string();
    let (what, steps, anchor): (&str, Vec<String>, &str) = if lower.contains("prod.keys") {
        ("Homeport needs your console's keys first.", vec!["Choose your prod.keys file in the Keys step (it is dumped from your own Switch, for example with Lockpick_RCM; Homeport never includes or downloads keys).".into(), again], "no-prodkeys")
    } else if lower.contains("select your own dumped game") {
        (
            "Homeport needs the game's file first.",
            vec!["Choose the game's .nsp or .xci file (dumped from your own Switch). Compressed .nsz/.xcz files and .zip/.rar archives must be unpacked into an .nsp or .xci first.".into(), again],
            "the-wrong-game-file-or-update",
        )
    } else if lower.starts_with("copying the fonts") {
        return fonts_advice(FontsCase::Copy, message, &Measured::default(), Platform::here());
    } else if message == errors::NO_FIRMWARE_MESSAGE {
        return fonts_advice(FontsCase::NoFirmware, "", &Measured::default(), Platform::here());
    } else if lower.contains("is a game, not an update") || lower.contains("isn't there any more") {
        ("One of the chosen updates or DLC can't be used.", vec!["Remove it from the list under Updates and DLC (or choose it again if it was moved).".into(), again], "the-wrong-game-file-or-update")
    } else if lower.contains("already being prepared") {
        ("This game is being prepared already.", vec!["Wait for that Prepare to finish (it is in the list of games being prepared).".into()], "prepare-game-fails-or-takes-long")
    } else {
        ("Homeport can't start yet.", vec!["Do what the message above says.".into(), again], "prepare-game-fails-or-takes-long")
    };
    Advice { what: what.into(), cause: message.trim().to_string(), known: true, ours: false, steps, anchor }
}

fn prepare_again(p: Platform) -> String {
    match p {
        Platform::Deck { .. } => "Press Prepare game again: the parts already done are kept, so it carries on where it stopped. Keep the Deck plugged in so it doesn't sleep.".into(),
        _ => "Press Prepare game again: the parts already done are kept, so it carries on where it stopped.".into(),
    }
}

fn not_enough_space(last: &str, p: Platform) -> Advice {
    let drive = between(last, "free space on ", " to prepare").unwrap_or("the drive");
    let need = between(last, "it needs about ", " (");
    let free = between(last, &format!("and {drive} has "), " free");
    let short = between(last, "Free up ", " there");
    let cause = match (need, free, short) {
        (Some(n), Some(f), Some(s)) => format!("This game needs about {n} on {drive}, and {drive} has {f} free: {s} more is needed. Homeport checked before writing anything."),
        _ => format!("{drive} doesn't have room for this game. Homeport checked before writing anything."),
    };
    let free_up = match p {
        Platform::Windows => format!("Free up {} on {drive}: Settings > System > Storage shows what uses it (Temporary files and Cleanup recommendations are safe to clear), or uninstall games you don't play.", short.unwrap_or("the space")),
        Platform::Linux => format!("Free up {} on {drive}: your file manager (or `df -h` in a terminal) shows how full it is; empty the trash, uninstall games you don't play.", short.unwrap_or("the space")),
        Platform::Deck { .. } => format!("Free up {} on {drive}: Steam > Settings > Storage shows what uses it; uninstall games you don't play, or move them to the SD card.", short.unwrap_or("the space")),
    };
    Advice {
        what: "There isn't enough free space to prepare this game.".into(),
        cause,
        known: true,
        ours: false,
        steps: vec![free_up, "Or choose a games folder on a drive with more room (Settings: Where to keep your games).".into(), "Then press Prepare game again.".into()],
        anchor: "not-enough-space",
    }
}

fn disk_full(step: &str, m: &Measured, p: Platform) -> Advice {
    let now = m.disk_free.map(|f| format!(" The drive has {} free now.", gb(f))).unwrap_or_default();
    let free_up = match p {
        Platform::Windows => "Free up space on the drive of your games folder: Settings > System > Storage shows what uses it.",
        Platform::Linux => "Free up space on the drive of your games folder (`df -h` shows how full each drive is); empty the trash.",
        Platform::Deck { .. } => "Free up space: Steam > Settings > Storage shows what uses it; uninstall games you don't play.",
    };
    Advice {
        what: "The drive filled up while Homeport was preparing the game.".into(),
        cause: format!("Writing failed in {} because the drive was full.{now} Something else may have used the space after Homeport's check (a download, another game, a recording).", step_words(step)),
        known: true,
        ours: false,
        steps: vec![free_up.into(), "Keep at least 10 GB more free than Homeport asked for, while it prepares.".into(), prepare_again(p)],
        anchor: "not-enough-space",
    }
}

fn memory(step: &str, code: Option<C>, m: &Measured, p: Platform) -> Advice {
    let mut facts = Vec::new();
    if let Some(t) = m.memory_total {
        facts.push(format!("this computer has {} of memory", gb(t)));
    }
    if let Some(peak) = m.step_peak {
        facts.push(format!("{} used up to {} at its peak", step_words(step), gb(peak)));
    }
    if let Some(low) = m.memory_lowest_free {
        facts.push(format!("the least free memory while it ran was {}", gb(low)));
    }
    let measured = if facts.is_empty() { String::new() } else { format!(" Homeport measured: {}.", facts.join(", ")) };
    // A kill on Linux: the system's out-of-memory guard, almost always;
    // unless memory looked fine (then something else may have stopped it).
    let plenty = m.memory_lowest_free.is_some_and(|l| l > 2 << 30);
    let how = match code {
        Some(C::Sigkill) if plenty => "The system ended it with signal 9 (killed). That is usually the out-of-memory guard, but memory didn't look full when Homeport last measured it, so something else may have stopped it.".to_string(),
        Some(C::Sigkill) => "The system ended it with signal 9 (killed): Linux's out-of-memory guard does that when memory runs out.".to_string(),
        _ if step == "Build" => "The C compiler needed more memory than the computer had free: each of a big game's largest files takes 1 to 3 GB to compile, and other programs had the rest. Homeport stops compilers when memory fills up, builds those files again one at a time, and runs the build again by itself with fewer at once; this time that wasn't enough. The files already built are kept.".to_string(),
        _ => "It needed more memory than the computer had free.".to_string(),
    };
    let mut steps = vec!["Close other programs while Homeport prepares, above all web browsers, other games and launchers.".to_string()];
    match p {
        Platform::Windows => steps.push(
            "Let Windows use a page file: Settings > System > About > Advanced system settings > Performance: Settings > Advanced > Virtual memory > Change: tick \"Automatically manage paging file size\", on a drive with 20 GB or more free.".into(),
        ),
        Platform::Linux => steps.push(
            "Add swap (16 GB helps on a 16 GB computer): see your distribution's guide to a swap file. `free -h` shows how much you have.".into(),
        ),
        Platform::Deck { .. } => steps.push(
            "Prepare with nothing else running (no game open, Desktop Mode with no other apps). SteamOS's swap file is small; a bigger one (8 to 16 GB) helps big games: see the Steam Deck guide.".into(),
        ),
    }
    steps.push(prepare_again(p));
    if m.memory_total.is_some_and(|t| t < 15 << 30) {
        steps.push("Big games need 16 GB of memory or more to prepare; on less, preparing them can fail every time.".into());
    }
    if step == "Play" {
        steps = vec!["Close other programs, then start the game again.".into(), "If it happens at the same place every time, press Copy details and tell us in #help.".into()];
    }
    Advice { what: "Homeport ran out of memory and had to stop.".into(), cause: format!("{how}{measured}"), known: !(code == Some(C::Sigkill) && plenty), ours: false, steps, anchor: "out-of-memory" }
}

fn version(error: P, last: &str) -> Advice {
    let line = last.lines().next().unwrap_or(last).trim();
    let (need, have) = (between(line, " needs ", "; your files are").map(|n| n.trim_start_matches("one of ")), between(line, "your files are ", ". "));
    let what = match error {
        P::NotSupported => "Homeport doesn't support this game yet.",
        P::WrongBuild => "Your game files aren't the build Homeport supports.",
        _ => "Homeport doesn't prepare this version of the game.",
    };
    let cause = match (error, need, have) {
        (P::NotSupported, ..) => {
            let id = between(line, "This game (", ")").map(|id| format!(" (title ID {id})")).unwrap_or_default();
            format!("This game{id} isn't on Homeport's list yet. Each game needs its own work before it plays.")
        }
        (P::WrongBuild, ..) => "The version number matches, but the game's code is a different build: the files may be damaged, or changed (a mod or patch applied to the dump).".into(),
        (_, Some(need), Some(have)) => format!("It needs {need}; your files are {have}."),
        _ => "The game or its update is a version Homeport doesn't prepare.".into(),
    };
    let steps = match error {
        P::NotSupported => vec![
            "Ask for it in #game-requests on our Discord, or give it a thumbs-up there if someone already has.".to_string(),
            "#supported-games (and docs/compatibility.md) lists every game Homeport prepares and the update each needs.".into(),
            "Pressing Prepare game again won't change this: a Homeport update has to add the game.".into(),
        ],
        P::WrongBuild => vec![
            "Dump the game and its update from your console again (unchanged, without mods applied to the files).".to_string(),
            "Choose the new files and press Prepare game again.".into(),
        ],
        P::MissingUpdate => vec![
            format!("Update the game on your Switch to {}, then dump that update (an .nsp) from your console.", need.unwrap_or("the version named above")),
            "Add the update file under Updates and DLC, below the game.".into(),
            "Press Prepare game again. (Without the update, preparing again gives the same answer.)".into(),
        ],
        _ => vec![
            format!("Use the update Homeport supports ({}): remove the other update file under Updates and DLC and add that one.", need.unwrap_or("see #supported-games")),
            "A newer update than the supported one doesn't work until Homeport supports it: keep the supported update's dump for Homeport.".into(),
            "Press Prepare game again. (With the same files, preparing again gives the same answer.)".into(),
        ],
    };
    Advice { what: what.into(), cause, known: true, ours: false, steps, anchor: "the-wrong-game-file-or-update" }
}

fn dump_not_found(last: &str, p: Platform) -> Advice {
    let file = between(last, "opening ", ": ").map(file_name).unwrap_or("the game's file");
    let card = match p {
        Platform::Deck { .. } => "If it is on the SD card or a USB drive, check that it is in and shows in Desktop Mode's file manager.",
        Platform::Windows => "If it is on a USB drive, network drive or another disk, check that it is connected and has the same drive letter as before.",
        Platform::Linux => "If it is on a USB drive, SD card or network share, check that it is connected and mounted at the same place.",
    };
    Advice {
        what: "Homeport couldn't open the game's file.".into(),
        cause: format!("{file} isn't where it was chosen from, or Homeport isn't allowed to open it."),
        known: true,
        ours: false,
        steps: vec![card.into(), "If you moved or renamed it, choose it again (and its updates and DLC).".into(), "Then press Prepare game again.".into()],
        anchor: "the-game-file-cant-be-opened",
    }
}

/// Which file a hash mismatch blames (0.4.5's Extract messages).
#[derive(Clone, Copy, PartialEq)]
enum Damaged {
    Update,
    Base,
    OtherRelease,
    BaseOrOtherRelease,
}

fn dump_damaged(text: &str, last: &str) -> Advice {
    // 0.4.5 says "(first difference at 0x10000, in the update's own data)":
    // only the place goes into the sentence.
    let at = between(last, "first difference at ", ")")
        .map(|a| a.split(',').next().unwrap_or(a).trim())
        .map(|a| format!(" (first difference at {a})"))
        .unwrap_or_default();
    let (what_part, base_and_update) = if text.contains("the updated game's files") {
        ("The updated game's files", true)
    } else if text.contains("dlc ") && text.contains("do not match") {
        ("A DLC's files", false)
    } else {
        ("The game's files", false)
    };
    let cut = text.contains("failed to fill whole buffer") || text.contains("unexpected end of file") || text.contains("is cut short");
    // Since 0.4.5 (the Bayonetta 3 hotfix) Extract says which file the bad
    // block comes from: the update's own data, or data the update takes from
    // the base game (checked against the base's own hashes).
    let which = if text.contains("in the update's own data") || text.contains("the update file is damaged") {
        Some(Damaged::Update)
    } else if text.contains("the base game file is damaged (its own hashes fail") {
        Some(Damaged::Base)
    } else if text.contains("is not the release this update was made for") {
        Some(Damaged::OtherRelease)
    } else if text.contains("the base game file is damaged, or is not the one this update was made for") {
        Some(Damaged::BaseOrOtherRelease)
    } else {
        None
    };
    let check = format!("Homeport checks every block against the checksums stored in the dump itself. {what_part} don't match them{at}");
    let rarely = "Rarely it is a Homeport problem with an unusual dump.";
    let cause = if cut {
        "The file ends before its own contents say it should: the copy or download didn't finish, or the drive lost part of it.".to_string()
    } else if let Some(w) = which {
        let why = match w {
            Damaged::Update => "the bad block is in the update's own data: the update file is damaged (an interrupted copy, a failing drive or card). The base game file is fine there.",
            Damaged::Base => "the bad block is in data the update takes from the base game, and the base game's own checksums fail there too: the base game file is damaged (an interrupted copy, a failing drive or card). The update file is fine there.",
            Damaged::OtherRelease => "the bad block is in data the update takes from the base game, but the base game file is whole (its own checksums match): it is another release of the game (another region or revision) than the one this update was made for, or the update is for another version.",
            Damaged::BaseOrOtherRelease => "the bad block is in data the update takes from the base game: the base game file is damaged, or it is another release of the game than the one this update was made for.",
        };
        format!("{check}: {why} {rarely}")
    } else if base_and_update {
        format!(
            "Homeport checks every block against the checksums stored in the dump itself. {what_part} don't match them{at}. Most often the base game or the update dump is damaged (an interrupted copy, a failing drive or card), or the update is from another release of the game (another region or revision) than the base game. Rarely it is a Homeport problem with an unusual dump."
        )
    } else {
        format!(
            "Homeport checks every block against the checksums stored in the dump itself. {what_part} don't match them{at}: the dump is damaged (an interrupted copy or download, a failing drive or card). Rarely it is a Homeport problem with an unusual dump."
        )
    };
    let mut steps = match which {
        Some(Damaged::Update) => vec![
            "Copy the update file again from where you first saved it (or dump the update from your console again): copies between drives and downloads can be damaged. The base game file can stay.".to_string(),
        ],
        Some(Damaged::Base) => vec![
            "Copy the base game file again from where you first saved it (or dump the game from your console again): copies between drives and downloads can be damaged. The update file can stay.".to_string(),
        ],
        Some(Damaged::OtherRelease) => vec![
            "Check that the base game and the update are from the same release: dumped from the same console and game card or eShop copy.".to_string(),
            "Dump the base game and its update again from the same console.".to_string(),
        ],
        _ => vec![
            "Copy the dump again from where you first saved it (or dump it from your console again): copies between drives and downloads can be damaged.".to_string(),
        ],
    };
    if base_and_update && matches!(which, None | Some(Damaged::BaseOrOtherRelease)) {
        steps.insert(0, "Check that the base game and the update are from the same release: dumped from the same console and game card or eShop copy.".into());
    }
    steps.push("Choose the new files and press Prepare game again.".into());
    steps.push("If the same files play in an emulator and this still happens, the problem is probably ours: send us the log.".into());
    Advice { what: "The game's files are damaged or don't belong together.".into(), cause, known: true, ours: false, steps, anchor: "damaged-or-mismatched-dump" }
}

fn wrong_file(text: &str) -> Advice {
    let (cause, steps): (&str, Vec<&str>) = if text.contains("not the base game") {
        ("The file chosen as the game is an update.", vec!["Choose the base game (the game card dump, or the game's own .nsp) as the game.", "Add this file below it, under Updates and DLC."])
    } else if text.contains("not this game") {
        ("An update chosen under Updates and DLC belongs to another game.", vec!["Remove that update from the list, and add the update of this game."])
    } else if text.contains("is dlc for another game") {
        ("A DLC chosen under Updates and DLC belongs to another game.", vec!["Remove that DLC from the list."])
    } else if text.contains("has no update program") || text.contains("has no add-on content") {
        ("A file under Updates and DLC isn't the kind it was added as (an update or a DLC).", vec!["Remove it from the list and add the game's update or DLC files."])
    } else if text.contains("not an .nsp or .xci") {
        (
            "The file isn't an .nsp or .xci game dump.",
            vec!["Choose the game's .nsp or .xci. Compressed .nsz or .xcz files, and .zip or .rar archives, must be unpacked to .nsp or .xci first."],
        )
    } else {
        ("The file holds no game program (a DLC or a data file, perhaps).", vec!["Choose the base game's .nsp or .xci as the game."])
    };
    let mut steps: Vec<String> = steps.into_iter().map(String::from).collect();
    steps.push("Then press Prepare game again.".into());
    Advice { what: "One of the chosen files isn't what it was chosen as.".into(), cause: cause.into(), known: true, ours: false, steps, anchor: "the-wrong-game-file-or-update" }
}

fn dump(last: &str) -> Advice {
    Advice {
        what: "Homeport couldn't read this game dump.".into(),
        cause: if last.is_empty() { "The dump isn't laid out as Homeport expects.".into() } else { format!("Homeport said: {last}") },
        known: true,
        ours: false,
        steps: vec![
            "Copy the dump again from where you first saved it, or dump it from your console again.".into(),
            "Check that the game and its updates belong together (the same game and region).".into(),
            "Then press Prepare game again. If the same files play in an emulator, send us the log.".into(),
        ],
        anchor: "damaged-or-mismatched-dump",
    }
}

fn keys(text: &str, m: &Measured) -> Advice {
    let needed = missing_generation(text);
    let title_key = text.contains("title key for rights id") || (text.contains("title key") && !text.contains("missing key `key_area"));
    let cause = if title_key {
        "This is an eShop game, and its title key isn't in your keys: it is in title.keys, from the console that has the game.".to_string()
    } else {
        match (needed, m.keys_generation) {
            (Some(n), Some(h)) if n > h => format!("The game (or its update) needs keys of generation {n:#04x}, and your prod.keys has them up to {h:#04x}: your keys are older than the game."),
            (Some(n), _) => format!("The game needs a key of generation {n:#04x} that your prod.keys doesn't have."),
            _ => "The keys can't open this game: they are probably older than the game or its update, or from another console setup.".into(),
        }
    };
    let steps = if title_key {
        vec![
            "Dump title.keys from the console that owns the game (Lockpick_RCM writes it next to prod.keys).".to_string(),
            "Choose it in Troubleshooting tools: title.keys.".into(),
            "Then press Prepare game again.".into(),
        ]
    } else {
        vec![
            "Update your Switch's system software (the newest your game needs), then dump the keys again with Lockpick_RCM.".to_string(),
            "Choose the new prod.keys in Homeport's Keys step.".into(),
            "Then press Prepare game again.".into(),
        ]
    };
    Advice { what: "Homeport couldn't open the game with your keys.".into(), cause, known: true, ours: false, steps, anchor: "keys-and-fonts" }
}

fn unreadable(code: Option<C>, last: &str, p: Platform) -> Advice {
    let what_read = between(last, "reading ", ":").map(|w| format!(" while reading {}", file_name(w))).unwrap_or_default();
    let kind = if code == Some(C::Crc) { "a data (CRC) error" } else { "an input/output error" };
    let check = match p {
        Platform::Windows => "Check the drive: in File Explorer right-click it > Properties > Tools > Check.",
        Platform::Linux => "Check the drive (for example with your distribution's Disks app, or `sudo smartctl -a`).",
        Platform::Deck { .. } => "If the file is on the SD card, the card may be failing: copy the dump to another card or the internal drive.",
    };
    Advice {
        what: "The drive couldn't read part of a file.".into(),
        cause: format!("The system reported {kind}{what_read}: the drive or card holding it couldn't read that part. This is the drive, not Homeport."),
        known: true,
        ours: false,
        steps: vec![check.into(), "Copy the dump again from where you first saved it, to a healthy drive.".into(), "Then press Prepare game again.".into()],
        anchor: "damaged-or-mismatched-dump",
    }
}

fn no_write_access(code: Option<C>, p: Platform) -> Advice {
    let read_only = code == Some(C::ReadOnly);
    let cause = if read_only {
        "The drive of your games folder is mounted read-only, so nothing can be written there.".to_string()
    } else {
        "Homeport isn't allowed to write in the game's folder (the system refused it).".to_string()
    };
    let fix = match (p, read_only) {
        (Platform::Windows, _) => "Choose a games folder in your own user folder or on another drive (not in Program Files). If Windows Security's Controlled folder access is on, allow swrc.exe and swrc-gui.exe there (Virus & threat protection > Ransomware protection).",
        (Platform::Linux, true) => "A Windows (NTFS) drive often mounts read-only after Windows didn't shut down fully: start Windows and shut it down (not restart), or choose a games folder on a Linux drive.",
        (Platform::Linux, false) => "Choose a games folder you own (in your home folder), or give your user write access to this one. Homeport from Flatpak or Snap can only write where it is allowed to.",
        (Platform::Deck { .. }, true) => "The SD card may be failing or have an error: check it in Desktop Mode, or choose a games folder on the internal drive.",
        (Platform::Deck { .. }, false) => "Choose a games folder in /home/deck or on the SD card (not a system folder).",
    };
    Advice { what: "Homeport couldn't write the game's files.".into(), cause, known: true, ours: false, steps: vec![fix.into(), "Then press Prepare game again.".into()], anchor: "no-write-access" }
}

fn compiler_missing(last: &str, p: Platform) -> Advice {
    let steps = match p {
        Platform::Windows => vec![
            "Press Prepare game again, and when Windows asks to allow the C++ Build Tools install, choose Yes.".to_string(),
            "If it fails again, install Visual Studio Build Tools yourself (visualstudio.microsoft.com/visual-cpp-build-tools), with \"Desktop development with C++\" ticked.".into(),
            "Then press Prepare game again.".into(),
        ],
        Platform::Linux => vec![
            "Make sure the computer is online and press Prepare game again: when no C compiler is installed, Homeport sets up its own (a 57 MB download into your home folder).".to_string(),
            "Or install clang with your package manager: `sudo apt install clang` (Ubuntu, Mint, Debian), `sudo dnf install clang` (Fedora), `sudo pacman -S clang` (Arch), then press Prepare game again.".into(),
        ],
        Platform::Deck { .. } => vec![
            "Make sure the Deck is online: the first Prepare sets up Homeport's compiler by itself (a compiler box, about 5 minutes and a 300 MB download; when the box can't be made, Homeport's own small compiler, a 57 MB download).".to_string(),
            "Press Prepare game again.".into(),
            "If it stops here again, send us the log: nothing needs installing by hand on a Steam Deck. (The Steam Deck guide also says how to make the box by hand in Desktop Mode, Konsole.)".into(),
        ],
    };
    Advice {
        what: "Homeport couldn't find or set up the C compiler it needs.".into(),
        cause: if last.is_empty() { "Preparing compiles the converted game code, and no working C compiler was found.".into() } else { format!("Preparing compiles the converted game code. Homeport said: {last}") },
        known: true,
        ours: false,
        steps,
        anchor: match p {
            Platform::Windows => "c-build-tools-windows",
            Platform::Linux => "the-build-step-fails",
            Platform::Deck { .. } => "steam-deck-and-game-mode",
        },
    }
}

/// Windows: Homeport's own setup of Microsoft's C++ Build Tools failed
/// (`said`: what the compiler step said; its `SETUP_REASON` line says which
/// part). The player is told that part and what fixes it, not to "install
/// a compiler" as if nothing had been tried (game stats 0.4.9: "compiler
/// setup failed", told the old install steps).
fn compiler_setup(said: &str, last: &str) -> Advice {
    use swrc_recomp::compile::SetupFail as F;
    let why = swrc_recomp::compile::setup_reason(said);
    // swrc's own sentence, from after "Build Tools: " (it names the part
    // and the next step), without the compiler check behind it.
    let detail = said
        .lines()
        .rev()
        .find_map(|l| l.split_once("Microsoft's C++ Build Tools: ").map(|(_, r)| r.trim().trim_end_matches('.').to_string()))
        .unwrap_or_else(|| last.to_string());
    let again = "Then press Prepare game again.".to_string();
    let send = "If it fails the same way again, send us the log (Send the log, below): it has the installer's own words.".to_string();
    let by_hand = "If it keeps failing: install the Build Tools yourself from visualstudio.microsoft.com/visual-cpp-build-tools (tick \"Desktop development with C++\", keep the Windows SDK ticked), restart Windows, then press Prepare game again.".to_string();
    let (what, steps): (&str, Vec<String>) = match why {
        Some(F::Declined) => (
            "Windows' prompt to install the C++ Build Tools wasn't allowed.",
            vec!["Press Prepare game again, and choose Yes when Windows asks whether to allow the installer.".into(), "Leave the installer's window open until it finishes (10 to 20 minutes).".into()],
        ),
        Some(F::Busy | F::Waited) => (
            "Another installer was running, so the C++ Build Tools couldn't be installed.",
            vec!["Let Visual Studio Installer or Windows Update finish (or restart Windows).".into(), again],
        ),
        Some(F::Download) => (
            "Homeport couldn't download Microsoft's installer for the C++ Build Tools.",
            vec!["Check that this PC is online, and that no proxy, VPN or security program blocks downloads from Microsoft (aka.ms, download.visualstudio.microsoft.com).".into(), again, by_hand],
        ),
        Some(F::Network) => (
            "Microsoft's installer couldn't download the C++ Build Tools.",
            vec!["Check the internet connection (and any proxy, VPN or security program).".into(), again, by_hand],
        ),
        Some(F::Unsigned) => (
            "The downloaded installer didn't carry Microsoft's signature, so Homeport didn't run it.",
            vec!["A proxy, web filter or security program may have changed the download: press Prepare game again on another connection, or pause that program.".into(), by_hand],
        ),
        Some(F::NoStart) => (
            "The C++ Build Tools installer couldn't be started.",
            vec!["A security program may have blocked it, or the installer itself is damaged: restart Windows, and check your security program's blocked list.".into(), again, by_hand],
        ),
        Some(F::Disk) => ("The drive filled up while the C++ Build Tools were installing.", vec!["Free up about 7 GB on C: (Settings > System > Storage).".into(), again]),
        Some(F::Restart) => ("The C++ Build Tools are installed; Windows needs a restart to finish.", vec!["Restart Windows.".into(), again]),
        Some(F::NoSdk) => (
            "The C++ Build Tools are installed, but the Windows SDK they need is missing.",
            vec![
                "Open Visual Studio Installer (Start menu), press Modify on \"Build Tools\" (or your Visual Studio), choose Individual components, and tick \"MSVC ... x64/x86 build tools (Latest)\" and the newest \"Windows 11 SDK\".".into(),
                "Press Modify and wait for it to finish.".into(),
                again,
            ],
        ),
        Some(F::NoEffect) => (
            "The C++ Build Tools installer finished, but the compiler still doesn't work.",
            vec!["Restart Windows, then press Prepare game again.".into(), "If it still fails: open Visual Studio Installer, choose More > Repair on Build Tools, then press Prepare game again.".into(), send],
        ),
        Some(F::Installer) | None => (
            "Homeport's automatic install of Microsoft's C++ Build Tools failed.",
            vec!["Restart Windows, then press Prepare game again.".into(), by_hand, send],
        ),
    };
    Advice {
        what: what.into(),
        cause: format!("Preparing compiles the game's converted code, and this PC had no working C compiler, so Homeport tried to install Microsoft's free C++ Build Tools itself. That failed: {detail}."),
        known: true,
        ours: false,
        steps,
        anchor: "c-build-tools-windows",
    }
}

/// The compiler check stopped on a file error (`code`: I/O, CRC, read-only,
/// denied). That step reads none of the game's files, so it is the compiler
/// or (SteamOS) its box that couldn't start, not the game's drive.
fn compiler_broken(code: Option<C>, said: &str, p: Platform) -> Advice {
    let (kind, words) = match code {
        Some(C::Crc) => ("a data (CRC) error", errors::UNREADABLE_WORDS),
        Some(C::ReadOnly) => ("a read-only file system", errors::READ_ONLY_WORDS),
        Some(C::Denied) => ("a permission error", errors::DENIED_WORDS),
        _ => ("an input/output error", errors::UNREADABLE_WORDS),
    };
    let line = errors::line_with(said, words).map(|l| format!(": {l}")).unwrap_or_default();
    let lower = said.to_ascii_lowercase();
    let boxed = ["compiler box", "distrobox", "homeport-build", "podman"].iter().any(|w| lower.contains(w));
    let steps = if boxed {
        vec![
            "Restart the device, then press Prepare game again: a compiler box left half-started (after sleep or a system update) can fail like this.".to_string(),
            "If it fails again, open a terminal (on SteamOS: Konsole, in Desktop Mode) and run `distrobox rm -f homeport-build`: the next Prepare makes the box again (about 5 minutes, a 300 MB download; your games and saves aren't touched).".into(),
            "If it still fails, send us the log: it has the compiler box's own words.".into(),
        ]
    } else {
        match p {
            Platform::Windows => vec![
                "Restart Windows, then press Prepare game again.".to_string(),
                "If it fails again, repair the compiler: Visual Studio Installer > Build Tools > More > Repair. Homeport sets up its own fast compiler (clang) again by itself.".into(),
                "If it still fails, send us the log.".into(),
            ],
            _ => vec![
                "Check that the compiler starts: run `clang --version` (or `cc --version`) in a terminal, and reinstall it if that fails too.".to_string(),
                "Then press Prepare game again.".into(),
                "If it still fails, send us the log.".into(),
            ],
        }
    };
    let what = if boxed { "the compiler box" } else { "the compiler" };
    Advice {
        what: "The C compiler couldn't start.".into(),
        cause: format!("Homeport's check of the C compiler stopped on {kind}{line}. This step only starts {what}; it doesn't read the game's files, so they aren't the cause."),
        known: true,
        ours: false,
        steps,
        anchor: match p {
            Platform::Windows => "c-build-tools-windows",
            Platform::Linux => "the-build-step-fails",
            Platform::Deck { .. } => "steam-deck-and-game-mode",
        },
    }
}

fn compiler_crashed(text: &str, m: &Measured) -> Advice {
    let file = file_in(text).map(|f| format!(" on {f}")).unwrap_or_default();
    let low = m.memory_lowest_free.filter(|l| *l < 1 << 30).map(|l| format!(" Free memory went down to {} while it ran, which can make a compiler crash.", gb(l))).unwrap_or_default();
    Advice {
        what: "The C compiler crashed while building the game.".into(),
        cause: format!("The compiler itself stopped{file} (not an error in your files).{low}"),
        known: true,
        ours: true,
        steps: vec![
            "Close other programs and press Prepare game again: the files already built are kept.".into(),
            "If it crashes on the same file again, send us the log: it names the file.".into(),
        ],
        anchor: "the-build-step-fails",
    }
}

/// The converted-code file a build failed on (swrc_funcs_<n>.c).
fn file_in(text: &str) -> Option<String> {
    text.lines().rev().filter(|l| l.contains("error")).find_map(|l| {
        let at = l.find("swrc_funcs_")?;
        let name: String = l[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.').collect();
        name.ends_with(".c").then_some(name)
    })
}

fn compiler_failed(text: &str, exit: Option<i32>) -> Advice {
    let file = file_in(text).map(|f| format!(" It stopped on {f}.")).unwrap_or_default();
    Advice {
        what: "Homeport couldn't finish building the game.".into(),
        cause: format!("The C compiler or linker stopped with {}.{file} Homeport doesn't know of a cause you can fix here.", exit_words(exit)),
        known: false,
        ours: true,
        steps: vec![
            "Press Prepare game again once: the files already built are kept.".into(),
            "Check there is plenty of free space on the drive (10 GB or more).".into(),
            "If it fails at the same place again, send us the log (or Copy details) so we can fix it.".into(),
        ],
        anchor: "the-build-step-fails",
    }
}

fn homeport_crashed(step: &str, exit: Option<i32>) -> Advice {
    Advice {
        what: format!("Homeport crashed during {}.", step_words(step)),
        cause: format!("Homeport's own program stopped with {}. This is a bug in Homeport, not something you did.", exit_words(exit)),
        known: true,
        ours: true,
        steps: vec![
            "Press Prepare game again once: it carries on, and some crashes don't come back.".into(),
            "Update Homeport if a newer version is offered.".into(),
            "If it crashes again at the same step, send us the log so we can fix it.".into(),
        ],
        anchor: "homeport-crashed-or-closed",
    }
}

fn killed(step: &str, exit: Option<i32>, p: Platform) -> Advice {
    let who = match p {
        Platform::Windows => "Something on this computer stopped it: Task Manager, signing out, a restart for an update, or a security program.",
        _ => "Something on this computer stopped it: signing out, the system shutting down or sleeping, or another program ending it.",
    };
    let mut steps = vec![prepare_again(p)];
    if matches!(p, Platform::Windows) {
        steps.push("If it stops again, look in Windows Security > Protection history: if swrc.exe or a compiler was blocked, allow it.".into());
    } else {
        steps.push("Keep the computer awake and plugged in while it prepares.".into());
    }
    Advice { what: format!("{} was stopped from outside Homeport.", capital(&step_words(step))), cause: format!("It ended with {}. {who}", exit_words(exit)), known: true, ours: false, steps, anchor: "prepare-game-fails-or-takes-long" }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn unknown(step: &str, exit: Option<i32>, last: &str) -> Advice {
    let message = if last.is_empty() { "without a message Homeport knows".to_string() } else { format!("saying \"{last}\"") };
    Advice {
        what: format!("Homeport couldn't finish {}, and doesn't know why.", step_words(step)),
        cause: format!("It stopped with {}, {message}. Homeport doesn't recognise this, so it won't guess.", exit_words(exit)),
        known: false,
        ours: true,
        steps: vec!["Press Prepare game again once: the parts already done are kept.".into(), "If it stops at the same place again, send us the log so we can find out why.".into()],
        anchor: "sending-us-a-report",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FontsCase {
    NoFirmware,
    Keys,
    None,
    Unreadable,
    NoAccess,
    Copy,
}

fn fonts(e: &Explanation, text: &str, last: &str, m: &Measured, p: Platform) -> Option<Advice> {
    let case = match *e {
        errors::FONTS_NO_FIRMWARE => FontsCase::NoFirmware,
        errors::FONTS_KEYS => FontsCase::Keys,
        errors::FONTS_NONE => FontsCase::None,
        errors::FONTS_UNREADABLE => FontsCase::Unreadable,
        errors::FONTS_NO_ACCESS => FontsCase::NoAccess,
        errors::FONTS_COPY => FontsCase::Copy,
        _ => return None,
    };
    let _ = text;
    Some(fonts_advice(case, last, m, p))
}

fn fonts_advice(case: FontsCase, last: &str, m: &Measured, p: Platform) -> Advice {
    let emulator = "Install your console's firmware in Ryujinx or a yuzu-family emulator (it is dumped from your own Switch).";
    let choose = "Or choose the firmware folder, or a folder of .bfttf fonts, in Troubleshooting tools.";
    let again = "Then press Prepare game again.".to_string();
    let (what, cause, steps, ours): (&str, String, Vec<String>, bool) = match case {
        FontsCase::NoFirmware => {
            let zip = last.contains("unzip the firmware first");
            (
                "Homeport couldn't find your console's firmware to take the fonts from.",
                if zip { "The chosen folder holds the firmware as a .zip: it has to be unzipped first.".into() } else { "Games need the Switch's own fonts, and Homeport takes them from console firmware installed in an emulator, or from a folder you choose.".into() },
                if zip { vec!["Unzip the firmware into a folder, and choose that folder in Troubleshooting tools.".into(), again] } else { vec![emulator.into(), choose.into(), again] },
                false,
            )
        }
        FontsCase::Keys => {
            let counted = between(last, "newer keys: ", " in ").map(|n| format!(" ({n})")).unwrap_or_default();
            let have = m.keys_generation.map(|g| format!(" Your prod.keys has keys up to generation {g:#04x}.")).unwrap_or_default();
            (
                "Your keys are older than your console firmware.",
                format!("The firmware's font files need newer keys than your prod.keys has{counted}.{have} Installing the firmware again won't help."),
                {
                    // Where the firmware was (an emulator's, found by
                    // Homeport, may be another one than the keys came from).
                    let at = between(last, " files in ", " need keys").or_else(|| between(last, "open with these keys (", ")").and_then(|s| s.split_once(" in ").map(|(_, at)| at)));
                    // The home folder as "~" (the steps are shown and copied).
                    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok().filter(|h| h.len() > 1);
                    let short = |a: &str| match home.as_deref().and_then(|h| a.strip_prefix(h)) {
                        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
                        _ => a.to_owned(),
                    };
                    let used = at.filter(|a| !a.is_empty()).map(|a| format!(" Homeport used the firmware in {}.", short(a))).unwrap_or_default();
                    vec![
                        "Dump the keys again from the same Switch (Lockpick_RCM), after its last system update, so they match the firmware.".into(),
                        "Choose the new prod.keys in Homeport's Keys step.".into(),
                        format!("Or choose the firmware folder that matches your keys in Troubleshooting tools (an older firmware has the same fonts).{used}"),
                        again,
                    ]
                },
                false,
            )
        }
        FontsCase::None => (
            "Homeport found console firmware, but no fonts in it.",
            "The folder holds only part of the firmware, or not the console's system files.".into(),
            vec!["Install the whole firmware again in your emulator.".into(), choose.into(), again],
            false,
        ),
        FontsCase::Unreadable => (
            "Homeport couldn't read the fonts in your console firmware.",
            if last.is_empty() { "A firmware file is damaged, or of a newer kind Homeport can't read yet.".into() } else { format!("A firmware file is damaged, or of a newer kind Homeport can't read yet. Homeport said: {last}") },
            vec!["Install the firmware again in your emulator (dumped from your Switch).".into(), "If it happens again, send us the log: it may be new to us.".into()],
            false,
        ),
        FontsCase::NoAccess => (
            "Homeport isn't allowed to open your console firmware's files.",
            "They belong to another user (an emulator once run as administrator or root), or a sandbox (Flatpak, Snap) hides them.".into(),
            vec![
                match p {
                    Platform::Windows => "Copy the emulator's firmware folder to a folder of your own and choose that copy in Troubleshooting tools.".into(),
                    _ => "Give your user read access to the emulator's firmware folder (for example `sudo chown -R $USER` on it), or copy it to a folder of your own and choose that in Troubleshooting tools.".into(),
                },
                again,
            ],
            false,
        ),
        FontsCase::Copy => (
            "Homeport couldn't copy the fonts into the game's folder.",
            "The game's folder is read-only, or another program holds it.".into(),
            vec!["Check that the game's folder can be written to (close programs that have it open).".into(), again],
            false,
        ),
    };
    Advice { what: what.into(), cause, known: true, ours, steps, anchor: "keys-and-fonts" }
}

#[allow(clippy::too_many_arguments)]
fn play(step: &str, exit: Option<i32>, e: &Explanation, error: P, log: &str, text: &str, last: &str, m: &Measured, p: Platform) -> Option<Advice> {
    let driver = match p {
        Platform::Windows => "Update your graphics driver from NVIDIA, AMD or Intel's website (not only Windows Update).",
        Platform::Linux => "Update your graphics driver (Mesa 24 or newer for AMD and Intel; NVIDIA's own driver 550 or newer), and install your distribution's Vulkan driver package.",
        Platform::Deck { .. } => "Update SteamOS (Settings > System > Check for updates).",
    };
    let restart = "Start the game again: some crashes are one-offs.".to_string();
    let send = "If it happens again at the same place, send us the log (or Copy details) and say what you did just before.".to_string();
    let older = "If this game played fine before a Homeport update, choose More > Homeport version and pick the version it worked with.".to_string();
    let a = |what: &str, cause: String, known: bool, ours: bool, steps: Vec<String>, anchor: &'static str| Advice { what: what.into(), cause, known, ours, steps, anchor };
    Some(if *e == errors::GRAPHICS_MEMORY {
        a(
            "The game was closed because graphics memory was nearly full.",
            "On a Steam Deck a game that uses up graphics memory can freeze the whole device until it restarts, so Homeport closed the game just before that. A save being written was finished first; what was played since the last save is lost.".into(),
            true,
            false,
            vec![
                "Close other games and programs, then start the game again.".into(),
                "If you raised Resolution on the Graphics page of the in-game menu, set it lower again.".into(),
                "Restart the Deck if it happens again right away.".into(),
            ],
            "the-game-stops-or-wont-start",
        )
    } else if *e == errors::GRAPHICS_MEMORY_OUT {
        a(
            errors::GRAPHICS_MEMORY_OUT.what,
            errors::GRAPHICS_MEMORY_OUT.reason.into(),
            true,
            false,
            errors::GRAPHICS_MEMORY_OUT.suggestions.iter().map(|s| s.to_string()).collect(),
            "the-game-stops-or-wont-start",
        )
    } else if *e == errors::PREPARE_AGAIN {
        a(
            "The game reached a part Homeport hadn't prepared yet.",
            "Homeport found code the first Prepare didn't see, and noted it.".into(),
            true,
            false,
            vec!["Press Prepare game again (it is quick: only the new part is added).".into(), "Then go back to the same place.".into()],
            "the-game-stops-or-wont-start",
        )
    } else if error == P::Memory {
        return Some(memory(step, None, m, p));
    } else if text.contains("gpu lost") || text.contains("graphics card stopped working") {
        a("The graphics card stopped working, so the game couldn't go on.", "The graphics driver reported the device lost (a driver crash or reset).".into(), true, false, vec![driver.into(), restart, send], "the-game-stops-or-wont-start")
    } else if text.contains("vulkan is not available") || text.contains("1.3 is needed") || text.contains("no vulkan gpu") || text.contains("could not open a window") {
        let cause = if text.contains("1.3 is needed") { format!("Homeport needs Vulkan 1.3 graphics. {last}") } else { format!("The graphics driver didn't give Homeport a working Vulkan device or window. {last}") };
        a("The game couldn't start its graphics.", cause.trim().into(), true, false, vec![driver.into(), restart], "the-game-stops-or-wont-start")
    } else if text.contains("missing game file") {
        a(
            "A file of the prepared game is missing.",
            format!("{} isn't in the game's folder: a Prepare that didn't finish, or a file removed since.", between(last, "missing game file ", ":").map(file_name).unwrap_or("A file")),
            true,
            false,
            vec!["Press Prepare game again: it puts back what is missing.".into(), "Then press Play.".into()],
            "the-game-stops-or-wont-start",
        )
    } else if text.contains("the game is stuck") {
        a("The game stopped responding, so Homeport ended it.", "The game made no progress for a long time (a hang). Homeport doesn't know why.".into(), false, true, vec![restart, send, older], "the-game-stops-or-wont-start")
    } else if text.contains("program stopped:") || text.contains("stopped itself") {
        a("The game stopped itself with an error.", "The game's own code hit a check it couldn't pass: usually something Homeport does differently from a Switch.".into(), true, true, vec![restart, send, older], "the-game-stops-or-wont-start")
    } else if text.contains("host crash") || text.contains("host stack overflow") || text.contains("panicked at") || text.contains("segmentation fault") {
        let mut steps = vec![restart, send, older];
        // Inside the graphics driver's own file, and that driver is old.
        if let Some(s) = crate::drvhint::crash_step(log, p, crate::drvhint::today()) {
            steps.insert(0, s);
        }
        a("The game crashed.", format!("It stopped with {}: a bug in Homeport or in how it runs this game, not something you did.", exit_words(exit)), true, true, steps, "the-game-stops-or-wont-start")
    } else if step == "Play" {
        a("The game closed unexpectedly.", format!("It ended with {} and no message Homeport knows, so Homeport can't say why.", exit_words(exit)), false, true, vec![restart, send, older], "the-game-stops-or-wont-start")
    } else {
        return None;
    })
}

/// The anchors the advice links to, each a heading in
/// docs/troubleshooting.md (tested).
#[cfg_attr(not(test), allow(dead_code))]
pub const ANCHORS: &[&str] = &[
    "keys-and-fonts",
    "no-prodkeys",
    "the-wrong-game-file-or-update",
    "the-game-file-cant-be-opened",
    "damaged-or-mismatched-dump",
    "prepare-game-fails-or-takes-long",
    "not-enough-space",
    "out-of-memory",
    "no-write-access",
    "the-build-step-fails",
    "homeport-crashed-or-closed",
    "c-build-tools-windows",
    "steam-deck-and-game-mode",
    "the-game-stops-or-wont-start",
    "sending-us-a-report",
];

/// What Copy details puts on the clipboard: Homeport's version, the step,
/// the advice, and (when the player ticked it) the game, the system and the
/// log's last lines. Scrubbed of names, paths and addresses.
pub fn report(version: &str, step: &str, exit: Option<i32>, advice: &Advice, said: Option<&str>, details: Option<errors::Details<'_>>) -> String {
    let steps = advice.steps.iter().enumerate().map(|(i, s)| format!("  {}. {s}", i + 1)).collect::<Vec<_>>().join("\n");
    let mut out = format!(
        "Homeport error\nHomeport version: {version}\nStep: {step}\nEnded with: {}\n\nWhat happened: {}\nWhy: {}\n",
        exit_words(exit),
        advice.what,
        advice.cause
    );
    if let Some(s) = said.filter(|s| !s.is_empty()) {
        out.push_str(&format!("Homeport said: {s}\n"));
    }
    out.push_str(&format!("Steps shown:\n{steps}\n"));
    if let Some(details) = details {
        out.push_str("\nDetails included by the user:\n");
        if let Some(id) = details.title_id {
            out.push_str(&format!("Game title id: {id}\n"));
        }
        if let Some(version) = details.game_version {
            out.push_str(&format!("Game version: {version}\n"));
        }
        out.push_str(&format!("OS: {}\n", details.os));
        if let Some(gpu) = details.gpu {
            out.push_str(&format!("GPU: {gpu}\n"));
        }
        out.push_str("\nLast log lines:\n");
        out.push_str(details.log);
        out.push('\n');
    }
    errors::scrub(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;
    const WIN: Platform = Platform::Windows;
    const LINUX: Platform = Platform::Linux;
    const DECK: Platform = Platform::Deck { game_mode: true };

    fn all_text(a: &Advice) -> String {
        format!("{}\n{}\n{}", a.what, a.cause, a.steps.join("\n"))
    }

    /// Smash on a 16 GB Linux PC (0.4.4): the recompile killed by the
    /// out-of-memory guard was "Something unexpected stopped it".
    #[test]
    fn smash_out_of_memory_on_linux_says_so_with_the_numbers() {
        let log = "── Recompile ──\nRecompiling rtld, main, subsdk0, sdk...\nAnalyzing 98 modules\n";
        let m = Measured { memory_total: Some(16 * GB), memory_lowest_free: Some(GB / 5), step_peak: Some(12 * GB + GB / 2), ..Default::default() };
        let a = advise("Recompile", Some(137), log, &m, LINUX);
        if cfg!(unix) {
            assert!(a.cause.contains("signal 9") && a.cause.contains("out-of-memory guard"), "{}", a.cause);
        }
        assert_eq!(a.what, "Homeport ran out of memory and had to stop.");
        assert!(a.cause.contains("16.0 GB of memory") && a.cause.contains("up to 12.5 GB") && a.cause.contains("0.2 GB"), "{}", a.cause);
        assert!(a.steps.iter().any(|s| s.contains("swap")), "{:?}", a.steps);
        assert!(a.known && !a.ours);
        assert_eq!(a.anchor, "out-of-memory");
        // On Windows the page file, on the Deck its swap; never "unexpected".
        assert!(advise("Recompile", Some(0xC000_0017u32 as i32), "", &m, WIN).steps.iter().any(|s| s.contains("paging file")));
        assert!(advise("Recompile", Some(137), log, &m, DECK).steps.iter().any(|s| s.contains("SteamOS's swap")));
        assert!(!all_text(&a).contains("unexpected"));
        // A kill while memory looked fine: not passed off as memory.
        if cfg!(unix) {
            let fine = Measured { memory_lowest_free: Some(9 * GB), ..m };
            let a = advise("Recompile", Some(137), log, &fine, LINUX);
            assert!(!a.known && a.cause.contains("something else may have stopped it"), "{}", a.cause);
        }
    }

    /// Bayonetta 3 (0.4.4): the update's files didn't match the hashes; the
    /// player was told the dump "may be incomplete, an update instead of the
    /// base game, or a version Homeport does not support yet".
    #[test]
    fn bayonetta_3_hash_mismatch_names_the_update_and_the_place() {
        let log = "── Extract ──\nApplying the update...\nerror: the updated game's files do not match the dump's hashes (first difference at 0x10000): the dump is damaged, or the update is for another version of the game";
        let a = advise("Extract", Some(1), log, &Measured::default(), LINUX);
        assert_eq!(a.what, "The game's files are damaged or don't belong together.");
        assert!(a.cause.contains("The updated game's files don't match") && a.cause.contains("0x10000") && a.cause.contains("another release"), "{}", a.cause);
        assert!(a.cause.contains("Rarely it is a Homeport problem"), "never blamed on the player alone: {}", a.cause);
        assert!(!all_text(&a).contains("version Homeport does not support"));
        assert!(a.steps[0].contains("same release"));
        assert_eq!(a.anchor, "damaged-or-mismatched-dump");
        // A base game alone.
        let a = advise("Extract", Some(1), &log.replace("the updated game's files", "the game's files"), &Measured::default(), LINUX);
        assert!(a.cause.starts_with("Homeport checks") && a.cause.contains("The game's files don't match") && !a.steps[0].contains("same release"), "{}", a.cause);
        // Cut short.
        let a = advise("Extract", Some(1), "error: reading section 1: failed to fill whole buffer", &Measured::default(), LINUX);
        assert!(a.cause.contains("didn't finish"), "{}", a.cause);
    }

    /// Bayonetta 3 (0.4.5 hotfix, 11d30c1d): Extract now says which file the
    /// bad block comes from; the advice names that file, and only that one.
    #[test]
    fn hash_mismatch_names_the_damaged_file() {
        let start = "── Extract ──\nApplying the update...\nerror: the updated game's files do not match the dump's hashes (first difference at 0x10000, ";
        let ids = " (base program a.nca, update program b.nca)";
        let run = |rest: &str| advise("Extract", Some(1), &format!("{start}{rest}{ids}"), &Measured::default(), LINUX);
        // The update's own data.
        let a = run("in the update's own data): the update file is damaged; dump the update again");
        assert_eq!(a.what, "The game's files are damaged or don't belong together.");
        assert_eq!(a.anchor, "damaged-or-mismatched-dump");
        assert!(a.cause.contains("(first difference at 0x10000)") && !a.cause.contains("0x10000,"), "{}", a.cause);
        assert!(a.cause.contains("the update file is damaged") && a.cause.contains("The base game file is fine"), "{}", a.cause);
        assert!(a.steps[0].contains("update file again") && !a.steps.iter().any(|s| s.contains("same release")), "{:?}", a.steps);
        assert!(a.cause.contains("Rarely it is a Homeport problem"), "{}", a.cause);
        // The base game's data, its own hashes fail: the base is damaged.
        let a = run("in data the update takes from the base game): the base game file is damaged (its own hashes fail there); dump the base game again");
        assert!(a.cause.contains("the base game file is damaged") && a.cause.contains("The update file is fine"), "{}", a.cause);
        assert!(a.steps[0].contains("base game file again"), "{:?}", a.steps);
        // The base game is whole: another release than the update's.
        let a = run("in data the update takes from the base game): the base game file is whole (its own hashes match) but is not the release this update was made for, or the update is for another version of the game");
        assert!(a.cause.contains("is whole") && a.cause.contains("another release"), "{}", a.cause);
        assert!(a.steps[0].contains("same release"), "{:?}", a.steps);
        // The base's own hashes couldn't be checked.
        let a = run("in data the update takes from the base game at 0x2000): the base game file is damaged, or is not the one this update was made for");
        assert!(a.cause.contains("damaged, or it is another release") && a.steps[0].contains("same release"), "{}", a.cause);
        // An update file without this game's program is the wrong file, not damage.
        let a = advise("Extract", Some(1), "error: D:\\a.nsp has no update program for this game's program 0100abcd12345000", &Measured::default(), LINUX);
        assert_ne!(a.anchor, "damaged-or-mismatched-dump", "{}", a.what);
    }

    /// Fonts (0.4.4): firmware newer than the keys was "install the firmware
    /// again"; the fonts helper's new message names the keys.
    #[test]
    fn fonts_with_old_keys_say_the_keys_not_the_firmware() {
        let log = "── Console fonts ──\nerror: the firmware needs newer keys: 104 of its 238 files in X need keys that prod.keys doesn't have (the firmware is newer than the keys)";
        let m = Measured { keys_generation: Some(0x13), ..Default::default() };
        let a = advise("Console fonts", Some(1), log, &m, WIN);
        assert_eq!(a.what, "Your keys are older than your console firmware.");
        assert!(a.cause.contains("104 of its 238 files") && a.cause.contains("0x13") && a.cause.contains("won't help"), "{}", a.cause);
        assert!(!a.steps.iter().any(|s| s.contains("Install the whole firmware again")));
        // Which firmware it was: the player can choose one that matches.
        assert!(a.steps.iter().any(|s| s.contains("matches your keys") && s.ends_with("firmware in X.")), "{:?}", a.steps);
        let none = advise("Console fonts", Some(1), "── Console fonts ──\nerror: none of the firmware's files open with these keys (40 in /home/a/fw): the firmware is perhaps newer than prod.keys", &m, LINUX);
        assert!(none.steps.iter().any(|s| s.ends_with("firmware in /home/a/fw.")), "{:?}", none.steps);
        let z = advise("Console fonts", Some(1), "── Console fonts ──\nerror: no console firmware in X: it has no firmware files (.nca); it has a .zip: unzip the firmware first", &m, WIN);
        assert!(z.steps[0].starts_with("Unzip"), "{:?}", z.steps);
        let denied = advise("Console fonts", Some(1), "── Console fonts ──\nerror: can't open the firmware's files (238 in X): X/a.nca/00: Permission denied (os error 13)", &m, LINUX);
        assert!(denied.what.contains("isn't allowed"));
        // Before the steps: Homeport found no firmware itself.
        assert!(before_start(errors::NO_FIRMWARE_MESSAGE).what.contains("firmware"));
    }

    /// Unsupported versions: the numbers, and that the same files give the
    /// same answer (players retried three times).
    #[test]
    fn version_refusals_say_what_is_needed_and_that_retrying_wont_help() {
        let log = "Version check: wrong update, title 01004a4010fea000, version 65536\nerror: Bayonetta 3 needs update 1.2.0; your files are update 1.1.0. Remove the update 1.1.0 file or replace it with the 1.2.0 update file. #supported-games ...\n(Homeport only prepares the games and game versions it supports.)";
        let a = advise("Disk space", Some(1), log, &Measured::default(), WIN);
        assert_eq!(a.cause, "It needs update 1.2.0; your files are update 1.1.0.");
        assert!(a.steps.iter().any(|s| s.contains("same answer")));
        let missing = log.replace("wrong update", "missing update").replace("your files are update 1.1.0", "your files are 1.0.0 (no update)");
        let a = advise("Disk space", Some(1), &missing, &Measured::default(), WIN);
        assert!(a.steps[0].contains("update 1.2.0") && a.cause.contains("1.0.0 (no update)"), "{a:?}");
        let ns = "Version check: not supported, title 0100000000010000, version 0\nerror: This game (0100000000010000) isn't supported by Homeport yet, so it can't be prepared.\n(Homeport only prepares the games and game versions it supports.)";
        let a = advise("Disk space", Some(1), ns, &Measured::default(), WIN);
        assert!(a.cause.contains("0100000000010000") && a.steps.iter().any(|s| s.contains("won't change this")), "{a:?}");
        assert!(!a.steps.iter().any(|s| s.contains("Press Prepare game again")));
    }

    /// The unknown: said as unknown, with what Homeport has, and the log asked
    /// for; never "Something unexpected stopped it".
    #[test]
    fn the_unknown_is_said_as_unknown() {
        let a = advise("Shaders", Some(7), "surprise", &Measured::default(), WIN);
        assert!(!a.known && a.ours && a.what.contains("doesn't know why") && a.cause.contains("exit code 7"), "{a:?}");
        assert!(a.help().contains("Send the log") && a.help().contains("#help"));
        assert!(a.text().contains(DOCS));
    }

    /// Game stats, 0.4.6: Smash on a SteamOS handheld (Ryzen Z), "compiler:
    /// file unreadable (io error)", was told its drive or card was failing.
    /// The compiler check reads no game file: it says what didn't start.
    #[test]
    fn a_file_error_at_the_compiler_check_is_the_compiler() {
        let boxed = "── Disk space ──\nGame files 14.8 GB\n── C compiler ──\nSetting up the compiler (once, about 5 minutes, needs the internet)\nError: creating container storage: open /home/deck/.local/share/containers/storage/overlay/l/ABC: input/output error\nerror: Homeport couldn't set up its compiler box while creating the Ubuntu 24.04 container: exit status: 125. Check the internet connection and that Podman works, then press Prepare game again.";
        for p in [LINUX, DECK] {
            let a = advise("C compiler", Some(1), boxed, &Measured::default(), p);
            assert_eq!(a.what, "The C compiler couldn't start.", "{a:?}");
            assert!(a.cause.contains("an input/output error: Error: creating container storage") && a.cause.contains("compiler box"), "{}", a.cause);
            assert!(a.steps.iter().any(|s| s.contains("distrobox rm -f homeport-build")), "{:?}", a.steps);
            assert!(!a.text().contains("Check the drive") && !a.text().contains("failing"), "{}", a.text());
        }
        let plain = "── C compiler ──\nerror: could not start /usr/bin/clang: Input/output error (os error 5)";
        let a = advise("C compiler", Some(1), plain, &Measured::default(), LINUX);
        assert!(a.cause.contains(": could not start /usr/bin/clang: Input/output error") && a.steps[0].contains("clang --version"), "{a:?}");
        let a = advise("C compiler", Some(1), "error: could not start C:\\LLVM\\bin\\clang-cl.exe: Access is denied. (os error 5)", &Measured::default(), WIN);
        assert!(a.cause.contains("a permission error") && a.steps[1].contains("Repair"), "{a:?}");
        // Reading the game's files still blames the drive.
        let a = advise("Extract", Some(1), "── Extract ──\nerror: reading the romfs: Input/output error (os error 5)", &Measured::default(), DECK);
        assert_eq!(a.what, "The drive couldn't read part of a file.");
    }

    /// Windows' automatic Build Tools setup failed: the player is told which
    /// part and what fixes it, not the old "install a compiler" steps (game
    /// stats 0.4.9, Wonder: "compiler setup failed (exit 1)", told install
    /// steps).
    #[test]
    fn a_failed_compiler_setup_says_which_part() {
        use swrc_recomp::compile::{SETUP_REASON, SetupFail as F};
        let log = |f: F, what: &str| format!("── C compiler ──\nInstalling Microsoft's C++ Build Tools (once, 10 to 20 minutes, needs the internet). Windows will ask you to allow it.\n{SETUP_REASON}{}\nerror: Homeport couldn't install Microsoft's C++ Build Tools: {what}.\n\nCompiler check before the install: no C compiler found: failed to find tool \"cl.exe\"", f.word());
        let a = advise("C compiler", Some(1), &log(F::NoSdk, "the Build Tools are installed, but the compiler can't find the C library and Windows SDK files (C1083)"), &Measured::default(), WIN);
        assert!(a.what.contains("Windows SDK") && a.steps[0].contains("Visual Studio Installer") && a.steps[0].contains("Windows 11 SDK"), "{a:?}");
        assert!(a.cause.contains("tried to install") && a.cause.contains("can't find the C library"), "{}", a.cause);
        let a = advise("C compiler", Some(1), &log(F::Download, "couldn't download Microsoft's installer: the download timed out (curl exit 28)"), &Measured::default(), WIN);
        assert!(a.what.contains("download") && a.steps[0].contains("proxy") && a.cause.contains("curl exit 28"), "{a:?}");
        let a = advise("C compiler", Some(1), &log(F::Declined, "the install was cancelled"), &Measured::default(), WIN);
        assert!(a.steps[0].contains("choose Yes"), "{a:?}");
        for f in F::ALL {
            let a = advise("C compiler", Some(1), &log(*f, "x"), &Measured::default(), WIN);
            assert!(!a.what.contains("couldn't find or set up"), "{f:?}: {a:?}");
            assert!(!a.steps.is_empty() && a.anchor == "c-build-tools-windows", "{f:?}");
            assert!(!a.steps[0].starts_with("Press Prepare game again, and when Windows asks to allow the C++ Build Tools install") || *f == F::Declined, "{f:?}");
        }
        // An older swrc's words (no part named): still about the setup.
        let a = advise("C compiler", Some(1), "── C compiler ──\nerror: Homeport couldn't install Microsoft's C++ Build Tools: winget didn't start (x).", &Measured::default(), WIN);
        assert!(a.what.contains("automatic install") && a.cause.contains("winget didn't start"), "{a:?}");
    }

    /// Every failure kind gets its own words and steps, and only anchors
    /// the guide has.
    #[test]
    fn every_kind_has_steps_and_a_real_anchor() {
        let doc = include_str!("../../../docs/troubleshooting.md");
        let headings: Vec<String> = doc.lines().filter(|l| l.starts_with('#')).map(|l| anchor_of(l.trim_start_matches('#').trim())).collect();
        for a in ANCHORS {
            assert!(headings.iter().any(|h| h == a), "docs/troubleshooting.md has no heading for #{a}: {headings:?}");
        }
        let cases: &[(&str, Option<i32>, &str)] = &[
            ("Disk space", Some(1), "error: Not enough free space on D: to prepare this game: it needs about 40.2 GB (game files 14.8 GB, converted code about 9.0 GB, 2.0 GB to spare), and D: has 12.0 GB free. Free up 28.2 GB there, or choose a games folder on a drive with more room. Nothing was written."),
            ("Extract", Some(1), "write failed: No space left on device"),
            ("Disk space", Some(1), "error: opening D:\\Games\\Game.nsp: The system cannot find the file specified. (os error 2)"),
            ("Extract", Some(1), "error: D:\\a.nsp is an update, not the base game: choose the base game, and this as its update"),
            ("Extract", None, "failed to decrypt NCA: missing key `key_area_key_application_12`; dump it from your own console"),
            ("Extract", Some(1), "error: reading the romfs: Data error (cyclic redundancy check). (os error 23)"),
            ("Extract", Some(1), "error: creating romfs/a: Read-only file system (os error 30)"),
            ("Shaders", Some(1), "error: writing shader_cache/x: Access is denied. (os error 5)"),
            ("C compiler", Some(1), "SteamOS or this Linux installation has no working C compiler."),
            ("C compiler", Some(1), "error: could not start /usr/bin/clang: Input/output error (os error 5)"),
            ("Build", Some(1), "clang: error: clang frontend command failed due to signal (use -v to see invocation)"),
            ("Build", Some(1), "swrc_funcs_3.c:10: error: use of undeclared identifier"),
            ("Recompile", Some(0xC000_0005u32 as i32), ""),
            ("Recompile", Some(0xC000_013Au32 as i32), ""),
            ("Play", Some(1), "swrc: host crash in recompiled code: bad access, in f, on thread 1"),
            ("Play", Some(1), "error: the graphics card stopped working and the game can't go on (vkQueueSubmit: GPU lost)"),
            ("Play", Some(1), "error: missing game file /games/Kirby/recomp/swrc_image.bin: No such file or directory (os error 2) (prepare the game again)"),
            ("Play", Some(1), "[vk] 7600 of 8192 MB\nerror: graphics memory was nearly full, so the game was closed\n"),
            ("Play", Some(101), "thread 'gpu' panicked at a.rs:1:1:\nERROR_OUT_OF_DEVICE_MEMORY\nerror: the graphics card ran out of memory, so the game can't go on (x)\n"),
            ("Play", Some(1), "swrc: no recompiled function at 0x1234"),
            ("Play", Some(1), ""),
        ];
        let mut seen = std::collections::HashSet::new();
        for (step, exit, log) in cases {
            for p in [WIN, LINUX, DECK] {
                let a = advise(step, *exit, log, &Measured::default(), p);
                assert!(!a.steps.is_empty() && ANCHORS.contains(&a.anchor), "{step} {log}: {a:?}");
                assert!(!a.what.contains("Something unexpected") && !a.cause.is_empty(), "{a:?}");
                seen.insert(a.what.clone());
            }
        }
        assert!(seen.len() >= cases.len() - 1, "kinds share words: {seen:?}");
        // Keys: the generation needed and the one there.
        let a = advise("Extract", None, "failed to decrypt NCA: missing key `key_area_key_application_12`", &Measured { keys_generation: Some(0x10), ..Default::default() }, WIN);
        assert!(a.cause.contains("0x12") && a.cause.contains("0x10"), "{}", a.cause);
        // A failed build names its file, and says Homeport doesn't know.
        let a = advise("Build", Some(1), "swrc_funcs_3.c:10: error: use of undeclared identifier", &Measured::default(), WIN);
        assert!(a.cause.contains("swrc_funcs_3.c") && !a.known);
    }

    /// GitHub's anchor for a heading.
    fn anchor_of(h: &str) -> String {
        h.to_lowercase().chars().filter_map(|c| if c.is_alphanumeric() || c == '-' { Some(c) } else if c == ' ' { Some('-') } else { None }).collect()
    }

    #[test]
    fn keys_generation_reads_names_only() {
        assert_eq!(keys_generation("master_key_00 = aa\nmaster_key_13 = bb\nheader_key = cc\nmaster_key_0a=dd"), Some(0x13));
        assert_eq!(keys_generation("nothing"), None);
    }

    #[test]
    fn copy_details_has_the_steps_and_is_scrubbed() {
        let a = advise("Extract", Some(1), "write failed: No space left on device", &Measured::default(), WIN);
        let r = report("0.4.6", "Extract", Some(1), &a, Some("opening C:\\Users\\someone\\x.nsp"), None);
        assert!(r.contains("Steps shown:\n  1. ") && r.contains("Ended with: exit code 1"), "{r}");
        assert!(!r.contains("someone") && r.contains("x.nsp"), "{r}");
    }
}
