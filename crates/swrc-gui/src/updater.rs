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

/// Feeds that releases had built in. Up to 0.4.8 the settings saved the
/// feed whether or not the player had changed it: one of these there is no
/// choice of the player's, and the feed built in now is used instead (if
/// the release repository moves, old settings don't keep asking the old
/// address).
pub const PAST_FEEDS: &[&str] = &["https://github.com/maplerouteadmin-dev/homeport/releases/latest/download/homeport-feed.json"];

/// `feed` is what this build would use anyway (built in now or before, or
/// none).
pub fn is_default_feed(feed: &str, built_in: Option<&str>) -> bool {
    let f = feed.trim();
    f.is_empty() || Some(f) == built_in.map(str::trim) || PAST_FEEDS.contains(&f)
}

/// The feed to keep in the settings: only one the player chose.
pub fn feed_to_save(feed: &str) -> Option<&str> {
    (!is_default_feed(feed, built_in_feed())).then(|| feed.trim())
}

/// The feed to use, from what the settings hold (None: the one built in).
pub fn feed_from_settings(saved: Option<&str>) -> Option<String> {
    saved.filter(|f| !is_default_feed(f, built_in_feed())).map(|f| f.trim().to_owned())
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
    /// The oldest Homeport that may still play (`min_version` in the feed):
    /// one older must update first. None: updates stay optional.
    pub min_version: Option<String>,
}

impl Release {
    /// Whether a Homeport of version `have` must update to this release
    /// before it prepares or plays.
    pub fn required_for(&self, have: &str) -> bool {
        newer(&self.version, have) && self.min_version.as_deref().is_some_and(|m| newer(m, have))
    }

    /// Whether this Homeport must update to it.
    pub fn required(&self) -> bool {
        self.required_for(VERSION)
    }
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
        min_version: text(&v, "min_version").filter(|m| !m.trim().is_empty()),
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

/// Runs a download, which ends when Homeport does: one that went on held its
/// files, and a second try right after couldn't write them.
fn run(mut c: Command) -> std::io::Result<std::process::Output> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl only.
        unsafe {
            c.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
    }
    let child = c.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    #[cfg(windows)]
    end_with_us(&child);
    child.wait_with_output()
}

/// Puts `child` in a job that ends with this process.
#[cfg(windows)]
fn end_with_us(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    // Its handle stays open on purpose: the system closes it with Homeport.
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const info).cast(), size_of_val(&info) as u32);
        job as usize
    });
    unsafe { AssignProcessToJobObject(job as _, child.as_raw_handle() as _) };
}

/// Does `f` again for up to 3 seconds while Windows says the file is in use:
/// virus scanners open every new program for a moment.
fn patient<T>(mut f: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let start = std::time::Instant::now();
    loop {
        match f() {
            // Access denied, sharing violation, lock violation.
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)) && start.elapsed().as_secs() < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Fetches the feed; Some(release) when it offers a newer version.
pub fn check(feed: &str) -> Result<Option<Release>, String> {
    check_within(feed, 600)
}

/// `check`, giving up after `secs` (a game started from Steam waits for it).
/// A feed that was read is remembered (`remember`), for when Homeport is
/// offline.
pub fn check_within(feed: &str, secs: u32) -> Result<Option<Release>, String> {
    if !feed.starts_with("https://") {
        return Err("the update feed must be an https:// address".to_owned());
    }
    let mut c = curl();
    c.args(["--max-time", &secs.to_string()]).arg(feed);
    let out = run(c)
        .map_err(|e| format!("could not run curl to check for updates: {e}"))?;
    if !out.status.success() {
        return Err(format!("could not reach the update feed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let release = parse_feed(&text)?;
    if let Some(path) = cache_path() {
        remember(&path, &text, now_secs());
    }
    Ok(newer(&release.version, VERSION).then_some(release))
}

/// How long a required update read from the feed stays required while the
/// feed can't be reached: after that, nobody offline is kept from playing.
pub const OFFLINE_DAYS: u64 = 7;

/// Where the last feed read is kept.
fn cache_path() -> Option<PathBuf> {
    Some(swrc_profiles::config_dir()?.join("homeport-feed-cache.json"))
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Keeps the feed just read, with when it was read.
fn remember(path: &Path, feed: &str, now: u64) {
    let v = serde_json::json!({ "read_at": now, "feed": feed });
    let _ = swrc_profiles::write_atomic(path, v.to_string().as_bytes());
}

/// The update the last feed read (in `path`) requires of version `have`,
/// if it was read in the last OFFLINE_DAYS days.
fn remembered_for(path: &Path, now: u64, have: &str) -> Option<Release> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let read_at = v.get("read_at")?.as_u64()?;
    // (A clock set back: as if read now.)
    if now.saturating_sub(read_at) > OFFLINE_DAYS * 24 * 3600 {
        return None;
    }
    let release = parse_feed(v.get("feed")?.as_str()?).ok()?;
    release.required_for(have).then_some(release)
}

/// The update this Homeport must make, as the last feed read said (offline).
pub fn remembered_required() -> Option<Release> {
    remembered_for(&cache_path()?, now_secs(), VERSION)
}

/// Where a person can download Homeport by hand: the feed's `page`, or the
/// releases page of the GitHub release the feed comes from.
pub fn download_page(feed: &str) -> Option<String> {
    let feed = feed.trim();
    let base = feed.split_once("/releases/").map(|(b, _)| b)?;
    base.starts_with("https://").then(|| format!("{base}/releases/latest"))
}

pub fn sha256_of(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = patient(|| std::fs::File::open(path)).map_err(|e| e.to_string())?;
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
pub fn install(release: &Release, dir: &Path, progress: impl FnMut(usize, usize)) -> Result<(), String> {
    // Held until it's done: a Homeport opened meanwhile (this window may be
    // closed, its process seeing a game through) leaves the files alone.
    let _busy = busy(dir)?;
    let staging = dir.join(STAGING);
    let result = download(release, &staging, progress).and_then(|_| put_in_place(release, &staging, dir));
    // Also after a failure: what came before the drive was full would keep
    // it full, and a game couldn't save.
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Where downloads wait until all of them are checked.
const STAGING: &str = ".update";

/// Why curl stopped, in plain words.
fn download_trouble(code: Option<i32>, said: &str) -> String {
    match code {
        Some(23) => "the drive is full. Free about 500 MB and try again".to_owned(),
        Some(5..=7 | 16 | 18 | 28 | 35 | 52 | 55 | 56 | 92) => "the connection was lost. Try again when you're online".to_owned(),
        Some(22) => format!("the file isn't on the server ({said}). Try again later"),
        _ => format!("the download stopped: {said}"),
    }
}

/// Writes `path` (and, on Linux, its folder's list) through to the drive: a
/// computer that loses power right after an update would otherwise come back
/// with empty programs.
fn flush(path: &Path) -> std::io::Result<()> {
    patient(|| std::fs::OpenOptions::new().write(true).open(path))?.sync_all()
}

#[cfg(unix)]
fn flush_folder(dir: &Path) {
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
}

#[cfg(not(unix))]
fn flush_folder(_: &Path) {}

fn download(release: &Release, staging: &Path, mut progress: impl FnMut(usize, usize)) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging).map_err(|e| format!("could not make {}: {e}", staging.display()))?;
    let n = release.files.len();
    for (i, f) in release.files.iter().enumerate() {
        progress(i, n);
        let target = staging.join(&f.name);
        // No limit on the whole download (on a slow line Homeport's files
        // took longer than 10 minutes, so an update could never finish):
        // it stops when under 1 KB/s for a minute.
        let mut c = curl();
        c.args(["--speed-limit", "1024", "--speed-time", "60"]).arg("--output").arg(&target).arg(&f.url);
        let out = run(c)
            .map_err(|e| format!("could not run curl: {e}"))?;
        if !out.status.success() {
            return Err(format!("{}; nothing was changed", download_trouble(out.status.code(), String::from_utf8_lossy(&out.stderr).trim())));
        }
        let got = sha256_of(&target)?;
        if got != f.sha256 {
            return Err(format!(
                "{} didn't match its checksum (damaged or tampered download); nothing was changed. Try again",
                f.name
            ));
        }
        flush(&target).map_err(|e| format!("could not write {}: {e}; nothing was changed", f.name))?;
    }
    progress(n, n);
    Ok(())
}

/// Locked while an update is being installed (the lock goes with the process).
const BUSY: &str = ".update.lock";

fn busy(dir: &Path) -> Result<std::fs::File, String> {
    let path = dir.join(BUSY);
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            format!("it may not change its own folder ({}). Close Homeport, move the whole folder to one of your own, such as Documents, and update there", dir.display())
        }
        _ => format!("could not write in {}: {e}", dir.display()),
    })?;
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

/// The names a finished update set its old files aside under, until a start
/// removes them (`clean_up`).
const SET_ASIDE: &str = ".update-old.json";

/// The programs in Homeport's folder. An updater before 0.4.4 wrote nothing
/// down about what it set aside: only these names are taken for its files.
const PROGRAMS: [&str; 4] = ["swrc", "swrc-gui", "swrc-server", "swrc_xlate"];

/// The program that `name` (`<program>.old`, `<program>.<n>.old`) is the old
/// one of; None: someone else's file, left alone.
fn old_program(name: &str) -> Option<&str> {
    let stem = name.strip_suffix(".old")?;
    let base = match stem.rsplit_once('.') {
        Some((b, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => b,
        _ => stem,
    };
    let program = if cfg!(windows) { base.strip_suffix(".exe")? } else { base };
    PROGRAMS.contains(&program).then_some(base)
}

/// The names of the old files in a journal (or `SET_ASIDE`).
fn old_names(list: &str) -> Vec<String> {
    let v = serde_json::from_str::<serde_json::Value>(list).unwrap_or_default();
    let old = v.as_array().into_iter().flatten().filter_map(|e| e.get("old")?.as_str().map(str::to_owned));
    old.filter(|n| plain_name(n) && n.ends_with(".old")).collect()
}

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
        .and_then(|_| flush(&dir.join(JOURNAL)))
        .map_err(|e| {
            let _ = std::fs::remove_file(dir.join(JOURNAL));
            format!("could not start the update in {}: {e}; nothing was changed", dir.display())
        })?;
    // (On the drive before the first file moves.)
    flush_folder(dir);
    // Swapped so far: (in place, where the old one went, where it came from).
    let mut done: Vec<(PathBuf, Option<PathBuf>, PathBuf)> = Vec::new();
    // Puts back what was swapped; the files it couldn't, named.
    let undo = |done: &[(PathBuf, Option<PathBuf>, PathBuf)]| -> Vec<String> {
        let mut stuck = Vec::new();
        for (dest, old, staged) in done.iter().rev() {
            let back = patient(|| std::fs::rename(dest, staged)).and_then(|_| old.as_ref().map_or(Ok(()), |old| patient(|| std::fs::rename(old, dest))));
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
        // Linux: downloads aren't executable; keep the old file's mode, or
        // make programs (no extension) executable.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest)
                .map(|m| m.permissions().mode())
                .unwrap_or(if Path::new(&f.name).extension().is_none() { 0o755 } else { 0o644 });
            let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode));
        }
        // The old one gets a second name, then the new one replaces it in
        // one go: there is a Homeport to start at every moment. (Windows
        // lets a running program be replaced that has another name.)
        if let Some(old) = old
            && std::fs::hard_link(&dest, old).is_ok()
        {
            if patient(|| std::fs::rename(&staged, &dest)).is_ok() {
                done.push((dest, Some(old.clone()), staged));
                continue;
            }
            let _ = std::fs::remove_file(old);
        }
        // Drives without second names, and an older Windows, where a
        // running program can only be renamed.
        if let Some(old) = old
            && let Err(e) = patient(|| std::fs::rename(&dest, old))
        {
            let stuck = undo(&done);
            return Err(fail(format!("could not set {} aside: {e}", dest.display()), stuck));
        }
        if let Err(e) = patient(|| std::fs::rename(&staged, &dest)) {
            let mut stuck = Vec::new();
            if let Some(old) = old
                && let Err(e) = patient(|| std::fs::rename(old, &dest))
            {
                stuck.push(format!("{} ({e})", dest.display()));
            }
            stuck.extend(undo(&done));
            return Err(fail(format!("could not put {} in place: {e}", dest.display()), stuck));
        }
        done.push((dest, old.clone(), staged));
    }
    flush_folder(dir);
    finish(dir);
    Ok(())
}

/// The swap is over, the new files stay: the journal becomes the list of what
/// the next start may remove.
fn finish(dir: &Path) {
    if std::fs::rename(dir.join(JOURNAL), dir.join(SET_ASIDE)).is_err() {
        let _ = std::fs::remove_file(dir.join(JOURNAL));
    }
}

/// Puts `old` back as `dest`. The `dest` there may be this very program (the
/// new Homeport, started after the swap stopped): Windows doesn't replace or
/// remove that one, only rename it, so it is set aside until a later start.
fn put_back(dir: &Path, name: &str, old: &Path, dest: &Path) -> bool {
    if std::fs::rename(old, dest).is_ok() {
        return true;
    }
    let Some(aside) = (1..100).map(|n| dir.join(format!("{name}.{n}.old"))).find(|p| !p.exists()) else { return false };
    if patient(|| std::fs::rename(dest, &aside)).is_err() {
        return false;
    }
    if patient(|| std::fs::rename(old, dest)).is_err() {
        let _ = std::fs::rename(&aside, dest);
        return false;
    }
    true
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
                ok &= put_back(dir, name, &old, &dest);
            }
            did = Some("An update was stopped part way: the version from before it was put back.".to_owned());
        }
        if ok && all_new {
            finish(dir);
        } else if ok {
            let _ = std::fs::remove_file(dir.join(JOURNAL));
        }
    }
    // A program's X.old or X.N.old with no X (an update from before the
    // journal).
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(base) = old_program(&name) else { continue };
        if !dir.join(base).exists() && std::fs::rename(e.path(), dir.join(base)).is_ok() {
            did = Some(format!("{base} was missing after an update: the one from before it was put back."));
        }
    }
    did
}

/// At start: removes files an earlier update set aside, and nothing else (the
/// player may keep files of their own here, also some ending in .old). The old `swrc` is
/// kept in runtimes/ first (updates made by Homeport 0.2.1 and before
/// didn't do that), and kept versions that no game in `games` needs go.
/// An update that stopped part way is finished or undone first (`recover`).
pub fn clean_up(dir: &Path, games: &[PathBuf]) {
    // Held meanwhile, so no update starts under it. (Not there: none ever did.)
    let _busy = if dir.join(BUSY).exists() {
        if crate::net::locked(&dir.join(BUSY)) {
            return;
        }
        let Ok(f) = busy(dir) else { return };
        Some(f)
    } else {
        None
    };
    // Left by one that was closed during the download.
    let _ = std::fs::remove_dir_all(dir.join(STAGING));
    if let Some(note) = recover(dir) {
        eprintln!("Homeport: {note}");
    }
    // Still not sorted out: nothing set aside goes.
    if dir.join(JOURNAL).exists() {
        return;
    }
    let swrc = dir.join(format!("{SWRC}.old"));
    if swrc.is_file() {
        if crate::runtimes::keep_moved(dir, &swrc).is_err() {
            return; // no room now: all of it waits for the next start
        }
        crate::runtimes::prune(dir, games);
    }
    let listed = std::fs::read_to_string(dir.join(SET_ASIDE)).map(|t| old_names(&t)).unwrap_or_default();
    let programs = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| old_program(n).is_some());
    for name in listed.iter().cloned().chain(programs) {
        let _ = std::fs::remove_file(dir.join(name));
    }
    // (One still running stays, and so does the list.)
    if !listed.iter().any(|n| dir.join(n).exists()) {
        let _ = std::fs::remove_file(dir.join(SET_ASIDE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a feed the player chose is kept in the settings; a built-in one
    /// (now or of an earlier release) found there is dropped.
    #[test]
    fn only_a_chosen_feed_is_kept() {
        let now = Some("https://example.org/new/homeport-feed.json");
        assert!(is_default_feed("", now) && is_default_feed("  ", None));
        assert!(is_default_feed("https://example.org/new/homeport-feed.json ", now));
        assert!(is_default_feed(PAST_FEEDS[0], now) && is_default_feed(PAST_FEEDS[0], None));
        assert!(!is_default_feed("https://example.org/mine.json", now));
        // With this build's own feed (none in a test build, or one).
        let mine = "https://example.org/mine.json";
        assert_eq!(feed_to_save(mine), Some(mine));
        assert_eq!(feed_to_save(PAST_FEEDS[0]), None);
        assert_eq!(feed_to_save(""), None);
        if let Some(b) = built_in_feed() {
            assert_eq!(feed_to_save(b), None);
            assert_eq!(feed_from_settings(Some(b)), None);
        }
        assert_eq!(feed_from_settings(Some(PAST_FEEDS[0])), None);
        assert_eq!(feed_from_settings(Some("")), None);
        assert_eq!(feed_from_settings(None), None);
        assert_eq!(feed_from_settings(Some(" https://example.org/mine.json")).as_deref(), Some(mine));
    }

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
    fn reads_min_version() {
        let sha = "a".repeat(64);
        let feed = |extra: &str| format!(r#"{{"version":"0.4.6"{extra},"files":[{{"name":"swrc","url":"https://x.org/swrc","sha256":"{sha}"}}]}}"#);
        // Without it: as before, never required.
        let r = parse_feed(&feed("")).unwrap();
        assert_eq!(r.min_version, None);
        assert!(!r.required_for("0.4.5") && !r.required_for("0.1.0"));
        let r = parse_feed(&feed(r#","min_version":"0.4.6""#)).unwrap();
        assert_eq!(r.min_version.as_deref(), Some("0.4.6"));
        assert!(r.required_for("0.4.5") && r.required_for("0.3.9"));
        assert!(!r.required_for("0.4.6") && !r.required_for("0.4.7"));
        // Relaxed later: only versions under it must update.
        let r = parse_feed(&feed(r#","min_version":"0.4.0""#)).unwrap();
        assert!(!r.required_for("0.4.5") && r.required_for("0.3.9"));
        // A min_version above the version offered can't be met by updating.
        let r = parse_feed(&feed(r#","min_version":"0.9.0""#)).unwrap();
        assert!(!r.required_for("0.4.6") && r.required_for("0.4.5"));
        assert_eq!(parse_feed(&feed(r#","min_version":"""#)).unwrap().min_version, None);
    }

    /// Offline: a required update read from the feed stays required for 7
    /// days, then they may play; a feed never read requires nothing.
    #[test]
    fn a_required_update_is_remembered_for_a_week() {
        let dir = std::env::temp_dir().join(format!("hp_update_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.json");
        let sha = "a".repeat(64);
        let feed = format!(r#"{{"version":"0.4.6","min_version":"0.4.6","files":[{{"name":"swrc","url":"https://x.org/swrc","sha256":"{sha}"}}]}}"#);
        let day = 24 * 3600;
        assert!(remembered_for(&path, 1000, "0.4.5").is_none(), "never read");
        remember(&path, &feed, 1000);
        assert_eq!(remembered_for(&path, 1000 + 6 * day, "0.4.5").map(|r| r.version), Some("0.4.6".into()));
        assert!(remembered_for(&path, 1000 + 8 * day, "0.4.5").is_none(), "after a week offline");
        assert!(remembered_for(&path, 1000 + day, "0.4.6").is_none(), "updated meanwhile");
        // A clock set back counts as now.
        assert!(remembered_for(&path, 10, "0.4.5").is_some());
        std::fs::write(&path, "{ damaged").unwrap();
        assert!(remembered_for(&path, 1000, "0.4.5").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_the_download_page() {
        assert_eq!(
            download_page("https://github.com/o/r/releases/latest/download/homeport-feed.json").as_deref(),
            Some("https://github.com/o/r/releases/latest")
        );
        assert_eq!(download_page("https://github.com/o/r/releases/download/v0.4.5/homeport-feed.json").as_deref(), Some("https://github.com/o/r/releases/latest"));
        assert_eq!(download_page("https://example.org/feed.json"), None);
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
        let release = Release { version: "9".into(), notes: String::new(), min_version: None, files: vec![file("a.txt"), file("b.txt")] };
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
        let mut release = Release { version: "9".into(), notes: String::new(), min_version: None, files: vec![file("a.txt")] };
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

    /// Windows: a running program is replaced, and put back; a file a virus
    /// scanner has open for a moment is waited for.
    #[cfg(windows)]
    #[test]
    fn programs_in_use_are_replaced_and_put_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("homeport_update_in_use_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(STAGING)).unwrap();
        let (a, b) = (dir.join("a.exe"), dir.join(STAGING).join("a.exe"));
        let ping = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("ping.exe");
        let run = |p: &Path| Command::new(p).args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::fs::copy(&ping, &a).unwrap();
        std::fs::copy(&ping, &b).unwrap();
        std::fs::OpenOptions::new().write(true).open(&b).unwrap().set_len(std::fs::metadata(&ping).unwrap().len() + 1).unwrap();
        let (old_sha, new_sha) = (sha256_of(&a).unwrap(), sha256_of(&b).unwrap());
        let mut first = run(&a);
        // The scanner: nobody else may touch the new file for a second.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&b).unwrap();
        let scanner = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(1));
            drop(held);
        });
        let file = ReleaseFile { name: "a.exe".into(), url: String::new(), sha256: new_sha.clone() };
        put_in_place(&Release { version: "9".into(), notes: String::new(), min_version: None, files: vec![file] }, &dir.join(STAGING), &dir).unwrap();
        scanner.join().unwrap();
        assert_eq!((sha256_of(&a).unwrap(), sha256_of(&dir.join("a.exe.old")).unwrap()), (new_sha.clone(), old_sha.clone()));
        // The new one runs when it finds out that the swap had stopped.
        let mut second = run(&a);
        let journal = serde_json::json!([{ "name": "a.exe", "old": "a.exe.old", "sha256": new_sha }, { "name": "b.exe", "old": null, "sha256": "x" }]);
        std::fs::write(dir.join(JOURNAL), journal.to_string()).unwrap();
        assert!(recover(&dir).is_some() && !dir.join(JOURNAL).exists());
        assert_eq!(sha256_of(&a).unwrap(), old_sha);
        for c in [&mut first, &mut second] {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A download that was cut off leaves nothing behind, neither when it
    /// fails nor when Homeport was closed during it; and it says what to do.
    #[test]
    fn a_failed_download_takes_no_room() {
        let dir = std::env::temp_dir().join(format!("homeport_update_room_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(STAGING)).unwrap();
        std::fs::write(dir.join("a.txt"), b"old").unwrap();
        // Nobody answers there.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let file = ReleaseFile { name: "a.txt".into(), url: format!("https://127.0.0.1:{port}/a.txt"), sha256: String::new() };
        let e = install(&Release { version: "9".into(), notes: String::new(), min_version: None, files: vec![file] }, &dir, |_, _| {}).unwrap_err();
        assert!(e.contains("connection was lost") && e.contains("nothing was changed"), "{e}");
        assert!(!dir.join(STAGING).exists() && std::fs::read(dir.join("a.txt")).unwrap() == b"old");
        assert!(download_trouble(Some(23), "").contains("drive is full"));
        std::fs::create_dir_all(dir.join(STAGING)).unwrap();
        std::fs::write(dir.join(STAGING).join("part"), b"1234").unwrap();
        clean_up(&dir, &[]);
        assert!(!dir.join(STAGING).exists());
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
        // No journal (an older Homeport): a program missing beside its .old.
        let server = if cfg!(windows) { "swrc-server.exe" } else { "swrc-server" };
        std::fs::write(dir.join(format!("{server}.2.old")), b"old c").unwrap();
        clean_up(&dir, &[]);
        assert_eq!(std::fs::read(dir.join(server)).unwrap(), b"old c");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What an update set aside goes at the next start; the player's own files
    /// in Homeport's folder stay as they are, whatever they are called.
    #[test]
    fn only_homeports_own_old_files_go() {
        let dir = std::env::temp_dir().join(format!("homeport_update_own_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(STAGING)).unwrap();
        std::fs::create_dir_all(dir.join("saves.old")).unwrap();
        let x = if cfg!(windows) { ".exe" } else { "" };
        let theirs = ["notes.old", "my save.txt.old", "a.txt.bak", "saves.old/main", "swrc-notes.old", "swrc.toml.old", "b.txt.old"];
        for f in theirs {
            std::fs::write(dir.join(f), b"mine").unwrap();
        }
        std::fs::write(dir.join("b.txt"), b"b").unwrap();
        // As an updater before 0.4.4 leaves them.
        for f in [format!("swrc-gui{x}"), format!("swrc-gui{x}.old"), format!("swrc-gui{x}.1.old"), format!("swrc_xlate{x}"), format!("swrc_xlate{x}.old")] {
            std::fs::write(dir.join(f), b"homeport").unwrap();
        }
        std::fs::write(dir.join("a.txt"), b"old").unwrap();
        std::fs::write(dir.join(STAGING).join("a.txt"), b"new").unwrap();
        let file = ReleaseFile { name: "a.txt".into(), url: String::new(), sha256: String::new() };
        put_in_place(&Release { version: "9".into(), notes: String::new(), min_version: None, files: vec![file] }, &dir.join(STAGING), &dir).unwrap();
        assert!(dir.join("a.txt.old").exists() && !dir.join(JOURNAL).exists());
        clean_up(&dir, &[]);
        for f in theirs {
            assert_eq!(std::fs::read(dir.join(f)).unwrap(), b"mine", "{f}");
        }
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !theirs.contains(&&**n)).collect();
        left.sort();
        let mut want = vec!["a.txt".to_owned(), "b.txt".into(), "saves.old".into(), format!("swrc-gui{x}"), format!("swrc_xlate{x}")];
        want.sort();
        assert_eq!(left, want);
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
