//! When the game saves (commits its save data), the save's record learns
//! the time and its picture becomes what was on screen: the save picker
//! then shows "Saved in game: Mon 1 Dec, 9:41 pm" with a picture of the
//! moment. Also local dates and times in plain words.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

/// The save being played: (saves.json, its id, where its pictures go).
static SLOT: Mutex<Option<(PathBuf, String, PathBuf)>> = Mutex::new(None);
/// Saves committed so far (the window notices a change).
static SAVES: AtomicU64 = AtomicU64::new(0);

/// Set by the host: which save the game is playing.
pub fn set_slot(saves_json: PathBuf, id: String, thumbs: PathBuf) {
    *SLOT.lock().unwrap() = Some((saves_json, id, thumbs));
}

/// The game committed its save data (fsp-srv).
pub fn game_saved() {
    SAVES.fetch_add(1, Ordering::Relaxed);
}

/// Save data written to since its last commit (their folders), and whether
/// the game is being stopped. On a console writes only count once committed;
/// here they go straight to the files, so a game must not be stopped between
/// a write and its commit.
struct Pending {
    roots: Vec<PathBuf>,
    stopping: bool,
}
static PENDING: Mutex<Pending> = Mutex::new(Pending { roots: Vec::new(), stopping: false });

fn pending() -> std::sync::MutexGuard<'static, Pending> {
    PENDING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs a change to the save data in `root`; None (nothing done) once the
/// game is being stopped.
pub fn write<T>(root: &std::path::Path, f: impl FnOnce() -> T) -> Option<T> {
    let mut p = pending();
    if p.stopping {
        return None;
    }
    if !p.roots.iter().any(|r| r == root) {
        if crate::env_flag!("SWRC_SAVELOG") {
            eprintln!("[save] writing {}", root.display());
        }
        p.roots.push(root.to_path_buf());
    }
    let r = f();
    drop(p);
    // Testing: saves that take long.
    static SLOW: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let slow = *SLOW.get_or_init(|| std::env::var("SWRC_SLOW_SAVE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0));
    if slow > 0 {
        std::thread::sleep(std::time::Duration::from_millis(slow));
    }
    Some(r)
}

/// The save data in `root` (None: all of it) was committed.
pub fn committed(root: Option<&std::path::Path>) {
    let mut p = pending();
    p.roots.retain(|r| root.is_some_and(|x| x != r));
    if crate::env_flag!("SWRC_SAVELOG") {
        eprintln!("[save] committed ({} still open)", p.roots.len());
    }
    drop(p);
    DISK.commit(root);
}

/// Files and folders of the save data changed since they were last on the
/// drive for certain. A commit answers the game at once and a thread of its
/// own puts them there (fsync), so a power cut soon after a save doesn't lose
/// it; left to the system that takes up to half a minute (Linux). Only what
/// changed is synced, never the whole drive: the shader cache being written
/// beside it would make that long. SWRC_NO_SAVE_SYNC=1 leaves it to the
/// system.
#[derive(Default)]
struct Changed {
    files: BTreeSet<PathBuf>,
    dirs: BTreeSet<PathBuf>,
}

impl Changed {
    /// `path` was made, removed or renamed: its folder changed.
    fn entry(&mut self, path: &Path) {
        if let Some(d) = path.parent() {
            self.dirs.insert(d.to_path_buf());
        }
    }
    /// `from`, a file or a folder, is `to` now.
    fn renamed(&mut self, from: &Path, to: &Path) {
        for set in [&mut self.files, &mut self.dirs] {
            let moved: Vec<PathBuf> = set.iter().filter(|p| p.starts_with(from)).cloned().collect();
            for old in moved {
                set.remove(&old);
                // (Joining an empty rest would end the path in a slash.)
                let rest = old.strip_prefix(from).unwrap_or(Path::new(""));
                set.insert(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) });
            }
        }
        self.entry(from);
        self.entry(to);
    }
    /// Takes out what is under `root` (None: everything).
    fn take(&mut self, root: Option<&Path>) -> Changed {
        let under = |set: &mut BTreeSet<PathBuf>| {
            let (out, keep) = std::mem::take(set).into_iter().partition(|p| root.is_none_or(|r| p.starts_with(r)));
            *set = keep;
            out
        };
        Changed { files: under(&mut self.files), dirs: under(&mut self.dirs) }
    }
    fn add(&mut self, mut more: Changed) {
        self.files.append(&mut more.files);
        self.dirs.append(&mut more.dirs);
    }
    fn is_empty(&self) -> bool {
        self.files.is_empty() && self.dirs.is_empty()
    }
    /// Puts it on the drive: the files, then the folders that name them,
    /// innermost first. What is gone since needs nothing. The bytes synced,
    /// and the first failure.
    fn sync(&self) -> (u64, Option<(PathBuf, std::io::Error)>) {
        let (mut bytes, mut failed) = (0, None);
        for p in &self.files {
            // Windows flushes only through a handle that may write.
            let r = std::fs::OpenOptions::new().read(true).write(cfg!(windows)).open(p).and_then(|f| {
                bytes += f.metadata().map_or(0, |m| m.len());
                f.sync_all()
            });
            note_failure(&mut failed, p, r);
        }
        // (NTFS keeps folders in its journal, which flushing a file writes.)
        #[cfg(unix)]
        for p in self.dirs.iter().rev() {
            note_failure(&mut failed, p, std::fs::File::open(p).and_then(|d| d.sync_all()));
        }
        (bytes, failed)
    }
}

fn note_failure(failed: &mut Option<(PathBuf, std::io::Error)>, p: &Path, r: std::io::Result<()>) {
    if let Err(e) = r
        && e.kind() != std::io::ErrorKind::NotFound
        && failed.is_none()
    {
        *failed = Some((p.to_path_buf(), e));
    }
}

/// What the game changed, and what the disk thread is to put on the drive.
struct Disk {
    state: Mutex<DiskState>,
    cv: Condvar,
}

struct DiskState {
    changed: Changed,
    /// Committed, not yet taken by the thread.
    queued: Changed,
    /// Being written now.
    busy: bool,
    running: bool,
}

static DISK: Disk = Disk::new();

impl Disk {
    const fn new() -> Disk {
        Disk {
            state: Mutex::new(DiskState {
                changed: Changed { files: BTreeSet::new(), dirs: BTreeSet::new() },
                queued: Changed { files: BTreeSet::new(), dirs: BTreeSet::new() },
                busy: false,
                running: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DiskState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn commit(&'static self, root: Option<&Path>) {
        let mut s = self.lock();
        let now = s.changed.take(root);
        if now.is_empty() || crate::env_flag!("SWRC_NO_SAVE_SYNC") {
            return;
        }
        s.queued.add(now);
        if !s.running {
            s.running = std::thread::Builder::new().name("save-sync".into()).spawn(move || self.run()).is_ok();
        }
        self.cv.notify_all();
    }

    /// The disk thread. Commits that come while it works go together next.
    fn run(&self) {
        let mut s = self.lock();
        loop {
            while s.queued.is_empty() {
                s = self.cv.wait(s).unwrap_or_else(|e| e.into_inner());
            }
            let now = std::mem::take(&mut s.queued);
            s.busy = true;
            drop(s);
            let t = std::time::Instant::now();
            let (bytes, failed) = now.sync();
            if crate::env_flag!("SWRC_SAVELOG") {
                eprintln!("[save] on the drive: {} files ({} KB), {} folders in {:.1} ms", now.files.len(), bytes / 1024, now.dirs.len(), t.elapsed().as_secs_f64() * 1e3);
            }
            if let Some((p, e)) = failed {
                eprintln!("swrc: the save may not be on the drive yet: {}: {e}", p.display());
            }
            s = self.lock();
            s.busy = false;
            self.cv.notify_all();
        }
    }

    /// See [`settled`].
    fn settled<T>(&self, limit: std::time::Duration, mut change: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
        use std::io::ErrorKind::{AlreadyExists, NotFound};
        // (Busy before: it may finish between the refusal and this look.)
        let busy = self.lock().is_busy();
        match change() {
            Err(e) if cfg!(windows) && !matches!(e.kind(), NotFound | AlreadyExists) && (busy || self.lock().is_busy()) => {
                self.wait(limit);
                change()
            }
            r => r,
        }
    }

    /// Waits until everything committed is on the drive; false after `limit`.
    fn wait(&self, limit: std::time::Duration) -> bool {
        let s = self.lock();
        !self.cv.wait_timeout_while(s, limit, |s| s.is_busy()).unwrap_or_else(|e| e.into_inner()).0.is_busy()
    }
}

impl DiskState {
    fn is_busy(&self) -> bool {
        self.busy || !self.queued.is_empty()
    }
}

/// Within [`write`]: the save file `path` was written to or resized.
pub fn changed_file(path: &Path) {
    DISK.lock().changed.files.insert(path.to_path_buf());
}

/// Within [`write`]: `path` was made or removed.
pub fn changed_entry(path: &Path) {
    DISK.lock().changed.entry(path);
}

/// Within [`write`]: `from` was renamed to `to`.
pub fn renamed(from: &Path, to: &Path) {
    DISK.lock().changed.renamed(from, to);
}

/// Does a removal or rename in the save data. The disk thread has a file open
/// while it syncs it, and Windows renames no folder with an open file inside
/// (nor removes one on some drives): refused then, the change is made again
/// once the commits are on the drive, 5 s at most.
pub fn settled<T>(change: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    DISK.settled(std::time::Duration::from_secs(5), change)
}

/// Before the program ends: committed saves on the drive, waiting at most
/// `limit` (a drive may no longer answer).
pub fn on_drive(limit: std::time::Duration) {
    // Once is enough: `finish` waits, then the program's end does.
    static GAVE_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !GAVE_UP.load(Ordering::Relaxed) && !DISK.wait(limit) {
        GAVE_UP.store(true, Ordering::Relaxed);
        eprintln!("swrc: the save was still being written to the drive");
    }
}

#[cfg(test)]
pub fn reset_for_tests() {
    let mut p = pending();
    p.roots.clear();
    p.stopping = false;
}

/// Before the game is stopped: waits for a save in progress to be committed
/// (at most `limit`; a game may write without ever committing), then lets
/// no more writes through and sees that it is all on the drive.
pub fn finish(limit: std::time::Duration) {
    let end = std::time::Instant::now() + limit;
    stop_writes(end);
    DISK.commit(None);
    on_drive(end.saturating_duration_since(std::time::Instant::now()).max(std::time::Duration::from_secs(1)));
}

fn stop_writes(end: std::time::Instant) {
    let mut waited = false;
    loop {
        let late = std::time::Instant::now() >= end;
        // Held while a write is under way: on a drive that no longer
        // answers, for good.
        let mut p = match PENDING.try_lock() {
            Ok(p) => p,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) if late => {
                eprintln!("swrc: the save wasn't written in time");
                return;
            }
            Err(std::sync::TryLockError::WouldBlock) => {
                waited = true;
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
        };
        if p.roots.is_empty() || late {
            p.stopping = true;
            if waited {
                eprintln!("swrc: {}", if p.roots.is_empty() { "the save was finished first" } else { "the save wasn't committed in time" });
            }
            return;
        }
        drop(p);
        waited = true;
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub fn saves() -> u64 {
    SAVES.load(Ordering::Relaxed)
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A window picture (0xRRGGBB a pixel) made small, for a save's card.
pub fn small(base: &[u32], w: usize, h: usize) -> crate::display::Frame {
    let (sw, sh) = (w.min(480), (h * w.min(480) / w).max(1));
    let mut rgba = Vec::with_capacity(sw * sh * 4);
    for y in 0..sh {
        for x in 0..sw {
            // The mean of 2 x 2 points, so edges aren't jagged.
            let at = |x2: usize, y2: usize| base[(y2 * h / (2 * sh)) * w + x2 * w / (2 * sw)];
            let p = [at(2 * x, 2 * y), at(2 * x + 1, 2 * y), at(2 * x, 2 * y + 1), at(2 * x + 1, 2 * y + 1)];
            rgba.extend([16, 8, 0].map(|s| (p.iter().map(|v| v >> s & 0xff).sum::<u32>() / 4) as u8));
            rgba.push(255);
        }
    }
    crate::display::Frame { width: sw as u32, height: sh as u32, rgba }
}

/// The picture with the most to see: the widest spread of brightness. A
/// black screen with a "Saving..." box has little. Of equals the newest.
pub fn liveliest(shots: &[crate::display::Frame]) -> Option<&crate::display::Frame> {
    shots.iter().max_by_key(|f| {
        let (mut n, mut sum, mut sq) = (0u64, 0u64, 0u64);
        for p in f.rgba.as_chunks::<4>().0 {
            let l = (p[0] as u64 * 3 + p[1] as u64 * 6 + p[2] as u64) / 10;
            (n, sum, sq) = (n + 1, sum + l, sq + l * l);
        }
        (n * sq - sum * sum) / (n * n).max(1)
    })
}

/// Records a save (called by the window with the picture on screen):
/// `<id>_saved.bmp` and "saved_at" in saves.json.
pub fn record(frame: &crate::display::Frame) {
    let Some((json, id, thumbs)) = SLOT.lock().unwrap().clone() else { return };
    let _ = std::fs::create_dir_all(&thumbs);
    let _ = frame.write_bmp(&thumbs.join(format!("{id}_saved.bmp")));
    // Read, changed and written under saves.json's lock (Homeport writes it
    // too); a short wait, then on without.
    let _lock = swrc_profiles::FileLock::acquire(&json, std::time::Duration::from_secs(2));
    let Some(mut v) = std::fs::read_to_string(&json)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    else {
        return;
    };
    if let Some(slots) = v.get_mut("slots").and_then(|s| s.as_array_mut()) {
        for s in slots {
            if s.get("id").and_then(|x| x.as_str()) == Some(id.as_str()) {
                s["saved_at"] = now().into();
            }
        }
    }
    // Whole or not at all: a crash here must not cost the list of saves.
    let _ = swrc_profiles::write_atomic(&json, v.to_string().as_bytes());
}

/// (year, month 1-12, day, weekday 0 = Sunday, hour, minute) in local time.
fn local(secs: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
        let t = (secs + 11_644_473_600) * 10_000_000;
        let ft = FILETIME {
            dwLowDateTime: t as u32,
            dwHighDateTime: (t >> 32) as u32,
        };
        let (mut utc, mut loc): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
        if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut loc) == 0 {
            return None;
        }
        Some((
            loc.wYear as i32,
            loc.wMonth as u32,
            loc.wDay as u32,
            loc.wDayOfWeek as u32,
            loc.wHour as u32,
            loc.wMinute as u32,
        ))
    }
    #[cfg(unix)]
    unsafe {
        let t = secs as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return None;
        }
        Some((
            tm.tm_year + 1900,
            tm.tm_mon as u32 + 1,
            tm.tm_mday as u32,
            tm.tm_wday as u32,
            tm.tm_hour as u32,
            tm.tm_min as u32,
        ))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = secs;
        None
    }
}

/// "Mon 1 Dec, 9:41 pm" (with the year when it isn't this year).
pub fn date_text(secs: u64) -> String {
    let Some((y, mo, d, wd, h, mi)) = local(secs) else { return String::new() };
    let this_year = local(now()).map(|t| t.0).unwrap_or(y);
    let day = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][wd as usize % 7];
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo as usize + 11) % 12];
    let (h12, ampm) = (if h % 12 == 0 { 12 } else { h % 12 }, if h < 12 { "am" } else { "pm" });
    let year = if y != this_year { format!(" {y}") } else { String::new() };
    format!("{day} {d} {month}{year}, {h12}:{mi:02} {ampm}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_save_shows_the_game_not_the_black_screen() {
        use super::{liveliest, small};
        let scene: Vec<u32> = (0..1280 * 720).map(|i| if i / 1280 / 90 % 2 == 0 { 0x40a040 } else { 0xe0e0ff }).collect();
        let mut saving = vec![0u32; 1280 * 720];
        saving[300 * 1280..300 * 1280 + 4000].fill(0xffffff);
        let shots = [small(&scene, 1280, 720), small(&saving, 1280, 720), small(&[0; 64], 8, 8)];
        assert_eq!((shots[0].width, shots[0].height, shots[0].rgba.len()), (480, 270, 480 * 270 * 4));
        assert!(liveliest(&shots).unwrap().rgba == shots[0].rgba);
    }

    #[test]
    fn dates_read_plainly() {
        let t = super::date_text(1_796_185_064);
        assert!(t.contains(", ") && (t.ends_with("am") || t.ends_with("pm")), "{t}");
    }

    #[test]
    fn what_a_save_changed_is_followed_and_synced() {
        use super::{Changed, Path};
        let dir = std::env::temp_dir().join(format!("swrc-save-sync-{}", std::process::id()));
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(a.join("slot")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("slot/new.tmp"), [7; 5000]).unwrap();
        std::fs::write(b.join("other"), [1; 10]).unwrap();
        let mut c = Changed::default();
        for f in [a.join("slot/new.tmp"), a.join("gone"), b.join("other")] {
            c.entry(&f);
            c.files.insert(f);
        }
        // Written beside the old one, then put in its place; then the whole
        // folder renamed.
        std::fs::rename(a.join("slot/new.tmp"), a.join("slot/main")).unwrap();
        c.renamed(&a.join("slot/new.tmp"), &a.join("slot/main"));
        std::fs::rename(a.join("slot"), a.join("slot0")).unwrap();
        c.renamed(&a.join("slot"), &a.join("slot0"));
        let list = |v: &std::collections::BTreeSet<super::PathBuf>| v.iter().cloned().collect::<Vec<_>>();
        // A commit takes its own save data only.
        let now = c.take(Some(&a));
        assert_eq!(list(&now.files), [a.join("gone"), a.join("slot0/main")]);
        assert_eq!(list(&now.dirs), [a.clone(), a.join("slot0")]);
        assert_eq!(list(&c.files), [b.join("other")]);
        // A file removed since is no failure; one that can't be synced is.
        let (bytes, failed) = now.sync();
        assert!(bytes == 5000 && failed.is_none(), "{bytes} {failed:?}");
        assert!(c.take(None).sync().1.is_none() && c.is_empty());
        let mut bad = None;
        super::note_failure(&mut bad, Path::new("x"), Err(std::io::ErrorKind::StorageFull.into()));
        assert!(bad.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_commit_returns_at_once_and_the_end_waits_for_the_drive() {
        use std::time::Duration;
        let disk: &'static super::Disk = Box::leak(Box::new(super::Disk::new()));
        let file = std::env::temp_dir().join(format!("swrc-save-wait-{}", std::process::id()));
        std::fs::write(&file, [3; 100]).unwrap();
        assert!(disk.wait(Duration::ZERO), "nothing to wait for");
        for _ in 0..20 {
            disk.lock().changed.files.insert(file.clone());
            disk.commit(None);
            assert!(disk.wait(Duration::from_secs(20)));
            let s = disk.lock();
            assert!(!s.busy && s.queued.is_empty() && s.changed.is_empty());
        }
        // A drive that no longer answers: the end comes anyway.
        disk.lock().busy = true;
        assert!(!disk.wait(Duration::from_millis(20)));
        let _ = std::fs::remove_file(&file);
    }

    /// A game that commits and at once renames the save's folder: the disk
    /// thread has a file in it open, and the rename works all the same.
    #[test]
    fn a_folder_is_renamed_while_its_file_is_synced() {
        use std::time::{Duration, Instant};
        let base = std::env::temp_dir().join(format!("swrc-save-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::write(a.join("main"), [5; 100]).unwrap();
        let disk = super::Disk::new();
        let open = std::fs::OpenOptions::new().read(true).write(true).open(a.join("main")).unwrap();
        disk.lock().busy = true;
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                drop(open);
                disk.lock().busy = false;
                disk.cv.notify_all();
            });
            if cfg!(windows) {
                assert!(std::fs::rename(&a, &b).is_err(), "Windows allows this now: settled isn't needed");
            }
            disk.settled(Duration::from_secs(10), || std::fs::rename(&a, &b)).unwrap();
        });
        assert_eq!(std::fs::read(b.join("main")).unwrap(), [5; 100]);
        // An answer that has nothing to do with the thread comes at once.
        disk.lock().busy = true;
        let t = Instant::now();
        assert!(disk.settled(Duration::from_secs(10), || std::fs::rename(&a, &b)).is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&base);
    }
}
