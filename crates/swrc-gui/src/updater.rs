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
        "--max-time",
        "600",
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
    let out = curl().arg(feed).output().map_err(|e| format!("could not run curl to check for updates: {e}"))?;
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
    let staging = dir.join(".update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("could not make {}: {e}", staging.display()))?;
    let n = release.files.len();
    for (i, f) in release.files.iter().enumerate() {
        progress(i, n);
        let target = staging.join(&f.name);
        let out = curl()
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

/// Swaps the checked files in `staging` for the ones in `dir`.
fn put_in_place(release: &Release, staging: &Path, dir: &Path) -> Result<(), String> {
    // The outgoing swrc, for a game the new one breaks. Without a copy
    // (a full disk) the update still goes on, and clean_up tries again.
    let _ = crate::runtimes::keep(dir, &dir.join(SWRC));
    for f in &release.files {
        let (dest, old) = (dir.join(&f.name), dir.join(format!("{}.old", f.name)));
        let _ = std::fs::remove_file(&old);
        // A running program can be renamed (not overwritten) on Windows.
        if dest.exists() {
            std::fs::rename(&dest, &old).map_err(|e| format!("could not set {} aside: {e}", dest.display()))?;
        }
        std::fs::rename(staging.join(&f.name), &dest).map_err(|e| format!("could not put {} in place: {e}", dest.display()))?;
        // Linux: downloads aren't executable; keep the old file's mode, or
        // make programs (no extension) executable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&old)
                .map(|m| m.permissions().mode())
                .unwrap_or(if Path::new(&f.name).extension().is_none() { 0o755 } else { 0o644 });
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

/// At start: removes files an earlier update set aside. The old `swrc` is
/// kept in runtimes/ first (updates made by Homeport 0.2.1 and before
/// didn't do that), and kept versions that no game in `games` needs go.
pub fn clean_up(dir: &Path, games: &[PathBuf]) {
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
}
