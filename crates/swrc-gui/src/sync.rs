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
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "uid": self.uid, "name": self.name, "last_played": self.last_played, "play_secs": self.play_secs, "device": self.device, "players": self.players })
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
        })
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
    })
}

fn write_listed(dir: &Path, saves: &[Listed]) -> std::io::Result<()> {
    let list: Vec<serde_json::Value> = saves
        .iter()
        .map(|Listed { r, manifest, unread }| {
            let mut v = serde_json::json!({ "uid": r.uid, "name": r.name, "last_played": r.last_played, "play_secs": r.play_secs, "device": r.device, "players": r.players });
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
    for e in std::fs::read_dir(from)?.flatten() {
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
    // Removed here: it stays removed here (the other computer keeps it).
    if slots.removed.contains(&r.uid) {
        return None;
    }
    match slots.slots.iter().position(|s| s.uid == r.uid) {
        Some(i) if r.last_played > slots.slots[i].last_played && slots.slots[i].synced > 0 && slots.slots[i].last_played > slots.slots[i].synced => {
            // Played here and there since they last matched: neither copy
            // replaces the other. This one carries on under a new id and a
            // name saying where it's from; theirs comes in as itself.
            let mine = slots.slots[i].clone();
            let here_name = if mine.device.is_empty() { device_name() } else { mine.device.clone() };
            let forked = slots.unique_name(&format!("{} ({here_name})", mine.name), "", "");
            let s = &mut slots.slots[i];
            s.uid = crate::games::new_uid();
            s.synced = 0;
            s.name = forked.clone();
            let added = add_new(game, slots, r, files, thumb, only)?;
            Some(format!(
                "\"{}\" was played on both computers, so both are kept: yours is now \"{forked}\", and {added}",
                r.name
            ))
        }
        Some(i) if r.last_played > slots.slots[i].last_played => {
            let local = slots.slots[i].clone();
            let here = game.join(&local.dir);
            if here.exists() {
                let safe: String = local.name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
                let to = game.join("save_backups").join(format!("before_sync_{safe}_{}", now_secs()));
                if std::fs::create_dir_all(game.join("save_backups")).is_err() || copy_dir(&here, &to).is_err() {
                    return None;
                }
            }
            replace_dir(files, &here, only).ok()?;
            let _ = std::fs::create_dir_all(game.join("save_thumbs"));
            let _ = std::fs::copy(thumb, thumb_path(game, &local.id));
            let name = slots.unique_name(&r.name, &r.uid, &r.device);
            let s = &mut slots.slots[i];
            (s.name, s.last_played, s.play_secs, s.device, s.synced) = (name, r.last_played, r.play_secs, r.device.clone(), r.last_played);
            s.players = swrc_profiles::union_players(&s.players, &r.players);
            Some(format!("\"{}\" brought up to date from {}.", r.name, r.device))
        }
        Some(i) => {
            // The same here and there: they match as of now.
            if slots.slots[i].last_played == r.last_played {
                slots.slots[i].synced = r.last_played;
            }
            // Who has played it: everyone either side knows of.
            slots.slots[i].players = swrc_profiles::union_players(&slots.slots[i].players, &r.players);
            None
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
            s.players = r.players.clone();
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
    for Listed { r, manifest, unread } in read_listed(&dir).unwrap_or_default() {
        let files = dir.join(&r.uid);
        if !files.is_dir() || unread.is_some() {
            continue; // not arrived yet (or listed in a way this can't check)
        }
        // Brought in only when newer (or new) here: then only once all of
        // its files have arrived as listed.
        let wanted = !slots.slots.iter().any(|s| s.uid == r.uid && s.last_played >= r.last_played);
        if wanted && manifest.as_ref().is_some_and(|m| !m.matches(&files)) {
            continue; // not all arrived yet
        }
        notes.extend(bring_in_listed(game, &mut slots, &r, &files, &dir.join(format!("{}.png", r.uid)), manifest.as_ref()));
    }
    slots.store(game);
    notes
}

/// Puts save `id` into the sync folder (its files, picture and record).
pub fn push(game: &Path, root: &Path, id: &str) -> Result<(), String> {
    let dir = game_dir(game, root).ok_or("prepare the game first")?;
    let slots = Slots::load(game);
    let s: &Slot = slots.get(id).ok_or("no such save")?;
    let here = game.join(&s.dir);
    if !here.is_dir() {
        return Ok(()); // nothing saved yet
    }
    // A list that can't be read (half arrived, damaged) isn't written
    // over: the other computers' saves are in it.
    let mut remote = read_listed(&dir).ok_or("the sync folder's save list can't be read just now; it syncs next time")?;
    // Never replace a newer save from elsewhere (it's pulled first).
    if remote.iter().any(|l| l.r.uid == s.uid && l.r.last_played > s.last_played) {
        return Ok(());
    }
    let there = dir.join(&s.uid);
    replace_dir(&here, &there, None).map_err(|e| format!("could not sync the save: {e}"))?;
    let manifest = Manifest::of(&there).map_err(|e| format!("could not sync the save: {e}"))?;
    let _ = std::fs::copy(thumb_path(game, id), dir.join(format!("{}.png", s.uid)));
    let rec = Listed { r: Remote::of(s), manifest: Some(manifest), unread: None };
    match remote.iter_mut().find(|l| l.r.uid == s.uid) {
        Some(l) => *l = rec,
        None => remote.push(rec),
    }
    write_listed(&dir, &remote).map_err(|e| format!("could not sync the save list: {e}"))?;
    mark_synced(game, id);
    Ok(())
}

/// Save `id` matches the other computers' copy as of its last play.
pub fn mark_synced(game: &Path, id: &str) {
    let _lock = crate::games::lock_saves(game);
    let mut all = Slots::load(game);
    if let Some(s) = all.slots.iter_mut().find(|s| s.id == id) {
        s.synced = s.last_played;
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
}
