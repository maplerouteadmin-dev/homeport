//! A game's work after it closes, done however it closed: its play stats,
//! the shader keys it built (shared when that's on), its save into the sync
//! folder and a sync with the linked computers.
//!
//! Steam's Exit game ends `--launch` together with the game (SIGTERM, then
//! SIGKILL a moment later, to every process under its reaper), most often
//! before that work ran; a crash, Homeport killed, or the power going do
//! the same. So:
//! - a game's start leaves a marker in the settings folder's `afterplay/`
//!   (`begin`), and starts a small watcher outside the game's process tree
//!   (`--after-play MARKER`; on Linux through systemd, which Steam's reaper
//!   doesn't reach; on Windows detached, its parent gone at once, so
//!   neither Steam's job nor `taskkill /T` takes it along);
//! - after the game, Homeport hands the work to the watcher if it runs
//!   (`Pending::hand_over`), else does it itself and removes the marker
//!   (`Pending::done`);
//! - the watcher waits until the Homeport that started the game has ended
//!   or handed over, and the game itself has ended; then it does the work
//!   (`finish`) and removes the marker;
//! - a marker nobody finished (no watcher could start, the computer went
//!   off) is taken up by the next Homeport to start: its window, a
//!   `--launch`, or the sync helper (`finish_left`).
//!
//! What is sent keeps its own rules: stats only with the player's yes and
//! at most so often (gamestats.rs), keys only with sharing on and once per
//! `warmshare::UPLOAD_EVERY` (warmshare.rs). The saves: a session nobody saw
//! end is recorded by `net::settle` from the save files themselves.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// A marker left this long is dropped unfinished (the stats of its
/// session would be gone by then too).
const KEEP_SECS: u64 = 7 * 86400;
/// A claim (`.working`) whose Homeport stopped part way is taken again
/// after this.
const STALE_CLAIM_SECS: u64 = 3600;
/// The longest a watcher waits for its game (one left asleep for days is
/// then finished by the next Homeport to start).
const WATCH_SECS: u64 = 3 * 86400;

/// Where the markers are.
pub fn dir() -> Option<PathBuf> {
    Some(crate::settings_path()?.with_file_name("afterplay"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// A game being played, or whose after-play work is still to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Marker {
    pub folder: PathBuf,
    /// The Homeport that started it.
    pub pid: u32,
    /// When (seconds since 1970).
    pub started: u64,
    /// That Homeport is done with the game and its saves: the rest is the
    /// watcher's.
    pub handed: bool,
}

impl Marker {
    fn to_json(&self) -> String {
        serde_json::json!({ "folder": self.folder.to_string_lossy(), "pid": self.pid, "started": self.started, "handed": self.handed }).to_string()
    }

    fn parse(b: &[u8]) -> Option<Marker> {
        let v: serde_json::Value = serde_json::from_slice(b).ok()?;
        Some(Marker {
            folder: PathBuf::from(v.get("folder")?.as_str()?),
            pid: u32::try_from(v.get("pid")?.as_u64()?).ok()?,
            started: v.get("started")?.as_u64()?,
            handed: v.get("handed").and_then(|h| h.as_bool()).unwrap_or(false),
        })
    }

    fn read(p: &Path) -> Option<Marker> {
        Marker::parse(&std::fs::read(p).ok()?)
    }
}

/// The watcher's file beside marker `p` (its process number in it).
fn watcher_file(p: &Path) -> PathBuf {
    p.with_extension("watcher")
}

fn watcher_of(p: &Path) -> Option<u32> {
    std::fs::read_to_string(watcher_file(p)).ok()?.trim().parse().ok()
}

/// The marker of a game started from this process.
pub struct Pending {
    path: PathBuf,
}

/// Before a game starts from this process: its marker, and its watcher
/// (started on a thread of its own: the game doesn't wait for it).
pub fn begin(folder: &Path) -> Option<Pending> {
    let p = begin_in(&dir()?, folder, std::process::id(), now_secs())?;
    let marker = p.path.clone();
    std::thread::spawn(move || spawn_watcher(&marker));
    Some(p)
}

fn begin_in(dir: &Path, folder: &Path, pid: u32, now: u64) -> Option<Pending> {
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("{pid}-{now}.json"));
    let m = Marker { folder: folder.to_path_buf(), pid, started: now, handed: false };
    swrc_profiles::write_atomic(&path, m.to_json().as_bytes()).ok()?;
    Some(Pending { path })
}

impl Pending {
    /// The watcher runs.
    fn watched(&self, alive: &dyn Fn(u32) -> bool) -> bool {
        watcher_of(&self.path).is_some_and(|w| w != std::process::id() && alive(w))
    }

    /// The game has ended and its session is recorded here: the rest goes
    /// to the watcher, if it runs (true). Else it's this process's to do.
    pub fn hand_over(&self) -> bool {
        self.hand_over_if(&crate::gamestats::process_alive)
    }

    fn hand_over_if(&self, alive: &dyn Fn(u32) -> bool) -> bool {
        if !self.watched(alive) {
            return false;
        }
        let Some(mut m) = Marker::read(&self.path) else { return false };
        m.handed = true;
        swrc_profiles::write_atomic(&self.path, m.to_json().as_bytes()).is_ok()
    }

    /// Done here: the marker goes (and with it the watcher).
    pub fn done(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What a watcher does next.
#[derive(Debug, PartialEq)]
enum Step {
    /// The game, or the Homeport that started it, is still at it.
    Wait,
    /// Nothing more to do here (done, or taken by another).
    Gone,
    /// The work is due: the marker is claimed (renamed to this).
    Go(PathBuf, Marker),
}

/// The watcher's look at marker `p`. `held`: whether the game in a folder
/// still runs.
fn step(p: &Path, alive: &dyn Fn(u32) -> bool, held: &dyn Fn(&Path) -> bool) -> Step {
    let Some(m) = Marker::read(p) else {
        // Gone, or being written over this moment (write_atomic renames).
        return if p.exists() { Step::Wait } else { Step::Gone };
    };
    if (!m.handed && alive(m.pid)) || held(&m.folder) {
        return Step::Wait;
    }
    match claim(p) {
        Some(c) => Step::Go(c, m),
        None => Step::Gone,
    }
}

/// Claimed by its new name: no other Homeport does the same work too.
fn claim(p: &Path) -> Option<PathBuf> {
    let c = p.with_extension("working");
    std::fs::rename(p, &c).ok().map(|_| c)
}

/// Markers in `dir` whose work nobody does, claimed (`me`: this process;
/// `alive`: whether a process runs; `held`: whether a folder's game runs).
/// `skip`: the folder about to be played here, whose game isn't waited for.
fn take_left_in(dir: &Path, me: u32, now: u64, skip: Option<&Path>, alive: &dyn Fn(u32) -> bool, held: &dyn Fn(&Path) -> bool) -> Vec<(PathBuf, Marker)> {
    let age = |p: &Path| {
        let t = std::fs::metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        now.saturating_sub(t.map_or(0, |d| d.as_secs()))
    };
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    names.sort();
    // Claims a Homeport left part way: again.
    for p in &names {
        if p.extension().is_some_and(|x| x == "working") && age(p) > STALE_CLAIM_SECS {
            let _ = std::fs::rename(p, p.with_extension("json"));
        }
    }
    let mut taken = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("json") => {}
            // A watcher's file whose marker is gone (the watcher killed).
            Some("watcher") if !p.with_extension("json").exists() && !p.with_extension("working").exists() => {
                if watcher_of(&p).is_none_or(|w| !alive(w)) {
                    let _ = std::fs::remove_file(&p);
                }
                continue;
            }
            _ => continue,
        }
        let Some(m) = Marker::read(&p) else {
            // Not one of ours to read: a day on, gone.
            if age(&p) > 86400 {
                let _ = std::fs::remove_file(&p);
            }
            continue;
        };
        if now.saturating_sub(m.started) > KEEP_SECS && age(&p) > KEEP_SECS {
            let _ = std::fs::remove_file(&p);
            let _ = std::fs::remove_file(watcher_file(&p));
            continue;
        }
        if m.pid == me {
            continue;
        }
        // Its watcher sees to it.
        if watcher_of(&p).is_some_and(|w| w != me && alive(w)) {
            continue;
        }
        let here = skip.is_some_and(|s| same_folder(s, &m.folder));
        if !here && ((!m.handed && alive(m.pid)) || held(&m.folder)) {
            continue;
        }
        if let Some(c) = claim(&p) {
            taken.push((c, m));
        }
    }
    taken
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().is_some_and(|x| std::fs::canonicalize(b).ok().is_some_and(|y| x == y))
}

/// Whether the game in `folder` runs (by any Homeport, or by itself).
fn game_held(folder: &Path) -> bool {
    crate::net::not_running(folder).is_err()
}

/// The work after a game: its session recorded if nobody did (settle), its
/// save into the sync folder, the stats, the shader keys, and (`net`) a sync
/// with the linked computers.
fn finish(m: &Marker, net: bool) {
    let f = &m.folder;
    if f.is_dir() {
        crate::net::settle(f);
        if let Some(root) = crate::sync::folder() {
            let current = crate::games::Slots::load(f).current;
            if let Err(e) = crate::sync::push(f, &root, &current) {
                eprintln!("[afterplay] save sync: {e}");
            }
        }
    }
    crate::gamestats::send_waiting_ended(&[m.pid]);
    if f.is_dir() {
        crate::warmshare::after_play(f);
    }
    if net {
        crate::net::sync_now();
    }
}

/// The markers left by Homeports that ended before their work did:
/// finished now (claimed first, so no other Homeport does the same).
/// `skip`: a game about to be played from here, whose own end will do its
/// sends (only its stats go now). `net`: a sync with the linked computers
/// after. Returns how many were finished.
pub fn finish_left(skip: Option<&Path>, net: bool) -> usize {
    let Some(d) = dir() else { return 0 };
    let taken = take_left_in(&d, std::process::id(), now_secs(), skip, &crate::gamestats::process_alive, &game_held);
    // The stats first: small, and a game may be about to start.
    if !taken.is_empty() {
        let pids: Vec<u32> = taken.iter().map(|(_, m)| m.pid).collect();
        crate::gamestats::send_waiting_ended(&pids);
    }
    let mut n = 0;
    for (claimed, m) in &taken {
        if !skip.is_some_and(|s| same_folder(s, &m.folder)) {
            finish(m, false);
            n += 1;
        }
        let _ = std::fs::remove_file(claimed);
        let _ = std::fs::remove_file(watcher_file(claimed));
    }
    if net && n > 0 {
        crate::net::sync_now();
    }
    n
}

/// `swrc-gui --after-play MARKER`: the watcher. Returns the exit code.
pub fn watch(marker: &Path) -> i32 {
    let me = std::process::id();
    if !marker.is_file() {
        return 0;
    }
    let _ = std::fs::write(watcher_file(marker), me.to_string());
    let began = std::time::Instant::now();
    loop {
        match step(marker, &crate::gamestats::process_alive, &game_held) {
            Step::Wait if began.elapsed() < Duration::from_secs(WATCH_SECS) => std::thread::sleep(Duration::from_secs(1)),
            Step::Wait | Step::Gone => break,
            Step::Go(claimed, m) => {
                finish(&m, true);
                let _ = std::fs::remove_file(&claimed);
                break;
            }
        }
    }
    if watcher_of(marker) == Some(me) {
        let _ = std::fs::remove_file(watcher_file(marker));
    }
    0
}

/// `swrc-gui --after-play-start MARKER`: starts the watcher and ends at
/// once, so the watcher's parent is gone (outside the game's process tree).
pub fn start_middle(marker: &Path) -> i32 {
    match spawn_detached(&["--after-play".as_ref(), marker.as_os_str()]) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[afterplay] the watcher didn't start: {e}");
            1
        }
    }
}

/// Environment the watcher needs when systemd starts it (it gets systemd's
/// own, not this process's): where the settings are, and test switches.
#[cfg(unix)]
fn passed_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| k.starts_with("SWRC_") || k.starts_with("HOMEPORT_") || matches!(k.as_str(), "XDG_CONFIG_HOME" | "XDG_DATA_HOME" | "HOME"))
        .collect()
}

/// Starts the watcher for `marker` outside this process's tree.
fn spawn_watcher(marker: &Path) {
    #[cfg(unix)]
    {
        // As the user's systemd's own: Steam's reaper ends every process
        // under a game when it's exited, wherever it was moved to.
        if std::env::var_os("HOMEPORT_AFTERPLAY_NO_SYSTEMD").is_none()
            && let Ok(exe) = std::env::current_exe()
        {
            let mut c = std::process::Command::new("systemd-run");
            c.args(["--user", "--quiet", "--collect", "--no-block"]);
            for (k, v) in passed_env() {
                c.arg(format!("--setenv={k}={v}"));
            }
            c.arg("--").arg(&exe).arg("--after-play").arg(marker);
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            if c.status().is_ok_and(|s| s.success()) {
                return;
            }
        }
    }
    if let Err(e) = spawn_detached(&["--after-play-start".as_ref(), marker.as_os_str()]).map(|_| ()) {
        eprintln!("[afterplay] the watcher didn't start: {e}");
    }
}

/// Starts this program with `args`, on its own: no console or window, its
/// own session (Linux) or outside this process's job where allowed
/// (Windows), and not waited for.
fn spawn_detached(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut c = std::process::Command::new(&exe);
    c.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = c.spawn().map_err(|e| e.to_string())?;
        // (The middle one ends at once: not left a zombie.)
        std::thread::spawn(move || child.wait());
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED: u32 = 0x0000_0008;
        const BREAKAWAY: u32 = 0x0100_0000;
        c.creation_flags(NO_WINDOW | DETACHED | BREAKAWAY);
        match c.spawn() {
            Ok(_) => Ok(()),
            // A job that allows no breakaway: detached all the same (out of
            // `taskkill /T`'s reach once its parent is gone).
            Err(_) => {
                c.creation_flags(NO_WINDOW | DETACHED);
                c.spawn().map(|_| ()).map_err(|e| e.to_string())
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        c.spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-gui-afterplay-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn a_marker_reads_back_as_written() {
        let m = Marker { folder: PathBuf::from("/games/Zelda BotW"), pid: 4242, started: 1_800_000_000, handed: true };
        assert_eq!(Marker::parse(m.to_json().as_bytes()), Some(m));
        assert_eq!(Marker::parse(b"{\"folder\":\"x\"}"), None);
        // Written before `handed` existed: not handed.
        assert!(!Marker::parse(br#"{"folder":"x","pid":1,"started":2}"#).unwrap().handed);
    }

    /// The watcher waits for the Homeport that started the game (unless it
    /// handed over) and for the game; then claims the marker, once.
    #[test]
    fn the_watcher_waits_for_homeport_and_game_then_claims_once() {
        let d = dir("step");
        let p = begin_in(&d, Path::new("/g/acnh"), 7001, 100).unwrap();
        let path = p.path.clone();
        let launcher = std::cell::Cell::new(true);
        let game = std::cell::Cell::new(true);
        let alive = |pid: u32| pid == 7001 && launcher.get();
        let held = |_: &Path| game.get();
        assert_eq!(step(&path, &alive, &held), Step::Wait, "playing");
        // Steam's Exit game: SIGKILL to both; the game's lock goes with it.
        launcher.set(false);
        assert_eq!(step(&path, &alive, &held), Step::Wait, "the game still closing");
        game.set(false);
        let Step::Go(claimed, m) = step(&path, &alive, &held) else { panic!("due") };
        assert_eq!((m.pid, m.folder.as_path(), m.handed), (7001, Path::new("/g/acnh"), false));
        assert!(claimed.ends_with("7001-100.working") && claimed.is_file());
        assert_eq!(step(&path, &alive, &held), Step::Gone, "not twice");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn handed_over_the_watcher_goes_on_while_homeport_still_runs() {
        let d = dir("hand");
        let p = begin_in(&d, Path::new("/g/botw"), 7002, 100).unwrap();
        let alive_all = |_: u32| true;
        // No watcher: Homeport does it itself.
        assert!(!p.hand_over_if(&alive_all));
        std::fs::write(watcher_file(&p.path), "7999").unwrap();
        // A watcher that has ended: the same.
        assert!(!p.hand_over_if(&|pid| pid != 7999));
        assert!(p.hand_over_if(&alive_all));
        assert!(Marker::read(&p.path).unwrap().handed);
        assert!(matches!(step(&p.path, &alive_all, &|_| false), Step::Go(..)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn done_removes_the_marker_and_the_watcher_then_stops() {
        let d = dir("done");
        let p = begin_in(&d, Path::new("/g/x"), 7003, 100).unwrap();
        let path = p.path.clone();
        p.done();
        assert_eq!(step(&path, &|_| true, &|_| false), Step::Gone);
        assert!(names(&d).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    /// The next Homeport to start (window, `--launch`, sync helper) takes the
    /// markers nobody else will finish.
    #[test]
    fn left_markers_are_taken_by_the_next_homeport_only_when_nobody_else_will() {
        let d = dir("left");
        let now = now_secs();
        let mk = |pid: u32, folder: &str| begin_in(&d, Path::new(folder), pid, now - 600).unwrap().path;
        let dead = mk(8001, "/g/dead");
        let alive_launcher = mk(8002, "/g/alive");
        let watched = mk(8003, "/g/watched");
        std::fs::write(watcher_file(&watched), "8100").unwrap();
        let still_playing = mk(8004, "/g/playing");
        let about_to_play = mk(8005, "/g/next");
        let mine = mk(9000, "/g/mine");
        let alive = |pid: u32| pid == 8002 || pid == 8100 || pid == 9000;
        let held = |f: &Path| f == Path::new("/g/playing") || f == Path::new("/g/next");
        let taken = take_left_in(&d, 9000, now, Some(Path::new("/g/next")), &alive, &held);
        let mut got: Vec<u32> = taken.iter().map(|(_, m)| m.pid).collect();
        got.sort();
        assert_eq!(got, [8001, 8005], "the dead one, and the one about to play here (its game not waited for)");
        assert!(!dead.exists() && !about_to_play.exists());
        assert!(alive_launcher.exists() && watched.exists() && still_playing.exists() && mine.exists());
        // Once claimed, nobody else takes them.
        assert!(take_left_in(&d, 9001, now, None, &|_| false, &|_| false).iter().all(|(_, m)| ![8001, 8005].contains(&m.pid)));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn stale_claims_come_back_and_old_markers_go() {
        let d = dir("stale");
        let now = now_secs();
        let old = |p: &Path, secs: u64| {
            let t = std::time::UNIX_EPOCH + Duration::from_secs(now - secs);
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };
        // A Homeport that claimed one and stopped part way (power off).
        let p = begin_in(&d, Path::new("/g/a"), 8201, now - 7200).unwrap().path;
        let w = claim(&p).unwrap();
        old(&w, 2 * 3600);
        // A week and more: dropped unsent.
        let gone = begin_in(&d, Path::new("/g/b"), 8202, now - KEEP_SECS - 10).unwrap().path;
        old(&gone, KEEP_SECS + 10);
        // A watcher's file without its marker.
        std::fs::write(d.join("8203-1.watcher"), "8300").unwrap();
        // Junk.
        std::fs::write(d.join("junk.json"), "not json").unwrap();
        old(&d.join("junk.json"), 2 * 86400);
        let taken = take_left_in(&d, 1, now, None, &|_| false, &|_| false);
        assert_eq!(taken.iter().map(|(_, m)| m.pid).collect::<Vec<_>>(), [8201]);
        assert_eq!(names(&d), ["8201-".to_owned() + &(now - 7200).to_string() + ".working"]);
        let _ = std::fs::remove_dir_all(d);
    }
}
