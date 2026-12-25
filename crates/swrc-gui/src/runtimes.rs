//! Which `swrc` (the program that plays a game) each game uses.
//!
//! Normally that is the newest, the one beside Homeport. When Homeport
//! updates itself, the outgoing one is kept in `runtimes/` beside it
//! (`swrc-0.2.1.exe`, or `swrc-0.2.1` on Linux), so a game an update broke
//! can stay on the version that worked while everything else moves on.
//! Preparing a game always uses the newest.
//!
//! Each game's folder says what it uses, in `homeport_runtime.json`:
//!
//! ```json
//! { "use": "0.2.1", "worked": "0.2.1", "last": "0.3.0", "offer": "0.2.1" }
//! ```
//!
//! - `use`: the version the player chose; left out for the newest.
//! - `worked`: the version it last **ran well** with: a run of ten minutes
//!   or more that ended normally (exit code 0: the game or its window was
//!   closed) and whose log names no crash. Anything else (a short look, a
//!   program stopped from outside, a Switch profile restart on Windows,
//!   whose second half Homeport doesn't see) says nothing either way.
//! - `last`: the version it was last started with.
//! - `offer`: a question still open: the version to go back to after a
//!   crash ("newest": the way forward, when the kept one can't start the
//!   game). Nothing changes until the player says yes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::SystemTime;

use crate::games;
use crate::updater::newer;

/// Kept versions, newest first, that stay without a game needing them.
const KEEP: usize = 3;
/// How long a game has to run before it counts as working (seconds).
const WORKED_AFTER: u64 = 10 * 60;
/// Copies of a save, made before an older version opens it.
const SAVE_COPIES: usize = 2;

/// The first version whose `swrc` keeps a collection's saves in one place
/// when one of its games is started directly (start.rs). An older one
/// would offer an empty save in that game's own folder.
const START_WITH: &str = "0.4.1";

/// The first version that holds net::RUNNING while it plays.
const PLAY_LOCK: &str = "0.4.1";

const NAME: &str = "homeport_runtime.json";
const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// What a game's folder says about versions (the module's notes).
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    chosen: Option<String>,
    worked: Option<String>,
    last: Option<String>,
    /// Some(None): the newest.
    offer: Option<Option<String>>,
}

/// A version number that can be part of a file name.
fn plain(v: &str) -> bool {
    v.starts_with(|c: char| c.is_ascii_digit()) && v.len() < 40 && v.chars().all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))
}

impl State {
    /// None: there is a file, but it can't be read.
    fn read(folder: &Path) -> Option<State> {
        let text = match std::fs::read_to_string(folder.join(NAME)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(State::default()),
            Err(_) => return None,
        };
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let get = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|v| plain(v)).map(str::to_owned);
        let newest = v.get("offer").and_then(|x| x.as_str()) == Some("newest");
        let offer = if newest { Some(None) } else { get("offer").map(Some) };
        Some(State { chosen: get("use"), worked: get("worked"), last: get("last"), offer })
    }

    fn load(folder: &Path) -> State {
        State::read(folder).unwrap_or_default()
    }

    fn store(&self, folder: &Path) -> Result<(), String> {
        let mut v = serde_json::Map::new();
        let offer = self.offer.clone().map(|o| o.unwrap_or_else(|| "newest".into()));
        for (k, x) in [("use", &self.chosen), ("worked", &self.worked), ("last", &self.last), ("offer", &offer)] {
            if let Some(x) = x {
                v.insert(k.into(), x.clone().into());
            }
        }
        // Whole or not at all: a half-written file would forget the choice.
        let tmp = folder.join(format!("{NAME}.tmp"));
        std::fs::write(&tmp, serde_json::Value::Object(v).to_string())
            .and_then(|_| std::fs::rename(&tmp, folder.join(NAME)))
            .map_err(|e| format!("Couldn't note the version in the game's folder: {e}"))
    }
}

/// Homeport's folder of kept versions.
fn dir() -> Option<PathBuf> {
    crate::updater::install_dir().ok().map(|d| d.join("runtimes"))
}

fn file_in(dir: &Path, version: &str) -> PathBuf {
    dir.join(format!("swrc-{version}{EXE}"))
}

/// The versions kept in `dir`, newest first.
fn kept_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| Some(e.file_name().to_str()?.strip_prefix("swrc-")?.strip_suffix(EXE)?.to_owned()))
        .filter(|v| plain(v))
        .collect();
    v.sort_by(|a, b| newer(b, a).cmp(&newer(a, b)).then_with(|| b.cmp(a)));
    v
}

/// What `exe` prints; None when it fails or doesn't start.
fn output_of(exe: &Path, args: &[&str]) -> Option<String> {
    let mut c = Command::new(exe);
    c.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    let out = c.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The version `exe` says it is ("swrc 0.2.1"); None when it doesn't run.
/// Asked once for each file.
fn version_of(exe: &Path) -> Option<String> {
    type Known = std::collections::HashMap<PathBuf, (Option<SystemTime>, u64, String)>;
    static KNOWN: std::sync::Mutex<Option<Known>> = std::sync::Mutex::new(None);
    let m = std::fs::metadata(exe).ok()?;
    let (at, len) = (m.modified().ok(), m.len());
    let known = KNOWN.lock().unwrap().get_or_insert_default().get(exe).cloned();
    if let Some((_, _, v)) = known.filter(|k| (k.0, k.1) == (at, len)) {
        return Some(v);
    }
    let v = output_of(exe, &["--version"])?.split_whitespace().nth(1).filter(|v| plain(v))?.to_owned();
    KNOWN.lock().unwrap().get_or_insert_default().insert(exe.to_path_buf(), (at, len, v.clone()));
    Some(v)
}

/// The version beside Homeport.
fn newest() -> String {
    crate::cli_path().ok().and_then(|p| version_of(&p)).unwrap_or_else(|| crate::updater::VERSION.to_owned())
}

/// Copies `file` into `dir` as `version` (whole, or not at all). One kept
/// under this number from another build goes: `file` was the one in use.
fn keep_as(dir: &Path, file: &Path, version: &str) -> std::io::Result<()> {
    use crate::updater::sha256_of;
    let to = file_in(dir, version);
    if to.is_file() && sha256_of(&to).is_ok_and(|s| sha256_of(file).is_ok_and(|t| s == t)) {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{version}.part"));
    let copy = || {
        std::fs::copy(file, &part)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&part, &to)
    };
    let done = copy();
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// Keeps `file`, the `swrc` an update in `install` replaces. One that
/// doesn't run any more isn't worth keeping.
pub fn keep(install: &Path, file: &Path) -> std::io::Result<()> {
    match version_of(file) {
        Some(v) => keep_as(&install.join("runtimes"), file, &v),
        None => Ok(()),
    }
}

/// `keep` for one that isn't needed where it is: moved, so that it takes no
/// more room (with a full drive the copy failed, and everything the update
/// had set aside stayed there too).
pub fn keep_moved(install: &Path, file: &Path) -> std::io::Result<()> {
    let Some(v) = version_of(file) else { return Ok(()) };
    let dir = install.join("runtimes");
    let to = file_in(&dir, &v);
    if !to.exists() && std::fs::create_dir_all(&dir).and_then(|_| std::fs::rename(file, &to)).is_ok() {
        return Ok(());
    }
    keep_as(&dir, file, &v)
}

/// Removes old kept versions: all but the newest few, and never one a game
/// in `games` uses or last worked with. A game that can't be asked (its
/// drive isn't plugged in) may need any of them, so then all stay.
pub fn prune(install: &Path, games: &[PathBuf]) {
    let dir = install.join("runtimes");
    let mut needed = Vec::new();
    for g in games {
        let gone = !g.exists();
        if gone && g.parent().is_some_and(Path::exists) {
            continue; // deleted: its library is there, and it isn't
        }
        match State::read(g) {
            Some(s) if !gone => needed.extend([s.chosen, s.worked, s.offer.flatten()].into_iter().flatten()),
            _ => return,
        }
    }
    for v in kept_in(&dir).into_iter().skip(KEEP).filter(|v| !needed.contains(v)) {
        let _ = std::fs::remove_file(file_in(&dir, &v));
    }
}

/// A version to choose for a game (None: the newest), in words.
pub struct Choice {
    pub version: Option<String>,
    pub label: String,
    pub hint: String,
    /// In use now.
    pub now: bool,
}

/// What the game in `folder` can be played with.
pub fn choices(folder: &Path) -> Vec<Choice> {
    let kept = dir().map(|d| kept_in(&d)).unwrap_or_default();
    choices_of(&State::load(folder), &newest(), &kept)
}

fn choices_of(s: &State, newest: &str, kept: &[String]) -> Vec<Choice> {
    let mut v = vec![
        (None, format!("Always the newest ({newest})"), "It updates along with Homeport."),
        (Some(newest.to_owned()), format!("Stay on {newest}"), "Homeport's updates leave this game alone."),
    ];
    for k in kept.iter().filter(|k| *k != newest) {
        v.push((Some(k.clone()), format!("Use {k}"), "Kept from before an update."));
    }
    if let Some(c) = s.chosen.as_ref().filter(|c| !v.iter().any(|x| x.0.as_ref() == Some(c))) {
        v.push((Some(c.clone()), format!("{c}, not here any more"), "The game plays with the newest until you choose."));
    }
    v.into_iter()
        .map(|(version, label, hint)| Choice {
            now: version == s.chosen,
            hint: if version.is_some() && version == s.worked { format!("This game last worked with it. {hint}") } else { hint.to_owned() },
            version,
            label,
        })
        .collect()
}

/// The version the game in `folder` stays on, if not the newest.
pub fn stays_on(folder: &Path) -> Option<String> {
    State::load(folder).chosen
}

/// The player's choice; it also answers an open question.
pub fn choose(folder: &Path, version: Option<String>) -> Result<(), String> {
    State { chosen: version, offer: None, ..State::load(folder) }.store(folder)
}

/// "Not now": the question goes, until the next crash.
pub fn decline(folder: &Path) {
    let _ = State { offer: None, ..State::load(folder) }.store(folder);
}

/// A question for the player after a crash.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub folder: PathBuf,
    /// The version to use (None: the newest).
    pub to: Option<String>,
}

impl Offer {
    pub fn words(&self) -> String {
        let name = games::name(&self.folder);
        match &self.to {
            Some(v) => format!("{name} stopped early. This game last worked with {v}. Use that version for this game?"),
            None => format!(
                "{name} was prepared by a newer Homeport, and {} can't start it. Use the newest version for this game?",
                stays_on(&self.folder).unwrap_or_else(|| "the older one".into())
            ),
        }
    }

    pub fn yes(&self) -> String {
        self.to.as_ref().map_or_else(|| "Use the newest".into(), |v| format!("Use {v}"))
    }

    pub fn no(&self) -> &'static str {
        if self.to.is_some() { "Keep the newest" } else { "Not now" }
    }
}

/// The first question still open among `games` (a game started from Steam
/// or the desktop may have left one).
pub fn pending(games: &[String]) -> Option<Offer> {
    games.iter().map(PathBuf::from).find_map(|folder| {
        let to = State::load(&folder).offer?;
        let there = to.as_ref().is_none_or(|v| dir().is_some_and(|d| file_in(&d, v).is_file()));
        there.then_some(Offer { folder, to })
    })
}

/// The program and arguments that play a game this time.
pub struct Picked {
    pub exe: PathBuf,
    pub version: String,
    pub args: Vec<OsString>,
    pub env: Vec<(String, String)>,
    /// Something the player should know (it shows in the game, too).
    pub note: Option<String>,
    /// An older version than the one beside Homeport.
    older: bool,
}

impl Picked {
    /// Whether it says itself that it runs (net::RUNNING).
    pub fn holds_its_own(&self) -> bool {
        !newer(PLAY_LOCK, &self.version)
    }
}

/// Which version plays the game in `folder`, and `args` (games::play_args)
/// as it understands them. Both ways of starting a game come through here.
pub fn pick(folder: &Path, args: &[OsString]) -> Result<Picked, String> {
    let cli = crate::cli_path()?;
    let now = newest();
    let s = State::load(folder);
    let mut note = None;
    if let Some(v) = s.chosen.as_ref().filter(|v| **v != now) {
        let direct = crate::start::chosen_name(folder).filter(|_| crate::start::chosen(folder) != 0 && newer(START_WITH, v));
        let args = if direct.is_some() { &crate::start::menu_args(folder, args) } else { args };
        match dir().ok_or_else(String::new).and_then(|d| kept(&d, v, args)) {
            Ok((exe, args)) => {
                let note = direct.map(|name| format!("Homeport {v} can't start {name} directly: choose it in the collection's menu."));
                // The shader translator is beside Homeport, not beside it.
                let tool = cli.parent().and_then(translator).filter(|_| std::env::var_os("SWRC_XLATE").is_none());
                let told = note.clone().map(|n| ("SWRC_NOTICE".into(), n));
                let env = tool.map(|t| ("SWRC_XLATE".into(), t.display().to_string())).into_iter().chain(told).collect();
                return Ok(Picked { exe, older: newer(&now, v), version: v.clone(), args, env, note });
            }
            Err(why) => note = Some(format!("{why} This game is playing with the newest one, {now}.")),
        }
    }
    // An unanswered question is mentioned in the game: someone who only
    // plays from Steam doesn't see Homeport.
    let hint = note.clone().or_else(|| match &s.offer {
        Some(Some(v)) => Some(format!("This game last worked with {v}. Open Homeport to use that version for it.")),
        _ => None,
    });
    // Also the offer of 60 fps (sixty.rs), as a note when the game starts.
    let hint = hint.or_else(|| crate::sixty::asks(folder).then(crate::sixty::notice));
    let env = hint.map(|h| ("SWRC_NOTICE".to_owned(), h)).into_iter().collect();
    Ok(Picked { exe: cli, version: now, args: args.to_vec(), env, note, older: false })
}

/// Kept version `v` and the arguments for it, or why it can't play.
fn kept(dir: &Path, v: &str, args: &[OsString]) -> Result<(PathBuf, Vec<OsString>), String> {
    let exe = file_in(dir, v);
    let gone = || format!("Homeport {v} isn't here any more.");
    if !exe.is_file() {
        return Err(gone());
    }
    let help = output_of(&exe, &["run", "--help"]).ok_or_else(gone)?;
    let args = fit(args, &help).ok_or_else(|| format!("Homeport {v} is too old to play this game."))?;
    Ok((exe, args))
}

/// `args` without the options this `swrc` doesn't list in its help (it
/// would refuse to start). None when it lacks one that can't be left out.
fn fit(args: &[OsString], help: &str) -> Option<Vec<OsString>> {
    let known: Vec<&str> = help
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            // "-h, --help" or "--module <MODULE>"
            let l = if l.starts_with('-') && !l.starts_with("--") { l.split_once(", ")?.1 } else { l };
            l.starts_with("--").then(|| l.split([' ', '=']).next().unwrap_or(l))
        })
        .collect();
    let mut out = Vec::new();
    let mut take = true;
    for a in args {
        if let Some(o) = a.to_str().filter(|a| a.starts_with("--")) {
            take = known.contains(&o);
            // Without these it would play something else, or another save.
            if !take && ["--module", "--romfs", "--saves"].contains(&o) {
                return None;
            }
        }
        if take {
            out.push(a.clone());
        }
    }
    Some(out)
}

/// The shader translator the `swrc` in `dir` uses (it looks there itself).
pub(crate) fn translator(dir: &Path) -> Option<PathBuf> {
    let names = [if cfg!(windows) { "swrc_xlate.exe" } else { "swrc_xlate" }, "swrc_xlate.dll"];
    let places = [dir.to_path_buf(), dir.join("xlate"), dir.join("../xlate"), dir.join("../../xlate")];
    places.iter().flat_map(|d| names.map(|n| d.join(n))).find(|p| p.is_file())
}

/// Just before the game starts: notes the version, and copies the saves
/// before one older than they were last played with opens them.
pub fn starting(folder: &Path, p: &Picked) {
    let mut s = State::load(folder);
    if s.last.as_ref().map_or(p.older, |l| newer(l, &p.version)) {
        copy_saves(folder, &p.version);
    }
    if s.last.as_ref() != Some(&p.version) {
        s.last = Some(p.version.clone());
        let _ = s.store(folder);
    }
}

/// Copies every save to save_backups/before_<version>_<save>_<time>.
fn copy_saves(folder: &Path, version: &str) {
    fn any_file(p: &Path) -> bool {
        std::fs::read_dir(p).into_iter().flatten().flatten().any(|e| e.path().is_file() || any_file(&e.path()))
    }
    let root = folder.join("save_backups");
    for slot in games::Slots::load(folder).slots {
        let from = folder.join(&slot.dir);
        if !any_file(&from) {
            continue;
        }
        let save = slot.dir.replace(['/', '\\'], "_");
        let to = root.join(format!("before_{version}_{save}_{}", games::now_secs()));
        if crate::sync::copy_dir(&from, &to).is_err() {
            let _ = std::fs::remove_dir_all(&to);
            continue;
        }
        // Its older copies go.
        let mut copies: Vec<(u64, PathBuf)> = std::fs::read_dir(&root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let (version, time) = name.strip_prefix("before_")?.split_once(&format!("_{save}_"))?;
                // Not a copy sync made ("before_sync_Main_save_..."): those
                // aren't of an older version, and stay.
                if version.contains('_') || !version.starts_with(|c: char| c.is_ascii_digit()) {
                    return None;
                }
                Some((time.parse().ok()?, e.path()))
            })
            .collect();
        copies.sort();
        for (_, p) in copies.iter().rev().skip(SAVE_COPIES) {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

/// How a game's program ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum End {
    /// Closed normally.
    Closed,
    Crashed,
    /// Stopped from outside (Steam's Stop, signing out).
    Stopped,
}

impl From<ExitStatus> for End {
    fn from(s: ExitStatus) -> End {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = s.signal() {
                let crash = [libc::SIGSEGV, libc::SIGABRT, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGTRAP, libc::SIGSYS];
                return if crash.contains(&sig) { End::Crashed } else { End::Stopped };
            }
        }
        match s.code().map(|c| c as u32) {
            Some(0) => End::Closed,
            // Windows: Ctrl+C, or the session ending.
            Some(0xC000_013A | 0x4001_0004) if cfg!(windows) => End::Stopped,
            _ => End::Crashed,
        }
    }
}

/// Whether a run counts as the game working (the module's notes).
fn ran_well(enough: u64, secs: u64, end: End, log: &str) -> bool {
    let crash = ["host crash", "host stack overflow", "panicked at", "program stopped:", "no recompiled function"];
    let restarted = cfg!(windows) && log.contains("Switch profile: starting again");
    end == End::Closed && secs >= enough && !restarted && !crash.iter().any(|c| log.contains(c))
}

/// After the game: notes whether it ran well. After a crash, the question
/// to ask the player, if an answer would help.
pub fn finished(folder: &Path, version: &str, secs: u64, end: End, log: &str) -> Option<Offer> {
    // HOMEPORT_WORKED_AFTER=<seconds>: for tests.
    let enough = std::env::var("HOMEPORT_WORKED_AFTER").ok().and_then(|v| v.parse().ok()).unwrap_or(WORKED_AFTER);
    finished_with(&dir()?, folder, version, &newest(), ran_well(enough, secs, end, log), end, log)
}

fn finished_with(kept: &Path, folder: &Path, version: &str, newest: &str, well: bool, end: End, log: &str) -> Option<Offer> {
    let before = State::load(folder);
    let mut s = before.clone();
    if well {
        s.worked = Some(version.to_owned());
        s.offer = None;
    } else if end == End::Crashed {
        s.offer = if version != newest && log.contains("module ABI") {
            // Its code was made for another generation of swrc.
            Some(None)
        } else {
            s.worked.clone().filter(|w| newer(version, w) && file_in(kept, w).is_file()).map(Some)
        };
    }
    if s != before {
        let _ = s.store(folder);
    }
    if end != End::Crashed {
        return None;
    }
    s.offer.map(|to| Offer { folder: folder.to_path_buf(), to })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("hp_runtimes_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
        fn game(&self, name: &str, s: State) -> PathBuf {
            let g = self.0.join("library").join(name);
            std::fs::create_dir_all(&g).unwrap();
            s.store(&g).unwrap();
            g
        }
        fn kept(&self, versions: &[&str]) -> PathBuf {
            let d = self.0.join("runtimes");
            std::fs::create_dir_all(&d).unwrap();
            versions.iter().for_each(|v| std::fs::write(file_in(&d, v), v).unwrap());
            d
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn v(s: &str) -> Option<String> {
        Some(s.to_owned())
    }

    #[test]
    fn state_round_trip_and_bad_files() {
        let t = Tmp::new("state");
        for offer in [None, Some(None), Some(v("0.2.1"))] {
            let s = State { chosen: v("0.2.1"), worked: v("0.2.0"), last: v("0.3.0"), offer };
            assert_eq!(State::load(&t.game("a", s.clone())), s);
        }
        let g = t.game("b", State::default());
        // Only plain version numbers: one becomes a file name.
        std::fs::write(g.join(NAME), r#"{"use":"../../evil","worked":"0.2.1/x","offer":""}"#).unwrap();
        assert_eq!(State::load(&g), State::default());
        std::fs::write(g.join(NAME), "{half").unwrap();
        assert_eq!(State::read(&g), None);
    }

    #[test]
    fn keeps_whole_copies() {
        let t = Tmp::new("keep");
        let (dir, exe) = (t.0.join("runtimes"), t.0.join("swrc"));
        std::fs::write(&exe, b"one").unwrap();
        keep_as(&dir, &exe, "0.2.1").unwrap();
        // The same number, another build: the one that was in use stays.
        std::fs::write(&exe, b"two").unwrap();
        keep_as(&dir, &exe, "0.2.1").unwrap();
        assert_eq!(std::fs::read(file_in(&dir, "0.2.1")).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(file_in(&dir, "0.2.1")).unwrap().permissions().mode() & 0o777, 0o755);
        }
        // Nowhere to write: an error, and nothing half made.
        let blocked = t.0.join("blocked");
        std::fs::write(&blocked, b"a file").unwrap();
        assert!(keep_as(&blocked, &exe, "0.2.1").is_err());
        // Not a program: not kept, and no reason to stop an update.
        keep(&t.0.join("x"), &exe).unwrap();
        assert!(!t.0.join("x").exists());
    }

    #[test]
    fn prunes_only_what_nobody_needs() {
        let t = Tmp::new("prune");
        let all = ["0.10.0", "0.9.0", "0.3.0", "0.2.1", "0.2.0", "0.1.0"];
        let dir = t.kept(&all);
        std::fs::write(dir.join("notes.txt"), b"not ours").unwrap();
        assert_eq!(kept_in(&dir), all);
        let pinned = t.game("pinned", State { chosen: v("0.1.0"), ..Default::default() });
        let worked = t.game("worked", State { worked: v("0.2.1"), ..Default::default() });
        // A drive that isn't there: nobody knows what its games need.
        let away = t.0.join("no drive").join("game");
        prune(&t.0, &[pinned.clone(), away]);
        assert_eq!(kept_in(&dir), all);
        // Nor a game whose note can't be read.
        let broken = t.game("broken", State::default());
        std::fs::write(broken.join(NAME), "{").unwrap();
        prune(&t.0, &[pinned.clone(), broken]);
        assert_eq!(kept_in(&dir), all);
        // A game deleted from its library needs nothing.
        let deleted = t.0.join("library").join("deleted");
        prune(&t.0, &[pinned, worked, deleted]);
        assert_eq!(kept_in(&dir), ["0.10.0", "0.9.0", "0.3.0", "0.2.1", "0.1.0"]);
        assert!(dir.join("notes.txt").is_file());
    }

    #[test]
    fn choices_in_words() {
        let kept = ["0.3.0".to_owned(), "0.2.1".to_owned()];
        let labels = |s: &State| choices_of(s, "0.3.0", &kept).into_iter().map(|c| (c.label, c.now)).collect::<Vec<_>>();
        let t = |l: &str, now| (l.to_owned(), now);
        assert_eq!(labels(&State::default()), [t("Always the newest (0.3.0)", true), t("Stay on 0.3.0", false), t("Use 0.2.1", false)]);
        let gone = State { chosen: v("0.1.0"), ..Default::default() };
        assert_eq!(labels(&gone).last().unwrap(), &t("0.1.0, not here any more", true));
        let worked = State { chosen: v("0.2.1"), worked: v("0.2.1"), ..Default::default() };
        let c = choices_of(&worked, "0.3.0", &kept);
        assert!(c[2].now && c[2].hint.starts_with("This game last worked with it."));
    }

    #[test]
    fn older_versions_get_only_what_they_know() {
        let args = "run --lenient --module g/game.dll --title Game --choose-save --saves g/save --new-thing x --log l.txt";
        let args: Vec<OsString> = args.split(' ').map(Into::into).collect();
        let help = "Usage: swrc.exe run [OPTIONS] --module <MODULE>\n\nOptions:\n      --module <MODULE>\n          The --title of it\n      \
                    --lenient  Log\n      --saves <SAVES>\n  -h, --help  Print\n      --log <FILE>\n";
        assert_eq!(fit(&args, help).unwrap().join(" ".as_ref()), "run --lenient --module g/game.dll --saves g/save --log l.txt");
        // Never without the save: it would play another one.
        assert_eq!(fit(&args, &help.replace("--saves", "--other")), None);
    }

    #[test]
    fn missing_versions_say_so() {
        let t = Tmp::new("missing");
        let dir = t.kept(&["0.2.1"]);
        assert!(kept(&dir, "0.2.0", &[]).unwrap_err().contains("0.2.0 isn't here"));
        // There, but not a program that runs.
        assert!(kept(&dir, "0.2.1", &[]).is_err());
    }

    #[test]
    fn what_counts_as_working() {
        let well = |secs, end, log: &str| ran_well(WORKED_AFTER, secs, end, log);
        assert!(well(600, End::Closed, "swrc 0.2.1\nswrc: program exited with code 0\n"));
        assert!(!well(599, End::Closed, ""));
        assert!(!well(600, End::Crashed, ""));
        assert!(!well(600, End::Stopped, ""));
        assert!(!well(600, End::Closed, "thread 'x' panicked at y"));
        assert_eq!(well(600, End::Closed, "swrc: Switch profile: starting again"), !cfg!(windows));
    }

    #[cfg(unix)]
    #[test]
    fn signals_from_outside_are_no_crash() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(End::from(ExitStatus::from_raw(libc::SIGTERM)), End::Stopped);
        assert_eq!(End::from(ExitStatus::from_raw(libc::SIGSEGV)), End::Crashed);
        assert_eq!(End::from(ExitStatus::from_raw(0)), End::Closed);
        assert_eq!(End::from(ExitStatus::from_raw(101 << 8)), End::Crashed);
    }

    #[test]
    fn offers_the_last_good_version_after_a_crash() {
        let t = Tmp::new("offer");
        let dir = t.kept(&["0.2.1", "0.1.0"]);
        let g = t.game("game", State::default());
        let ran = |version: &str, well, end, log: &str| finished_with(&dir, &g, version, "0.3.0", well, end, log).map(|o| o.to);
        // Never worked anywhere: nothing to go back to.
        assert_eq!(ran("0.3.0", false, End::Crashed, ""), None);
        assert_eq!(ran("0.2.1", true, End::Closed, ""), None);
        assert_eq!(State::load(&g).worked, v("0.2.1"));
        // A short or stopped run on the new one neither counts nor asks.
        assert_eq!(ran("0.3.0", false, End::Closed, ""), None);
        assert_eq!(ran("0.3.0", false, End::Stopped, ""), None);
        assert_eq!(State::load(&g).worked, v("0.2.1"));
        // A crash asks, and changes nothing by itself.
        assert_eq!(ran("0.3.0", false, End::Crashed, ""), Some(v("0.2.1")));
        assert_eq!((State::load(&g).chosen, State::load(&g).offer), (None, Some(v("0.2.1"))));
        // "Keep the newest": asked again only after another crash.
        decline(&g);
        assert_eq!(State::load(&g).offer, None);
        assert_eq!(ran("0.3.0", false, End::Crashed, ""), Some(v("0.2.1")));
        // Yes: it stays there, and a crash there has no older one to offer.
        choose(&g, v("0.2.1")).unwrap();
        assert_eq!((stays_on(&g), State::load(&g).offer), (v("0.2.1"), None));
        assert_eq!(ran("0.2.1", false, End::Crashed, ""), None);
        // Prepared again for a newer swrc: the way on is the newest.
        assert_eq!(ran("0.2.1", false, End::Crashed, "error: module ABI mismatch: module ABI 2, runtime ABI 1"), Some(None));
        // Working on the newest settles it.
        choose(&g, None).unwrap();
        ran("0.3.0", true, End::Closed, "");
        assert_eq!(State::load(&g).worked, v("0.3.0"));
        assert_eq!(ran("0.3.0", false, End::Crashed, ""), None);
        // Worked with one that isn't kept: no empty promises.
        let h = t.game("other", State { worked: v("0.2.0"), ..Default::default() });
        assert_eq!(finished_with(&dir, &h, "0.3.0", "0.3.0", false, End::Crashed, ""), None);
    }

    #[test]
    fn going_back_copies_the_saves() {
        let t = Tmp::new("saves");
        let g = t.game("game", State { last: v("0.3.0"), ..Default::default() });
        std::fs::create_dir_all(g.join("save/x")).unwrap();
        std::fs::write(g.join("save/x/main"), b"newer").unwrap();
        let copies = || {
            let all = std::fs::read_dir(g.join("save_backups")).into_iter().flatten().flatten();
            let mut v: Vec<String> = all.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        let start = |version: &str| {
            starting(&g, &Picked { exe: PathBuf::new(), version: version.into(), args: vec![], env: vec![], note: None, older: true });
        };
        start("0.3.1");
        assert!(copies().is_empty());
        start("0.2.1");
        assert_eq!(std::fs::read(g.join("save_backups").join(&copies()[0]).join("x/main")).unwrap(), b"newer");
        // Not at every start.
        start("0.2.1");
        assert_eq!(copies().len(), 1);
        // Two copies a save; other backups are left alone.
        for old in ["before_0.1.0_save_5", "before_0.1.0_save_6", "before_0.1.0_saves_2_7", "auto_save_5"] {
            std::fs::create_dir_all(g.join("save_backups").join(old)).unwrap();
        }
        copy_saves(&g, "0.1.5");
        let names = copies();
        for (name, there) in [("auto_save_5", true), ("before_0.1.0_saves_2_7", true), ("before_0.1.0_save_5", false), ("before_0.1.0_save_6", false)] {
            assert_eq!(names.iter().any(|n| n == name), there, "{name} in {names:?}");
        }
    }
}
