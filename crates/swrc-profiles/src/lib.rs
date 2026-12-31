//! Player profiles, Homeport-wide, as on a Switch: each has an account id
//! that never changes (the user id the game sees), a name, a colour and a
//! picture (avatar.rs).
//! They're kept in profiles.json beside Homeport's settings, synced between
//! linked machines (merged by id: the newer name, colour and picture win) and shared
//! by every game. A save slot (saves.json in the game's folder) records the
//! profiles that have played it in "players".
//!
//! Used by the game launcher (`swrc run`: Who's playing?, then that
//! profile's saves) and by Homeport (the Profiles window, save sync).

pub mod avatar;
pub mod conversion;
pub mod headroom;
pub mod hints;
pub mod language;
pub mod live_support;
pub mod online_id;
pub mod onebar;
pub mod gamestats;
pub mod scrub;
pub mod shaderprep;
pub mod readiness;
pub mod support;
pub mod sysinfo;
pub mod warmshare;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Writes `path` whole or not at all: the bytes go to a temporary file
/// beside it (flushed to the disk), which then takes its place. A crash, a
/// full disk or a power cut while writing leaves the old file as it was,
/// never half of the new one (saves.json, which lists a game's saves, was
/// written in place by the launcher, the game and Homeport).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()));
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // A virus scanner or indexer may hold the old file for a moment.
    let mut tries = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if tries < 10 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

/// The text of `path`; None only when there is no such file. Any other error
/// (another program has it open, a bad card) is tried again for a moment and
/// then told apart: whoever takes it for "no file" writes a new, empty one
/// over it. Text that isn't UTF-8 comes back with its bad parts replaced (it
/// won't parse, and counts as damaged).
pub fn read_text(path: &Path) -> std::io::Result<Option<String>> {
    let mut tries = 0;
    loop {
        match std::fs::read(path) {
            Ok(b) => return Ok(Some(String::from_utf8_lossy(&b).into_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if tries == 5 => return Err(e),
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
        tries += 1;
    }
}

/// How many earlier logs are kept beside each (`prepare.1.log`,
/// `prepare.2.log`: the one before, and the one before that).
pub const LOGS_KEPT: usize = 2;

/// The earlier copies of `log` that are kept, newest first: for
/// `prepare.log`, `prepare.1.log` and `prepare.2.log`.
pub fn older_logs(log: &Path) -> Vec<PathBuf> {
    let (stem, ext) = (log.file_stem().unwrap_or_default().to_string_lossy(), log.extension().map(|e| e.to_string_lossy()));
    (1..=LOGS_KEPT)
        .map(|n| log.with_file_name(match &ext {
            Some(e) => format!("{stem}.{n}.{e}"),
            None => format!("{stem}.{n}"),
        }))
        .collect()
}

/// Before a new `log` is started: the old one becomes `<name>.1.log`, that
/// one `<name>.2.log`, and the oldest goes. A player who tries again still
/// has the log of the try that failed. An empty log isn't kept.
pub fn rotate_log(log: &Path) {
    if std::fs::metadata(log).map_or(true, |m| m.len() == 0) {
        return;
    }
    let older = older_logs(log);
    let _ = std::fs::remove_file(&older[LOGS_KEPT - 1]);
    for n in (1..LOGS_KEPT).rev() {
        let _ = std::fs::rename(&older[n - 1], &older[n]);
    }
    let _ = std::fs::rename(log, &older[0]);
}

/// `rotate_log`, then `make` (which starts the new log).
pub fn rotate_then<T>(log: &Path, make: impl FnOnce() -> T) -> T {
    rotate_log(log);
    make()
}

/// The most last_run.log may grow to, and what stays of it then: how the
/// game started, and what it said last.
pub const LOG_MOST: u64 = 32 << 20;
const LOG_START: u64 = 1 << 20;
const LOG_END: u64 = 3 << 20;

/// Cuts the middle out of `log` when it has grown long (hours of a chatty
/// game). For a game that writes at the file's end wherever that is. The
/// file's new length, if it was cut.
pub fn cut_log(log: &Path, most: u64) -> Option<u64> {
    cut_log_at(log, most, LOG_START, LOG_END)
}

fn cut_log_at(log: &Path, most: u64, start: u64, end: u64) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let len = std::fs::metadata(log).ok()?.len();
    if len <= most.max(start + end) {
        return None;
    }
    let mut last = Vec::new();
    let mut f = std::fs::File::open(log).ok()?;
    f.seek(SeekFrom::Start(len - end)).ok()?;
    f.read_to_end(&mut last).ok()?;
    drop(f);
    std::fs::OpenOptions::new().write(true).open(log).and_then(|f| f.set_len(start)).ok()?;
    let mut f = std::fs::OpenOptions::new().append(true).open(log).ok()?;
    let _ = f.write_all(b"\n[...] (Homeport left out what was here: the log had grown long)\n");
    let _ = f.write_all(&last);
    std::fs::metadata(log).ok().map(|m| m.len())
}

/// Held while a file is read, changed and written back (saves.json,
/// peers.json): Homeport, its sync helper, a Steam launch and the game's
/// launcher are separate programs, and each used to read the file, change
/// it and write it, losing whatever another wrote in between. The lock is a
/// file beside it (`<name>.lock`), made with create-new; one left by a
/// program that died is taken over after [`LOCK_STALE`]. A thread that holds
/// it may take it again (nested).
pub struct FileLock {
    path: PathBuf,
}

/// A lock file this old belongs to a program that stopped without removing
/// it (the work it guards takes well under a second; copying a large save,
/// seconds).
pub const LOCK_STALE: std::time::Duration = std::time::Duration::from_secs(60);

thread_local! {
    static HELD: std::cell::RefCell<Vec<(PathBuf, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl FileLock {
    /// The lock for `file`, waiting up to `wait` for another holder; None
    /// when it couldn't be had (the caller goes on without, as before).
    pub fn acquire(file: &Path, wait: std::time::Duration) -> Option<FileLock> {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let path = file.with_file_name(format!("{name}.lock"));
        let nested = HELD.with(|h| {
            let mut h = h.borrow_mut();
            h.iter_mut().find(|(p, _)| *p == path).map(|e| e.1 += 1).is_some()
        });
        if nested {
            return Some(FileLock { path });
        }
        let start = std::time::Instant::now();
        let until = start + wait;
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = write!(f, "{}", std::process::id());
                    HELD.with(|h| h.borrow_mut().push((path.clone(), 1)));
                    return Some(FileLock { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        // (Or from the future: the clock was put back since.)
                        .is_ok_and(|t| t.elapsed().unwrap_or_else(|e| e.duration()) > LOCK_STALE);
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                }
                // Windows, while the holder's file is just being removed: it
                // is free in a moment. (Taken for a read-only folder, the
                // caller went on without the lock.)
                Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && start.elapsed() < std::time::Duration::from_millis(500) => {}
                // No folder, read-only: there is nothing to guard.
                Err(_) => return None,
            }
            if std::time::Instant::now() >= until {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let last = HELD.with(|h| {
            let mut h = h.borrow_mut();
            match h.iter().position(|(p, _)| *p == self.path) {
                Some(i) if h[i].1 > 1 => {
                    h[i].1 -= 1;
                    false
                }
                Some(i) => {
                    h.remove(i);
                    true
                }
                None => false,
            }
        });
        if last {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// How long a writer waits for another to finish with a file.
pub const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A profile's account id (the console's user id).
pub type Uid = [u8; 16];

/// The colours a profile can have (0RGB); new ones take the first unused.
pub const COLOURS: [u32; 8] = [0x2f7fd8, 0xe0603a, 0x3aa65a, 0xb05ad0, 0xd8b030, 0x30b0b0, 0xd84f86, 0x7a8a99];

/// The most profiles there can be (a console's limit).
pub const MAX: usize = 8;

/// One profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub id: Uid,
    pub name: String,
    /// 0RGB.
    pub colour: u32,
    /// The picture (avatar::NAMES).
    pub avatar: u8,
    /// Packed character options; absent profiles use avatar::DEFAULT_LOOK.
    pub look: Option<u32>,
    /// When the name, colour, picture or character look last changed (the newer one wins in
    /// sync).
    pub modified: u64,
    /// Removed here: hidden, never deleted (sync doesn't carry removals,
    /// and saves keep pointing at the id).
    pub hidden: bool,
    /// The game it played last and when ("Last played ...").
    pub last_game: String,
    pub last_played: u64,
}

/// The id of the n-th player of earlier versions (1-based):
/// "swrc-local-user1", ...2 (from 10 the number takes the last two
/// characters). Animal Crossing's islands link residents to these, so
/// profiles made from those players keep them.
pub fn local_user_id(n: usize) -> Uid {
    let mut id = *b"swrc-local-user1";
    let digits = format!("{n}");
    let d = digits.as_bytes();
    id[16 - d.len()..].copy_from_slice(d);
    id
}

/// The id as 32 hex digits (as stored).
pub fn hex(id: &Uid) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// An id from 32 hex digits (never all zeros: that is no user).
pub fn parse(s: &str) -> Option<Uid> {
    if s.len() != 32 {
        return None;
    }
    let mut id = [0u8; 16];
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    (id != [0; 16]).then_some(id)
}

/// A new random id: never one of the earlier players' ids, never zero,
/// never one in `taken`.
pub fn new_id(taken: &[Uid]) -> Uid {
    use std::hash::{BuildHasher, Hasher};
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        let mut id = [0u8; 16];
        for (i, half) in id.chunks_mut(8).enumerate() {
            // RandomState is seeded from the OS's random source.
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_usize(i);
            h.write_u64(N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0),
            );
            half.copy_from_slice(&h.finish().to_le_bytes());
        }
        if id != [0; 16] && !id.starts_with(b"swrc-local-us") && !taken.contains(&id) {
            return id;
        }
    }
}

/// When a name is changed by hand: now, but always later than the time it
/// replaces (`prev`), so the change counts as the latest in sync even when
/// another computer's clock is ahead of this one's.
pub fn rename_stamp(prev: u64) -> u64 {
    now_secs().max(prev + 1)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Homeport's settings folder: `settings` beside Homeport when that folder
/// exists (portable: Homeport, its games and its settings back up as one
/// folder), else %APPDATA%\swrc or ~/.config/swrc.
pub fn config_dir() -> Option<PathBuf> {
    portable_dir().or_else(user_config_dir)
}

/// The portable settings folder, `settings` beside Homeport, if there is
/// one. A runner kept in `runtimes/` uses the one beside its Homeport.
pub fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent()?.to_path_buf();
    if dir.file_name().is_some_and(|n| n == "runtimes") {
        dir = dir.parent()?.to_path_buf();
    }
    let d = dir.join("settings");
    d.is_dir().then_some(d)
}

/// The settings folder in the user's profile (%APPDATA%\swrc, or
/// ~/.config/swrc), used when Homeport isn't portable.
pub fn user_config_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("swrc"))
}

/// Where the profiles are kept: profiles.json in the settings folder
/// (SWRC_PROFILES=FILE elsewhere, for tests).
pub fn store_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("SWRC_PROFILES") {
        return Some(PathBuf::from(p));
    }
    Some(config_dir()?.join("profiles.json"))
}

/// The game folders in Homeport's library (its settings' "games").
pub fn library_games() -> Vec<PathBuf> {
    config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("homeport.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("games")?.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|g| g.as_str().map(PathBuf::from))
        .collect()
}

/// A name as a console keeps it: trimmed, at most 32 bytes.
pub fn clean_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > 32 {
            break;
        }
        out.push(c);
    }
    out
}

fn profile_from_json(v: &Value) -> Option<Profile> {
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default();
    let num = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    let name = clean_name(text("name"));
    let colour = u32::from_str_radix(text("colour").trim_start_matches('#'), 16).unwrap_or(COLOURS[0]) & 0xff_ffff;
    // Profiles from before pictures: one picked by their colour.
    let avatar = v
        .get("avatar")
        .and_then(|x| x.as_u64())
        .map(|a| a as u8 % avatar::COUNT)
        .unwrap_or_else(|| COLOURS.iter().position(|c| *c == colour).unwrap_or(0) as u8 % avatar::COUNT);
    let look = v.get("look").and_then(|x| x.as_u64()).map(|x| avatar::normalise_look(x as u32));
    Some(Profile {
        id: parse(text("id"))?,
        name: if name.is_empty() { "Player".into() } else { name },
        colour,
        avatar,
        look,
        modified: num("modified"),
        hidden: v.get("hidden").and_then(|x| x.as_bool()).unwrap_or(false),
        last_game: text("last_game").chars().take(80).collect(),
        last_played: num("last_played"),
    })
}

fn profile_to_json(p: &Profile, with_hidden: bool) -> Value {
    let mut v = json!({
        "id": hex(&p.id),
        "name": p.name,
        "colour": format!("#{:06x}", p.colour),
        "avatar": p.avatar,
        "modified": p.modified,
        "last_game": p.last_game,
        "last_played": p.last_played,
    });
    if with_hidden && p.hidden {
        v["hidden"] = true.into();
    }
    if let Some(look) = p.look {
        v["look"] = avatar::normalise_look(look).into();
    }
    v
}

/// Profiles from a list sent by another machine (or stored).
pub fn from_list(v: &Value) -> Vec<Profile> {
    let mut out: Vec<Profile> = Vec::new();
    for p in v.as_array().into_iter().flatten().filter_map(profile_from_json) {
        if !out.iter().any(|q| q.id == p.id) {
            out.push(p);
        }
    }
    out
}

/// Every profile on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Store {
    pub profiles: Vec<Profile>,
    /// The profile chosen last here.
    pub last: Option<Uid>,
    /// The players of earlier versions (users.json) were made profiles.
    pub migrated: bool,
    /// The file is there but couldn't be read: this isn't what is in it, so
    /// it's never written over it.
    unread: bool,
}

impl Store {
    pub fn from_json(v: &Value) -> Store {
        Store {
            profiles: from_list(v.get("profiles").unwrap_or(&Value::Null)),
            last: v.get("last").and_then(|x| x.as_str()).and_then(parse),
            migrated: v.get("migrated").and_then(|x| x.as_bool()).unwrap_or(false),
            unread: false,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "profiles": self.profiles.iter().map(|p| profile_to_json(p, true)).collect::<Vec<_>>(),
            "last": self.last.as_ref().map(hex),
            "migrated": self.migrated,
        })
    }

    pub fn load(path: &Path) -> Store {
        let text = match read_text(path) {
            Ok(t) => t.filter(|t| !t.trim().is_empty()),
            Err(_) => return Store { unread: true, ..Store::default() },
        };
        let parsed = text.as_deref().map(|t| serde_json::from_str::<Value>(t).ok().filter(Value::is_object));
        // A damaged one is kept aside before a new one replaces it.
        if let Some(None) = parsed {
            let _ = std::fs::copy(path, path.with_extension("json.damaged"));
        }
        parsed.flatten().map(|v| Store::from_json(&v)).unwrap_or_default()
    }

    /// Writes the store (through a temporary file, so a reader never sees
    /// half of it).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if self.unread {
            return Err(std::io::Error::other("the profiles couldn't be read just now"));
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_atomic(path, serde_json::to_string_pretty(&self.to_json()).unwrap_or_default().as_bytes())
    }

    /// This machine's profiles, with the players of earlier versions made
    /// profiles the first time (from every game in Homeport's library), and
    /// "Player" when there are none at all. Saved when that changed it.
    pub fn load_default() -> Store {
        let Some(path) = store_path() else {
            let mut s = Store::default();
            s.ensure_one();
            return s;
        };
        let mut s = Store::load(&path);
        let before = s.clone();
        if !s.migrated {
            for game in library_games() {
                s.migrate_game(&game);
            }
            s.migrated = true;
        }
        s.ensure_one();
        if s != before {
            let _ = s.save(&path);
        }
        s
    }

    /// The profiles shown (not removed here).
    pub fn visible(&self) -> Vec<&Profile> {
        self.profiles.iter().filter(|p| !p.hidden).collect()
    }

    pub fn get(&self, id: &Uid) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == *id)
    }

    pub fn get_mut(&mut self, id: &Uid) -> Option<&mut Profile> {
        self.profiles.iter_mut().find(|p| p.id == *id)
    }

    fn free_colour(&self) -> u32 {
        let used: Vec<u32> = self.visible().iter().map(|p| p.colour).collect();
        COLOURS
            .iter()
            .copied()
            .find(|c| !used.contains(c))
            .unwrap_or(COLOURS[self.profiles.len() % COLOURS.len()])
    }

    fn free_avatar(&self) -> u8 {
        let used: Vec<u8> = self.visible().iter().map(|p| p.avatar).collect();
        (0..avatar::COUNT)
            .find(|a| !used.contains(a))
            .unwrap_or(self.profiles.len() as u8 % avatar::COUNT)
    }

    /// Adds a profile with this id (or shows it again, if it was removed
    /// here). Its id.
    pub fn add_with_id(&mut self, id: Uid, name: &str) -> Uid {
        if let Some(p) = self.get_mut(&id) {
            p.hidden = false;
            return id;
        }
        let colour = self.free_colour();
        let avatar = self.free_avatar();
        let name = clean_name(name);
        self.profiles.push(Profile {
            id,
            name: if name.is_empty() { "Player".into() } else { name },
            colour,
            avatar,
            look: None,
            modified: now_secs(),
            hidden: false,
            last_game: String::new(),
            last_played: 0,
        });
        id
    }

    /// The name a newly added profile gets by default.
    pub fn next_name(&self) -> String {
        let n = (1..)
            .find(|n| {
                let name = if *n == 1 { "Player".to_string() } else { format!("Player {n}") };
                !self.visible().iter().any(|p| p.name == name)
            })
            .unwrap();
        if n == 1 { "Player".to_string() } else { format!("Player {n}") }
    }

    /// A new profile, "Player N" (the first N no shown profile is called),
    /// with a new random id. Its id.
    pub fn add(&mut self) -> Uid {
        let taken: Vec<Uid> = self.profiles.iter().map(|p| p.id).collect();
        let name = self.next_name();
        self.add_with_id(new_id(&taken), &name)
    }

    /// Adds a profile with the player's chosen name. Empty names use the
    /// same default as `add`.
    pub fn add_named(&mut self, name: &str) -> Uid {
        let name = clean_name(name);
        let name = if name.is_empty() { self.next_name() } else { name };
        let taken: Vec<Uid> = self.profiles.iter().map(|p| p.id).collect();
        self.add_with_id(new_id(&taken), &name)
    }

    /// At least one profile: "Player", the first player of earlier versions.
    pub fn ensure_one(&mut self) {
        if self.visible().is_empty() {
            self.add_with_id(local_user_id(1), "Player");
        }
    }

    /// At least `n` shown profiles (tests: SWRC_USERS=n), the missing ones
    /// "Player N" with the earlier versions' ids (local_user_id(N)).
    pub fn ensure_count(&mut self, n: usize) {
        let mut k = 1;
        while self.visible().len() < n.min(MAX) {
            let id = local_user_id(k);
            if self.get(&id).is_none_or(|p| p.hidden) {
                self.add_with_id(id, &if k == 1 { "Player".to_string() } else { format!("Player {k}") });
            }
            k += 1;
        }
    }

    pub fn rename(&mut self, id: &Uid, name: &str) {
        let name = clean_name(name);
        if let Some(p) = self.get_mut(id)
            && !name.is_empty()
            && p.name != name
        {
            p.name = name;
            p.modified = rename_stamp(p.modified);
        }
    }

    pub fn set_colour(&mut self, id: &Uid, colour: u32) {
        if let Some(p) = self.get_mut(id)
            && p.colour != colour & 0xff_ffff
        {
            p.colour = colour & 0xff_ffff;
            p.modified = now_secs();
        }
    }

    pub fn set_avatar(&mut self, id: &Uid, avatar: u8) {
        let avatar = avatar % avatar::COUNT;
        if let Some(p) = self.get_mut(id)
            && p.avatar != avatar
        {
            p.avatar = avatar;
            p.modified = now_secs();
        }
    }

    pub fn set_look(&mut self, id: &Uid, look: u32) {
        let look = avatar::normalise_look(look);
        if let Some(p) = self.get_mut(id)
            && p.look != Some(look)
        {
            p.look = Some(look);
            p.modified = now_secs();
        }
    }

    /// Removes a profile here: hidden, never deleted (its saves stay, and
    /// another machine keeps it).
    pub fn hide(&mut self, id: &Uid) {
        if let Some(p) = self.get_mut(id) {
            p.hidden = true;
        }
    }

    /// Records that the profile played `game` now.
    pub fn played(&mut self, id: &Uid, game: &str) {
        self.last = Some(*id);
        if let Some(p) = self.get_mut(id) {
            p.last_game = game.chars().take(80).collect();
            p.last_played = now_secs();
        }
    }

    /// The profiles to send another machine (the shown ones; removing one
    /// here doesn't remove it there).
    pub fn export(&self) -> Value {
        self.visible().iter().map(|p| profile_to_json(p, false)).collect::<Vec<_>>().into()
    }

    /// Takes in another machine's profiles: new ones are added, the same
    /// id takes the newer name, colour, picture and look and the latest game played. One
    /// removed here stays removed here. Whether anything changed.
    pub fn merge(&mut self, theirs: &[Profile]) -> bool {
        let mut changed = false;
        for t in theirs {
            match self.get_mut(&t.id) {
                Some(p) => {
                    if t.modified > p.modified {
                        (p.name, p.colour, p.avatar, p.look, p.modified) =
                            (t.name.clone(), t.colour, t.avatar, t.look, t.modified);
                        changed = true;
                    }
                    if t.last_played > p.last_played {
                        (p.last_game, p.last_played) = (t.last_game.clone(), t.last_played);
                        changed = true;
                    }
                }
                None => {
                    self.profiles.push(Profile { hidden: false, ..t.clone() });
                    changed = true;
                }
            }
        }
        changed
    }

    /// Makes profiles of a game's earlier players (users.json in each of
    /// its save folders: same ids, same names) and records them as the
    /// players of those saves (in saves.json, for saves with none yet).
    /// Nothing is overwritten; users.json files are left as they were.
    pub fn migrate_game(&mut self, game: &Path) {
        let path = game.join("saves.json");
        let Some(mut v) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
            // Before saves.json: the one save folder.
            self.import(&read_users_json(&game.join("save")));
            return;
        };
        let mut changed = false;
        for slot in v.get_mut("slots").and_then(|s| s.as_array_mut()).into_iter().flatten() {
            let dir = slot.get("dir").and_then(|d| d.as_str()).unwrap_or_default().to_owned();
            if dir.is_empty() || dir.contains("..") || Path::new(&dir).is_absolute() {
                continue;
            }
            let users = read_users_json(&game.join(&dir));
            self.import(&users);
            if !users.is_empty() && slot.get("players").is_none() {
                slot["players"] = users.iter().map(|(id, _)| hex(id)).collect::<Vec<_>>().into();
                changed = true;
            }
        }
        if changed {
            let _ = write_atomic(&path, v.to_string().as_bytes());
        }
    }

    /// Adds the players not here yet (by id).
    pub fn import(&mut self, users: &[(Uid, String)]) {
        for (id, name) in users {
            if self.get(id).is_none() {
                self.add_with_id(*id, name);
            }
        }
    }
}

/// The players a save folder's users.json lists (earlier versions): ids
/// local_user_id(n), names.
pub fn read_users_json(save_dir: &Path) -> Vec<(Uid, String)> {
    let Some(v) = std::fs::read_to_string(save_dir.join("users.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    let mut out: Vec<(Uid, String)> = Vec::new();
    for u in v.get("users").and_then(|u| u.as_array()).into_iter().flatten() {
        let (Some(n), Some(name)) = (u.get("n").and_then(|n| n.as_u64()), u.get("name").and_then(|n| n.as_str())) else {
            continue;
        };
        let id = local_user_id(n as usize);
        if (1..=99).contains(&n) && !out.iter().any(|(i, _)| *i == id) {
            out.push((id, name.to_owned()));
        }
    }
    out
}

/// The players a save slot (saves.json entry) records.
pub fn slot_players(slot: &Value) -> Vec<Uid> {
    slot.get("players")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().and_then(parse))
        .collect()
}

/// Records that `id` played the slot; whether it was new to it.
pub fn add_player(slot: &mut Value, id: &Uid) -> bool {
    let mut players = slot_players(slot);
    if players.contains(id) {
        return false;
    }
    players.push(*id);
    slot["players"] = players.iter().map(hex).collect::<Vec<_>>().into();
    true
}

/// Whether a save is shown to a profile: it played it, or nobody is
/// recorded yet (saves from before profiles).
pub fn shown_to(players: &[Uid], id: &Uid) -> bool {
    players.is_empty() || players.contains(id)
}

/// Player ids from a list of hex strings (another machine's, checked).
pub fn parse_players(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v.as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
        if let Some(id) = parse(s) {
            let h = hex(&id);
            if !out.contains(&h) && out.len() < 64 {
                out.push(h);
            }
        }
    }
    out
}

/// Both lists of players, each id once (theirs after ours).
pub fn union_players(ours: &[String], theirs: &[String]) -> Vec<String> {
    let mut out = ours.to_vec();
    for t in theirs {
        if !out.contains(t) {
            out.push(t.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc_profiles_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Each new log keeps the two before it; an empty one isn't kept.
    #[test]
    fn logs_are_kept_two_back() {
        let d = temp("rotate");
        let log = d.join("prepare.log");
        let names = || older_logs(&log).iter().map(|p| std::fs::read_to_string(p).ok()).collect::<Vec<_>>();
        assert_eq!(older_logs(&log), [d.join("prepare.1.log"), d.join("prepare.2.log")]);
        rotate_log(&log);
        assert_eq!(names(), [None, None]);
        for n in ["one", "two", "three"] {
            rotate_log(&log);
            std::fs::write(&log, n).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "three");
        assert_eq!(names(), [Some("two".into()), Some("one".into())]);
        rotate_log(&log);
        assert!(!log.exists());
        assert_eq!(names(), [Some("three".into()), Some("two".into())]);
        std::fs::write(&log, "").unwrap();
        rotate_log(&log);
        assert_eq!(names(), [Some("three".into()), Some("two".into())]);
        assert_eq!(older_logs(&d.join("game.rebuild")), [d.join("game.1.rebuild"), d.join("game.2.rebuild")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Read-change-write under the lock from several threads (as from
    /// several programs: each thread takes the file lock itself): no
    /// change is lost.
    #[test]
    fn a_long_log_loses_its_middle() {
        use std::io::Write;
        let log = std::env::temp_dir().join(format!("hp_long_log_{}", std::process::id()));
        std::fs::write(&log, b"").unwrap();
        // The game's own handle, open all along.
        let mut game = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        game.write_all(b"start").unwrap();
        assert_eq!(super::cut_log_at(&log, 100, 5, 6), None);
        game.write_all(&[b'.'; 200]).unwrap();
        game.write_all(b"\nlast\n").unwrap();
        let len = super::cut_log_at(&log, 100, 5, 6).unwrap();
        game.write_all(b"more").unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.starts_with("start\n[...]") && text.ends_with("\nlast\nmore"), "{text}");
        assert_eq!(text.len() as u64, len + 4);
        assert_eq!(std::fs::read(&log).unwrap().iter().filter(|b| **b == 0).count(), 0);
        let _ = std::fs::remove_file(&log);
    }

    /// Profiles there but unreadable: not replaced by a new "Player".
    #[test]
    fn profiles_that_cannot_be_read_stay() {
        let d = std::env::temp_dir().join(format!("hp_profiles_unread_{}", std::process::id()));
        let path = d.join("profiles.json");
        std::fs::create_dir_all(&path).unwrap();
        let mut s = super::Store::load(&path);
        s.ensure_one();
        assert!(s.save(&path).is_err() && path.is_dir());
        std::fs::remove_dir(&path).unwrap();
        // None, or damaged (kept aside): a new list may be written.
        let mut s = super::Store::load(&path);
        s.ensure_one();
        s.save(&path).unwrap();
        assert_eq!(super::Store::load(&path), s);
        std::fs::write(&path, b"{oops").unwrap();
        let mut s = super::Store::load(&path);
        s.ensure_one();
        s.save(&path).unwrap();
        assert_eq!(std::fs::read(path.with_extension("json.damaged")).unwrap(), b"{oops");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A lock from the future (the clock was put back) doesn't hold for ever.
    #[test]
    fn a_lock_from_the_future_is_stale() {
        let d = std::env::temp_dir().join(format!("hp_lock_future_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let lock = std::fs::File::create(d.join("x.lock")).unwrap();
        lock.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(86400)).unwrap();
        drop(lock);
        assert!(super::FileLock::acquire(&d.join("x"), std::time::Duration::ZERO).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn locked_updates_are_not_lost() {
        let d = temp("lock");
        let p = d.join("saves.json");
        write_atomic(&p, b"0").unwrap();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let p = p.clone();
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        // Patient for slow test machines only (GitHub's Windows
                        // runners, run 52175077914): there a holder's lock file
                        // can stay "being removed" long enough that one
                        // acquire gives up after its first half second of
                        // waiting. Ask again for up to two minutes; what
                        // acquire itself does is unchanged.
                        let start = std::time::Instant::now();
                        let _g = loop {
                            if let Some(g) = FileLock::acquire(&p, LOCK_WAIT) {
                                break g;
                            }
                            assert!(start.elapsed() < std::time::Duration::from_secs(120), "the lock");
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        };
                        // Nested: the same thread takes it again.
                        let _again = FileLock::acquire(&p, std::time::Duration::ZERO).expect("nested");
                        let n: u32 = std::fs::read_to_string(&p).unwrap().parse().unwrap();
                        std::thread::yield_now();
                        write_atomic(&p, (n + 1).to_string().as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "100");
        assert!(!d.join("saves.json.lock").exists());
        // Held elsewhere: a short wait gives up; a stale one is taken over.
        let lock = d.join("saves.json.lock");
        std::fs::write(&lock, b"1").unwrap();
        assert!(FileLock::acquire(&p, std::time::Duration::from_millis(50)).is_none());
        let old = std::time::SystemTime::now() - LOCK_STALE - std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
        assert!(FileLock::acquire(&p, std::time::Duration::from_millis(50)).is_some());
        assert!(!lock.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn atomic_writes_replace_whole_files() {
        let d = temp("atomic");
        let p = d.join("saves.json");
        std::fs::write(&p, b"old").unwrap();
        write_atomic(&p, b"new and longer").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"new and longer");
        write_atomic(&p, b"x").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"x");
        // No temporary files left beside it.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        // A folder that isn't there: an error, nothing written.
        assert!(write_atomic(&d.join("no").join("x.json"), b"y").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ids() {
        assert_eq!(&local_user_id(1), b"swrc-local-user1");
        assert_eq!(&local_user_id(12), b"swrc-local-use12");
        assert_eq!(parse(&hex(&local_user_id(3))), Some(local_user_id(3)));
        assert_eq!(parse("00000000000000000000000000000000"), None);
        assert_eq!(parse("abc"), None);
        let a = new_id(&[]);
        let b = new_id(&[a]);
        assert_ne!(a, b);
        assert!(!a.starts_with(b"swrc-local"));
    }

    #[test]
    fn migration_keeps_ids_and_marks_players() {
        let game = temp("migrate");
        std::fs::create_dir_all(game.join("save")).unwrap();
        std::fs::create_dir_all(game.join("saves/2")).unwrap();
        std::fs::create_dir_all(game.join("saves/3")).unwrap();
        std::fs::write(
            game.join("save/users.json"),
            r#"{"current":2,"users":[{"n":1,"name":"Ann"},{"n":2,"name":"Ben"}]}"#,
        )
        .unwrap();
        std::fs::write(game.join("saves/2/users.json"), r#"{"current":1,"users":[{"n":1,"name":"Other name"}]}"#).unwrap();
        std::fs::write(
            game.join("saves.json"),
            r#"{"current":"1","slots":[{"id":"1","dir":"save","uid":"a","extra":5},{"id":"2","dir":"saves/2","uid":"b"},{"id":"3","dir":"saves/3","uid":"c"}]}"#,
        )
        .unwrap();
        let mut s = Store::default();
        s.migrate_game(&game);
        s.ensure_one();
        assert_eq!(s.profiles.len(), 2);
        assert_eq!(s.profiles[0].id, local_user_id(1));
        assert_eq!(s.profiles[0].name, "Ann");
        assert_eq!(s.profiles[1].id, local_user_id(2));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(game.join("saves.json")).unwrap()).unwrap();
        let slots = v["slots"].as_array().unwrap();
        assert_eq!(slot_players(&slots[0]), vec![local_user_id(1), local_user_id(2)]);
        assert_eq!(slot_players(&slots[1]), vec![local_user_id(1)]);
        assert!(slots[2].get("players").is_none());
        assert_eq!(slots[0]["extra"], 5);
        // users.json stays; a second run changes nothing.
        assert!(game.join("save/users.json").is_file());
        let again = s.clone();
        s.migrate_game(&game);
        assert_eq!(s, again);
        let _ = std::fs::remove_dir_all(&game);
    }

    #[test]
    fn default_player_when_none() {
        let mut s = Store::default();
        s.ensure_one();
        assert_eq!(s.visible().len(), 1);
        assert_eq!(s.profiles[0].id, local_user_id(1));
        assert_eq!(s.profiles[0].name, "Player");
    }

    #[test]
    fn old_json_uses_default_look() {
        let v = json!([{
            "id": hex(&local_user_id(1)),
            "name": "Old player",
            "colour": "#2f7fd8",
            "avatar": avatar::HERO,
            "modified": 7
        }]);
        let profiles = from_list(&v);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].look, None);
        assert_eq!(profiles[0].look.unwrap_or(avatar::DEFAULT_LOOK), avatar::DEFAULT_LOOK);
    }

    #[test]
    fn add_and_count() {
        let mut s = Store::default();
        s.ensure_one();
        let id = s.add();
        assert_eq!(s.get(&id).unwrap().name, "Player 2");
        assert_ne!(s.get(&id).unwrap().colour, s.profiles[0].colour);
        s.ensure_count(3);
        assert_eq!(s.visible().len(), 3);
        assert_eq!(s.profiles[2].id, local_user_id(2));
        s.hide(&id);
        assert_eq!(s.visible().len(), 2);
    }

    #[test]
    fn merge_by_id_newer_wins_removals_stay() {
        let mut a = Store::default();
        a.add_with_id(local_user_id(1), "Ann");
        let b_id = a.add();
        let mut b = a.clone();
        // Renamed there later; a new one there; removed here.
        b.profiles[0].name = "Annie".into();
        let newer_look = avatar::with_look_hair_colour(avatar::DEFAULT_LOOK, 5);
        b.profiles[0].look = Some(newer_look);
        b.profiles[0].modified = a.profiles[0].modified + 10;
        let c_id = b.add();
        a.hide(&b_id);
        a.profiles[0].last_played = 50;
        a.profiles[0].last_game = "Game".into();
        let theirs = from_list(&b.export());
        assert!(a.merge(&theirs));
        assert_eq!(a.get(&local_user_id(1)).unwrap().name, "Annie");
        assert_eq!(a.get(&local_user_id(1)).unwrap().look, Some(newer_look));
        assert_eq!(a.get(&local_user_id(1)).unwrap().last_game, "Game");
        assert!(a.get(&b_id).unwrap().hidden);
        assert!(a.get(&c_id).is_some());
        assert!(!a.merge(&theirs));
        // Older there: ours stays.
        let mut old = from_list(&b.export());
        old[0].name = "Old".into();
        old[0].modified = 1;
        a.merge(&old);
        assert_eq!(a.get(&local_user_id(1)).unwrap().name, "Annie");
    }

    #[test]
    fn slots_per_profile() {
        let mut slot = json!({ "id": "1" });
        let (a, b) = (local_user_id(1), local_user_id(2));
        assert!(shown_to(&slot_players(&slot), &a));
        assert!(add_player(&mut slot, &a));
        assert!(!add_player(&mut slot, &a));
        assert!(shown_to(&slot_players(&slot), &a));
        assert!(!shown_to(&slot_players(&slot), &b));
        let p = parse_players(&json!([hex(&a), "junk", hex(&a), hex(&b)]));
        assert_eq!(p.len(), 2);
        assert_eq!(union_players(&p[..1], &p), p);
    }

    #[test]
    fn store_round_trip() {
        let dir = temp("store");
        let path = dir.join("profiles.json");
        let mut s = Store::default();
        s.ensure_one();
        let id = s.add();
        s.rename(&id, "  A very long name that goes on and on beyond the limit ");
        s.set_colour(&id, 0x123456);
        s.set_avatar(&id, avatar::HERO);
        let look = avatar::with_look_skin(avatar::with_look_body(avatar::DEFAULT_LOOK, 1), 4);
        s.set_look(&id, look);
        s.played(&id, "Some game");
        s.hide(&s.profiles[0].id.clone());
        s.migrated = true;
        s.save(&path).unwrap();
        assert_eq!(Store::load(&path), s);
        assert_eq!(Store::load(&path).get(&id).unwrap().look, Some(look));
        assert_eq!(Store::load(&path).to_json()["profiles"][1]["look"], look);
        assert!(s.get(&id).unwrap().name.len() <= 32);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod portable_tests {
    /// A `settings` folder beside the program makes it the settings folder.
    #[test]
    fn settings_folder_beside_the_program_wins() {
        let beside = std::env::current_exe().unwrap().parent().unwrap().join("settings");
        let made = !beside.exists();
        if made {
            assert!(super::portable_dir().is_none());
            assert_eq!(super::config_dir(), super::user_config_dir());
            std::fs::create_dir(&beside).unwrap();
        }
        assert_eq!(super::config_dir().as_deref(), Some(beside.as_path()));
        assert_eq!(super::store_path(), std::env::var_os("SWRC_PROFILES").map(Into::into).or(Some(beside.join("profiles.json"))));
        if made {
            std::fs::remove_dir(&beside).unwrap();
        }
    }
}
