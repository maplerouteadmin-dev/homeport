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
//! Not sent: sessions under two minutes that didn't crash, and anything
//! while a test switch (`SWRC_...` in the environment) is set.

use crate::runtimes::End;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use swrc_profiles::gamestats::{self as fmt, Cpu, Crash, CrashKind, Failure, Game, Place, Prepare, PrepareError, Report, Run, Session, Step, System, Version};

/// The question, as players see it.
pub const TITLE: &str = "Help make Homeport better?";
pub const QUESTION: &str = "If you say yes, Homeport sends us a short report after you play or prepare a game: which game, how smoothly it ran, whether it crashed, and what kind of computer you have. We only use it to improve performance and fix crashes, and it really helps us, since we can't test every computer ourselves.";
pub const NEVER: &str = "No names, no files, no saves, nothing you type.";
pub const LATER: &str = "You can change this at any time: Set up a game, or Menu > Game stats in full screen.";
pub const SEE: &str = "See exactly what is sent";
pub const YES: &str = "Yes, send stats";
pub const NO: &str = "No, don't send";
/// Over and under the example.
pub const EXAMPLE: &str = "An example with a made-up session and graphics card. After you play, this and nothing else is sent:";
pub const EXAMPLE_MORE: &str = "After preparing a game: the part above \"session\", how long it took, and if it failed, at which step and why. Numbers are rounded, and an unusual graphics card or game is only \"other\". Our server sees your internet address while it answers, as any website does, and doesn't store it.";
/// Beside the switch.
pub const SWITCH: &str = "Send game stats";
pub const SWITCH_MORE: &str = "Off unless you tick it. Sends how smoothly your games run and whether they crash, with the kind of computer you have. No names, no files, no saves, nothing you type. Unticking it deletes what wasn't sent yet.";

/// The question is shown at most this often for one `CONSENT`.
const TIMES: u64 = 2;
const MAX_A_DAY: u64 = 6;
const MAX_WAITING: usize = 20;
const KEEP_DAYS: u64 = 7;
/// A shorter session is only sent when it crashed.
const SHORTEST: u64 = 120;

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

fn sending() -> bool {
    !testing() && on()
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
        session: None,
        prepare: None,
    }
}

/// What the question shows: made as a real report is, its text spread over
/// lines.
pub fn example() -> String {
    let r = report(None, Game::OTHER);
    serde_json::to_string_pretty(&Report::example(r.homeport, r.system, r.cpu, r.memory_gb)).unwrap_or_default()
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
pub fn game_env() -> Vec<(String, String)> {
    if !sending() {
        return Vec::new();
    }
    let Some(file) = figures() else { return Vec::new() };
    let _ = file.parent().map(std::fs::create_dir_all);
    for old in [file.clone(), file.with_extension("crash")] {
        let _ = std::fs::remove_file(old);
    }
    vec![("SWRC_SESSION_STATS".to_owned(), file.display().to_string())]
}

/// How a session ended, from how its program did and what it noted itself.
fn ending(end: End, code: Option<i32>, noted: Option<Crash>) -> (fmt::End, Option<Crash>) {
    match end {
        End::Closed => (fmt::End::Closed, None),
        End::Stopped => (fmt::End::Killed, None),
        End::Crashed => {
            // 101: a Rust program's own error.
            let kind = if code == Some(101) { CrashKind::Homeport } else { CrashKind::Unknown };
            (fmt::End::Crashed, Some(noted.unwrap_or(Crash::new(kind, Place::Other, None))))
        }
    }
}

/// After a game: its report joins those waiting (`send_waiting` is next, on
/// a thread of its own). `version`: the Homeport version that played it.
pub fn after_play(folder: &Path, end: End, code: Option<i32>, version: &str, secs: u64) {
    if !sending() {
        return;
    }
    let Some(file) = figures() else { return };
    let read = |p: &Path| {
        let t = std::fs::read(p).unwrap_or_default();
        let _ = std::fs::remove_file(p);
        t
    };
    // Absent when an older version (kept for this game) played it.
    let run: Run = serde_json::from_slice(&read(&file)).unwrap_or_default();
    let (end, crash) = ending(end, code, serde_json::from_slice(&read(&file.with_extension("crash"))).ok());
    if secs >= SHORTEST || end == fmt::End::Crashed {
        let mut r = report(Version::of(version), game_of(folder));
        r.session = Some(Session { minutes: (secs / 60) as u32, mods: crate::mods::list(folder).iter().any(|m| m.on), run, end, crash });
        wait(&r);
    }
}

/// After a Prepare that ended by itself (not one the player stopped).
pub fn after_prepare(folder: &Path, secs: u64, failed: Option<(&str, crate::errors::Explanation)>) {
    if !sending() {
        return;
    }
    let mut r = report(None, game_of(folder));
    let failed = failed.map(|(step, why)| Failure { step: step_of(step), error: error_of(&why) });
    r.prepare = Some(Prepare { minutes: (secs / 60) as u32, ok: failed.is_none(), failed });
    std::thread::spawn(move || {
        wait(&r);
        send_waiting();
    });
}

fn step_of(title: &str) -> Step {
    match title {
        "Extract" => Step::Extract,
        "Recompile" => Step::Recompile,
        "Build" => Step::Build,
        "Console fonts" => Step::Fonts,
        "C compiler" => Step::Compiler,
        "Disk space" => Step::Space,
        "Shaders" => Step::Shaders,
        "Code modules" => Step::Modules,
        "Tidy up" => Step::TidyUp,
        _ => Step::Other,
    }
}

fn error_of(why: &crate::errors::Explanation) -> PrepareError {
    crate::errors::kind(why)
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

/// Sends what waits (at Homeport's start, and after a game).
pub fn send_waiting() {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = folder().filter(|_| sending()) {
        send_from(&d, day(), &mut |json| on().then(|| post(&address(), json)));
    }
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
        if old && e.path().extension().is_some_and(|x| x == "sending" || x == "crash" || x == "new" || x == "tmp") {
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
        if sent >= MAX_A_DAY {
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
                sent += 1;
                let _ = std::fs::write(&count, serde_json::json!([today, sent]).to_string());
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
    let mut c = Command::new("curl");
    c.args(["-q", "-s", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-w", "%{http_code}", "-A", "Homeport"])
        .args(["--connect-timeout", "3", "--max-time", "10", "-H", "Content-Type: application/json", "--data-binary", "@-", url])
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
    fn a_question_with_more_in_it_is_asked_again_of_those_who_said_yes() {
        let before = fmt::CONSENT - 1;
        let old_yes = json!({"answer": "yes", "agreed_to": before, "asked_for": before, "shown": 2});
        assert_eq!(answer_of(&old_yes), Answer { yes: false, due: true });
        assert_eq!(answer_of(&json!({"answer": "no", "agreed_to": 0, "asked_for": before, "shown": 1})), Answer::default());
        // Agreed to more, in a newer version than this one.
        assert!(answer_of(&json!({"answer": "yes", "agreed_to": fmt::CONSENT + 1})).yes);
        assert!(!answer_of(&json!({"answer": true})).yes);
    }

    fn json_report() -> String {
        Report::example(Version(0, 4, 3), System::Linux, Cpu::Other, 16).to_json()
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
        assert_eq!((game.name(), game.update()), ("Pokémon Shield", "1.3.2"));
        let mut r = report(Version::of("0.4.3 zebedee"), game);
        let (end, crash) = ending(End::Crashed, Some(101), None);
        r.session = Some(Session { minutes: 3, mods: crate::mods::list(&g).iter().any(|m| m.on), run: Run::default(), end, crash });
        let json = r.to_json();
        assert!(Report::parse(json.as_bytes()).is_ok(), "{json}");
        let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default().to_lowercase();
        let low = json.to_lowercase();
        assert!(!low.contains("zebedee") && !low.contains('\\') && !low.contains('/') && !low.contains('@'), "{json}");
        assert!(user.len() < 3 || user == "root" || !low.contains(&user), "{json}");
        // A game that isn't in the table: only that.
        std::fs::write(g.join("meta.json"), r#"{"title_id":"0100deadbeef0000","version":1}"#).unwrap();
        assert_eq!(game_of(&g), Game::OTHER);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn endings() {
        let noted = Crash::new(CrashKind::BadMemory, Place::Game, Some(0x8000000));
        assert_eq!(ending(End::Closed, Some(0), Some(noted)), (fmt::End::Closed, None), "an error the game got over");
        assert_eq!(ending(End::Stopped, None, None), (fmt::End::Killed, None));
        assert_eq!(ending(End::Crashed, None, Some(noted)).1, Some(noted));
        assert_eq!(ending(End::Crashed, Some(101), None).1.unwrap().kind, CrashKind::Homeport);
        assert_eq!(step_of("Build"), Step::Build);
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
        wait_in(&queue, &json_report(), 5);
        send_from(&queue, 5, &mut |j| Some(post(&url, j)));
        assert!(waiting(&queue).is_empty(), "taken");
        assert_eq!(post(&url, "{\"user\":\"zebedee\"}"), Sent::Done, "refused for good");
        assert_eq!(post(&url, &"x".repeat(5000)), Sent::Done);
        // The new crash kind reaches "Discord", and nothing about the sender.
        let got = posts.recv_timeout(std::time::Duration::from_secs(40)).expect("a message");
        assert!(got.contains("New kind of crash: Pok") && got.contains("8001234") && got.contains("\"parse\":[]"), "{got}");
        assert!(got.contains("POST /api/webhooks/1/secret-token"), "{got}");
        assert!(!got.contains("GeForce") && !got.contains("zebedee"), "{got}");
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
