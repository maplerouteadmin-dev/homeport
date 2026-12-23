//! Homeport's own updates: when a release feed is set, Homeport checks it
//! at start, and on the player's say-so downloads the new files, checks
//! each against its SHA-256, and puts them in place (the old ones are kept
//! as `.old` until the next start). The new version runs from the next
//! start. The outgoing `swrc` is kept for games that need it (runtimes.rs).
//!
//! The feed is a small JSON file (tools/release_feed.py writes it):
//!
//! ```json
//! { "version": "0.2.0", "notes": "What changed",
//!   "files": [ { "name": "swrc-gui.exe", "url": "https://…", "sha256": "…",
//!                "platform": "windows" } ] }
//! ```
//!
//! `platform` ("windows" or "linux") is optional: a file without one is for
//! every platform, and Homeport takes only the files for its own.
//!
//! Downloads use the system's curl (built into Windows 10 and 11, and on
//! every Linux desktop), HTTPS only.

use std::path::{Path, PathBuf};
use std::process::Command;

/// This build's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The git revision it was built from.
pub const GIT: &str = env!("SWRC_GIT");

/// The feed built in (HOMEPORT_UPDATE_FEED at build time), if any.
pub fn built_in_feed() -> Option<&'static str> {
    option_env!("HOMEPORT_UPDATE_FEED").filter(|f| !f.is_empty())
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseFile {
    pub name: String,
    pub url: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub files: Vec<ReleaseFile>,
}

/// A plain file name (no folders), so a feed can't write elsewhere.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':']) && !name.starts_with('.')
}

/// This build's platform name in feeds.
pub const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "macos"
} else {
    "linux"
};

pub fn parse_feed(json: &str) -> Result<Release, String> {
    parse_feed_for(json, PLATFORM)
}

fn parse_feed_for(json: &str, platform: &str) -> Result<Release, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("the update feed isn't valid JSON: {e}"))?;
    let text = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
    let version = text(&v, "version").ok_or("the update feed has no version")?;
    let mut files = Vec::new();
    for f in v.get("files").and_then(|f| f.as_array()).ok_or("the update feed lists no files")? {
        if text(f, "platform").is_some_and(|p| !p.eq_ignore_ascii_case(platform)) {
            continue;
        }
        let (Some(name), Some(url), Some(sha256)) = (text(f, "name"), text(f, "url"), text(f, "sha256")) else {
            return Err("an update file is missing its name, url or sha256".to_owned());
        };
        if !plain_name(&name) {
            return Err(format!("the update file name `{name}` isn't a plain file name"));
        }
        // Twice (or a.dll and A.DLL, one file on Windows): the second swap
        // would set the first aside, and undoing it couldn't work.
        if files.iter().any(|f: &ReleaseFile| f.name.eq_ignore_ascii_case(&name)) {
            return Err(format!("the update lists `{name}` twice"));
        }
        if !url.starts_with("https://") {
            return Err(format!("{name} isn't offered over HTTPS"));
        }
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{name} has no valid SHA-256"));
        }
        files.push(ReleaseFile {
            name,
            url,
            sha256: sha256.to_ascii_lowercase(),
        });
    }
    if files.is_empty() {
        return Err(format!("the update feed has no files for {platform}"));
    }
    Ok(Release {
        version,
        notes: text(&v, "notes").unwrap_or_default(),
        files,
    })
}

/// Whether version `a` is newer than `b` ("0.10.1" > "0.9.3").
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.trim_start_matches('v').split(['.', '-', '+']).map(|p| p.parse().unwrap_or(0)).collect() };
    let (a, b) = (parts(a), parts(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

fn curl() -> Command {
    let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

/// Fetches the feed; Some(release) when it offers a newer version.
pub fn check(feed: &str) -> Result<Option<Release>, String> {
    if !feed.starts_with("https://") {
        return Err("the update feed must be an https:// address".to_owned());
    }
    let out = curl()
        .args(["--max-time", "600"])
        .arg(feed)
        .output()
        .map_err(|e| format!("could not run curl to check for updates: {e}"))?;
    if !out.status.success() {
        return Err(format!("could not reach the update feed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let release = parse_feed(&String::from_utf8_lossy(&out.stdout))?;
    Ok(newer(&release.version, VERSION).then_some(release))
}

pub fn sha256_of(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).map_err(|e| e.to_string())?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The folder Homeport runs from (where its files are replaced).
pub fn install_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "Homeport's folder is unknown".to_owned())
}

/// The program that plays games, in Homeport's folder.
const SWRC: &str = if cfg!(windows) { "swrc.exe" } else { "swrc" };

/// Downloads every file into `dir/.update`, verifies them all, then swaps
/// them in (each old file kept as `<name>.old`). `progress` gets
/// (files done, files in all).
pub fn install(release: &Release, dir: &Path, mut progress: impl FnMut(usize, usize)) -> Result<(), String> {
    // Held until it's done: a Homeport opened meanwhile (this window may be
    // closed, its process seeing a game through) leaves the files alone.
    let _busy = busy(dir)?;
    let staging = dir.join(".update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("could not make {}: {e}", staging.display()))?;
    let n = release.files.len();
    for (i, f) in release.files.iter().enumerate() {
        progress(i, n);
        let target = staging.join(&f.name);
        // No limit on the whole download (on a slow line Homeport's files
        // took longer than 10 minutes, so an update could never finish):
        // it stops when under 1 KB/s for a minute.
        let out = curl()
            .args(["--speed-limit", "1024", "--speed-time", "60"])
            .arg("--output")
            .arg(&target)
            .arg(&f.url)
            .output()
            .map_err(|e| format!("could not run curl: {e}"))?;
        if !out.status.success() {
            return Err(format!("downloading {} failed: {}", f.name, String::from_utf8_lossy(&out.stderr).trim()));
        }
        let got = sha256_of(&target)?;
        if got != f.sha256 {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(format!(
                "{} didn't match its checksum (damaged or tampered download); nothing was changed",
                f.name
            ));
        }
    }
    progress(n, n);
    put_in_place(release, &staging, dir)?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(())
}

/// Locked while an update is being installed (the lock goes with the process).
const BUSY: &str = ".update.lock";

fn busy(dir: &Path) -> Result<std::fs::File, String> {
    let path = dir.join(BUSY);
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path).map_err(|e| format!("could not write in {}: {e}", dir.display()))?;
    // (`clean_up` holds it for a moment as it looks.)
    for _ in 0..20 {
        match f.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(50)),
            // (A drive without locks: as before there were any.)
            _ => return Ok(f),
        }
    }
    Err("Another Homeport is installing an update already. Try again when it's done.".into())
}

/// Where the file `name` in `dir` is set aside: `<name>.old`, else (that
/// one is still running from an earlier update, so it can't go)
/// `<name>.<n>.old`.
fn old_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(format!("{name}.old"));
    let _ = std::fs::remove_file(&first);
    if !first.exists() {
        return first;
    }
    (1..100)
        .map(|n| dir.join(format!("{name}.{n}.old")))
        .find(|p| {
            let _ = std::fs::remove_file(p);
            !p.exists()
        })
        .unwrap_or(first)
}

/// The swap under way, in Homeport's folder until it has finished: which
/// files, where each old one went, and each new one's SHA-256. If Homeport
/// stops in the middle (closed, a crash, the power), the next start puts
/// the old files back (or, all new ones being in place, keeps them).
const JOURNAL: &str = ".update-swap.json";

/// Swaps the checked files in `staging` for the ones in `dir`: all of
/// them, or (one can't be swapped) none, so Homeport never runs as half one
/// version and half another.
fn put_in_place(release: &Release, staging: &Path, dir: &Path) -> Result<(), String> {
    // The outgoing swrc, for a game the new one breaks. Without a copy
    // (a full disk) the update still goes on, and clean_up tries again.
    let _ = crate::runtimes::keep(dir, &dir.join(SWRC));
    // Where each old file goes, decided (and written down) first.
    let plan: Vec<(&ReleaseFile, Option<PathBuf>)> = release
        .files
        .iter()
        .map(|f| (f, dir.join(&f.name).exists().then(|| old_name(dir, &f.name))))
        .collect();
    let journal: Vec<serde_json::Value> = plan
        .iter()
        .map(|(f, old)| {
            let old = old.as_ref().and_then(|o| o.file_name()).map(|n| n.to_string_lossy().into_owned());
            serde_json::json!({ "name": f.name, "old": old, "sha256": f.sha256 })
        })
        .collect();
    swrc_profiles::write_atomic(&dir.join(JOURNAL), serde_json::Value::from(journal).to_string().as_bytes())
        .map_err(|e| format!("could not start the update in {}: {e}; nothing was changed", dir.display()))?;
    // Swapped so far: (in place, where the old one went, where it came from).
    let mut done: Vec<(PathBuf, Option<PathBuf>, PathBuf)> = Vec::new();
    // Puts back what was swapped; the files it couldn't, named.
    let undo = |done: &[(PathBuf, Option<PathBuf>, PathBuf)]| -> Vec<String> {
        let mut stuck = Vec::new();
        for (dest, old, staged) in done.iter().rev() {
            let back = std::fs::rename(dest, staged).and_then(|_| old.as_ref().map_or(Ok(()), |old| std::fs::rename(old, dest)));
            if let Err(e) = back {
                stuck.push(format!("{} ({e})", dest.display()));
            }
        }
        stuck
    };
    let fail = |what: String, stuck: Vec<String>| -> String {
        if stuck.is_empty() {
            let _ = std::fs::remove_file(dir.join(JOURNAL));
            format!("{what}; nothing was changed")
        } else {
            // The journal stays: the next start puts them back.
            format!(
                "{what}, and the old files couldn't all be put back ({}): Homeport puts them back the next time it starts",
                stuck.join(", ")
            )
        }
    };
    for (f, old) in &plan {
        let dest = dir.join(&f.name);
        let staged = staging.join(&f.name);
        // A running program can be renamed (not overwritten) on Windows.
        if let Some(old) = old
            && let Err(e) = std::fs::rename(&dest, old)
        {
            let stuck = undo(&done);
            return Err(fail(format!("could not set {} aside: {e}", dest.display()), stuck));
        }
        if let Err(e) = std::fs::rename(&staged, &dest) {
            let mut stuck = Vec::new();
            if let Some(old) = old
                && let Err(e) = std::fs::rename(old, &dest)
            {
                stuck.push(format!("{} ({e})", dest.display()));
            }
            stuck.extend(undo(&done));
            return Err(fail(format!("could not put {} in place: {e}", dest.display()), stuck));
        }
        // Linux: downloads aren't executable; keep the old file's mode, or
        // make programs (no extension) executable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = old
                .as_ref()
                .and_then(|o| std::fs::metadata(o).ok())
                .map(|m| m.permissions().mode())
                .unwrap_or(if Path::new(&f.name).extension().is_none() { 0o755 } else { 0o644 });
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode));
        }
        done.push((dest, old.clone(), staged));
    }
    let _ = std::fs::remove_file(dir.join(JOURNAL));
    Ok(())
}

/// At start, before anything set aside is removed: a swap that stopped part
/// way (the journal is still there) is finished if every new file is in
/// place, else undone; and an old file whose replacement is missing goes
/// back. Says what it did, if anything.
fn recover(dir: &Path) -> Option<String> {
    let mut did = None;
    if let Some(list) = std::fs::read_to_string(dir.join(JOURNAL))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.as_array().cloned())
    {
        let entries: Vec<(String, Option<String>, String)> = list
            .iter()
            .filter_map(|e| {
                let name = e.get("name")?.as_str().filter(|n| plain_name(n))?.to_owned();
                let old = e.get("old").and_then(|o| o.as_str()).filter(|o| plain_name(o)).map(str::to_owned);
                Some((name, old, e.get("sha256").and_then(|s| s.as_str()).unwrap_or_default().to_owned()))
            })
            .collect();
        let all_new = entries.iter().all(|(name, _, sha)| sha256_of(&dir.join(name)).is_ok_and(|h| h == *sha));
        let mut ok = true;
        if !all_new {
            for (name, old, _) in entries.iter().rev() {
                let (dest, Some(old)) = (dir.join(name), old.as_ref().map(|o| dir.join(o))) else { continue };
                if !old.exists() {
                    continue;
                }
                if dest.exists() && std::fs::remove_file(&dest).is_err() {
                    ok = false;
                    continue;
                }
                ok &= std::fs::rename(&old, &dest).is_ok();
            }
            did = Some("An update was stopped part way: the version from before it was put back.".to_owned());
        }
        if ok {
            let _ = std::fs::remove_file(dir.join(JOURNAL));
        }
    }
    // X.old or X.N.old with no X (an update from before the journal).
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".old") else { continue };
        let base = match stem.rsplit_once('.') {
            Some((b, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => b,
            _ => stem,
        };
        if !base.is_empty() && !dir.join(base).exists() && std::fs::rename(e.path(), dir.join(base)).is_ok() {
            did = Some(format!("{base} was missing after an update: the one from before it was put back."));
        }
    }
    did
}

/// At start: removes files an earlier update set aside. The old `swrc` is
/// kept in runtimes/ first (updates made by Homeport 0.2.1 and before
/// didn't do that), and kept versions that no game in `games` needs go.
/// An update that stopped part way is finished or undone first (`recover`).
pub fn clean_up(dir: &Path, games: &[PathBuf]) {
    if crate::net::locked(&dir.join(BUSY)) {
        return;
    }
    if let Some(note) = recover(dir) {
        eprintln!("Homeport: {note}");
    }
    // Still not sorted out: nothing set aside goes.
    if dir.join(JOURNAL).exists() {
        return;
    }
    let swrc = dir.join(format!("{SWRC}.old"));
    if swrc.is_file() {
        if crate::runtimes::keep(dir, &swrc).is_err() {
            return; // no room now: all of it waits for the next start
        }
        crate::runtimes::prune(dir, games);
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "old") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Homeport that opens while another installs an update neither undoes
    /// it nor installs one of its own.
    #[test]
    fn an_update_being_installed_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("hp_update_busy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Half way through its swap.
        std::fs::write(dir.join("a.old"), b"old").unwrap();
        std::fs::write(dir.join("a"), b"new").unwrap();
        std::fs::write(dir.join(JOURNAL), r#"[{"name":"a","old":"a.old","sha256":"00"}]"#).unwrap();
        let held = busy(&dir).unwrap();
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"new");
        assert!(dir.join(JOURNAL).exists());
        assert!(busy(&dir).unwrap_err().contains("Another Homeport"));
        // It was cut off: undone at the next start.
        drop(held);
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"old");
        assert!(!dir.join(JOURNAL).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compares_versions() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("v1.0", "0.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.1.1"));
    }

    #[test]
    fn reads_and_checks_feeds() {
        let sha = "a".repeat(64);
        let ok = format!(r#"{{"version":"0.2.0","notes":"x","files":[{{"name":"swrc.exe","url":"https://example.org/swrc.exe","sha256":"{sha}"}}]}}"#);
        let r = parse_feed(&ok).unwrap();
        assert_eq!((r.version.as_str(), r.files.len()), ("0.2.0", 1));
        for bad in [
            ok.replace("https://", "http://"),
            ok.replace("swrc.exe\",\"url", "..\\\\evil.exe\",\"url"),
            ok.replace(&sha, "1234"),
            r#"{"version":"1","files":[]}"#.to_owned(),
        ] {
            assert!(parse_feed(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn takes_only_this_platforms_files() {
        let sha = "b".repeat(64);
        let feed = format!(
            r#"{{"version":"0.3.0","files":[{{"name":"swrc.exe","url":"https://x.org/windows/swrc.exe","sha256":"{sha}","platform":"windows"}},{{"name":"swrc","url":"https://x.org/linux/swrc","sha256":"{sha}","platform":"linux"}},{{"name":"notes.txt","url":"https://x.org/notes.txt","sha256":"{sha}"}}]}}"#
        );
        let names = |p: &str| parse_feed_for(&feed, p).unwrap().files.into_iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names("windows"), ["swrc.exe", "notes.txt"]);
        assert_eq!(names("linux"), ["swrc", "notes.txt"]);
        assert!(parse_feed_for(&feed.replace(r#","platform":"linux""#, "").replace("notes.txt", "n"), "macos").is_ok());
        let only_windows = format!(r#"{{"version":"1","files":[{{"name":"a.exe","url":"https://x.org/a.exe","sha256":"{sha}","platform":"windows"}}]}}"#);
        assert!(parse_feed_for(&only_windows, "linux").is_err());
    }

    /// A file that can't be put in place: the ones swapped before it go
    /// back, so Homeport stays all the old version.
    #[test]
    fn a_failed_swap_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("homeport_update_undo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".update")).unwrap();
        for (name, old) in [("a.txt", "old a"), ("b.txt", "old b")] {
            std::fs::write(dir.join(name), old).unwrap();
        }
        // b.txt never arrived in staging.
        std::fs::write(dir.join(".update").join("a.txt"), b"new a").unwrap();
        let file = |name: &str| ReleaseFile { name: name.into(), url: String::new(), sha256: String::new() };
        let release = Release { version: "9".into(), notes: String::new(), files: vec![file("a.txt"), file("b.txt")] };
        let e = put_in_place(&release, &dir.join(".update"), &dir).unwrap_err();
        assert!(e.contains("nothing was changed"), "{e}");
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"old a");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"old b");
        assert!(!dir.join("a.txt.old").exists() && !dir.join("b.txt.old").exists());
        // The new file is still staged, for another try.
        assert_eq!(std::fs::read(dir.join(".update").join("a.txt")).unwrap(), b"new a");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_verified_files() {
        // A file:// feed can't be used (HTTPS only), so the swap is tested
        // directly: staged files replace the old ones, kept as .old.
        // HOMEPORT_TEST_SWRC=<old>;<new>: two real swrc programs, to see
        // the old one kept in runtimes/ too.
        let dir = std::env::temp_dir().join(format!("homeport_update_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".update")).unwrap();
        std::fs::write(dir.join("a.txt"), b"old").unwrap();
        std::fs::write(dir.join(".update").join("a.txt"), b"new").unwrap();
        assert_eq!(sha256_of(&dir.join("a.txt")).unwrap().len(), 64);
        let file = |name: &str| ReleaseFile { name: name.into(), url: String::new(), sha256: String::new() };
        let mut release = Release { version: "9".into(), notes: String::new(), files: vec![file("a.txt")] };
        let real = std::env::var("HOMEPORT_TEST_SWRC").ok();
        if let Some((old, new)) = real.as_deref().and_then(|r| r.split_once(';')) {
            std::fs::copy(old, dir.join(SWRC)).unwrap();
            std::fs::copy(new, dir.join(".update").join(SWRC)).unwrap();
            release.files.push(file(SWRC));
        }
        put_in_place(&release, &dir.join(".update"), &dir).unwrap();
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("a.txt.old")).unwrap(), b"old");
        let kept = || std::fs::read_dir(dir.join("runtimes")).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>();
        assert_eq!(kept().len(), real.is_some() as usize);
        // An update by a Homeport that didn't keep it: the next start does.
        let _ = std::fs::remove_dir_all(dir.join("runtimes"));
        clean_up(&dir, &[]);
        assert!(dir.join("a.txt").exists() && !dir.join("a.txt.old").exists() && !dir.join(format!("{SWRC}.old")).exists());
        assert_eq!(kept().len(), real.is_some() as usize);
        if let Some((old, _)) = real.as_deref().and_then(|r| r.split_once(';')) {
            println!("kept {:?}", kept());
            assert_eq!(sha256_of(&kept()[0]), sha256_of(Path::new(old)));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stopped_swap_is_undone_at_start() {
        let dir = std::env::temp_dir().join(format!("homeport_update_stop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sha = |b: &[u8]| {
            use sha2::Digest;
            sha2::Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        // Stopped after a.txt was swapped and b.txt set aside, before the
        // new b.txt went in: the old a.txt and b.txt come back.
        std::fs::write(dir.join("a.txt"), b"new a").unwrap();
        std::fs::write(dir.join("a.txt.old"), b"old a").unwrap();
        std::fs::write(dir.join("b.txt.old"), b"old b").unwrap();
        let journal = serde_json::json!([
            { "name": "a.txt", "old": "a.txt.old", "sha256": sha(b"new a") },
            { "name": "b.txt", "old": "b.txt.old", "sha256": sha(b"new b") },
        ]);
        std::fs::write(dir.join(JOURNAL), journal.to_string()).unwrap();
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"old a");
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"old b");
        assert!(!dir.join(JOURNAL).exists() && !dir.join("a.txt.old").exists());
        // All new files were in place: they stay, the old ones go.
        std::fs::write(dir.join("a.txt"), b"new a").unwrap();
        std::fs::write(dir.join("a.txt.old"), b"old a").unwrap();
        std::fs::write(dir.join(JOURNAL), serde_json::json!([{ "name": "a.txt", "old": "a.txt.old", "sha256": sha(b"new a") }]).to_string()).unwrap();
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"new a");
        assert!(!dir.join("a.txt.old").exists());
        // No journal (an older Homeport): a file missing beside its .old.
        std::fs::write(dir.join("c.dll.2.old"), b"old c").unwrap();
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join("c.dll")).unwrap(), b"old c");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_feed_naming_a_file_twice_is_refused() {
        let sha = "a".repeat(64);
        let feed = format!(
            r#"{{"version":"0.2.0","notes":"x","files":[{{"name":"a.dll","url":"https://example.org/a","sha256":"{sha}"}},{{"name":"A.DLL","url":"https://example.org/b","sha256":"{sha}"}}]}}"#
        );
        assert!(parse_feed(&feed).unwrap_err().contains("twice"));
    }
}
