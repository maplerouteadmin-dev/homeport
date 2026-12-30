//! Save sync between computers (a Windows PC and a Steam Deck, say)
//! through a folder both see: one Syncthing shares between them, or a
//! cloud drive's folder.
//!
//! Layout: `<sync folder>/<title id>/saves.json` lists the saves (by a
//! uid each machine shares), with `<uid>/` holding a save's files and
//! `<uid>.png` its picture. Before playing, a save played more recently
//! elsewhere is brought in (the local one moved to save_backups first);
//! after playing, the save is put back. Nothing is ever deleted.

use crate::games::{Slot, Slots, now_secs, thumb_path};
use std::path::{Path, PathBuf};

/// The sync folder chosen in Homeport (saved in its settings), if any.
pub fn folder() -> Option<PathBuf> {
    let text = std::fs::read_to_string(crate::settings_path()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let f = v.get("sync_folder")?.as_str()?.trim().to_owned();
    (!f.is_empty()).then(|| PathBuf::from(f)).filter(|p| p.is_dir())
}

/// This machine's name for "last played on…" ("Steam Deck", the PC's name).
pub fn device_name() -> String {
    if crate::steam_deck() {
        return "Steam Deck".into();
    }
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "this computer".into())
}

/// A remote save's record.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub uid: String,
    pub name: String,
    pub last_played: u64,
    pub play_secs: u64,
    pub device: String,
    /// The profiles that have played it (ids, 32 hex digits).
    pub players: Vec<String>,
    /// Slot::base: which copy it was played on from. Not there in records of
    /// Homeport 0.4.1 and before (which leave it out when they pass one on).
    pub base: Option<u64>,
    /// Slot::renamed: when its name was last changed by hand (0: not known;
    /// Homeport 0.4.19 and before don't send it).
    pub renamed: u64,
}

/// What becomes of a save that is both here and elsewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fate {
    /// The same copy.
    Same,
    /// Ours goes on from theirs (or theirs says nothing new).
    Ours,
    /// Theirs goes on from ours.
    Theirs,
    /// Each holds something the other doesn't: both are kept.
    Both,
}

/// Compares save `s` here with the copy `r` elsewhere. Which one was closed
/// last doesn't decide it alone: a game left open while the save was played
/// on another computer is closed last, and doesn't hold that session.
pub fn fate(s: &Slot, r: &Remote) -> Fate {
    if r.last_played == s.last_played && s.progress() == s.last_played {
        // Two sessions that got the same time by chance (a clock put back, the
        // same second): made on two computers, and never matched.
        let chance = s.synced > 0 && s.synced < s.last_played && Remote::of(s).device != r.device;
        return if chance { Fate::Both } else { Fate::Same };
    }
    // Played here since the two last matched (0.4.1 and before could give
    // that session an earlier time, by a clock that was behind).
    let ours = s.synced > 0 && (s.progress() > s.synced || s.last_played < s.synced);
    // Never matched, and nothing says where either comes from: a game's
    // folder copied to another computer by hand, played on both since.
    let strangers = s.synced == 0 && s.base == 0 && r.base.is_none() && s.progress() > 0 && r.last_played > 0;
    if strangers {
        return Fate::Both;
    }
    if r.last_played > s.last_played {
        // Theirs was played on from a copy older than ours.
        let past_ours = match r.base {
            Some(b) => b < s.last_played,
            // Homeport 0.4.1 and before doesn't say. Its times tell most of
            // it: played on from ours, it was played for longer in all, by no
            // more than the time since. (A game left open there from before
            // the last session here was open for longer than that.)
            None => r.play_secs < s.play_secs || r.play_secs - s.play_secs > r.last_played - s.last_played + 2,
        };
        return if ours || past_ours { Fate::Both } else { Fate::Theirs };
    }
    // Older than ours, yet newer than when they last matched, or than the
    // copy ours was played on from (ours went to the sync folder, but its
    // list was replaced by the one that has theirs): ours doesn't hold it.
    let aside = (ours && r.last_played > s.synced) || (s.base > 0 && r.last_played > s.base);
    // Homeport 0.4.1 and before takes the time from the clock, also when that
    // is behind ours: played for longer, theirs has a session ours doesn't.
    let slow_clock = r.base.is_none() && r.play_secs > s.play_secs;
    if aside || slow_clock { Fate::Both } else { Fate::Ours }
}

impl Remote {
    pub fn of(s: &Slot) -> Remote {
        Remote {
            uid: s.uid.clone(),
            name: s.name.clone(),
            last_played: s.last_played,
            play_secs: s.play_secs,
            device: if s.device.is_empty() { device_name() } else { s.device.clone() },
            players: s.players.clone(),
            base: Some(s.base).filter(|b| *b > 0),
            renamed: s.renamed,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({ "uid": self.uid, "name": self.name, "last_played": self.last_played, "play_secs": self.play_secs, "device": self.device, "players": self.players });
        if let Some(b) = self.base {
            v["base"] = b.into();
        }
        if self.renamed > 0 {
            v["renamed"] = self.renamed.into();
        }
        v
    }

    pub fn from_json(s: &serde_json::Value) -> Option<Remote> {
        let text = |k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
        let num = |k: &str| s.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
        let uid = text("uid");
        (!uid.is_empty() && uid.len() <= 32 && uid.chars().all(|c| c.is_ascii_alphanumeric())).then(|| Remote {
            uid,
            name: text("name").chars().take(80).collect(),
            last_played: num("last_played"),
            play_secs: num("play_secs"),
            device: text("device").chars().take(60).collect(),
            players: swrc_profiles::parse_players(s.get("players").unwrap_or(&serde_json::Value::Null)),
            base: s.get("base").and_then(|x| x.as_u64()),
            renamed: num("renamed"),
        })
    }
}

/// Takes the other computer's name for save `i` when it was renamed there
/// after it was here: the latest rename wins, on both. A record with no
/// time (Homeport 0.4.19 and before, or never renamed) doesn't replace a
/// name; nor one renamed in the same second (each keeps its own: a name
/// made unique here must not come back to replace the one it came from).
/// Whether anything changed.
pub fn take_name(slots: &mut Slots, i: usize, r: &Remote) -> bool {
    let s = &slots.slots[i];
    if r.renamed <= s.renamed || r.name.trim().is_empty() {
        return false;
    }
    let name = if r.name == s.name { r.name.clone() } else { slots.unique_name(&r.name, &r.uid, &r.device) };
    let s = &mut slots.slots[i];
    (s.name, s.renamed) = (name, r.renamed);
    true
}

/// Whether this computer, linked with the one that has `r`, brings `r` in.
/// When both were played, one of the two makes the second save (the one
/// whose copy is older): both doing it at once made every save twice.
pub fn fetch(s: &Slot, r: &Remote) -> bool {
    match fate(s, r) {
        Fate::Same | Fate::Ours => false,
        Fate::Theirs => true,
        // Homeport 0.4.1 and before may replace its own with ours, where this
        // one keeps both.
        Fate::Both if r.base.is_none() => true,
        Fate::Both if r.last_played == s.last_played => Remote::of(s).device < r.device,
        Fate::Both => r.last_played > s.last_played,
    }
}

/// What a save in the sync folder holds, as written by the computer that
/// put it there: its folders, and each file's size and SHA-256. Syncthing
/// (or a cloud drive) brings files over one by one, and saves.json can
/// arrive before all of a save's files have; a save is only brought in once
/// its files match this list (else half a new save and half an old one
/// could come in, and then count as up to date).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub dirs: Vec<String>,
    /// (path relative to the save's folder with '/', size, SHA-256 hex).
    pub files: Vec<(String, u64, String)>,
}

impl Manifest {
    fn to_json(&self) -> serde_json::Value {
        let files: Vec<serde_json::Value> = self.files.iter().map(|(p, n, h)| serde_json::json!([p, n, h])).collect();
        serde_json::json!({ "dirs": self.dirs, "files": files })
    }

    fn from_json(v: &serde_json::Value) -> Option<Manifest> {
        let ok = |p: &str| !p.is_empty() && p.split('/').all(plain_part);
        let dirs = v
            .get("dirs")?
            .as_array()?
            .iter()
            .map(|d| d.as_str().filter(|d| ok(d)).map(str::to_owned))
            .collect::<Option<Vec<_>>>()?;
        let files = v
            .get("files")?
            .as_array()?
            .iter()
            .map(|f| {
                let f = f.as_array()?;
                let (p, n, h) = (f.first()?.as_str()?, f.get(1)?.as_u64()?, f.get(2)?.as_str()?);
                ok(p).then(|| (p.to_owned(), n, h.to_owned()))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Manifest { dirs, files })
    }

    /// The list for the save folder `dir` (Syncthing's own temporary and
    /// conflict files left out).
    pub fn of(dir: &Path) -> std::io::Result<Manifest> {
        fn walk(prefix: &str, dir: &Path, m: &mut Manifest) -> std::io::Result<()> {
            for e in std::fs::read_dir(dir)? {
                let e = e?;
                let name = e.file_name().to_string_lossy().into_owned();
                if syncthing_own(&name) {
                    continue;
                }
                // The same names a reader takes (from_json): a list it
                // refused would leave it waiting for good.
                if !plain_part(&name) {
                    return Err(std::io::Error::other(format!("a save file's name can't be synced: {name}")));
                }
                let p = e.path();
                let rel = format!("{prefix}{name}");
                if e.file_type()?.is_dir() {
                    m.dirs.push(rel.clone());
                    walk(&format!("{rel}/"), &p, m)?;
                } else {
                    let size = e.metadata()?.len();
                    m.files.push((rel, size, sha256_hex(&p)?));
                }
            }
            Ok(())
        }
        let mut m = Manifest::default();
        walk("", dir, &mut m)?;
        m.dirs.sort();
        m.files.sort();
        Ok(m)
    }

    /// Whether every listed file is in `dir`, whole and as listed.
    pub fn matches(&self, dir: &Path) -> bool {
        let at = |rel: &str| rel.split('/').fold(dir.to_path_buf(), |p, c| p.join(c));
        self.dirs.iter().all(|d| at(d).is_dir())
            && self.files.iter().all(|(rel, size, sha)| {
                let p = at(rel);
                std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() == *size) && sha256_hex(&p).is_ok_and(|h| h == *sha)
            })
    }

    /// Copies the listed folders and files (only those) from `from` to `to`.
    fn copy(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let at = |base: &Path, rel: &str| rel.split('/').fold(base.to_path_buf(), |p, c| p.join(c));
        std::fs::create_dir_all(to)?;
        for d in &self.dirs {
            std::fs::create_dir_all(at(to, d))?;
        }
        for (rel, _, _) in &self.files {
            let target = at(to, rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            synced_copy(&at(from, rel), &target)?;
        }
        Ok(())
    }
}

/// A name a save's file list may hold: one plain name (on Windows no ':',
/// which would make it a drive).
fn plain_part(c: &str) -> bool {
    !c.is_empty() && c != "." && c != ".." && !c.contains(['/', '\\']) && !(cfg!(windows) && c.contains(':'))
}

/// Flushes a copied file to the disk: a copy that replaces a save must be
/// whole before the old one goes, even after a power cut.
fn synced_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new().write(true).open(to)?.sync_all()
}

/// Flushes a folder's entries (renames into it) where the system allows.
fn sync_dir(dir: &Path) {
    if cfg!(unix)
        && let Ok(f) = std::fs::File::open(dir)
    {
        let _ = f.sync_all();
    }
}

/// Syncthing's temporary files (a file still arriving) and conflict copies.
fn syncthing_own(name: &str) -> bool {
    (name.starts_with(".syncthing.") && name.ends_with(".tmp")) || name.starts_with("~syncthing~") || name.contains(".sync-conflict-")
}

fn sha256_hex(p: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// A save's record in the sync folder, with its file list when the computer
/// that wrote it made one (older Homeports don't).
#[derive(Clone, Debug, PartialEq)]
struct Listed {
    r: Remote,
    manifest: Option<Manifest>,
    /// A list this Homeport can't read (kept as it was when written back):
    /// the save waits, rather than being taken as from an older Homeport.
    unread: Option<serde_json::Value>,
}

/// The saves in the sync folder's saves.json: none when there is none yet;
/// None when it can't be read (half arrived, damaged), so nothing is
/// written over it.
fn read_listed(dir: &Path) -> Option<Vec<Listed>> {
    let text = match std::fs::read_to_string(dir.join("saves.json")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    let v = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    let list = v.get("saves").and_then(|s| s.as_array())?;
    Some(
        list.iter()
            .filter_map(|s| {
                let r = remote_of(s)?;
                let raw = s.get("manifest");
                let manifest = raw.and_then(Manifest::from_json);
                let unread = raw.filter(|_| manifest.is_none()).cloned();
                Some(Listed { r, manifest, unread })
            })
            .collect(),
    )
}

fn remote_of(s: &serde_json::Value) -> Option<Remote> {
    let text = |k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let num = |k: &str| s.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
    let uid = text("uid");
    // A uid is a plain folder name.
    (!uid.is_empty() && uid.chars().all(|c| c.is_ascii_alphanumeric())).then(|| Remote {
        uid,
        name: text("name"),
        last_played: num("last_played"),
        play_secs: num("play_secs"),
        device: text("device"),
        players: swrc_profiles::parse_players(s.get("players").unwrap_or(&serde_json::Value::Null)),
        base: s.get("base").and_then(|x| x.as_u64()),
        renamed: num("renamed"),
    })
}

fn write_listed(dir: &Path, saves: &[Listed]) -> std::io::Result<()> {
    let list: Vec<serde_json::Value> = saves
        .iter()
        .map(|Listed { r, manifest, unread }| {
            let mut v = r.to_json();
            if let Some(m) = manifest {
                v["manifest"] = m.to_json();
            } else if let Some(u) = unread {
                v["manifest"] = u.clone();
            }
            v
        })
        .collect();
    std::fs::create_dir_all(dir)?;
    swrc_profiles::write_atomic(&dir.join("saves.json"), serde_json::json!({ "saves": list }).to_string().as_bytes())
}

/// `to` with `.<what>` added to its name, beside it.
fn beside(to: &Path, what: &str) -> PathBuf {
    let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    to.with_file_name(format!("{name}.{what}"))
}

/// Replaces `to` with a copy of `from` (only the listed files, when
/// `only`). The copy is made beside it first, and the two are swapped by
/// renaming: if anything fails, `to` is as it was, never half deleted.
pub(crate) fn replace_dir(from: &Path, to: &Path, only: Option<&Manifest>) -> std::io::Result<()> {
    // An earlier swap stopped between its two renames: the save is back first.
    recover(to)?;
    let tmp = beside(to, "incoming");
    let _ = std::fs::remove_dir_all(&tmp);
    let copied = match only {
        Some(m) => m.copy(from, &tmp),
        None => copy_dir(from, &tmp),
    };
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    swap_in(&tmp, to)
}

/// Puts folder `new` in the place of `to` (which may not exist).
fn swap_in(new: &Path, to: &Path) -> std::io::Result<()> {
    let undo = |e: std::io::Error| {
        let _ = std::fs::remove_dir_all(new);
        Err(e)
    };
    // An earlier swap stopped between its two renames: the save is back first.
    if let Err(e) = recover(to) {
        return undo(e);
    }
    if std::fs::symlink_metadata(to).is_err() {
        return std::fs::rename(new, to).or_else(undo);
    }
    let old = beside(to, "replaced");
    // `to` is there: an old `.replaced` is a leftover copy of an older save.
    let _ = std::fs::remove_dir_all(&old);
    // Fails as a whole (a file in use): `to` stays as it is.
    if let Err(e) = std::fs::rename(to, &old) {
        return undo(e);
    }
    if let Err(e) = std::fs::rename(new, to) {
        let _ = std::fs::rename(&old, to);
        return undo(e);
    }
    if let Some(parent) = to.parent() {
        sync_dir(parent);
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// A save folder `to` that a swap stopped half way left missing (Homeport
/// closed or the power went between its two renames): its old copy,
/// `<to>.replaced`, goes back in its place.
pub(crate) fn recover(to: &Path) -> std::io::Result<()> {
    let old = beside(to, "replaced");
    if std::fs::symlink_metadata(to).is_err() && old.is_dir() {
        std::fs::rename(&old, to)?;
    }
    Ok(())
}

pub fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        // (One that can't be read: the copy fails, rather than lack a file.)
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            synced_copy(&e.path(), &target)?;
        }
    }
    Ok(())
}

/// The game's folder in the sync folder (by title id), if it has one.
fn game_dir(game: &Path, root: &Path) -> Option<PathBuf> {
    // The game as released keeps its folder named by title id alone (as
    // before); a game at an update gets its own, since its saves can't be
    // played by the game as released.
    let tid = crate::games::title_id(game)?;
    Some(match crate::games::update_version(game) {
        0 => root.join(tid),
        v => root.join(format!("{tid}-v{v}")),
    })
}

/// Brings save `r` (its files in `files`, its picture `thumb`) into the
/// game when it's newer than the copy here or new here; the copy here goes
/// to save_backups first. Says what happened.
pub fn bring_in(game: &Path, slots: &mut Slots, r: &Remote, files: &Path, thumb: &Path) -> Option<String> {
    bring_in_listed(game, slots, r, files, thumb, None)
}

/// As `bring_in`, taking only the files `only` lists when given.
fn bring_in_listed(game: &Path, slots: &mut Slots, r: &Remote, files: &Path, thumb: &Path, only: Option<&Manifest>) -> Option<String> {
    // The list here couldn't be read: nothing is decided by it.
    if slots.known().is_err() {
        return None;
    }
    // Removed here: it stays removed here (the other computer keeps it).
    if slots.removed.contains(&r.uid) {
        return None;
    }
    let at = slots.slots.iter().position(|s| s.uid == r.uid);
    match at.map(|i| (i, fate(&slots.slots[i], r))) {
        Some((i, Fate::Both)) => {
            // Played here and there since they last matched: neither copy
            // replaces the other. This one carries on under a new id and a
            // name saying where it's from; theirs comes in as itself.
            let mine = slots.slots[i].clone();
            let here_name = if mine.device.is_empty() { device_name() } else { mine.device.clone() };
            let forked = slots.unique_name(&format!("{} ({here_name})", mine.name), "", "");
            let s = &mut slots.slots[i];
            s.uid = crate::games::new_uid();
            (s.synced, s.base) = (0, 0);
            s.last_played = s.progress();
            s.name = forked.clone();
            let added = add_new(game, slots, r, files, thumb, only)?;
            Some(format!(
                "\"{}\" was played on both computers, so both are kept: yours is now \"{forked}\", and {added}",
                r.name
            ))
        }
        Some((i, Fate::Theirs)) => {
            let local = slots.slots[i].clone();
            let here = game.join(&local.dir);
            if here.exists() {
                let to = crate::games::backup_path(game, "before_sync", &local.name);
                if std::fs::create_dir_all(game.join("save_backups")).is_err() || copy_dir(&here, &to).is_err() {
                    // Half a copy would be offered as a backup.
                    let _ = std::fs::remove_dir_all(&to);
                    return None;
                }
            }
            // Started while that was copied: the save waits.
            if crate::net::not_running(game).is_err() {
                return None;
            }
            replace_dir(files, &here, only).ok()?;
            let _ = std::fs::create_dir_all(game.join("save_thumbs"));
            let _ = std::fs::copy(thumb, thumb_path(game, &local.id));
            // Its name too, unless it was renamed here since it was there.
            let name = if local.renamed > r.renamed { local.name.clone() } else { slots.unique_name(&r.name, &r.uid, &r.device) };
            let s = &mut slots.slots[i];
            (s.name, s.last_played, s.play_secs, s.device, s.synced) = (name, r.last_played, r.play_secs, r.device.clone(), r.last_played);
            s.renamed = s.renamed.max(r.renamed);
            (s.base, s.saved_at) = (r.base.unwrap_or(0), s.saved_at.min(r.last_played));
            s.players = swrc_profiles::union_players(&s.players, &r.players);
            Some(format!("\"{}\" brought up to date from {}.", r.name, r.device))
        }
        Some((i, _)) => {
            // The same here and there: they match as of now.
            if slots.slots[i].last_played == r.last_played {
                slots.slots[i].synced = r.last_played;
            }
            // Who has played it: everyone either side knows of.
            slots.slots[i].players = swrc_profiles::union_players(&slots.slots[i].players, &r.players);
            // Renamed there since: the name comes (the files needn't).
            let was = slots.slots[i].name.clone();
            (take_name(slots, i, r) && slots.slots[i].name != was).then(|| format!("\"{was}\" is now called \"{}\" (renamed on another computer).", slots.slots[i].name))
        }
        None => add_new(game, slots, r, files, thumb, only).map(|added| format!("{}{}", added[..1].to_uppercase(), &added[1..])),
    }
}

/// Adds save `r` here as a save of its own (a name no other save here
/// has). Says what happened.
fn add_new(game: &Path, slots: &mut Slots, r: &Remote, files: &Path, thumb: &Path, only: Option<&Manifest>) -> Option<String> {
    {
        {
            // An empty, never played save (the one every game starts with)
            // is taken over rather than kept beside it.
            let placeholder = slots.slots.iter().position(|s| s.last_played == 0 && !game.join(&s.dir).exists());
            let name = slots.unique_name(&r.name, &r.uid, &r.device);
            let id = match placeholder {
                Some(i) => {
                    slots.slots[i].name = name.clone();
                    slots.slots[i].id.clone()
                }
                None => slots.add(game, &name),
            };
            let here = game.join(&slots.get(&id).unwrap().dir);
            if replace_dir(files, &here, only).is_err() {
                slots.slots.retain(|s| s.id != id);
                return None;
            }
            let _ = std::fs::create_dir_all(game.join("save_thumbs"));
            let _ = std::fs::copy(thumb, thumb_path(game, &id));
            let s = slots.slots.iter_mut().find(|s| s.id == id).unwrap();
            (s.uid, s.last_played, s.play_secs, s.device, s.synced) = (r.uid.clone(), r.last_played, r.play_secs, r.device.clone(), r.last_played);
            (s.base, s.saved_at) = (r.base.unwrap_or(0), 0);
            s.players = r.players.clone();
            s.renamed = r.renamed;
            Some(format!("\"{name}\" added from {}.", r.device))
        }
    }
}

/// Brings in saves played more recently on another machine, and saves
/// only another machine has. Returns what changed, in plain words.
pub fn pull(game: &Path, root: &Path) -> Vec<String> {
    crate::net::settle(game);
    // Being copied (portable.rs), or played: its saves stay as they are
    // until then.
    if crate::net::copying(game) || crate::net::playing(game) {
        return Vec::new();
    }
    let Some(dir) = game_dir(game, root) else { return Vec::new() };
    let mut notes = Vec::new();
    let _lock = crate::games::lock_saves(game);
    let mut slots = Slots::load(game);
    if slots.known().is_err() {
        return notes;
    }
    let before = slots.clone();
    for Listed { r, manifest, unread } in read_listed(&dir).unwrap_or_default() {
        let files = dir.join(&r.uid);
        if !files.is_dir() || unread.is_some() {
            continue; // not arrived yet (or listed in a way this can't check)
        }
        // Brought in only when it has something new: then only once all of
        // its files have arrived as listed.
        let wanted = slots.slots.iter().find(|s| s.uid == r.uid).is_none_or(|s| matches!(fate(s, &r), Fate::Theirs | Fate::Both));
        if wanted && manifest.as_ref().is_some_and(|m| !m.matches(&files)) {
            continue; // not all arrived yet
        }
        notes.extend(bring_in_listed(game, &mut slots, &r, &files, &dir.join(format!("{}.png", r.uid)), manifest.as_ref()));
    }
    slots.store(game);
    drop(_lock);
    // Renamed here since the sync folder's record was written: only its name
    // goes there (its files are as they were).
    if let Some(mut listed) = read_listed(&dir) {
        let mut renamed = false;
        for l in &mut listed {
            if let Some(s) = slots.slots.iter().find(|s| s.uid == l.r.uid && s.renamed > l.r.renamed) {
                (l.r.name, l.r.renamed) = (s.name.clone(), s.renamed);
                renamed = true;
            }
        }
        if renamed {
            let _ = write_listed(&dir, &listed);
        }
    }
    // Ours of a save kept twice goes there under its new id.
    for s in &slots.slots {
        if before.slots.iter().any(|b| b.id == s.id && b.uid != s.uid) && !read_listed(&dir).unwrap_or_default().iter().any(|l| l.r.uid == s.uid) {
            let _ = push(game, root, &s.id);
        }
    }
    notes
}

/// Puts save `id` into the sync folder (its files, picture and record).
pub fn push(game: &Path, root: &Path, id: &str) -> Result<(), String> {
    // Never a save that is being written.
    crate::net::not_running(game)?;
    let dir = game_dir(game, root).ok_or("prepare the game first")?;
    let slots = Slots::load(game);
    slots.known()?;
    let s: &Slot = slots.get(id).ok_or("no such save")?;
    let here = game.join(&s.dir);
    if !here.is_dir() {
        return Ok(()); // nothing saved yet
    }
    // A list that can't be read (half arrived, damaged) isn't written
    // over: the other computers' saves are in it.
    let mut remote = read_listed(&dir).ok_or("the sync folder's save list can't be read just now; it syncs next time")?;
    // Never replace something from elsewhere that this save doesn't hold:
    // it comes in first (kept beside ours when both were played). Files that
    // haven't all arrived yet: both wait for the next sync.
    let news = |s: &Slot, list: &[Listed]| list.iter().any(|l| l.r.uid == s.uid && matches!(fate(s, &l.r), Fate::Theirs | Fate::Both));
    let brought;
    let s = if news(s, &remote) {
        pull(game, root);
        brought = Slots::load(game);
        let s = brought.get(id).ok_or("no such save")?;
        remote = read_listed(&dir).ok_or("the sync folder's save list can't be read just now; it syncs next time")?;
        if news(s, &remote) || remote.iter().any(|l| l.r.uid == s.uid && l.r.last_played == s.last_played) {
            return Ok(());
        }
        s
    } else {
        s
    };
    let there = dir.join(&s.uid);
    let as_it_was = || {
        let now = Slots::load(game);
        crate::net::not_running(game).is_ok() && now.get(id).is_some_and(|n| (&n.uid, n.last_played, n.saved_at) == (&s.uid, s.last_played, s.saved_at))
    };
    replace_dir(&here, &there, None).map_err(|e| format!("could not sync the save: {e}"))?;
    let manifest = Manifest::of(&there).map_err(|e| format!("could not sync the save: {e}"))?;
    // Played, or replaced, while it was copied: not listed (the files there
    // don't match the list, so nobody takes them); it goes again after.
    if !as_it_was() {
        return Err("the save changed while it was copied; it syncs next time".into());
    }
    let _ = std::fs::copy(thumb_path(game, id), dir.join(format!("{}.png", s.uid)));
    let mut rec = Listed { r: Remote::of(s), manifest: Some(manifest), unread: None };
    match remote.iter_mut().find(|l| l.r.uid == s.uid) {
        Some(l) => {
            // Renamed elsewhere since it was renamed here: that name stays
            // (and comes here at the next pull).
            if l.r.renamed > rec.r.renamed {
                (rec.r.name, rec.r.renamed) = (l.r.name.clone(), l.r.renamed);
            }
            *l = rec
        }
        None => remote.push(rec),
    }
    write_listed(&dir, &remote).map_err(|e| format!("could not sync the save list: {e}"))?;
    mark_synced(game, &s.uid, s.last_played);
    Ok(())
}

/// The other computers have save `uid` as of `last_played` (what was sent: it
/// may have been played again since).
pub fn mark_synced(game: &Path, uid: &str, last_played: u64) {
    let _lock = crate::games::lock_saves(game);
    let mut all = Slots::load(game);
    if let Some(s) = all.slots.iter_mut().find(|s| s.uid == uid && s.synced != last_played && last_played <= s.last_played) {
        s.synced = last_played;
        all.store(game);
    }
}

/// Puts every save of the game into the sync folder (when turning sync on).
pub fn push_all(game: &Path, root: &Path) {
    for s in Slots::load(game).slots {
        let _ = push(game, root, &s.id);
    }
}

// --- Syncthing ------------------------------------------------------------------

/// Syncthing's config file on this machine (installed, Flatpak or the
/// Windows app), if it has one.
fn syncthing_config() -> Option<PathBuf> {
    let mut places = Vec::new();
    if let Some(l) = std::env::var_os("LOCALAPPDATA") {
        places.push(PathBuf::from(l).join("Syncthing").join("config.xml"));
    }
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from) {
        places.push(h.join(".local/state/syncthing/config.xml"));
        places.push(h.join(".config/syncthing/config.xml"));
        for e in std::fs::read_dir(h.join(".var/app")).into_iter().flatten().flatten() {
            places.push(e.path().join("config/syncthing/config.xml"));
        }
    }
    places.into_iter().find(|p| p.is_file())
}

/// Whether Syncthing is set up here (for the Link button).
pub fn has_syncthing() -> bool {
    syncthing_config().is_some()
}

fn xml_value(xml: &str, open: &str, close: &str) -> Option<String> {
    let start = xml.find(open)? + open.len();
    let end = xml[start..].find(close)? + start;
    Some(xml[start..end].trim().to_owned())
}

/// Asks the local Syncthing (its REST API, with its own key, which stays on
/// this machine) for `path` with `body` (GET when None).
fn syncthing_api(method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
    let cfg = std::fs::read_to_string(syncthing_config().ok_or("Syncthing isn't set up on this computer")?).map_err(|e| e.to_string())?;
    let gui = xml_value(&cfg, "<gui", "</gui>").ok_or("Syncthing's settings have no GUI section")?;
    let key = xml_value(&gui, "<apikey>", "</apikey>").ok_or("Syncthing has no API key")?;
    let addr = xml_value(&gui, "<address>", "</address>").unwrap_or_else(|| "127.0.0.1:8384".into());
    let tls = gui.contains("tls=\"true\"");
    let url = format!("{}://{}{path}", if tls { "https" } else { "http" }, addr.replace("0.0.0.0", "127.0.0.1"));
    // The key goes to curl on its standard input, not its command line.
    let mut config = format!("header = \"X-API-Key: {key}\"\nurl = \"{url}\"\nrequest = \"{method}\"\nsilent\nshow-error\nfail\ninsecure\n");
    if body.is_some() {
        config += "header = \"Content-Type: application/json\"\ndata-binary = \"@-\"\n";
    }
    let tmp = std::env::temp_dir().join(format!("homeport_st_{}.json", std::process::id()));
    if let Some(b) = body {
        std::fs::write(&tmp, b).map_err(|e| e.to_string())?;
        config = config.replace("@-", &format!("@{}", tmp.display().to_string().replace('\\', "/")));
    }
    use std::io::Write;
    let mut cmd = std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    cmd.args(["-K", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("could not run curl: {e}"))?;
    child.stdin.take().unwrap().write_all(config.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&tmp);
    if !out.status.success() {
        return Err(format!(
            "Syncthing didn't answer ({}). Is it running?",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The id every Homeport uses for its Syncthing folder (so two machines
/// that both link share it without asking).
pub const SYNCTHING_FOLDER: &str = "homeport-saves";

/// Links this computer's saves through Syncthing: a "Homeport saves"
/// folder shared with every device this Syncthing knows. Returns the
/// folder's path (the sync folder to use).
pub fn link_syncthing() -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or("no home folder")?;
    let path = home.join("Homeport Saves");
    std::fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    let devices: serde_json::Value = serde_json::from_str(&syncthing_api("GET", "/rest/config/devices", None)?).map_err(|e| e.to_string())?;
    let ids: Vec<serde_json::Value> = devices
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d.get("deviceID").cloned())
        .map(|id| serde_json::json!({ "deviceID": id }))
        .collect();
    let mut folder: serde_json::Value = serde_json::from_str(&syncthing_api("GET", "/rest/config/defaults/folder", None)?).map_err(|e| e.to_string())?;
    folder["id"] = SYNCTHING_FOLDER.into();
    folder["label"] = "Homeport saves".into();
    folder["path"] = path.display().to_string().into();
    folder["type"] = "sendreceive".into();
    folder["devices"] = ids.into();
    syncthing_api("PUT", &format!("/rest/config/folders/{SYNCTHING_FOLDER}"), Some(&folder.to_string()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read only: this machine's Syncthing answers (cargo test -p swrc-gui
    /// -- --ignored syncthing_answers --nocapture).
    #[test]
    #[ignore]
    fn syncthing_answers() {
        let v: serde_json::Value = serde_json::from_str(&syncthing_api("GET", "/rest/config/devices", None).unwrap()).unwrap();
        println!("Syncthing knows {} device(s)", v.as_array().map(Vec::len).unwrap_or(0));
        let f: serde_json::Value = serde_json::from_str(&syncthing_api("GET", "/rest/config/defaults/folder", None).unwrap()).unwrap();
        assert!(f.get("rescanIntervalS").is_some());
    }

    /// A save played on both computers between syncs: both copies kept,
    /// under names that don't clash; a same-named different save gets a
    /// name of its own; a removed save doesn't come back.
    #[test]
    fn nothing_is_overwritten_or_deleted() {
        let base = std::env::temp_dir().join(format!("hp_sync2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("pc");
        std::fs::create_dir_all(game.join("save")).unwrap();
        std::fs::write(game.join("save").join("main"), b"pc progress").unwrap();
        let incoming = base.join("in");
        std::fs::create_dir_all(&incoming).unwrap();
        std::fs::write(incoming.join("main"), b"deck progress").unwrap();
        let thumb = base.join("none.png");
        let mut slots = Slots::load(&game);
        let uid = slots.slots[0].uid.clone();
        // Synced at 100; then played here (150) and there (200).
        (slots.slots[0].last_played, slots.slots[0].synced) = (150, 100);
        let theirs = Remote {
            uid: uid.clone(),
            name: "Main save".into(),
            last_played: 200,
            play_secs: 9,
            device: "Steam Deck".into(),
            players: vec![swrc_profiles::hex(&swrc_profiles::local_user_id(2))],
            base: None,
            renamed: 0,
        };
        let note = bring_in(&game, &mut slots, &theirs, &incoming, &thumb).unwrap();
        assert!(note.contains("both are kept"), "{note}");
        assert_eq!(slots.slots.len(), 2);
        let mine = slots.slots.iter().find(|s| s.uid != uid).unwrap();
        assert_eq!(std::fs::read(game.join(&mine.dir).join("main")).unwrap(), b"pc progress");
        assert_ne!(mine.name, "Main save");
        let deck = slots.slots.iter().find(|s| s.uid == uid).unwrap();
        assert_eq!(std::fs::read(game.join(&deck.dir).join("main")).unwrap(), b"deck progress");
        assert_eq!(deck.name, "Main save");
        assert_eq!(deck.players, theirs.players);
        // The players travel with the save's record both ways.
        assert_eq!(Remote::from_json(&Remote::of(deck).to_json()).unwrap().players, theirs.players);
        // Another save that happens to be called "Main save" too.
        let other = Remote {
            uid: "abc123".into(),
            name: "Main save".into(),
            last_played: 300,
            play_secs: 1,
            device: "Steam Deck".into(),
            players: Vec::new(),
            base: None,
            renamed: 0,
        };
        bring_in(&game, &mut slots, &other, &incoming, &thumb).unwrap();
        let names: Vec<&str> = slots.slots.iter().map(|s| s.name.as_str()).collect();
        let unique: std::collections::HashSet<&&str> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "{names:?}");
        // Removed here: not brought back.
        let id = slots.slots.iter().find(|s| s.uid == "abc123").unwrap().id.clone();
        slots.remove(&game, &id).unwrap();
        assert!(bring_in(&game, &mut slots, &other, &incoming, &thumb).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Syncthing brings a save's files one by one: a save whose files
    /// haven't all arrived isn't brought in (else half old, half new, and
    /// counted as up to date); once they have, only the listed files come.
    #[test]
    fn half_arrived_save_waits() {
        let base = std::env::temp_dir().join(format!("hp_sync3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pc, deck, root) = (base.join("pc"), base.join("deck"), base.join("sync"));
        for g in [&pc, &deck] {
            std::fs::create_dir_all(g.join("save")).unwrap();
            std::fs::write(g.join("meta.json"), r#"{"title_id":"01008db008c2c000"}"#).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(pc.join("save").join("villager0")).unwrap();
        std::fs::create_dir_all(pc.join("save").join("empty")).unwrap();
        std::fs::write(pc.join("save").join("main.dat"), b"island v2").unwrap();
        std::fs::write(pc.join("save").join("villager0").join("personal.dat"), b"me v2").unwrap();
        let mut s = Slots::load(&pc);
        s.slots[0].last_played = 100;
        s.store(&pc);
        push(&pc, &root, "1").unwrap();
        let uid = s.slots[0].uid.clone();
        let there = root.join("01008db008c2c000").join(&uid);
        // One file is still the old one, and Syncthing's temporary file and
        // a file the save no longer has are there too.
        std::fs::write(there.join("villager0").join("personal.dat"), b"me v1").unwrap();
        std::fs::write(there.join(".syncthing.main.dat.tmp"), b"partial").unwrap();
        std::fs::write(there.join("stale.dat"), b"gone").unwrap();
        assert!(pull(&deck, &root).is_empty());
        assert!(!Slots::load(&deck).slots.iter().any(|x| x.uid == uid));
        // The rest arrives.
        std::fs::write(there.join("villager0").join("personal.dat"), b"me v2").unwrap();
        assert_eq!(pull(&deck, &root).len(), 1);
        let d = Slots::load(&deck);
        let got = deck.join(&d.slots.iter().find(|x| x.uid == uid).unwrap().dir);
        assert_eq!(std::fs::read(got.join("villager0").join("personal.dat")).unwrap(), b"me v2");
        assert_eq!(std::fs::read(got.join("main.dat")).unwrap(), b"island v2");
        assert!(got.join("empty").is_dir());
        assert!(!got.join("stale.dat").exists() && !got.join(".syncthing.main.dat.tmp").exists());
        // A list this Homeport can't read (a later version's, say) isn't taken
        // for one from an older Homeport: the save waits.
        let list = root.join("01008db008c2c000").join("saves.json");
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        v["saves"][0]["last_played"] = 500.into();
        v["saves"][0]["manifest"] = serde_json::json!({ "files": "not a list" });
        std::fs::write(&list, v.to_string()).unwrap();
        assert!(pull(&deck, &root).is_empty());
        // A save list that can't be read isn't written over.
        let list = root.join("01008db008c2c000").join("saves.json");
        std::fs::write(&list, b"{\"saves\": [").unwrap();
        assert!(push(&pc, &root, "1").is_err());
        assert_eq!(std::fs::read(&list).unwrap(), b"{\"saves\": [");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A swap that can't finish leaves the save as it was.
    #[test]
    fn failed_swap_keeps_the_save() {
        let base = std::env::temp_dir().join(format!("hp_swap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("save")).unwrap();
        std::fs::write(base.join("save").join("main"), b"progress").unwrap();
        assert!(swap_in(&base.join("not there"), &base.join("save")).is_err());
        assert_eq!(std::fs::read(base.join("save").join("main")).unwrap(), b"progress");
        // A copy that fails (its source isn't there) changes nothing.
        assert!(replace_dir(&base.join("not there"), &base.join("save"), None).is_err());
        assert_eq!(std::fs::read(base.join("save").join("main")).unwrap(), b"progress");
        // And one that works replaces it whole.
        std::fs::create_dir_all(base.join("new")).unwrap();
        std::fs::write(base.join("new").join("other"), b"newer").unwrap();
        replace_dir(&base.join("new"), &base.join("save"), None).unwrap();
        assert!(!base.join("save").join("main").exists());
        assert_eq!(std::fs::read(base.join("save").join("other")).unwrap(), b"newer");
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 2, "nothing left beside it");
        // Stopped between the two renames (the save only as save.replaced):
        // the next swap puts it back first, and never deletes it.
        std::fs::rename(base.join("save"), base.join("save.replaced")).unwrap();
        assert!(replace_dir(&base.join("not there"), &base.join("save"), None).is_err());
        assert_eq!(std::fs::read(base.join("save").join("other")).unwrap(), b"newer");
        // Loading the game's saves does it too.
        std::fs::rename(base.join("save"), base.join("save.replaced")).unwrap();
        std::fs::write(base.join("saves.json"), br#"{"current":"1","slots":[{"id":"1","name":"A","dir":"save"}]}"#).unwrap();
        let slots = Slots::load(&base);
        assert_eq!(slots.slots.len(), 1, "the list was read");
        assert_eq!(std::fs::read(base.join("save").join("other")).unwrap(), b"newer");
        assert!(!base.join("save.replaced").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Which copy goes on from which (times as if the clocks ran 100, 200...).
    #[test]
    fn what_becomes_of_a_save() {
        let slot = |last_played, synced, saved_at| {
            let mut s = Slots::load(Path::new("nowhere")).slots[0].clone();
            (s.last_played, s.synced, s.saved_at) = (last_played, synced, saved_at);
            s
        };
        let theirs = |last_played, base| {
            let mut r = Remote::of(&slot(last_played, 0, 0));
            r.base = base;
            r
        };
        for (what, s, r, want) in [
            ("the same", slot(100, 100, 90), theirs(100, None), Fate::Same),
            ("theirs goes on from ours", slot(100, 100, 90), theirs(200, Some(100)), Fate::Theirs),
            ("the same, told by 0.4.0", slot(100, 100, 90), theirs(200, None), Fate::Theirs),
            ("theirs went on twice", slot(100, 100, 90), theirs(300, Some(200)), Fate::Theirs),
            ("a game left open since before ours", slot(150, 150, 140), theirs(200, Some(100)), Fate::Both),
            ("ours was left open; theirs is the older", slot(200, 100, 190), theirs(150, Some(100)), Fate::Both),
            ("both played", slot(150, 100, 0), theirs(200, None), Fate::Both),
            ("ours goes on from theirs", slot(200, 100, 0), theirs(100, None), Fate::Ours),
            ("ours was never recorded (the battery)", slot(100, 100, 150), theirs(200, None), Fate::Both),
            ("theirs is an old copy", slot(200, 200, 0), theirs(150, None), Fate::Ours),
        ] {
            assert_eq!(fate(&s, &r), want, "{what}");
        }
        // Homeport 0.4.0 doesn't say what its copy was played on from.
        let mut s = slot(1000, 1000, 0);
        s.play_secs = 500;
        for (last, secs, want) in [
            (2000, 900, Fate::Theirs),
            (2000, 1500, Fate::Theirs),
            // Open since before ours was closed.
            (1100, 700, Fate::Both),
            // Never had our last session.
            (2000, 450, Fate::Both),
        ] {
            let mut r = theirs(last, None);
            r.play_secs = secs;
            assert_eq!(fate(&s, &r), want, "{last} {secs}");
            assert!(fetch(&s, &r));
        }
        assert!(!fetch(&slot(200, 100, 190), &theirs(150, Some(100))) && fetch(&slot(150, 100, 0), &theirs(200, None)));
        // The same time by chance, on another computer; or our own copy,
        // pushed when the note of it was lost.
        let mut r = theirs(150, Some(100));
        assert_eq!(fate(&slot(150, 100, 0), &r), Fate::Same);
        r.device = "Another".into();
        assert_eq!(fate(&slot(150, 100, 0), &r), Fate::Both);
        assert_eq!(fate(&slot(150, 150, 0), &r), Fate::Same);
    }

    /// Ways two computers' saves can have parted that only their times don't
    /// show.
    #[test]
    fn sessions_made_apart_are_both_kept() {
        let slot = |last_played, synced, base, play_secs| {
            let mut s = Slots::load(Path::new("nowhere")).slots[0].clone();
            (s.last_played, s.synced, s.base, s.play_secs) = (last_played, synced, base, play_secs);
            s
        };
        // The game's folder was copied to the other computer by hand and
        // played on both; neither ever synced (Homeport 0.4.1's records).
        let (pc, deck) = (slot(150, 0, 0, 140), slot(200, 0, 0, 160));
        assert_eq!((fate(&pc, &Remote::of(&deck)), fate(&deck, &Remote::of(&pc))), (Fate::Both, Fate::Both));
        // Both went to the sync folder from 100 while offline, and one list
        // replaced the other: 200 stands here, theirs of 150 is in the folder.
        let (pc, deck) = (slot(200, 200, 100, 0), slot(150, 150, 100, 0));
        assert_eq!((fate(&pc, &Remote::of(&deck)), fate(&deck, &Remote::of(&pc))), (Fate::Both, Fate::Both));
        // A copy ours was played on from.
        assert_eq!(fate(&slot(200, 200, 150, 0), &Remote::of(&deck)), Fate::Ours);
        // Homeport 0.4.1 with a clock behind ours: earlier, but played longer.
        let mut r = Remote::of(&slot(500, 1000, 0, 90));
        r.base = None;
        let ours = slot(1000, 1000, 900, 60);
        assert_eq!((fate(&ours, &r), fetch(&ours, &r)), (Fate::Both, true));
        // That one after its update to this version.
        assert_eq!(fate(&slot(500, 1000, 0, 90), &Remote::of(&slot(1100, 1100, 1000, 70))), Fate::Both);
        // Homeport 0.4.1 there would replace its own: this one takes it in.
        r.last_played = 950;
        assert!(fetch(&slot(1000, 900, 0, 95), &r));
    }

    /// A folder copied by hand, played there only: brought up to date.
    #[test]
    fn a_copied_folder_goes_on() {
        use crate::games::Before;
        let base = std::env::temp_dir().join(format!("hp_copied_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pc, deck) = (base.join("pc"), base.join("deck"));
        std::fs::create_dir_all(pc.join("save")).unwrap();
        std::fs::write(pc.join("save/main"), "one").unwrap();
        let mut all = Slots::load(&pc);
        all.slots[0].last_played = now_secs() - 1000;
        all.store(&pc);
        copy_dir(&pc, &deck).unwrap();
        let play = |g: &Path, what: &str| {
            let before = Before::look(g);
            std::fs::write(g.join("save/main"), what).unwrap();
            Slots::finish_session(g, "1", 5, &before);
            Slots::load(g).slots[0].clone()
        };
        play(&deck, "deck");
        let d = play(&deck, "deck again");
        let p = Slots::load(&pc).slots[0].clone();
        assert_eq!(fate(&p, &Remote::of(&d)), Fate::Theirs);
        assert_eq!(fate(&d, &Remote::of(&p)), Fate::Ours);
        std::thread::sleep(std::time::Duration::from_millis(2100));
        let p = play(&pc, "pc, too");
        assert_eq!((fate(&p, &Remote::of(&d)), fate(&d, &Remote::of(&p))), (Fate::Both, Fate::Both));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A file of the save here can't be read: no half backup is left to be
    /// restored, and the save isn't replaced.
    #[test]
    fn half_a_backup_is_none() {
        let base = std::env::temp_dir().join(format!("hp_half_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (g, files) = (base.join("pc"), base.join("in"));
        for d in [&g.join("save"), &files] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(g.join("save/a"), "a").unwrap();
        std::fs::write(g.join("save/b"), "b").unwrap();
        std::fs::write(files.join("a"), "new").unwrap();
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(0).open(g.join("save/b")).unwrap()
        };
        // (Root reads anything: a link to nowhere instead.)
        #[cfg(unix)]
        std::os::unix::fs::symlink("nowhere", g.join("save/c")).unwrap();
        let mut slots = Slots::load(&g);
        (slots.slots[0].last_played, slots.slots[0].synced) = (100, 100);
        let mut r = Remote::of(&slots.slots[0]);
        (r.last_played, r.base) = (200, Some(100));
        assert!(bring_in(&g, &mut slots, &r, &files, &base.join("none.png")).is_none());
        assert_eq!(std::fs::read(g.join("save/a")).unwrap(), b"a");
        assert_eq!(slots.slots[0].last_played, 100);
        assert_eq!(crate::games::backups(&g), []);
        #[cfg(windows)]
        drop(_held);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The game stays open here while the save is played elsewhere, and is
    /// closed last: nothing of either is lost, on either computer.
    #[test]
    fn a_game_left_open_replaces_nothing() {
        use crate::games::Before;
        for played in [true, false] {
            let base = std::env::temp_dir().join(format!("hp_open_{played}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (pc, deck, root) = (base.join("pc"), base.join("deck"), base.join("sync"));
            for g in [&pc, &deck, &root] {
                std::fs::create_dir_all(g).unwrap();
                std::fs::write(g.join("meta.json"), r#"{"title_id":"01008db008c2c000"}"#).unwrap();
            }
            let session = |g: &Path, write: Option<&str>| {
                let id = Slots::load(g).current;
                let before = Before::look(g);
                if let Some(w) = write {
                    let dir = g.join(&Slots::load(g).get(&id).unwrap().dir);
                    std::fs::create_dir_all(&dir).unwrap();
                    std::fs::write(dir.join("main"), w).unwrap();
                }
                Slots::finish_session(g, &id, 60, &before);
                push(g, &root, &id).unwrap();
            };
            let all = |g: &Path| {
                let mut v: Vec<String> = Slots::load(g).slots.iter().map(|s| std::fs::read_to_string(g.join(&s.dir).join("main")).unwrap()).collect();
                v.sort();
                v
            };
            session(&pc, Some("start"));
            pull(&deck, &root);
            assert_eq!(all(&deck), ["start"]);
            // (These two have one name: only the time tells their sessions apart.)
            std::thread::sleep(std::time::Duration::from_millis(1100));
            // The PC's game is open from here.
            let before = Before::look(&pc);
            session(&deck, Some("the deck's"));
            std::thread::sleep(std::time::Duration::from_millis(1100));
            if played {
                std::fs::write(pc.join("save/main"), "the pc's").unwrap();
            }
            Slots::finish_session(&pc, "1", 60, &before);
            push(&pc, &root, "1").unwrap();
            pull(&deck, &root);
            pull(&pc, &root);
            let want: &[&str] = if played { &["the deck's", "the pc's"] } else { &["the deck's"] };
            assert_eq!((all(&pc), all(&deck)), (want.iter().map(|s| s.to_string()).collect(), want.iter().map(|s| s.to_string()).collect()));
            // In step now: nothing more happens.
            assert!(pull(&pc, &root).is_empty() && pull(&deck, &root).is_empty());
            // And playing on goes from one to the other as always.
            session(&deck, Some("the deck's, later"));
            assert_eq!(pull(&pc, &root).len(), 1);
            assert!(all(&pc).contains(&"the deck's, later".to_owned()));
            assert_eq!(all(&pc).len(), want.len());
            let _ = std::fs::remove_dir_all(&base);
        }
    }

    #[test]
    fn newer_save_moves_between_machines() {
        let base = std::env::temp_dir().join(format!("hp_sync_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pc, deck, root) = (base.join("pc"), base.join("deck"), base.join("sync"));
        for g in [&pc, &deck] {
            std::fs::create_dir_all(g.join("save")).unwrap();
            std::fs::write(g.join("meta.json"), r#"{"title_id":"01008db008c2c000"}"#).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(pc.join("save").join("main"), b"badge 1").unwrap();
        // The PC plays and pushes; the Deck has never played.
        let mut s = Slots::load(&pc);
        s.slots[0].last_played = 100;
        s.store(&pc);
        push(&pc, &root, "1").unwrap();
        let notes = pull(&deck, &root);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let d = Slots::load(&deck);
        let synced = d.slots.iter().find(|x| x.uid == s.slots[0].uid).unwrap();
        assert_eq!(std::fs::read(deck.join(&synced.dir).join("main")).unwrap(), b"badge 1");
        // The Deck plays on: the PC is brought up to date, its old copy kept.
        std::fs::write(deck.join(&synced.dir).join("main"), b"badge 2").unwrap();
        let mut d = Slots::load(&deck);
        let id = d.slots.iter().find(|x| x.uid == s.slots[0].uid).unwrap().id.clone();
        d.slots.iter_mut().find(|x| x.id == id).unwrap().last_played = 200;
        d.store(&deck);
        push(&deck, &root, &id).unwrap();
        pull(&pc, &root);
        assert_eq!(std::fs::read(pc.join("save").join("main")).unwrap(), b"badge 2");
        assert!(std::fs::read_dir(pc.join("save_backups")).unwrap().next().is_some());
        // An older copy never replaces a newer one.
        pull(&pc, &root);
        assert_eq!(Slots::load(&pc).slots[0].last_played, 200);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn record(s: &Slot, name: &str, renamed: u64) -> Remote {
        Remote { name: name.into(), renamed, ..Remote::of(s) }
    }

    /// The latest rename wins; an untimed record (0.4.19) or one of the
    /// same second never replaces a name; a clash gets a name of its own.
    #[test]
    fn latest_rename_wins() {
        let game = std::env::temp_dir().join(format!("hp_takename_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&game);
        std::fs::create_dir_all(game.join("save")).unwrap();
        let mut slots = Slots::load(&game);
        assert!(slots.rename("1", "  Mine  "));
        assert_eq!(slots.slots[0].name, "Mine");
        assert!(!slots.rename("1", "Mine"), "the same name is no rename");
        assert!(!slots.rename("1", "   "), "nor an empty one");
        let at = slots.slots[0].renamed;
        assert!(at > 0);
        // Renamed again at once: still later, whatever the clock says.
        slots.slots[0].renamed = u64::MAX / 2;
        assert!(slots.rename("1", "Mine 2"));
        assert_eq!(slots.slots[0].renamed, u64::MAX / 2 + 1);
        slots.slots[0].renamed = 100;
        let s = slots.slots[0].clone();
        assert!(!take_name(&mut slots, 0, &record(&s, "Older", 99)));
        assert!(!take_name(&mut slots, 0, &record(&s, "Same second", 100)));
        assert!(!take_name(&mut slots, 0, &record(&s, "From 0.4.19", 0)));
        assert_eq!(slots.slots[0].name, "Mine 2");
        assert!(take_name(&mut slots, 0, &record(&s, "Newer", 101)));
        assert_eq!((slots.slots[0].name.as_str(), slots.slots[0].renamed), ("Newer", 101));
        assert!(!take_name(&mut slots, 0, &record(&s, "Newer", 101)), "taken once");
        // Another save here is called that already: this one gets its own.
        let other = slots.add(&game, "Taken");
        let mut r = record(&s, "Taken", 200);
        r.device = "Steam Deck".into();
        assert!(take_name(&mut slots, 0, &r));
        assert_eq!(slots.slots[0].name, "Taken (Steam Deck)");
        assert_eq!(slots.get(&other).unwrap().name, "Taken");
        // The time travels with the record, and an old one reads as 0.
        let v = Remote::of(&slots.slots[0]).to_json();
        assert_eq!(Remote::from_json(&v).unwrap().renamed, 200);
        assert_eq!(remote_of(&v).unwrap().renamed, 200);
        let mut old = v.clone();
        old.as_object_mut().unwrap().remove("renamed");
        assert_eq!(Remote::from_json(&old).unwrap().renamed, 0);
        assert!(Remote::of(&Slot { renamed: 0, ..slots.slots[0].clone() }).to_json().get("renamed").is_none());
        // And with the save in saves.json.
        slots.store(&game);
        assert_eq!(Slots::load(&game).slots[0].renamed, 200);
        let _ = std::fs::remove_dir_all(&game);
    }

    /// Newer files from elsewhere bring their name, unless the save was
    /// renamed here since.
    #[test]
    fn newer_files_keep_a_newer_name() {
        let base = std::env::temp_dir().join(format!("hp_filesname_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("game");
        std::fs::create_dir_all(game.join("save")).unwrap();
        std::fs::write(game.join("save").join("main"), b"old").unwrap();
        let incoming = base.join("in");
        std::fs::create_dir_all(&incoming).unwrap();
        std::fs::write(incoming.join("main"), b"new").unwrap();
        let thumb = base.join("none.png");
        let mut slots = Slots::load(&game);
        (slots.slots[0].last_played, slots.slots[0].synced, slots.slots[0].base) = (100, 100, 0);
        (slots.slots[0].name, slots.slots[0].renamed) = ("Renamed here".into(), 500);
        let s = slots.slots[0].clone();
        let theirs = Remote { last_played: 200, play_secs: 10, base: Some(100), device: "Steam Deck".into(), ..record(&s, "Old name", 0) };
        assert_eq!(fate(&s, &theirs), Fate::Theirs);
        bring_in(&game, &mut slots, &theirs, &incoming, &thumb).unwrap();
        assert_eq!(std::fs::read(game.join("save").join("main")).unwrap(), b"new");
        assert_eq!((slots.slots[0].name.as_str(), slots.slots[0].renamed), ("Renamed here", 500));
        // Renamed there later: that name comes with the files.
        std::fs::write(incoming.join("main"), b"newer").unwrap();
        let s = slots.slots[0].clone();
        let theirs = Remote { last_played: 300, play_secs: 20, base: Some(200), device: "Steam Deck".into(), ..record(&s, "Renamed there", 600) };
        bring_in(&game, &mut slots, &theirs, &incoming, &thumb).unwrap();
        assert_eq!((slots.slots[0].name.as_str(), slots.slots[0].renamed), ("Renamed there", 600));
        // The same files, renamed there: the name alone comes.
        let s = slots.slots[0].clone();
        let note = bring_in(&game, &mut slots, &record(&s, "Only the name", 700), &incoming, &thumb).unwrap();
        assert!(note.contains("Only the name"), "{note}");
        assert_eq!(slots.slots[0].name, "Only the name");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Through a sync folder: a rename alone (no new files) reaches the other
    /// computer, and a later push of older-named files doesn't undo it.
    #[test]
    fn a_rename_goes_through_the_sync_folder() {
        let base = std::env::temp_dir().join(format!("hp_syncname_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pc, deck, root) = (base.join("pc"), base.join("deck"), base.join("sync"));
        for g in [&pc, &deck] {
            std::fs::create_dir_all(g.join("save")).unwrap();
            std::fs::write(g.join("meta.json"), r#"{"title_id":"01008db008c2c000"}"#).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(pc.join("save").join("main"), b"badge 1").unwrap();
        let mut s = Slots::load(&pc);
        s.slots[0].last_played = 100;
        s.store(&pc);
        push(&pc, &root, "1").unwrap();
        pull(&deck, &root);
        let uid = s.slots[0].uid.clone();
        let deck_id = Slots::load(&deck).slots.iter().find(|x| x.uid == uid).unwrap().id.clone();
        // Renamed on the Deck: its next pull puts the name in the folder,
        // the PC's pull takes it.
        let mut d = Slots::load(&deck);
        assert!(d.rename(&deck_id, "Deck's name"));
        d.store(&deck);
        pull(&deck, &root);
        let notes = pull(&pc, &root);
        assert_eq!(Slots::load(&pc).slots[0].name, "Deck's name", "{notes:?}");
        // The PC renames, then plays and pushes; the Deck had renamed again
        // meanwhile (later): the Deck's name stays, on both.
        let mut p = Slots::load(&pc);
        p.rename("1", "PC's name");
        p.slots[0].renamed = 10_000_000_000;
        p.store(&pc);
        let mut d = Slots::load(&deck);
        d.rename(&deck_id, "Deck again");
        d.slots.iter_mut().find(|x| x.id == deck_id).unwrap().renamed = 20_000_000_000;
        d.store(&deck);
        pull(&deck, &root);
        std::fs::write(pc.join("save").join("main"), b"badge 2").unwrap();
        let mut p = Slots::load(&pc);
        p.slots[0].last_played = 200;
        p.store(&pc);
        push(&pc, &root, "1").unwrap();
        pull(&pc, &root);
        pull(&deck, &root);
        assert_eq!(Slots::load(&pc).slots[0].name, "Deck again");
        let d = Slots::load(&deck);
        let d = d.slots.iter().find(|x| x.uid == uid).unwrap();
        assert_eq!(d.name, "Deck again");
        assert_eq!(std::fs::read(deck.join(&d.dir).join("main")).unwrap(), b"badge 2");
        let _ = std::fs::remove_dir_all(&base);
    }
}
