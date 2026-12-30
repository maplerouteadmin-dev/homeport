//! Game stats, Homeport's side: the question (once, at most twice), the
//! switch, and sending the reports of players who said yes. What is in a
//! report, and why it can't hold a name or a path:
//! `swrc_profiles::gamestats`. In plain words: docs/privacy-stats.md.
//!
//! Off until the player says yes. game-stats.json beside Homeport's
//! settings holds the answer, which version of the question it was given to
//! (`CONSENT`: a yes to an older one doesn't count, and is asked again) and
//! how often the question was shown. Reports wait in the folder game-stats
//! beside it: at most `MAX_A_DAY` go a day, one not sent in a week is
//! deleted, and turning the switch off deletes them all.
//!
//! A game started from here writes its figures to a file there (the
//! runtime's `session`); after it ends this makes the report. Everything
//! is done after the game, on a thread of its own; an error is one line in
//! Homeport's own output and nothing else.
//!
//! A session whose end Homeport didn't see (Homeport itself was stopped:
//! Steam's Exit game ending everything, the power going, Task Manager)
//! isn't lost: what it was is written when the game starts
//! (`playing-<pid>.start`, beside the figures the game keeps writing), and
//! the next Homeport makes its report from the two (`recover`), as stopped
//! from outside.
//!
//! Every session is sent, however short (a game that stops at once is
//! what most needs fixing); one under a minute as 0, one to two as 1. Not sent:
//! anything while a test switch (`SWRC_...` in the environment) is set.

use crate::runtimes::End;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use swrc_profiles::gamestats::{self as fmt, Cpu, Crash, CrashKind, Failure, Game, Place, Prepare, PrepareError, Report, Run, Session, Step, System, Version};

/// The question, as players see it.
pub const TITLE: &str = "Help make Homeport better?";
/// Shortened Dec 29 (user: too much text); the details are behind "See exactly what is sent".
pub const QUESTION: &str = QUESTION_SHORT;
/// The question, short, in the window and in Game Mode (statsask.rs);
/// the details are one button away ("See exactly what is sent").
pub const QUESTION_SHORT: &str = "If you say yes, Homeport sends us a short report after you play: which game, how smoothly it ran, whether it crashed, and what kind of computer you have. It helps us fix problems we can't test ourselves.";
pub const NEVER: &str = "No names, no files, no saves, nothing you type.";
pub const LATER: &str = "You can change this at any time: Set up a game, or Menu > Game stats in full screen.";
pub const SEE: &str = "See exactly what is sent";
pub const YES: &str = "Yes, send stats";
pub const NO: &str = "No, don't send";
/// Over and under the example.
pub const EXAMPLE: &str = "An example with a made-up session and graphics card. After you play, this and nothing else is sent:";
pub const EXAMPLE_MORE: &str = "After preparing a game: the part above \"session\", how long it took, and if it failed, at which step and why, the step's exit code, the C compiler and its main version, free memory (then and at its lowest during the step) and the most the step itself used and free space on the games drive in whole GB, and for a build, the number of the file that failed. Numbers are rounded, and an unusual graphics card is only \"other\". A game Homeport doesn't support yet is only its title ID and version number, never its name or file. Our server sees your internet address while it answers, as any website does, and doesn't store it.";
/// Beside the switch.
pub const SWITCH: &str = "Send game stats";
pub const SWITCH_MORE: &str = "Off unless you tick it. Sends how smoothly your games run, whether they crash and why something failed, with the kind of computer you have. No names, no files, no saves, nothing you type. Unticking it deletes what wasn't sent yet.";

/// The question is shown at most this often for one `CONSENT`.
const TIMES: u64 = 2;
/// Prepare reports a day at most. Play reports aren't held back by it: a
/// player whose Prepare failed a few times would otherwise have their first
/// session wait for the next day (and, if they never open Homeport or start
/// a game again, never go). MAX_WAITING and the server's own limit still apply.
const MAX_A_DAY: u64 = 6;
const MAX_WAITING: usize = 20;
const KEEP_DAYS: u64 = 7;
/// A shorter session is sent as one of two buckets: under a minute (0) and
/// one to two (1).
const SHORTEST: u64 = 120;

/// The minutes a session is sent with (rounded to 5 later, in the report):
/// 0 under a minute, 1 under two, else to the nearest minute and at least
/// 3, so 5 or more (2 minutes rounded to 5 was 0). A 1 needs a server of
/// 0.4.6 (older ones refuse the report).
fn played_minutes(secs: u64) -> u32 {
    match secs {
        0..60 => 0,
        60..SHORTEST => 1,
        _ => ((secs.saturating_add(30) / 60).min(u32::MAX as u64) as u32).max(3),
    }
}

fn path() -> Option<PathBuf> {
    // Tests answer the question: never in the player's own settings.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("hp-gamestats-app-{}", std::process::id())).join("game-stats.json"));
    }
    Some(crate::settings_path()?.with_file_name("game-stats.json"))
}

fn folder() -> Option<PathBuf> {
    Some(path()?.with_file_name("game-stats"))
}

/// The answer in game-stats.json. One that can't be read counts as a no.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Answer {
    /// Said yes to the question as it is now.
    yes: bool,
    /// May be asked (again).
    due: bool,
}

fn answer_of(v: &serde_json::Value) -> Answer {
    let number = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    let now = fmt::CONSENT as u64;
    let said = v.get("answer").and_then(|x| x.as_str());
    let shown = if number("asked_for") == now { number("shown") } else { 0 };
    match said {
        Some("yes") if number("agreed_to") >= now => Answer { yes: true, due: false },
        // No is no, to every later question too.
        Some("no") => Answer::default(),
        _ => Answer { yes: false, due: shown < TIMES },
    }
}

fn read_at(p: &Path) -> Answer {
    match swrc_profiles::read_text(p) {
        Ok(None) => Answer { yes: false, due: true },
        Ok(Some(t)) => serde_json::from_str::<serde_json::Value>(&t).ok().filter(|v| v.is_object()).map(|v| answer_of(&v)).unwrap_or_default(),
        Err(_) => Answer::default(),
    }
}

/// One change at a time.
static FILE: Mutex<()> = Mutex::new(());

fn change_at(p: &Path, change: impl FnOnce(&mut serde_json::Value)) -> Result<(), String> {
    let _held = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let text = swrc_profiles::read_text(p).map_err(|e| e.to_string())?;
    let mut v = text.and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).filter(|v| v.is_object()).unwrap_or_else(|| serde_json::json!({}));
    change(&mut v);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    swrc_profiles::write_atomic(p, v.to_string().as_bytes()).map_err(|e| e.to_string())
}

fn put_answer(v: &mut serde_json::Value, yes: bool) {
    v["answer"] = if yes { "yes" } else { "no" }.into();
    v["agreed_to"] = if yes { fmt::CONSENT } else { 0 }.into();
}

fn put_shown(v: &mut serde_json::Value) {
    let now = fmt::CONSENT as u64;
    let before = if v["asked_for"].as_u64() == Some(now) { v["shown"].as_u64().unwrap_or(0) } else { 0 };
    v["asked_for"] = now.into();
    v["shown"] = (before + 1).into();
    // When, for the question in Steam Deck Game Mode (statsask.rs), which
    // leaves a long while between a "Not now" and the next time.
    v["shown_at"] = unix_now().into();
}

/// How long the Game Mode question waits after it was shown and not
/// answered ("Not now", or nobody there) before it comes back.
pub const GAME_MODE_GAP_SECS: u64 = 14 * 86400;

/// Whether the question is due in Game Mode at `now`: as `question_due`,
/// and not within `GAME_MODE_GAP_SECS` of its last showing (here or in the
/// window; a file from before 0.4.20 has no time: due).
fn game_mode_due_at(p: &Path, now: u64) -> bool {
    if !read_at(p).due {
        return false;
    }
    let shown_at = swrc_profiles::read_text(p)
        .ok()
        .flatten()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("shown_at").and_then(|x| x.as_u64()))
        .unwrap_or(0);
    now.saturating_sub(shown_at) >= GAME_MODE_GAP_SECS
}

/// Whether to ask before a game started in Steam Deck Game Mode.
pub fn game_mode_question_due() -> bool {
    !testing() && path().is_some_and(|p| game_mode_due_at(&p, unix_now()))
}

/// Turned off here and the file couldn't be written: off all the same.
static OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the player said yes.
pub fn on() -> bool {
    !OFF.load(Ordering::SeqCst) && path().is_some_and(|p| read_at(&p).yes)
}

/// Whether to ask at this start.
pub fn question_due() -> bool {
    !testing() && path().is_some_and(|p| read_at(&p).due)
}

/// The question is about to be shown: counted first. False (it isn't shown)
/// when that can't be kept: it would come back at every start.
pub fn showing() -> bool {
    path().is_some_and(|p| change_at(&p, put_shown).is_ok())
}

/// Keeps the player's answer. A yes counts only once it is written; a no
/// at once, and deletes the reports not sent yet.
pub fn set(yes: bool) -> Result<(), String> {
    if !yes {
        OFF.store(true, Ordering::SeqCst);
    }
    let kept = path().ok_or("no settings folder".to_owned()).and_then(|p| change_at(&p, |v| put_answer(v, yes)));
    if !yes {
        if let Some(d) = folder() {
            let _ = std::fs::remove_dir_all(d);
        }
    } else if kept.is_ok() {
        OFF.store(false, Ordering::SeqCst);
    }
    kept
}

/// A test or developer switch is set: what runs then says nothing about
/// how games run for players.
fn testing() -> bool {
    std::env::vars_os().any(|(k, _)| k.to_string_lossy().to_ascii_uppercase().starts_with("SWRC_"))
}

pub fn sending() -> bool {
    !testing() && on()
}

/// The system and its version (consent 3), worked out once.
pub fn os() -> Option<fmt::Os> {
    static OS: std::sync::OnceLock<Option<fmt::Os>> = std::sync::OnceLock::new();
    *OS.get_or_init(read_os)
}

#[cfg(windows)]
fn read_os() -> Option<fmt::Os> {
    use std::os::windows::process::CommandExt;
    // "CurrentBuildNumber    REG_SZ    26100"
    let out = Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion", "/v", "CurrentBuildNumber"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let build = text.lines().find(|l| l.contains("CurrentBuildNumber"))?.split_whitespace().last()?.parse().ok();
    Some(fmt::Os { name: fmt::OsName::Windows, major: Some(10), minor: Some(0), build, kernel_major: None, kernel_minor: None })
}

#[cfg(not(windows))]
fn read_os() -> Option<fmt::Os> {
    let release = std::fs::read_to_string("/etc/os-release").or_else(|_| std::fs::read_to_string("/usr/lib/os-release")).unwrap_or_default();
    let field = |k: &str| release.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).map(|v| v.trim().trim_matches('"').to_string());
    let mut name = fmt::OsName::of(&field("ID").unwrap_or_default());
    if name == fmt::OsName::Other {
        name = field("ID_LIKE").unwrap_or_default().split_whitespace().map(fmt::OsName::of).find(|o| *o != fmt::OsName::Other).unwrap_or(fmt::OsName::Other);
    }
    let (major, minor) = field("VERSION_ID").map(|v| fmt::Os::two_numbers(&v)).unwrap_or((None, None));
    let (kernel_major, kernel_minor) = std::fs::read_to_string("/proc/sys/kernel/osrelease").map(|k| fmt::Os::two_numbers(&k)).unwrap_or((None, None));
    Some(fmt::Os { name, major, minor, build: None, kernel_major, kernel_minor })
}

/// The least free memory seen while the step that runs now runs, and the
/// most the step's own program used (bytes).
static LOWEST_FREE: AtomicU64 = AtomicU64::new(u64::MAX);
static STEP_PEAK: AtomicU64 = AtomicU64::new(0);

/// The most memory process `pid` has used so far (its peak working set or
/// high-water mark), bytes.
#[cfg(windows)]
fn process_peak(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle opened here and closed below; a struct of plain numbers.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = GetProcessMemoryInfo(h, &mut c, c.cb);
        CloseHandle(h);
        (ok != 0).then_some(c.PeakWorkingSetSize as u64)
    }
}

#[cfg(not(windows))]
fn process_peak(pid: u32) -> Option<u64> {
    let t = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb: u64 = t.lines().find_map(|l| l.strip_prefix("VmHWM:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    Some(kb * 1024)
}

/// Watches free memory while a step runs (every second, until dropped):
/// the least there was goes with a failure's report.
pub struct StepWatch(Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

impl StepWatch {
    /// `child`: the step's program, once it has started.
    pub fn start(child: std::sync::Arc<Mutex<Option<u32>>>) -> StepWatch {
        LOWEST_FREE.store(u64::MAX, Ordering::SeqCst);
        STEP_PEAK.store(0, Ordering::SeqCst);
        // Watched with game stats off too: the player's own error message
        // says how much memory there was (advice.rs); it is sent only with
        // game stats on.
        let on = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let still = on.clone();
        let _ = std::thread::Builder::new().name("step-memory".into()).spawn(move || {
            while still.load(Ordering::SeqCst) {
                if let Some((_, free)) = swrc_recomp::compile::memory_status() {
                    LOWEST_FREE.fetch_min(free, Ordering::SeqCst);
                }
                let pid = *child.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(peak) = pid.and_then(process_peak) {
                    STEP_PEAK.fetch_max(peak, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
        StepWatch(Some(on))
    }
}

impl Drop for StepWatch {
    fn drop(&mut self) {
        if let Some(on) = &self.0 {
            on.store(false, Ordering::SeqCst);
        }
    }
}

/// The least free memory while the last step ran, and the most its program
/// used (bytes; None: not measured).
pub fn step_memory() -> (Option<u64>, Option<u64>) {
    (Some(LOWEST_FREE.load(Ordering::SeqCst)).filter(|b| *b != u64::MAX), Some(STEP_PEAK.load(Ordering::SeqCst)).filter(|b| *b > 0))
}

/// Free space on the drive of `folder` (or of the nearest folder above it
/// that is there yet), whole GB.
fn disk_free_gb(folder: &Path) -> Option<u32> {
    let there = folder.ancestors().find(|p| p.exists())?;
    crate::library::free_space(there).map(|(free, _)| (free >> 30) as u32)
}

/// "Compiler: clang 19.1" (swrc build's own line): the kind and main version.
fn compiler_of(log: &str) -> Option<(fmt::CompilerKind, Option<u16>)> {
    let line = log.lines().rev().find_map(|l| l.trim().strip_prefix("Compiler: "))?;
    let (kind, version) = line.split_once(' ').unwrap_or((line, ""));
    let kind = fmt::CompilerKind::ALL.iter().copied().find(|k| k.text() == kind).unwrap_or(fmt::CompilerKind::Other);
    Some((kind, fmt::Os::two_numbers(version).0))
}

/// A failed build: the number of the converted-code file the compiler
/// stopped at (the last "swrc_funcs_<n>.c" said with an error).
fn failed_file(log: &str) -> Option<u32> {
    log.lines().rev().filter(|l| l.to_ascii_lowercase().contains("error")).find_map(|l| {
        let at = l.find("swrc_funcs_")? + "swrc_funcs_".len();
        let digits: String = l[at..].chars().take_while(char::is_ascii_digit).collect();
        l[at + digits.len()..].starts_with(".c").then(|| digits.parse().ok()).flatten()
    })
}

pub fn system() -> System {
    if crate::steam_deck() {
        System::SteamDeck
    } else if cfg!(windows) {
        System::Windows
    } else {
        System::Linux
    }
}

fn memory_gb() -> u32 {
    // What the system has for itself is missing in the figure: up.
    swrc_recomp::compile::memory_status().map_or(0, |(total, _)| total.div_ceil(1 << 30) as u32)
}

fn report(version: Option<Version>, game: Game) -> Report {
    Report {
        v: fmt::FORMAT,
        homeport: version.or_else(|| Version::of(crate::updater::VERSION)).unwrap_or_default(),
        system: system(),
        cpu: Cpu::here(),
        memory_gb: memory_gb(),
        game,
        os: os(),
        session: None,
        prepare: None,
    }
}

/// What the question shows: made as a real report is, its text spread over
/// lines.
pub fn example() -> String {
    let r = report(None, Game::OTHER);
    let e = Report::example(r.homeport, r.system, r.cpu, r.memory_gb);
    serde_json::to_string_pretty(&Report { os: r.os.or(e.os), ..e }).unwrap_or_default()
}

/// The game in `folder`, if it is in the supported table (and its update).
fn game_of(folder: &Path) -> Game {
    let Some(t) = crate::games::title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok()) else { return Game::OTHER };
    // Not extracted yet: which update it is isn't known.
    let version = if folder.join("meta.json").is_file() { crate::games::update_version(folder) } else { u32::MAX };
    Game::of(t, version)
}

/// Where the game played from this process writes its figures.
fn figures() -> Option<PathBuf> {
    Some(folder()?.join(format!("playing-{}.json", std::process::id())))
}

/// What a game starts with when the player said yes (else nothing).
/// `folder`: the game's; `version`: the Homeport version that plays it.
pub fn game_env(folder: &Path, version: &str) -> Vec<(String, String)> {
    // Nothing is sent while it plays (what is on its way goes on).
    GAME_ON.store(true, Ordering::SeqCst);
    if !sending() {
        return Vec::new();
    }
    let Some(file) = figures() else { return Vec::new() };
    let _ = file.parent().map(std::fs::create_dir_all);
    for old in [file.clone(), file.with_extension("crash"), file.with_extension("start")] {
        let _ = std::fs::remove_file(old);
    }
    // The report as far as it is known now, should this Homeport not see
    // the game end.
    let mut r = report(Version::of(version), game_of(folder));
    r.session = Some(Session { minutes: 0, mods: crate::mods::list(folder).iter().any(|m| m.on), run: Run::default(), end: fmt::End::Killed, crash: None });
    let _ = swrc_profiles::write_atomic(&file.with_extension("start"), begun(&r, unix_now()).as_bytes());
    vec![("SWRC_SESSION_STATS".to_owned(), file.display().to_string())]
}

/// A `.start` file: the report so far, and when the game started (on
/// this computer only; never sent).
fn begun(r: &Report, started: u64) -> String {
    serde_json::json!({ "started": started, "report": serde_json::from_str::<serde_json::Value>(&r.to_json()).unwrap_or_default() }).to_string()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn unix_of(t: std::io::Result<std::time::SystemTime>) -> Option<u64> {
    t.ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// The game hasn't written its figures for this long: it has ended.
const STILL_WRITING: u64 = 60;
/// A session's Homeport that still seems to run, but whose game wrote
/// nothing for this long, is gone: its process number is someone else's.
const NUMBER_REUSED: u64 = 12 * 3600;

/// Reports of sessions whose Homeport ended before its game did, or with
/// it (`alive`: whether a process still runs), from what they left in
/// `dir`. One whose Homeport still runs, or whose game still writes, is
/// left for later; `ended`: sessions whose Homeport and game are known to
/// have ended (afterplay.rs looked), which don't wait for the figures to go
/// quiet.
fn recover(dir: &Path, now: u64, alive: &dyn Fn(u32) -> bool, ended: &dyn Fn(u32) -> bool) -> Vec<Report> {
    let mut found = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let start = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let written = |p: &Path| unix_of(std::fs::metadata(p).and_then(|m| m.modified()));
        let Some(pid) = name.strip_prefix("playing-").and_then(|n| n.strip_suffix(".start")).and_then(|n| n.parse::<u32>().ok()) else {
            // Figures without a start (left by Homeport 0.4.3): a day on, gone.
            let alone = name.starts_with("playing-") && !start.with_extension("start").exists() && !start.with_extension("recovering").exists();
            if alone && written(&start).is_some_and(|t| now.saturating_sub(t) > 86400) {
                let _ = std::fs::remove_file(&start);
            }
            continue;
        };
        let figures = start.with_extension("json");
        let crash_file = start.with_extension("crash");
        let last = [&start, &figures, &crash_file].into_iter().filter_map(|p| written(p)).max().unwrap_or(0);
        let forget = || {
            for p in [&start, &figures, &crash_file, &start.with_extension("new")] {
                let _ = std::fs::remove_file(p);
            }
        };
        if now.saturating_sub(last) > KEEP_DAYS * 86400 {
            forget();
            continue;
        }
        // A Homeport with that number that wrote nothing for half a day is
        // another program (Windows hands out numbers again soon): the
        // session would wait a week and be deleted unsent.
        let quiet = now.saturating_sub(last);
        if pid == std::process::id() || (alive(pid) && quiet < NUMBER_REUSED) || (quiet < STILL_WRITING && !ended(pid)) {
            continue;
        }
        // Claimed by its new name: another Homeport can't report it too.
        let claimed = start.with_extension("recovering");
        if std::fs::rename(&start, &claimed).is_err() {
            continue;
        }
        let begun_as: Option<(u64, Report)> = std::fs::read(&claimed).ok().and_then(|b| {
            let v: serde_json::Value = serde_json::from_slice(&b).ok()?;
            Some((v.get("started")?.as_u64()?, Report::parse(v.get("report")?.to_string().as_bytes()).ok()?))
        });
        let run: Run = std::fs::read(&figures).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let crash: Option<Crash> = std::fs::read(&crash_file).ok().and_then(|b| serde_json::from_slice(&b).ok());
        // Until the game last wrote: its figures every ten seconds.
        let ended = written(&figures).max(crash.and(written(&crash_file)));
        forget();
        let _ = std::fs::remove_file(&claimed);
        let Some((started, mut r)) = begun_as else { continue };
        let Some(s) = r.session.as_mut() else { continue };
        let secs = ended.unwrap_or(started).saturating_sub(started);
        (s.minutes, s.run) = (played_minutes(secs), run);
        (s.end, s.crash) = match crash {
            Some(c) => (fmt::End::Crashed, Some(c)),
            None => (fmt::End::Killed, None),
        };
        found.push(r);
    }
    found
}

/// Whether the process `pid` still runs.
pub fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            // Gone, or not ours to look at (then it isn't Homeport's).
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        // 259: STILL_ACTIVE.
        ok && code == 259
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        true
    }
}

/// How a session ended, from how its program did and what it noted itself.
fn ending(end: End, code: Option<i32>, noted: Option<Crash>) -> (fmt::End, Option<Crash>) {
    match end {
        End::Closed => (fmt::End::Closed, None),
        End::Stopped => (fmt::End::Killed, None),
        End::Crashed => {
            // Nothing noted (the game ended before it could): what the
            // system said of it (`errors::exit_code`: a Linux signal is 128
            // plus its number). 101: a Rust program's own error.
            use fmt::Code as C;
            let kind = match crate::errors::code_of(code) {
                Some(C::Panic) => CrashKind::Homeport,
                Some(C::AccessViolation) => CrashKind::BadMemory,
                Some(C::StackOverflow) => CrashKind::StackOverflow,
                Some(C::IllegalInstruction) => CrashKind::BadInstruction,
                Some(C::Division) => CrashKind::Division,
                Some(C::NoMemory) => CrashKind::OutOfMemory,
                Some(C::Abort | C::HeapCorruption) => CrashKind::Aborted,
                _ => CrashKind::Unknown,
            };
            (fmt::End::Crashed, Some(noted.unwrap_or(Crash::new(kind, Place::Other, None))))
        }
    }
}

/// After a game: its report joins those waiting (`send_waiting` is next, on
/// a thread of its own). `version`: the Homeport version that played it.
pub fn after_play(folder: &Path, end: End, code: Option<i32>, version: &str, secs: u64) {
    game_over();
    if !sending() {
        return;
    }
    let Some(file) = figures() else { return };
    let read = |p: &Path| {
        let t = std::fs::read(p).unwrap_or_default();
        let _ = std::fs::remove_file(p);
        t
    };
    // Seen to the end here: nothing to recover.
    let _ = std::fs::remove_file(file.with_extension("start"));
    // Absent when an older version (kept for this game) played it.
    let run: Run = serde_json::from_slice(&read(&file)).unwrap_or_default();
    let (end, crash) = ending(end, code, serde_json::from_slice(&read(&file.with_extension("crash"))).ok());
    let mut r = report(Version::of(version), game_of(folder));
    r.session = Some(Session { minutes: played_minutes(secs), mods: crate::mods::list(folder).iter().any(|m| m.on), run, end, crash });
    wait(&r);
}

/// After a Prepare that ended by itself, or failed (`failed`: why, from
/// `errors::reason`; a Cancel is `cancelled`). `log`: what the steps said
/// (only the disk space check's two sizes are read from it).
pub fn after_prepare(folder: &Path, secs: u64, failed: Option<crate::errors::Reason>, log: &str) {
    if !sending() {
        return;
    }
    let mut r = report(None, prepared_game(folder, failed));
    let failed = failed.map(|why| failure(folder, why, log));
    r.prepare = Some(Prepare { minutes: (secs / 60) as u32, ok: failed.is_none(), failed });
    std::thread::spawn(move || {
        wait(&r);
        send_waiting();
    });
}

/// What failed, with what helps find out why (consent 3): the step's exit
/// code, the compiler, memory then and at its lowest, the drive's free
/// space, a build's failing file.
fn failure(folder: &Path, why: crate::errors::Reason, log: &str) -> Failure {
    let mut f = Failure { code: why.code, exit: why.exit, ..Failure::new(why.step, why.error) };
    if f.error == PrepareError::NotEnoughSpace {
        (f.need_gb, f.free_gb) = space_sizes(log).unzip();
    }
    if matches!(f.step, Step::Build | Step::Compiler) {
        if let Some((kind, major)) = compiler_of(log) {
            (f.compiler, f.compiler_major) = (Some(kind), major);
        }
        f.file = failed_file(log).filter(|_| f.step == Step::Build);
    }
    if !matches!(f.error, PrepareError::Cancelled) && f.step != Step::Version {
        let gb = |b: u64| (b >> 30) as u32;
        f.memory_free_gb = swrc_recomp::compile::memory_status().map(|(_, free)| gb(free));
        f.memory_low_gb = Some(LOWEST_FREE.load(Ordering::SeqCst)).filter(|b| *b != u64::MAX).map(gb);
        // Rounded up: a step that died at 12.6 GB used 13.
        f.step_peak_gb = Some(STEP_PEAK.load(Ordering::SeqCst)).filter(|b| *b > 0).map(|b| b.div_ceil(1 << 30) as u32);
        f.disk_free_gb = disk_free_gb(folder);
    }
    f
}

/// "Send the log": the end of what the steps (or the game) said, as it will
/// be sent; the player reads it first.
/// It starts with the report's support code (B15) and the system block of
/// the game's log (`block`, sysinfo.rs), when there is one.
pub fn log_to_send(log: &str, support: &str, block: Option<&str>) -> String {
    use swrc_profiles::scrub;
    let known = scrub::Known::here();
    let mut head = format!("{}\n", crate::errors::support_line(support));
    if let Some(b) = block.filter(|b| !log.contains(*b)) {
        head += &scrub::scrub(b, &known);
        head.push_str("\n\n");
    }
    let room = scrub::MAX_LOG.saturating_sub(head.len());
    let text = scrub::scrub(scrub::tail(log, room * 2), &known);
    head + scrub::tail(&text, room)
}

/// The report a sent log goes with: a Prepare's failure, or a game that
/// stopped (`played`: minutes).
pub fn log_report(folder: &Path, why: crate::errors::Reason, played: Option<u32>, log: &str) -> Report {
    let mut r = report(None, prepared_game(folder, Some(why)));
    match played {
        Some(minutes) => {
            r.session = Some(Session { minutes, mods: crate::mods::list(folder).iter().any(|m| m.on), run: Run::default(), end: fmt::End::Crashed, crash: None });
        }
        None => r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(failure(folder, why, log)) }),
    }
    r.rounded()
}

/// Sends a log the player chose to send, with its report (curl, as
/// reports go). Err: why not, in plain words.
pub fn send_log(r: &Report, log: &str) -> Result<(), String> {
    if !sending() {
        return Err("Game stats are off.".into());
    }
    let body = serde_json::to_string(&fmt::LogUpload { report: r.rounded(), log: log.to_string() }).map_err(|_| "Couldn't make the upload.".to_string())?;
    let test = std::env::var("HOMEPORT_STATS_URL").ok().filter(|u| u.starts_with("http://127.0.0.1:"));
    let url = format!("{}{}", test.as_deref().unwrap_or(crate::warmshare::DEFAULT_SERVER), fmt::LOG_PATH);
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-w", "%{http_code}", "-A", "Homeport"])
        .args(["--connect-timeout", "5", "--max-time", "30", "-H", "Content-Type: application/json", "--data-binary", "@-", &url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().map_err(|_| "Couldn't start curl.".to_string())?;
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(body.as_bytes());
    }
    let code = child.wait_with_output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
    match code.as_str() {
        "200" => Ok(()),
        "429" => Err("Sent too many logs for now: try again in an hour.".into()),
        "503" => Err("The server takes no more logs today: try again tomorrow.".into()),
        "000" | "" => Err("No connection to Homeport's server.".into()),
        c => Err(format!("The server refused it ({c}).")),
    }
}

/// The game of a Prepare: the version swrc's version check found when it
/// refused it (the folder has no meta.json yet), else the folder's.
fn prepared_game(folder: &Path, failed: Option<crate::errors::Reason>) -> Game {
    match failed.and_then(|f| f.game) {
        Some((title, version)) => Game::of(title, version),
        None => game_of(folder),
    }
}

/// The player pressed Cancel during Prepare, at `step` (its heading).
pub fn prepare_cancelled(folder: &Path, secs: u64, step: &str) {
    let why = crate::errors::Reason { step: crate::errors::step_of(step), error: PrepareError::Cancelled, code: None, exit: None, game: None };
    after_prepare(folder, secs, Some(why), "");
}

/// Prepare refused before it started: a game, or a version of it, that
/// Homeport doesn't prepare. Sent: the game's title ID and `version` (the
/// dump's, None when it couldn't be read), once per game and version while
/// Homeport runs (pressing Prepare again isn't news).
pub fn after_refusal(title: Option<u64>, version: Option<u32>) {
    static SENT: Mutex<Vec<Game>> = Mutex::new(Vec::new());
    if !sending() {
        return;
    }
    let Some(r) = refusal(title, version, &mut SENT.lock().unwrap_or_else(|e| e.into_inner())) else { return };
    std::thread::spawn(move || {
        wait(&r);
        send_waiting();
    });
}

fn refusal(title: Option<u64>, version: Option<u32>, sent: &mut Vec<Game>) -> Option<Report> {
    let game = title.map_or(Game::OTHER, |t| Game::of(t, version.unwrap_or(u32::MAX)));
    if sent.contains(&game) {
        return None;
    }
    sent.push(game);
    let mut r = report(None, game);
    // As swrc's version check says it (support::Refusal::word).
    let error = match (title, version) {
        (Some(t), Some(0)) if crate::games::is_supported(t) => PrepareError::MissingUpdate,
        (Some(t), Some(_)) if crate::games::is_supported(t) => PrepareError::WrongUpdate,
        _ => PrepareError::NotSupported,
    };
    r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(Failure::new(Step::Version, error)) });
    Some(r)
}

/// The disk space check's "it needs about 40.2 GB (...), and <drive> has
/// 12.1 GB free": the two numbers, whole GB up (needed) and down (free).
fn space_sizes(log: &str) -> Option<(u32, u32)> {
    let line = log.lines().rev().find(|l| l.contains("to prepare this game: it needs about "))?;
    let number = |after: &str, before: &str| -> Option<f64> {
        let rest = &line[line.find(after)? + after.len()..];
        rest[..rest.find(before)?].trim().parse().ok()
    };
    let need = number("it needs about ", " GB")?;
    // (A drive's name may say "has" too: the last one.)
    let free = line.rsplit_once(" GB free")?.0.rsplit_once(" has ")?.1.trim().parse::<f64>().ok()?;
    Some((need.ceil() as u32, free.floor() as u32))
}

fn day() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86400)
}

fn wait(r: &Report) {
    if let Some(d) = folder() {
        wait_in(&d, &r.to_json(), day());
    }
}

/// The reports waiting, oldest first: the day each was made (in its file's
/// name, never sent).
fn waiting(dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut v: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let day = name.strip_prefix("report-")?.strip_suffix(".json")?.split('-').next()?.parse().ok()?;
            Some((day, e.path()))
        })
        .collect();
    v.sort();
    v
}

fn wait_in(dir: &Path, json: &str, today: u64) {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let _ = std::fs::create_dir_all(dir);
    let name = format!("report-{today}-{}-{n}.json", std::process::id());
    let _ = swrc_profiles::write_atomic(&dir.join(name), json.as_bytes());
    let all = waiting(dir);
    for (_, p) in all.iter().take(all.len().saturating_sub(MAX_WAITING)) {
        let _ = std::fs::remove_file(p);
    }
}

/// Where reports go: Homeport's own server. HOMEPORT_STATS_URL, for tests:
/// only one on this computer.
fn address() -> String {
    let test = std::env::var("HOMEPORT_STATS_URL").ok().filter(|u| u.starts_with("http://127.0.0.1:"));
    format!("{}{}", test.as_deref().unwrap_or(crate::warmshare::DEFAULT_SERVER), fmt::PATH)
}

/// A game started from this process plays (`game_env` to `game_over`).
static GAME_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The game started from here has ended (or didn't start).
pub fn game_over() {
    GAME_ON.store(false, Ordering::SeqCst);
}

/// Sends what waits (at Homeport's start, also from a shortcut before its
/// game starts, and after a game). Once a game starts the rest waits.
pub fn send_waiting() {
    send_waiting_ended(&[]);
}

/// `send_waiting`, knowing that the sessions of the Homeports numbered
/// `ended` are over, game and all (afterplay.rs): reported at once.
pub fn send_waiting_ended(ended: &[u32]) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = folder().filter(|_| sending()) {
        for r in recover(&d, unix_now(), &process_alive, &|pid| ended.contains(&pid)) {
            wait_in(&d, &r.to_json(), day());
        }
        send_from(&d, day(), &mut |json| on().then(|| unless_playing(json, &|j| post(&address(), j))));
    }
}

/// Sent with `post`, unless a game started from here plays now: then it
/// waits for the next time.
fn unless_playing(json: &str, post: &dyn Fn(&str) -> Sent) -> Sent {
    if GAME_ON.load(Ordering::SeqCst) { Sent::Later } else { post(json) }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    /// Taken, or refused for good: not sent again.
    Done,
    Later,
}

/// Sends the reports in `dir` with `post` (None: stop now).
fn send_from(dir: &Path, today: u64, post: &mut dyn FnMut(&str) -> Option<Sent>) {
    // One a process that ended was sending: perhaps it arrived. Not twice.
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|t| t.as_secs() > 3600));
        // (A session's files are `recover`'s.)
        let session = e.file_name().to_string_lossy().starts_with("playing-") && e.path().extension().is_none_or(|x| x != "recovering");
        if old && !session && e.path().extension().is_some_and(|x| x == "sending" || x == "crash" || x == "new" || x == "tmp" || x == "recovering") {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let count = dir.join("sent-today.json");
    let mut sent = std::fs::read(&count)
        .ok()
        .and_then(|t| serde_json::from_slice::<(u64, u64)>(&t).ok())
        .filter(|(d, _)| *d == today)
        .map_or(0, |(_, n)| n);
    for (made, file) in waiting(dir) {
        // (Made on a later day: the clock was put back.)
        if today.abs_diff(made) > KEEP_DAYS {
            let _ = std::fs::remove_file(file);
            continue;
        }
        // A session isn't held back by the day's Prepare reports.
        let session = std::fs::read(&file).ok().and_then(|b| Report::parse(&b).ok()).is_some_and(|r| r.session.is_some());
        if sent >= MAX_A_DAY && !session {
            continue;
        }
        // Claimed by its new name: another Homeport can't send it too.
        let claimed = file.with_extension("sending");
        if std::fs::rename(&file, &claimed).is_err() {
            continue;
        }
        // Checked as the server does: a file changed by hand isn't sent.
        let json = std::fs::read(&claimed).ok().and_then(|b| Report::parse(&b).ok()).map(|r| r.to_json());
        let result = match json {
            Some(json) => post(&json),
            None => Some(Sent::Done),
        };
        match result {
            Some(Sent::Done) => {
                let _ = std::fs::remove_file(&claimed);
                if !session {
                    sent += 1;
                    let _ = std::fs::write(&count, serde_json::json!([today, sent]).to_string());
                }
            }
            Some(Sent::Later) => {
                let _ = std::fs::rename(&claimed, &file);
                return;
            }
            // Turned off meanwhile.
            None => {
                let _ = std::fs::remove_file(&claimed);
                return;
            }
        }
    }
}

/// One report, with curl as the rest of Homeport does; nothing of this
/// computer's own curl settings (`-q`), and no word on which curl it is.
fn post(url: &str, json: &str) -> Sent {
    post_from(url, json, crate::discordlink::header().as_deref())
}

/// `post`; `link`: this install's link id, when the player linked it to
/// their Discord account (`discordlink`). It goes in a header, beside the
/// report and not in it: what the report says stays the same.
fn post_from(url: &str, json: &str, link: Option<&str>) -> Sent {
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-w", "%{http_code}", "-A", "Homeport"]);
    if let Some(id) = link {
        c.args(["-H", &format!("{}: {id}", crate::discordlink::HEADER)]);
    }
    c.args(["--connect-timeout", "3", "--max-time", "10", "-H", "Content-Type: application/json", "--data-binary", "@-", url])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(mut child) = c.spawn() else { return Sent::Later };
    if let Some(mut i) = child.stdin.take() {
        let _ = i.write_all(json.as_bytes());
    }
    let code = child.wait_with_output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default();
    match code.as_str() {
        "200" | "400" | "413" => Sent::Done,
        _ => {
            eprintln!("[game stats] not sent; tried again another time");
            Sent::Later
        }
    }
}

/// `swrc-gui --game-stats on|off|status|example`: the switch from a command
/// line. Returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let kept = match args.first().map(String::as_str) {
        Some("on") => set(true),
        Some("off") => set(false),
        Some("status") => Ok(()),
        Some("example") => {
            println!("{}", example());
            return 0;
        }
        _ => {
            eprintln!("usage: swrc-gui --game-stats on|off|status|example");
            return 2;
        }
    };
    if let Err(e) = kept {
        eprintln!("Couldn't save the setting: {e}");
        return 1;
    }
    println!("Game stats: {}", if on() { "on" } else { "off" });
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hp-gamestats-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn nothing_without_a_yes_and_the_question_at_most_twice() {
        let d = dir("ask");
        let p = d.join("game-stats.json");
        assert_eq!(read_at(&p), Answer { yes: false, due: true }, "a new player");
        // Shown and closed without an answer: once more, then never.
        change_at(&p, put_shown).unwrap();
        assert_eq!(read_at(&p), Answer { yes: false, due: true });
        change_at(&p, put_shown).unwrap();
        assert_eq!(read_at(&p), Answer::default());
        // The switch still works, both ways.
        change_at(&p, |v| put_answer(v, true)).unwrap();
        assert_eq!(read_at(&p), Answer { yes: true, due: false });
        change_at(&p, |v| put_answer(v, false)).unwrap();
        assert_eq!(read_at(&p), Answer::default());
        // Broken: a no, and not asked at every start.
        std::fs::write(&p, "{oops").unwrap();
        assert_eq!(read_at(&p), Answer::default());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn game_mode_asks_as_the_window_does_and_waits_long_after_a_not_now() {
        let d = dir("gamemode");
        let p = d.join("game-stats.json");
        let now = unix_now();
        assert!(game_mode_due_at(&p, now), "a new player");
        // Shown (here or in the window) and not answered: not for two weeks.
        change_at(&p, put_shown).unwrap();
        assert!(!game_mode_due_at(&p, now) && !game_mode_due_at(&p, now + GAME_MODE_GAP_SECS - 60));
        assert!(game_mode_due_at(&p, now + GAME_MODE_GAP_SECS + 60));
        // Shown twice: never again, as in the window.
        change_at(&p, put_shown).unwrap();
        assert!(!game_mode_due_at(&p, now + 10 * GAME_MODE_GAP_SECS));
        // An answer in either place counts for both.
        std::fs::remove_file(&p).unwrap();
        change_at(&p, |v| put_answer(v, true)).unwrap();
        assert!(!game_mode_due_at(&p, now) && read_at(&p).yes);
        change_at(&p, |v| put_answer(v, false)).unwrap();
        assert!(!game_mode_due_at(&p, now + 10 * GAME_MODE_GAP_SECS));
        // Shown by a Homeport before 0.4.20 (no time): due.
        std::fs::write(&p, json!({"asked_for": fmt::CONSENT, "shown": 1}).to_string()).unwrap();
        assert!(game_mode_due_at(&p, now));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_question_with_more_in_it_is_asked_again_of_those_who_said_yes() {
        let before = fmt::CONSENT - 1;
        let old_yes = json!({"answer": "yes", "agreed_to": before, "asked_for": before, "shown": 2});
        assert_eq!(answer_of(&old_yes), Answer { yes: false, due: true });
        assert_eq!(answer_of(&json!({"answer": "no", "agreed_to": 0, "asked_for": before, "shown": 1})), Answer::default());
        // Agreed to more, in a newer version than this one.
        assert!(answer_of(&json!({"answer": "yes", "agreed_to": fmt::CONSENT + 1})).yes);
        assert!(!answer_of(&json!({"answer": true})).yes);
    }

    /// A Prepare's report (those are held to `MAX_A_DAY`).
    fn json_report() -> String {
        let e = Report::example(Version(0, 4, 3), System::Linux, Cpu::Other, 16);
        Report { session: None, prepare: Some(Prepare { minutes: 4, ok: true, failed: None }), ..e }.to_json()
    }

    fn json_session() -> String {
        Report::example(Version(0, 4, 3), System::Linux, Cpu::Other, 16).to_json()
    }

    /// Six failed Prepares already went today: the session played after
    /// them goes all the same, and doesn't count against the rest.
    #[test]
    fn a_session_is_not_held_back_by_the_days_prepare_reports() {
        let d = dir("sessions-first");
        for _ in 0..(MAX_A_DAY + 2) {
            wait_in(&d, &json_report(), 100);
        }
        wait_in(&d, &json_session(), 100);
        let mut got = Vec::new();
        send_from(&d, 100, &mut |j| {
            got.push(j.to_owned());
            Some(Sent::Done)
        });
        assert_eq!(got.iter().filter(|j| **j == json_report()).count(), MAX_A_DAY as usize);
        assert_eq!(got.iter().filter(|j| **j == json_session()).count(), 1);
        // Two Prepare reports wait for tomorrow.
        assert_eq!(waiting(&d).len(), 2);
        // Today's count is still the Prepares' only.
        let count: (u64, u64) = serde_json::from_slice(&std::fs::read(d.join("sent-today.json")).unwrap()).unwrap();
        assert_eq!(count, (100, MAX_A_DAY));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_few_a_day_go_and_old_ones_are_dropped() {
        let d = dir("queue");
        for _ in 0..30 {
            wait_in(&d, &json_report(), 100);
        }
        assert_eq!(waiting(&d).len(), MAX_WAITING);
        // No internet: all stay, asked once.
        let mut tries = 0;
        send_from(&d, 100, &mut |_| {
            tries += 1;
            Some(Sent::Later)
        });
        assert_eq!((tries, waiting(&d).len()), (1, MAX_WAITING));
        let mut got = Vec::new();
        let mut take = |j: &str| {
            got.push(j.to_owned());
            Some(Sent::Done)
        };
        send_from(&d, 100, &mut take);
        send_from(&d, 100, &mut take);
        assert_eq!(got.len(), MAX_A_DAY as usize);
        assert!(got.iter().all(|j| *j == json_report()), "the report and nothing beside it");
        // Edited by hand: not sent. A week later the rest is gone.
        std::fs::write(&waiting(&d)[0].1, r#"{"v":1,"name":"zebedee"}"#).unwrap();
        send_from(&d, 101, &mut |j| {
            assert!(!j.contains("zebedee"));
            Some(Sent::Later)
        });
        let mut sent = 0;
        send_from(&d, 100 + KEEP_DAYS + 1, &mut |_| {
            sent += 1;
            Some(Sent::Done)
        });
        assert_eq!((sent, waiting(&d).len()), (0, 0));
        let _ = std::fs::remove_dir_all(d);
    }

    /// Prepare refused a game: one report of its title ID and version,
    /// once; the server reads it back.
    #[test]
    fn a_refused_game_is_counted_once_with_its_title_id_and_version() {
        let mut sent = Vec::new();
        let r = refusal(Some(0x0100_dead_beef_0000), Some(65536), &mut sent).unwrap();
        let json = r.to_json();
        assert!(json.contains(r#""game":{"id":"0100deadbeef0000","update":"other","version":65536}"#), "{json}");
        assert!(json.contains(r#""failed":{"step":"version check","error":"not supported"}"#), "{json}");
        assert_eq!(Report::parse(json.as_bytes()).map(|r| r.game), Ok(Game::of(0x0100_dead_beef_0000, 65536)));
        assert!(refusal(Some(0x0100_dead_beef_0000), Some(65536), &mut sent).is_none());
        // Another version of it, a supported game's unsupported update, and
        // a dump whose version couldn't be read.
        assert!(refusal(Some(0x0100_dead_beef_0000), Some(131072), &mut sent).is_some());
        let r = refusal(Some(0x01008db008c2c000), Some(77), &mut sent).unwrap();
        assert!(r.to_json().contains(r#""game":{"id":"01008db008c2c000","update":"other","version":77}"#));
        assert!(r.to_json().contains(r#""failed":{"step":"version check","error":"wrong update"}"#), "{}", r.to_json());
        let r = refusal(Some(0x01004a4010fea000), Some(0), &mut sent).unwrap();
        assert!(r.to_json().contains(r#""game":{"id":"01004a4010fea000","update":"other","version":0}"#), "{}", r.to_json());
        assert!(r.to_json().contains(r#""error":"missing update""#));
        let r = refusal(Some(0x0100_dead_beef_0000), None, &mut sent).unwrap();
        assert!(r.to_json().contains(r#""game":{"id":"0100deadbeef0000","update":"other"}"#));
    }

    /// Consent 3's details of a failed build, from the log's fixed lines.
    #[test]
    fn a_failed_builds_details() {
        let log = "── Build ──\nCompiler: clang 19.1\nswrc_funcs_3.c: ok\nswrc_funcs_41.c:120:5: error: use of undeclared identifier 'x'\n1 error generated.\n";
        assert_eq!(compiler_of(log), Some((fmt::CompilerKind::Clang, Some(19))));
        assert_eq!(compiler_of("Compiler: msvc 19.44"), Some((fmt::CompilerKind::Msvc, Some(19))));
        assert_eq!(compiler_of("Compiler: tcc"), Some((fmt::CompilerKind::Other, None)));
        assert_eq!(failed_file(log), Some(41));
        assert_eq!(failed_file(r"A:\x\swrc_funcs_7.c(1201): error C2065"), Some(7));
        assert_eq!(failed_file("swrc_funcs_9.h: error"), None);
        let d = dir("build-failed");
        std::fs::create_dir_all(&d).unwrap();
        let why = crate::errors::reason("Build", Some(1), log);
        let f = failure(&d, why, log);
        assert_eq!((f.step, f.error, f.exit, f.compiler, f.compiler_major, f.file), (Step::Build, PrepareError::CompilerFailed, Some(1), Some(fmt::CompilerKind::Clang), Some(19), Some(41)));
        assert!(f.memory_free_gb.is_some() && f.disk_free_gb.is_some(), "{f:?}");
        // This test program's own peak memory, as a step's is read.
        assert!(process_peak(std::process::id()).is_some_and(|b| b > 1 << 20));
        let os = os().unwrap();
        assert_eq!(os.name == fmt::OsName::Windows, cfg!(windows), "{os:?}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// "Send the log": scrubbed, and its report reads back on the server.
    #[test]
    fn a_log_to_send_is_scrubbed_and_goes_with_its_report() {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap();
        let text = log_to_send(&format!("── Recompile ──\nopening {home}/Games/x.nsp failed\nerror: out of memory\n"), "K7Q2MX", Some("── System ──\nSystem: Testix\n────────────"));
        assert!(!text.contains(&home) && text.contains("opening <path> failed"), "{text}");
        assert!(text.starts_with("Support code: K7Q2MX\n── System ──\nSystem: Testix\n"), "{text}");
        let long = log_to_send(&"x".repeat(swrc_profiles::scrub::MAX_LOG * 3), "K7Q2MX", Some("── System ──\n────────────"));
        assert!(long.len() <= swrc_profiles::scrub::MAX_LOG && long.starts_with("Support code: K7Q2MX\n"));
        let d = dir("log-report");
        let why = crate::errors::reason("Recompile", Some(137), "error: out of memory");
        let r = log_report(&d, why, None, "");
        let up = fmt::LogUpload { report: r, log: text };
        assert!(fmt::LogUpload::parse(serde_json::to_string(&up).unwrap().as_bytes()).is_ok());
        let r = log_report(&d, why, Some(12), "");
        assert!(r.session.is_some() && Report::parse(r.to_json().as_bytes()).is_ok());
    }

    /// A failed Build Tools install (A13): the installer's exit code goes in
    /// the fields the server already takes, and the server shows it.
    #[test]
    fn a_failed_build_tools_install_sends_the_installers_code() {
        let d = dir("installer-code");
        for (code, word) in [(1602, None), (1, Some(fmt::Code::Exit1)), (0x8A15_0101u32 as i32, None)] {
            let log = format!("── C compiler ──\nBuild Tools installer exit code: {code}\nerror: Homeport couldn't install Microsoft's C++ Build Tools: the installer stopped (exit code {code})");
            let why = crate::errors::reason("C compiler", Some(1), &log);
            let r = log_report(&d, why, None, &log);
            let f = r.prepare.unwrap().failed.unwrap();
            assert_eq!((f.error, f.code, f.exit), (PrepareError::CompilerSetup, word, Some(code)));
            let back = Report::parse(r.to_json().as_bytes()).expect("the server takes it");
            let line = swrc_server::gamestats::report_line(&back, false);
            let shown = format!("exit {code}");
            assert!(line.contains(&shown), "{line}");
        }
    }

    /// 0.4.4's "Bayonetta 3 other ... failed at space: not supported": swrc's
    /// version check refused it in the disk space step, before meta.json.
    /// Now the step is the version check, the reason says which, and the
    /// version found is in the report.
    #[test]
    fn a_refusal_in_a_step_names_the_version_check_and_the_version() {
        let d = dir("refused-in-step");
        std::fs::create_dir_all(&d).unwrap();
        let log = "── Disk space ──\nVersion check: missing update, title 01004a4010fea000, version 0\nerror: Bayonetta 3 needs update 1.2.0; your files are 1.0.0 (no update). Add the 1.2.0 update file and press Prepare game again.\n(Homeport only prepares the games and game versions it supports.)\n";
        let why = crate::errors::reason("Disk space", Some(1), log);
        assert_eq!((why.step, why.error, why.code, why.game), (Step::Version, PrepareError::MissingUpdate, None, Some((0x01004a4010fea000, 0))));
        let mut r = report(None, prepared_game(&d, Some(why)));
        r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(failure(&d, why, log)) });
        let json = r.to_json();
        assert!(json.contains(r#""game":{"id":"01004a4010fea000","update":"other","version":0}"#), "{json}");
        assert!(json.contains(r#""failed":{"step":"version check","error":"missing update"}"#), "{json}");
        assert_eq!(Report::parse(json.as_bytes()), Ok(r.rounded()));
        let _ = std::fs::remove_dir_all(d);
    }

    /// 0.4.5's "Super Mario RPG other ... failed at extract: dump": the
    /// version check had let 1.0.1 through, then Extract found the files
    /// damaged; the report said "other" (no meta.json yet). Now it names the
    /// version that passed, and the damage.
    #[test]
    fn a_failure_after_the_version_check_names_the_version() {
        let d = dir("failed-after-check");
        std::fs::create_dir_all(&d).unwrap();
        let passed = swrc_profiles::support::passed_line(0x0100bc0018138000, 65536);
        let log = format!("── Disk space ──\n{passed}\n── Extract ──\n{passed}\nerror: romfs do not match the dump's hashes (first difference at 0x1000): the dump is damaged, or the update is for another version of the game\n");
        let why = crate::errors::reason("Extract", Some(1), &log);
        assert_eq!((why.step, why.error, why.game), (Step::Extract, PrepareError::DumpDamaged, Some((0x0100bc0018138000, 65536))));
        let mut r = report(None, prepared_game(&d, Some(why)));
        r.prepare = Some(Prepare { minutes: 0, ok: false, failed: Some(failure(&d, why, &log)) });
        let json = r.to_json();
        assert!(json.contains(r#""game":{"id":"0100bc0018138000","update":"1.0.1"}"#), "{json}");
        // Without the line (a step before the check, or an older swrc): as before.
        let why = crate::errors::reason("Disk space", Some(1), "error: E:/x.nsp contains no program");
        assert_eq!(why.game, None);
        let _ = std::fs::remove_dir_all(d);
    }

    /// A folder, a mod and a dump named after someone: nothing of it is in
    /// the report.
    #[test]
    fn a_hostile_game_folder_leaves_no_trace() {
        let d = dir("zebedee's games, @everyone");
        let g = d.join("Zebedee Smith").join("Pokemon Shield zebedee");
        std::fs::create_dir_all(g.join("mods").join("zebedee mod").join("romfs")).unwrap();
        std::fs::write(g.join("mods").join("zebedee mod").join("romfs").join("a"), b"x").unwrap();
        std::fs::write(g.join("meta.json"), r#"{"title_id":"01008db008c2c000","version":458752,"name":"zebedee"}"#).unwrap();
        std::fs::write(g.join("last_run.log"), "zebedee: host crash").unwrap();
        let game = game_of(&g);
        assert_eq!((game.name().as_str(), game.update().as_str()), ("Pokémon Shield", "1.3.2"));
        let mut r = report(Version::of("0.4.3 zebedee"), game);
        let (end, crash) = ending(End::Crashed, Some(101), None);
        r.session = Some(Session { minutes: 3, mods: crate::mods::list(&g).iter().any(|m| m.on), run: Run::default(), end, crash });
        let json = r.to_json();
        assert!(Report::parse(json.as_bytes()).is_ok(), "{json}");
        let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default().to_lowercase();
        let low = json.to_lowercase();
        assert!(!low.contains("zebedee") && !low.contains('\\') && !low.contains('/') && !low.contains('@'), "{json}");
        assert!(user.len() < 3 || user == "root" || !low.contains(&user), "{json}");
        // A game that isn't in the table: its title ID and version only.
        std::fs::write(g.join("meta.json"), r#"{"title_id":"0100deadbeef0000","version":1,"name":"zebedee"}"#).unwrap();
        assert_eq!(game_of(&g), Game::of(0x0100_dead_beef_0000, 1));
        let mut r = report(Version::of("0.4.4"), game_of(&g));
        r.session = Some(Session { minutes: 3, mods: false, run: Run::default(), end: fmt::End::Closed, crash: None });
        let json = r.to_json();
        assert!(json.contains(r#""game":{"id":"0100deadbeef0000","update":"other","version":1}"#) && !json.to_lowercase().contains("zebedee"), "{json}");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Homeport stopped with its game (Steam's Exit game ending both, the
    /// power gone): the next one reports the session from its files.
    #[test]
    fn a_session_whose_end_homeport_missed_is_still_reported() {
        let d = dir("recover");
        std::fs::create_dir_all(&d).unwrap();
        let now = unix_now();
        let ago = |s: u64| std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(now - s);
        let touch = |p: &Path, s: u64| std::fs::File::options().write(true).open(p).unwrap().set_modified(ago(s)).unwrap();
        let mut r = Report::example(Version(0, 4, 4), System::Linux, Cpu::Other, 16);
        r.session = Some(Session { minutes: 0, mods: false, run: Run::default(), end: fmt::End::Killed, crash: None });
        let figures = Run { fps_median: Some(60), normal_fps: Some(60), freezes: 3, shaders_made: 12, ..Run::default() };
        let session = |pid: u32, played: u64, last: u64| {
            let start = d.join(format!("playing-{pid}.start"));
            std::fs::write(&start, begun(&r, now - played)).unwrap();
            touch(&start, played);
            let f = start.with_extension("json");
            std::fs::write(&f, serde_json::to_vec(&figures).unwrap()).unwrap();
            touch(&f, last);
        };
        // Played 25 minutes, the figures last written 5 minutes ago.
        session(4001, 30 * 60, 5 * 60);
        // Its Homeport still runs; and one whose game still writes.
        session(4002, 30 * 60, 5 * 60);
        session(4003, 30 * 60, 10);
        // A minute only: sent too, as 0 minutes.
        session(4004, 3 * 60, 2 * 60);
        // One that crashed.
        session(4005, 10 * 60, 9 * 60);
        let crash = Crash::new(CrashKind::BadMemory, Place::Game, Some(0x8000000));
        std::fs::write(d.join("playing-4005.crash"), serde_json::to_vec(&crash).unwrap()).unwrap();
        touch(&d.join("playing-4005.crash"), 9 * 60);
        let got = recover(&d, now, &|pid| pid == 4002, &|_| false);
        assert_eq!(got.len(), 3, "{got:?}");
        let killed = got.iter().find_map(|r| r.session.filter(|s| s.end == fmt::End::Killed && s.minutes > 1)).unwrap();
        assert_eq!((killed.minutes, killed.run, killed.crash), (25, figures, None));
        let short = got.iter().find_map(|r| r.session.filter(|s| s.end == fmt::End::Killed && s.minutes == 1));
        assert_eq!(short.map(|s| s.crash), Some(None), "the minute, stopped from outside");
        let crashed = got.iter().find_map(|r| r.session.filter(|s| s.end == fmt::End::Crashed)).unwrap();
        assert_eq!((crashed.minutes, crashed.crash), (1, Some(crash)));
        assert!(got.iter().all(|g| (g.game, g.cpu, g.homeport) == (r.game, r.cpu, r.homeport)));
        assert!(got.iter().all(|g| Report::parse(g.to_json().as_bytes()).is_ok()));
        // What was reported is gone; the others wait.
        let mut left: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["playing-4002.json", "playing-4002.start", "playing-4003.json", "playing-4003.start"]);
        assert!(recover(&d, now, &|pid| pid == 4002, &|_| false).is_empty(), "not twice");
        // Known to be over (its Homeport killed with the game, the game no
        // longer running): no wait for its figures to go quiet.
        let ended = recover(&d, now, &|pid| pid == 4002, &|pid| pid == 4003);
        assert_eq!(ended.len(), 1, "{ended:?}");
        session(4003, 30 * 60, 10);
        // Its Homeport's number taken by another program half a day on:
        // reported after all.
        let later = recover(&d, now + NUMBER_REUSED + 60, &|pid| pid == 4002, &|_| false);
        assert_eq!(later.len(), 2, "{later:?}");
        // A week on, its Homeport still there or not: gone, unsent.
        assert!(recover(&d, now + (KEEP_DAYS + 1) * 86400, &|_| true, &|_| false).is_empty());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(d);
    }

    /// Under two minutes is 0 ("under 2 min"); from two on never 0, to the
    /// nearest minute, then 5 (what the server takes).
    #[test]
    fn minutes_played_are_never_zero_once_sent() {
        let sent = |secs: u64| {
            let mut r = Report::example(Version(0, 4, 6), System::Windows, Cpu::Other, 16);
            r.session.as_mut().unwrap().minutes = played_minutes(secs);
            let r = Report::parse(r.to_json().as_bytes()).unwrap();
            r.session.unwrap().minutes
        };
        assert_eq!([120, 150, 179, 299, 7 * 60 + 40, 25 * 60, 5 * 3600].map(sent), [5, 5, 5, 5, 10, 25, 240]);
        assert_eq!([0, 5, 59, 60, 119].map(sent), [0, 0, 0, 1, 1]);
        // Short ones as they go: stopped before a first picture, crashed,
        // closed. (PLAYSTATS_DUMP=<folder>: written there, to try them on
        // a server.)
        let mut all = Vec::new();
        for (end, crash, picture) in [(fmt::End::Killed, None, None), (fmt::End::Crashed, Some(Crash::new(CrashKind::BadMemory, Place::Game, Some(0x8000000))), Some(3)), (fmt::End::Closed, None, Some(9))] {
            let mut r = report(Version(0, 4, 6).into(), Game::of(0x01008db008c2c000, 458752));
            r.session = Some(Session { minutes: played_minutes(40), mods: false, run: Run { first_picture_s: picture, ..Run::default() }, end, crash });
            let json = r.to_json();
            assert_eq!(Report::parse(json.as_bytes()).map(|p| p.session.unwrap().minutes), Ok(0), "{json}");
            all.push(json);
        }
        if let Some(d) = std::env::var_os("PLAYSTATS_DUMP") {
            std::fs::write(Path::new(&d).join("short.jsonl"), all.join("\n") + "\n").unwrap();
        }
    }

    /// Before a shortcut's game starts, what waits goes; once it plays, the
    /// rest stays for after it (none is lost).
    #[test]
    fn nothing_is_sent_while_a_game_from_here_plays() {
        let d = dir("playing");
        for _ in 0..3 {
            wait_in(&d, &json_report(), 50);
        }
        let posted = std::cell::Cell::new(0);
        let post = |_: &str| {
            posted.set(posted.get() + 1);
            // The game starts while the first one goes.
            GAME_ON.store(true, Ordering::SeqCst);
            Sent::Done
        };
        send_from(&d, 50, &mut |j| Some(unless_playing(j, &post)));
        assert_eq!((posted.get(), waiting(&d).len()), (1, 2));
        game_over();
        send_from(&d, 50, &mut |j| Some(unless_playing(j, &post)));
        game_over();
        assert_eq!((posted.get(), waiting(&d).len()), (2, 1), "one, then the game again");
        send_from(&d, 50, &mut |j| Some(unless_playing(j, &|_| Sent::Done)));
        assert!(waiting(&d).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn endings() {
        let noted = Crash::new(CrashKind::BadMemory, Place::Game, Some(0x8000000));
        assert_eq!(ending(End::Closed, Some(0), Some(noted)), (fmt::End::Closed, None), "an error the game got over");
        assert_eq!(ending(End::Stopped, None, None), (fmt::End::Killed, None));
        assert_eq!(ending(End::Crashed, None, Some(noted)).1, Some(noted));
        assert_eq!(ending(End::Crashed, Some(101), None).1.unwrap().kind, CrashKind::Homeport);
        assert_eq!(crate::errors::step_of("Build"), Step::Build);
        let said = "error: Not enough free space on drive D: to prepare this game: it needs about 40.2 GB (game files 14.8 GB, converted code about 9.0 GB, 2.0 GB to spare), and drive D: has 12.6 GB free. Free up 27.6 GB there.";
        assert_eq!(space_sizes(&format!("── Disk space ──\n{said}\n")), Some((41, 12)));
        let linux = "error: Not enough free space on /run/media/deck/My Card (has 2 GB) to prepare this game: it needs about 7.5 GB (game files 5.0 GB), and /run/media/deck/My Card (has 2 GB) has 0.9 GB free.";
        assert_eq!(space_sizes(linux), Some((8, 0)));
        assert_eq!(space_sizes("nothing"), None);
    }

    #[test]
    fn a_test_switch_sends_nothing() {
        // (The environment is this whole test program's: only looked at.)
        assert_eq!(testing(), std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("SWRC_")));
        assert!(address().starts_with("https://") || std::env::var_os("HOMEPORT_STATS_URL").is_some());
    }

    /// The whole way, on this computer only: Homeport's queue and curl, the
    /// real server, and something that answers as Discord does.
    #[test]
    fn end_to_end_with_a_local_server_and_a_stand_in_for_discord() {
        use std::io::Read;
        use std::net::TcpListener;
        let d = dir("e2e");
        std::fs::create_dir_all(&d).unwrap();
        let discord = TcpListener::bind("127.0.0.1:0").unwrap();
        let hook = d.join("webhook");
        std::fs::write(&hook, format!("http://127.0.0.1:{}/api/webhooks/1/secret-token\n", discord.local_addr().unwrap().port())).unwrap();
        let (tx, posts) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for (n, c) in discord.incoming().flatten().enumerate() {
                let mut c = c;
                let _ = c.set_read_timeout(Some(std::time::Duration::from_millis(500)));
                let (mut got, mut b) = (Vec::new(), [0u8; 4096]);
                while let Ok(k) = c.read(&mut b) {
                    got.extend_from_slice(&b[..k]);
                    if k == 0 {
                        break;
                    }
                }
                let _ = c.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                let _ = tx.send(format!("{n} {}", String::from_utf8_lossy(&got)));
            }
        });
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let data = d.join("server");
        let config = swrc_server::warmshare::Config {
            listen: format!("127.0.0.1:{port}").parse().unwrap(),
            data: data.clone(),
            min_uploaders: 2,
            behind_proxy: false,
            trusted_proxies: Vec::new(),
            limits: Default::default(),
            stats: Some(Some(hook)),
        };
        std::thread::spawn(move || swrc_server::warmshare::run(config));
        assert!((0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        }));
        let url = format!("http://127.0.0.1:{port}{}", fmt::PATH);
        let queue = d.join("queue");
        wait_in(&queue, &json_session(), 5);
        send_from(&queue, 5, &mut |j| Some(post(&url, j)));
        assert!(waiting(&queue).is_empty(), "taken");
        assert_eq!(post(&url, "{\"user\":\"zebedee\"}"), Sent::Done, "refused for good");
        assert_eq!(post(&url, &"x".repeat(5000)), Sent::Done);
        // The report reaches "Discord" as it comes, its new crash kind
        // marked, and nothing about the sender.
        let got = posts.recv_timeout(std::time::Duration::from_secs(40)).expect("a message");
        assert!(got.contains("Pok") && got.contains("8001234") && got.contains("new kind of crash") && got.contains("\"parse\":[]"), "{got}");
        assert!(got.contains("POST /api/webhooks/1/secret-token"), "{got}");
        assert!(!got.contains("zebedee"), "{got}");
        // Six in ten minutes from one address (three so far).
        let later: Vec<Sent> = (0..5).map(|_| post(&url, &json_report())).collect();
        assert_eq!(later.iter().filter(|s| **s == Sent::Done).count(), 3);
        // On the disk: the reports, no address and no token.
        std::thread::sleep(std::time::Duration::from_secs(8));
        let mut raw = String::new();
        for e in std::fs::read_dir(data.join("stats")).unwrap().flatten() {
            raw += &std::fs::read_to_string(e.path()).unwrap();
        }
        assert_eq!(raw.matches("\"v\":1").count(), 4, "{raw}");
        assert!(!raw.contains("127.0.0") && !raw.contains("secret-token") && !raw.contains("zebedee"), "{raw}");
        // Nobody there: kept for another time.
        assert_eq!(post("http://127.0.0.1:9/v1/stats", &json_report()), Sent::Later);
        let _ = std::fs::remove_dir_all(d);
    }
}
