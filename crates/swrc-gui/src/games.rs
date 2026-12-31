//! Converted games: what a prepared game folder holds, starting a game
//! without a console window, the console fonts, and desktop shortcuts.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::runtimes;

/// The games Homeport supports, and the versions of each it prepares: one
/// table, shared with `swrc extract` (swrc_profiles::support).
pub use swrc_profiles::support::{SUPPORTED, TESTED, Tested, is_supported};
use swrc_profiles::support;

/// Whether Prepare game may start: Homeport only prepares the games in
/// SUPPORTED, at the versions in TESTED. `title`: the game's title id when
/// the dump says; `base`: the base dump's own version, if it could be read;
/// `updates`: each chosen update's version (if it could be read) and the
/// version in its file name. Whatever can't be read here is left to
/// `swrc extract`, which checks again with the game's code (and its build
/// ID) before the long steps. `allow`: the developer override
/// (SWRC_ALLOW_UNSUPPORTED). Err: why not, in plain words.
pub fn prepare_check(title: Option<u64>, base: Option<u32>, updates: &[(Option<u32>, Option<String>)], allow: bool) -> Result<(), String> {
    let Some(title) = title.filter(|_| !allow) else { return Ok(()) };
    // An UNRELEASED game only with SWRC_ALLOW_UNRELEASED (support::tested says).
    if !is_supported(title) && support::tested(title).is_none() {
        return Err(support::Refusal::NotSupported { title_id: title }.to_string());
    }
    let Some((version, hint)) = prepare_version(base, updates) else { return Ok(()) };
    support::check(title, version, None, hint.as_deref()).map_err(|r| r.to_string())
}

/// The version Prepare uses: the newest chosen update's (as `swrc extract`
/// does), else the base dump's; with the version in the update's file name.
/// None: one of them couldn't be read.
pub fn prepare_version(base: Option<u32>, updates: &[(Option<u32>, Option<String>)]) -> Option<(u32, Option<String>)> {
    if updates.is_empty() {
        base.map(|v| (v, None))
    } else if updates.iter().any(|(v, _)| v.is_none()) {
        None
    } else {
        updates.iter().filter_map(|(v, h)| Some(((*v)?, h.clone()))).max_by_key(|(v, _)| *v)
    }
}

/// Games sold as several versions: they share one block in the list (title
/// ids, the block's name). FireRed and LeafGreen are a title for each
/// language too: twelve in one block.
pub const PAIRS: &[Pair] = &[
    (&["0100abf008968000", "01008db008c2c000"], "Pokémon Sword / Shield"),
    (&["0100a3d008c5c000", "01008f6008c5e000"], "Pokémon Scarlet / Violet"),
    (swrc_profiles::support::FIRERED_LEAFGREEN, "Pokémon FireRed / LeafGreen"),
];

/// The title ids of a game's versions, and the name of their block.
pub type Pair = (&'static [&'static str], &'static str);

/// Whether `title_id` shares its place in the list with a game before it in
/// SUPPORTED (the second of a pair), so the list names the pair once.
pub fn pair_listed_before(title_id: &str) -> bool {
    let Some((ids, _)) = pair_of(title_id) else { return false };
    SUPPORTED.iter().take_while(|(t, _)| *t != title_id).any(|(t, _)| ids.contains(t))
}

/// The pair `title_id` belongs to.
pub fn pair_of(title_id: &str) -> Option<&'static Pair> {
    PAIRS.iter().find(|(ids, _)| ids.contains(&title_id))
}

/// Games that load code modules (NROs) of their own as they play:
/// Prepare extracts them (`swrc nros`) and converts them with the game.
/// A later program of a title (see PROGRAMS) is listed by its own program
/// ID: Super Mario 3D All-Stars' Super Mario 64 (...001) and Super Mario
/// Sunshine (...002), whose game code is in NROs in their RomFS.
pub const LOADS_NROS: &[u64] = &[0x01006a800016e000, 0x0100c9c00e25c000, 0x0100c3601518c000, 0x010049900f546001, 0x010049900f546002];

/// Titles of several programs, each a game of its own that the first (a
/// launcher) starts: (title id, programs). Prepare converts each, the later
/// ones into programs/<index>/ in the game's folder, where `swrc run` finds
/// them when the launcher starts one.
/// Super Mario 3D All-Stars: the launcher, then Super Mario 64, Super Mario
/// Sunshine and Super Mario Galaxy.
pub const PROGRAMS: &[(u64, u32)] = &[(0x010090c022978000, 6), (0x010049900f546000, 4)];

/// How many programs a title has (1 for most games).
pub fn programs(title_id: u64) -> u32 {
    PROGRAMS.iter().find(|(t, _)| *t == title_id).map_or(1, |(_, n)| *n)
}

/// What Homeport says beside the Updates and DLC list for `game`: the
/// tested setups, and what's missing from the chosen one. `update` is None
/// with no update chosen, Some(version) with one (None when its version
/// can't be read); `dlc` the chosen DLC's title IDs. The bool is whether the
/// choice is a tested setup.
pub fn tested_note(game: u64, update: Option<Option<u32>>, dlc: &[u64]) -> Option<(String, bool)> {
    let t = TESTED.iter().find(|t| t.title_id == game)?;
    let full = |t: &Tested| {
        let mut parts: Vec<String> = t.update.iter().map(|(_, v)| format!("update {v}")).collect();
        parts.extend(t.dlc.iter().map(|(_, n)| n.to_string()));
        match parts.len() {
            0 => String::new(),
            1 => parts.remove(0),
            n => format!("{} and {}", parts[..n - 1].join(", "), parts[n - 1]),
        }
    };
    if update.is_none() && dlc.is_empty() {
        if !t.base {
            return Some((format!("Tested with {}; the base game on its own hasn't been. Add those files with Add….", full(t)), false));
        }
        return Some(if t.update.is_none() && t.dlc.is_empty() {
            ("Tested: the base game on its own. Its updates and DLC haven't been tested yet.".into(), true)
        } else {
            (
                format!(
                    "Tested: the base game on its own, or with {}. To play with them, add those files with Add….",
                    full(t)
                ),
                true,
            )
        });
    }
    if t.update.is_none() && t.dlc.is_empty() {
        return Some(("Only the base game on its own has been tested; its updates and DLC may not work.".into(), false));
    }
    let mut missing = Vec::new();
    if let Some((want, shown)) = t.update {
        match update {
            None => missing.push(format!("update {shown}")),
            Some(Some(v)) if let Some((_, other)) = t.also.iter().find(|(n, _)| *n == v) => {
                missing.push(format!("update {shown} (yours, {other}, works too)"))
            }
            Some(Some(v)) if v < want => missing.push(format!("update {shown} (yours is older)")),
            Some(Some(v)) if v > want => missing.push(format!("update {shown} (yours is newer, and Homeport can't prepare it yet)")),
            _ => {}
        }
    }
    missing.extend(t.dlc.iter().filter(|(id, _)| !dlc.contains(id)).map(|(_, n)| n.to_string()));
    if missing.is_empty() {
        return Some((format!("Tested setup: {}.", full(t)), true));
    }
    Some((format!("Tested with {} together. Missing: {}.", full(t), missing.join(", ")), false))
}

/// Games that keep their save in device save data (one save for the
/// console, not per user): Animal Crossing: New Horizons.
pub const DEVICE_SAVE: &[&str] = &["01006f8002326000"];

/// The folder (under `save/<title id>/`) a game's save lives in: `device`
/// for device-save games, else the user's (`user_<id>`).
pub fn save_kind(title_id: &str, user: &str) -> String {
    if DEVICE_SAVE.contains(&title_id.to_ascii_lowercase().as_str()) {
        "device".to_string()
    } else {
        format!("user_{user}")
    }
}

/// Deletes a game's build (recomp/, the unpacked RomFS and ExeFS, the
/// image, its DLC and code modules, and a collection's other programs):
/// its saves, pictures, settings and caches stay. Says how much.
pub fn delete_build(folder: &Path) -> Result<String, String> {
    crate::net::not_copying(folder)?;
    crate::net::not_running(folder)?;
    fn size(p: &Path) -> u64 {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| {
                if e.path().is_dir() {
                    size(&e.path())
                } else {
                    e.metadata().map(|m| m.len()).unwrap_or(0)
                }
            })
            .sum()
    }
    let mut freed = 0;
    for part in ["recomp", "romfs", "exefs", "nro", "dlc", "programs"] {
        let p = folder.join(part);
        if p.is_dir() {
            freed += size(&p);
            std::fs::remove_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        }
    }
    let image = folder.join("romfs.bin");
    if image.is_file() {
        freed += image.metadata().map(|m| m.len()).unwrap_or(0);
        std::fs::remove_file(&image).map_err(|e| e.to_string())?;
    }
    Ok(format!("{:.1} GB freed", freed as f64 / 1e9))
}

/// homeport_game.json in a game's folder: which files it was made from.
pub struct GameFile {
    pub nsp: String,
    pub update: String,
    pub title_id: Option<String>,
}

impl GameFile {
    pub const NAME: &'static str = "homeport_game.json";

    pub fn read(folder: &Path) -> Option<GameFile> {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join(Self::NAME)).ok()?).ok()?;
        let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
        Some(GameFile {
            nsp: get("nsp"),
            update: get("update"),
            title_id: v.get("title_id").and_then(|x| x.as_str()).and_then(clean_title_id),
        })
    }
}

/// One save slot: its own copy of the game's save folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub id: String,
    pub name: String,
    /// The save folder, relative to the game's folder ("save" for the
    /// first one, so saves made before slots existed are kept).
    pub dir: String,
    pub created: u64,
    pub last_played: u64,
    pub play_secs: u64,
    /// The same save on every machine (save sync), and where it was last
    /// played.
    pub uid: String,
    pub device: String,
    /// `last_played` when this save last matched the other computers' copy
    /// (0: not known). Played here since and there too: both are kept.
    pub synced: u64,
    /// When the game last saved into it (recorded by the game window).
    pub saved_at: u64,
    /// The `last_played` of the copy this one was played on from, when that
    /// one matched the other computers' (0: not known). It goes along with
    /// the save: a computer whose copy is newer than this has something the
    /// save doesn't hold.
    pub base: u64,
    /// The profiles that have played it (their ids, 32 hex digits; see
    /// swrc_profiles). None recorded: a save from before profiles.
    pub players: Vec<String>,
    /// When a session with it last ended on this computer, whether the game
    /// saved or not (closed at the title screen). Only shown ("Last
    /// played"): save sync goes by `last_played`, which a session that saved
    /// nothing leaves as it was.
    pub opened: u64,
    /// When it was last renamed by hand (0: never, or by Homeport 0.4.19
    /// and before). The name goes along with the save in sync: the latest
    /// rename wins on every computer.
    pub renamed: u64,
}

/// A new save's shared id: 16 hex digits from the time, the process and
/// a counter.
pub fn new_uid() -> String {
    use std::hash::{Hash, Hasher};
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .hash(&mut h);
    std::process::id().hash(&mut h);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed).hash(&mut h);
    format!("{:016x}", h.finish())
}

/// The update version a game folder was prepared with (meta.json; 0: the
/// game as released).
pub fn update_version(folder: &Path) -> u32 {
    std::fs::read_to_string(folder.join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("version")?.as_u64())
        .unwrap_or(0) as u32
}

/// A version's name as players know it: "1.0" for the game as released,
/// the known update's number ("3.0.3"), else "update <n>".
pub fn version_name(folder: &Path) -> String {
    let v = update_version(folder);
    if v == 0 {
        return "1.0".to_string();
    }
    let tid = title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok()).unwrap_or(0);
    TESTED
        .iter()
        .find(|t| t.title_id == tid)
        .and_then(|t| t.update)
        .filter(|(n, _)| *n == v)
        .map(|(_, name)| name.to_string())
        .unwrap_or_else(|| format!("update {}", v >> 16))
}

/// The library's game folders as one entry per game: folders of the same
/// title (a game prepared again with an update, the old one kept) share an
/// entry led by the newest version; the others are listed after it, newest
/// first. Folders whose title can't be read stand alone.
pub fn by_title(games: &[String]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for g in games {
        let tid = title_id(Path::new(g));
        match out.iter_mut().find(|(t, _)| t.is_some() && *t == tid) {
            Some((_, list)) => list.push(g.clone()),
            None => out.push((tid, vec![g.clone()])),
        }
    }
    out.into_iter()
        .map(|(_, mut list)| {
            list.sort_by_key(|g| std::cmp::Reverse(update_version(Path::new(g))));
            let first = list.remove(0);
            (first, list)
        })
        .collect()
}

/// One game in the list, read from its folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub folder: PathBuf,
    pub title_id: Option<String>,
    pub name: String,
    pub version: String,
    /// Prepared: it can be played.
    pub ready: bool,
    pub last_played: u64,
    /// Older versions of it: folder, version, ready.
    pub older: Vec<(PathBuf, String, bool)>,
    /// Prepared, and an update since changed how it is converted: what
    /// Prepare again gets (swrc_profiles::conversion).
    pub improved: Option<String>,
}

/// Which games the list shows. Hidden games show only under Hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListFilter {
    All,
    Ready,
    NotReady,
    NotSetUp,
    Hidden,
}

impl ListFilter {
    pub const ALL: [ListFilter; 5] = [ListFilter::All, ListFilter::Ready, ListFilter::NotReady, ListFilter::NotSetUp, ListFilter::Hidden];

    pub fn label(self) -> &'static str {
        match self {
            ListFilter::All => "All games",
            ListFilter::Ready => "Ready to play",
            ListFilter::NotReady => "Not prepared yet",
            ListFilter::NotSetUp => "Not set up",
            ListFilter::Hidden => "Hidden",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ListFilter::All => "all",
            ListFilter::Ready => "ready",
            ListFilter::NotReady => "not_ready",
            ListFilter::NotSetUp => "not_set_up",
            ListFilter::Hidden => "hidden",
        }
    }

    pub fn from_key(k: &str) -> ListFilter {
        ListFilter::ALL.into_iter().find(|f| f.key() == k).unwrap_or(ListFilter::All)
    }

    /// Whether a game shows: `set_up` false for the supported games not set
    /// up here yet ("Also works with").
    pub fn shows(self, hidden: bool, set_up: bool, ready: bool) -> bool {
        match self {
            ListFilter::Hidden => hidden,
            _ if hidden => false,
            ListFilter::All => true,
            ListFilter::Ready => set_up && ready,
            ListFilter::NotReady => set_up && !ready,
            ListFilter::NotSetUp => !set_up,
        }
    }
}

/// The name a game is hidden by: its title id, or its folder until the id is
/// known.
pub fn hide_id(e: &Entry) -> String {
    e.title_id.clone().unwrap_or_else(|| e.folder.display().to_string())
}

/// The ids a list block (one game, or both of a pair) is hidden by.
pub fn block_ids(block: &[Entry]) -> Vec<String> {
    block.iter().map(hide_id).collect()
}

/// The ids a supported game not set up yet is hidden by (both of a pair).
pub fn supported_ids(tid: &str) -> Vec<String> {
    pair_of(tid).map_or_else(|| vec![tid.to_owned()], |(ids, _)| ids.iter().map(|s| (*s).to_owned()).collect())
}

pub fn is_hidden(hidden: &std::collections::BTreeSet<String>, ids: &[String]) -> bool {
    ids.iter().any(|i| hidden.contains(i))
}

/// Replaces old folder names in `hidden` once their stable title ids can be
/// read. This keeps settings made before title ids were saved working.
pub fn migrate_hidden(hidden: &mut std::collections::BTreeSet<String>, games: &[String]) {
    for game in games {
        let folder = Path::new(game);
        if let Some(id) = title_id(folder)
            && let Some(old) = hidden.iter().find(|key| same_folder(key, folder)).cloned()
        {
            hidden.remove(&old);
            hidden.insert(id);
        }
    }
}

/// Makes a folder-based hidden key follow a game that was moved. If its title
/// id is known now, this also replaces the old key with the stable one.
pub fn move_hidden(hidden: &mut std::collections::BTreeSet<String>, from: &Path, to: &Path) {
    if let Some(old) = hidden.iter().find(|key| same_folder(key, from)).cloned() {
        hidden.remove(&old);
        hidden.insert(title_id(to).unwrap_or_else(|| to.display().to_string()));
    }
}

fn same_folder(key: &str, folder: &Path) -> bool {
    Path::new(key) == folder || std::path::absolute(key).is_ok_and(|p| p == folder)
}

/// Hidden cards in the list, including supported games not set up here yet.
pub fn hidden_card_count(hidden: &std::collections::BTreeSet<String>, blocks: &[Vec<Entry>], have: &[String]) -> usize {
    let set_up = blocks.iter().filter(|b| is_hidden(hidden, &block_ids(b))).count();
    let not_set_up = SUPPORTED
        .iter()
        .filter(|(tid, _)| {
            let pair = pair_of(tid);
            !pair_listed_before(tid)
                && !have.iter().any(|h| h == tid || pair.is_some_and(|(ids, _)| ids.contains(&h.as_str())))
                && is_hidden(hidden, &supported_ids(tid))
        })
        .count();
    set_up + not_set_up
}

/// The list's blocks: one game each, or both versions of a pair, the one to
/// play on a click first (ready, then last played). A block stands where its
/// first game does.
pub fn blocks(games: &[String]) -> Vec<Vec<Entry>> {
    let entries = by_title(games).into_iter().map(|(g, older)| {
        let folder = PathBuf::from(g);
        let (tid, ready) = (title_id(&folder), is_prepared(&folder));
        Entry {
            improved: tid.as_deref().filter(|_| ready).and_then(|t| improved(&folder, t)),
            title_id: tid,
            name: name(&folder),
            version: version_name(&folder),
            ready,
            last_played: Slots::load(&folder).slots.iter().map(Slot::played).max().unwrap_or(0),
            older: older
                .into_iter()
                .map(|o| {
                    let o = PathBuf::from(o);
                    let (version, ready) = (version_name(&o), is_prepared(&o));
                    (o, version, ready)
                })
                .collect(),
            folder,
        }
    });
    let pair = |e: &Entry| e.title_id.as_deref().and_then(pair_of).map(|p| p.1);
    let mut out: Vec<Vec<Entry>> = Vec::new();
    for e in entries {
        let p = pair(&e);
        match out.iter_mut().find(|b| p.is_some() && pair(&b[0]) == p) {
            Some(b) => b.push(e),
            None => out.push(vec![e]),
        }
    }
    for b in &mut out {
        b.sort_by_key(|e| std::cmp::Reverse((e.ready, e.last_played)));
    }
    out
}

/// What pressing Prepare again gets the prepared game in `folder` (title
/// `tid`), when an update since changed how it is converted: None when it
/// is up to date (swrc_profiles::conversion).
pub fn improved(folder: &Path, tid: &str) -> Option<String> {
    let what: Vec<&str> = swrc_profiles::conversion::missing(folder, tid).iter().map(|c| c.what).collect();
    match what.as_slice() {
        [] => None,
        [one] => Some((*one).to_owned()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

/// The note on a game an update improved, in English (put in the player's
/// language with `tr`, where it is drawn).
pub fn improved_note(what: &str) -> String {
    format!("An update improved this game: press Prepare again to get {what}.")
}

/// Written when Prepare has finished: the conversion the game in `folder`
/// was prepared with. Best effort (no title id: nothing to compare later).
pub fn stamp_conversion(folder: &Path) {
    if let Some(tid) = title_id(folder) {
        let _ = swrc_profiles::conversion::stamp(folder, &tid);
    }
}

/// The game's title id: from prepared metadata, or the source recorded when
/// the game was added.
pub fn title_id(folder: &Path) -> Option<String> {
    let prepared = || {
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folder.join("meta.json")).ok()?).ok()?;
        clean_title_id(v.get("title_id")?.as_str()?)
    };
    prepared().or_else(|| {
        let f = GameFile::read(folder)?;
        f.title_id.or_else(|| crate::peek_title_id(Path::new(&f.nsp)).map(|id| format!("{id:016x}")))
    })
}

fn clean_title_id(tid: &str) -> Option<String> {
    let tid = tid.to_ascii_lowercase();
    (tid.len() == 16 && tid.chars().all(|c| c.is_ascii_hexdigit())).then_some(tid)
}

/// A game's save slots (saves.json in its folder) and the one last used.
#[derive(Clone, Debug, PartialEq)]
pub struct Slots {
    pub slots: Vec<Slot>,
    pub current: String,
    /// Shared ids of saves removed (here or on a linked computer): they're
    /// removed everywhere and never brought back by sync.
    pub removed: Vec<String>,
    /// The list is there but couldn't be read just now: this stands in for
    /// it, and is never stored over it.
    unread: bool,
}

/// The lock on a game's saves.json, held while it's read, changed and
/// written (see swrc_profiles::FileLock); None: go on without.
pub fn lock_saves(folder: &Path) -> Option<swrc_profiles::FileLock> {
    swrc_profiles::FileLock::acquire(&folder.join(Slots::NAME), swrc_profiles::LOCK_WAIT)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Slot {
    /// How far this save got: its last recorded session, or a later save of
    /// the game in one that wasn't recorded (the battery, a power cut).
    pub fn progress(&self) -> u64 {
        self.last_played.max(self.saved_at)
    }

    /// When it was last played, to show: its last session here even if
    /// that saved nothing.
    pub fn played(&self) -> u64 {
        self.last_played.max(self.opened)
    }

    /// Records progress made on this computer. Always later than before,
    /// whatever the clock says (the other computer's may be ahead).
    fn advance(&mut self, to: u64) {
        if self.synced > 0 && self.synced >= self.last_played {
            self.base = self.last_played;
        } else if self.synced == 0 && self.base == 0 {
            // Never matched with another computer's; one may have it all the
            // same (the game's folder was copied there).
            self.base = self.last_played;
        }
        self.last_played = to.max(self.last_played + 1).max(self.saved_at);
        self.device = crate::sync::device_name();
    }
}

/// What a game's saves looked like (each file's size and time), to see
/// whether a session wrote any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Before(Vec<(PathBuf, u64, Option<std::time::SystemTime>)>);

impl Before {
    fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, Option<std::time::SystemTime>)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => Before::walk(&e.path(), out),
                Ok(m) => out.push((e.path(), m.len(), m.modified().ok())),
                Err(_) => {}
            }
        }
    }

    pub fn look(folder: &Path) -> Before {
        let mut all = Vec::new();
        for s in Slots::load(folder).slots {
            Before::walk(&folder.join(s.dir), &mut all);
        }
        // (A save made in the game's window isn't listed yet; the folder of
        // one shared with another isn't walked twice.)
        all.sort();
        all.dedup();
        Before(all)
    }

    fn of(&self, dir: &Path) -> Vec<&(PathBuf, u64, Option<std::time::SystemTime>)> {
        self.0.iter().filter(|f| f.0.starts_with(dir)).collect()
    }
}

impl Slots {
    const NAME: &'static str = "saves.json";

    /// The slots of the game in `folder` (a "Main save" using save/ when
    /// there are none yet).
    pub fn load(folder: &Path) -> Slots {
        // There, but not to be read just now: the list below stands in for it
        // and is never stored over it.
        let (text, unread) = match swrc_profiles::read_text(&folder.join(Self::NAME)) {
            Ok(t) => (t, false),
            Err(_) => (None, true),
        };
        let parsed = text.as_deref().and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
        // A damaged list (from a version that wrote it in place) is kept
        // aside before a new one replaces it: it names the other saves'
        // folders.
        if parsed.is_none() && text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
            let aside = folder.join(format!("saves.json.damaged-{}", now_secs()));
            let _ = std::fs::copy(folder.join(Self::NAME), aside);
        }
        let mut slots = Vec::new();
        let mut current = String::new();
        let mut removed = Vec::new();
        if let Some(v) = parsed {
            current = v.get("current").and_then(|x| x.as_str()).unwrap_or_default().to_owned();
            removed = v
                .get("removed")
                .and_then(|x| x.as_array())
                .into_iter()
                .flatten()
                .filter_map(|u| u.as_str().map(str::to_owned))
                .collect();
            for s in v.get("slots").and_then(|x| x.as_array()).into_iter().flatten() {
                let text = |k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
                let num = |k: &str| s.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
                let uid = Some(text("uid"))
                    .filter(|u| !u.is_empty() && u.chars().all(|c| c.is_ascii_alphanumeric()))
                    .unwrap_or_else(new_uid);
                let slot = Slot {
                    id: text("id"),
                    name: text("name"),
                    dir: text("dir"),
                    created: num("created"),
                    last_played: num("last_played"),
                    play_secs: num("play_secs"),
                    uid,
                    device: text("device"),
                    synced: num("synced"),
                    saved_at: num("saved_at"),
                    base: num("base"),
                    players: swrc_profiles::parse_players(s.get("players").unwrap_or(&serde_json::Value::Null)),
                    opened: num("opened"),
                    renamed: num("renamed"),
                };
                // Only plain relative folders inside the game's folder (on
                // Windows "C:x" and "\\x" aren't absolute, yet lead outside:
                // sync replaces a save's folder).
                let plain = Path::new(&slot.dir).components().all(|c| matches!(c, std::path::Component::Normal(_)));
                if !slot.id.is_empty() && !slot.dir.is_empty() && !slot.dir.contains("..") && plain {
                    // A sync's swap stopped half way: the save goes back first.
                    let _ = crate::sync::recover(&folder.join(&slot.dir));
                    slots.push(slot);
                }
            }
        }
        if slots.is_empty() {
            let when = std::fs::metadata(folder.join("save"))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            slots.push(Slot {
                id: "1".into(),
                name: "Main save".into(),
                dir: "save".into(),
                created: when,
                last_played: when,
                play_secs: 0,
                uid: new_uid(),
                device: String::new(),
                synced: 0,
                saved_at: 0,
                base: 0,
                players: Vec::new(),
                opened: 0,
                renamed: 0,
            });
        }
        if !slots.iter().any(|s| s.id == current) {
            current = slots[0].id.clone();
        }
        let out = Slots { slots, current, removed, unread };
        // New ids (a first load, or records from before ids) are written
        // now, so the same save keeps the same id everywhere.
        let stored = text;
        if !unread && folder.is_dir() && stored.as_deref().is_none_or(|t| out.slots.iter().any(|s| !t.contains(&s.uid))) {
            out.store(folder);
        }
        out
    }

    /// Whether this is the game's list (else it couldn't be read just now,
    /// and nothing may be decided by it).
    pub fn known(&self) -> Result<(), String> {
        if self.unread { Err("This game's list of saves can't be read just now (another program may have it open). Try again in a moment.".into()) } else { Ok(()) }
    }

    pub fn store(&self, folder: &Path) {
        if self.unread {
            return;
        }
        let _lock = lock_saves(folder);
        let list: Vec<serde_json::Value> = self
            .slots
            .iter()
            .map(|s| {
                let mut v = serde_json::json!({ "id": s.id, "name": s.name, "dir": s.dir, "created": s.created, "last_played": s.last_played, "play_secs": s.play_secs, "uid": s.uid, "device": s.device, "synced": s.synced, "saved_at": s.saved_at });
                // Left out when none are recorded (the first run with
                // profiles fills it in from the save's users.json).
                if s.base > 0 {
                    v["base"] = s.base.into();
                }
                if !s.players.is_empty() {
                    v["players"] = s.players.clone().into();
                }
                if s.opened > 0 {
                    v["opened"] = s.opened.into();
                }
                if s.renamed > 0 {
                    v["renamed"] = s.renamed.into();
                }
                v
            })
            .collect();
        // Whole or not at all: half a list would lose every save but the first.
        let _ = swrc_profiles::write_atomic(
            &folder.join(Self::NAME),
            serde_json::json!({ "current": self.current, "slots": list, "removed": self.removed }).to_string().as_bytes(),
        );
    }

    /// A name no other save here has: `base`, else "base (device)", else
    /// "base (device) 2", ... (the save with shared id `uid` doesn't count).
    pub fn unique_name(&self, base: &str, uid: &str, device: &str) -> String {
        let taken = |n: &str| self.slots.iter().any(|s| s.uid != uid && s.name == n);
        if !taken(base) {
            return base.to_owned();
        }
        let tagged = if device.is_empty() {
            format!("{base} (2)")
        } else {
            format!("{base} ({device})")
        };
        if !taken(&tagged) {
            return tagged;
        }
        (2..).map(|n| format!("{tagged} {n}")).find(|n| !taken(n)).unwrap()
    }

    /// Renames save `id` by the player's hand, recording when (later than
    /// any name it had, whatever the clock says: sync takes the latest).
    /// Whether the name changed.
    pub fn rename(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        match self.slots.iter_mut().find(|s| s.id == id) {
            Some(s) if !name.is_empty() && s.name != name => {
                s.name = name.to_owned();
                s.renamed = swrc_profiles::rename_stamp(s.renamed);
                true
            }
            _ => false,
        }
    }

    pub fn get(&self, id: &str) -> Option<&Slot> {
        self.slots.iter().find(|s| s.id == id)
    }

    /// The first number no save has; nor the folder of one that isn't listed
    /// any more (the list was damaged): a new save would open it.
    fn next_id(&self, folder: &Path) -> String {
        (1..)
            .map(|n: u32| n.to_string())
            .find(|id| {
                let dir = Path::new("saves").join(id);
                !self.slots.iter().any(|s| s.id == *id || Path::new(&s.dir) == dir) && std::fs::symlink_metadata(folder.join(dir)).is_err()
            })
            .unwrap()
    }

    /// A new, empty slot (the game starts from the beginning); its id.
    pub fn add(&mut self, folder: &Path, name: &str) -> String {
        let id = self.next_id(folder);
        let dir = format!("saves/{id}");
        let _ = std::fs::create_dir_all(folder.join(&dir));
        let now = now_secs();
        self.slots.push(Slot {
            id: id.clone(),
            name: name.to_owned(),
            dir,
            created: now,
            last_played: 0,
            play_secs: 0,
            uid: new_uid(),
            device: String::new(),
            synced: 0,
            saved_at: 0,
            base: 0,
            players: Vec::new(),
            opened: 0,
            renamed: 0,
        });
        id
    }

    /// A copy of slot `id` (its saves, thumbnail and play time); its id.
    pub fn copy(&mut self, folder: &Path, id: &str) -> Result<String, String> {
        let src = self.get(id).cloned().ok_or("no such save")?;
        let new = self.next_id(folder);
        let dir = format!("saves/{new}");
        let (from, to) = (folder.join(&src.dir), folder.join(&dir));
        let copied = if from.exists() { crate::sync::copy_dir(&from, &to) } else { std::fs::create_dir_all(&to) };
        if let Err(e) = copied {
            let _ = std::fs::remove_dir_all(&to);
            return Err(format!("could not copy the save: {e}"));
        }
        let _ = std::fs::copy(thumb_path(folder, id), thumb_path(folder, &new));
        self.slots.push(Slot {
            id: new.clone(),
            name: format!("{} (copy)", src.name),
            dir,
            created: now_secs(),
            uid: new_uid(),
            synced: 0,
            base: 0,
            ..src
        });
        Ok(new)
    }

    /// Removes slot `id`: its files move to save_backups/ (nothing is lost).
    pub fn remove(&mut self, folder: &Path, id: &str) -> Result<(), String> {
        if self.slots.len() <= 1 {
            return Err("A game keeps at least one save.".into());
        }
        let slot = self.get(id).cloned().ok_or("no such save")?;
        if self.current == id {
            crate::net::not_running(folder)?;
        }
        let src = folder.join(&slot.dir);
        if src.exists() {
            let to = backup_path(folder, "removed", &slot.name);
            std::fs::create_dir_all(to.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::rename(&src, &to).map_err(|e| format!("could not set the save aside: {e}"))?;
        }
        let _ = std::fs::remove_file(thumb_path(folder, id));
        if !self.removed.contains(&slot.uid) {
            self.removed.push(slot.uid.clone());
        }
        self.slots.retain(|s| s.id != id);
        if self.current == id {
            self.current = self.slots[0].id.clone();
        }
        Ok(())
    }

    /// Slot `id` holds something new that no session made (an import).
    pub fn changed(&mut self, id: &str) {
        if let Some(s) = self.slots.iter_mut().find(|s| s.id == id) {
            s.advance(now_secs());
        }
    }

    /// Brings a backup back as a save of its own: nothing here is replaced,
    /// so the wrong one does no harm. Its name.
    pub fn restore(folder: &Path, b: &Backup) -> Result<String, String> {
        crate::net::not_copying(folder)?;
        let _lock = lock_saves(folder);
        let mut all = Slots::load(folder);
        all.known()?;
        let name = all.unique_name(&format!("{} (restored)", b.save), "", "");
        let id = all.next_id(folder);
        let dir = format!("saves/{id}");
        let to = folder.join(&dir);
        let into = b.inside.as_ref().map_or_else(|| to.clone(), |i| to.join(i));
        let copied = std::fs::create_dir_all(into.parent().unwrap_or(&to)).and_then(|_| crate::sync::copy_dir(&b.dir, &into));
        if let Err(e) = copied {
            let _ = std::fs::remove_dir_all(&to);
            return Err(format!("Could not restore the backup: {e}. Your saves are as they were."));
        }
        let uid = new_uid();
        // Who played it: those of the save it was made of, if that's here.
        let players = all.slots.iter().find(|s| s.name == b.save).map(|s| s.players.clone()).unwrap_or_default();
        all.slots.push(Slot {
            id,
            name: name.clone(),
            dir,
            created: now_secs(),
            last_played: b.at,
            play_secs: 0,
            uid: uid.clone(),
            device: String::new(),
            synced: 0,
            saved_at: 0,
            base: 0,
            players,
            opened: 0,
            renamed: 0,
        });
        all.store(folder);
        // (A full disk: the list stayed as it was.)
        if !Slots::load(folder).slots.iter().any(|s| s.uid == uid) {
            let _ = std::fs::remove_dir_all(&to);
            return Err("Could not restore the backup: the list of saves can't be written. Your saves are as they were.".into());
        }
        Ok(name)
    }

    /// Records a session that nobody saw end (net::settle): the game was
    /// started at `from`, and last wrote its save when the newest file in
    /// it was written. Nothing saved since: nothing to record. `prints`: the
    /// saves as they were then (`fingerprints`), which tells it whatever the
    /// clock says; none in a marker of Homeport 0.4.1.
    pub fn interrupted(folder: &Path, from: u64, prints: &[(String, String)]) {
        fn newest(dir: &Path) -> u64 {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => newest(&e.path()),
                    _ => e
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_secs()),
                })
                .max()
                .unwrap_or(0)
        }
        let _lock = lock_saves(folder);
        let mut all = Slots::load(folder);
        let now = if prints.is_empty() { Vec::new() } else { Slots::fingerprints(folder) };
        let current = all.current.clone();
        let mut any = false;
        for s in &mut all.slots {
            let last = newest(&folder.join(&s.dir)).max(s.saved_at).min(now_secs());
            let wrote = if prints.is_empty() {
                s.id == current && last >= from && last > s.last_played
            } else {
                let print = |l: &[(String, String)]| l.iter().find(|p| p.0 == s.dir).map(|p| p.1.clone());
                has_files(&folder.join(&s.dir)) && print(prints) != print(&now)
            };
            if wrote {
                s.advance(last);
                s.play_secs += last.saturating_sub(from).min(24 * 3600);
                any = true;
            }
        }
        if any {
            all.store(folder);
        }
    }

    /// Each save folder with a short sum of what its files look like (names,
    /// sizes, times). By folder, without the list: reading that can write it.
    pub fn fingerprints(folder: &Path) -> Vec<(String, String)> {
        use sha2::{Digest, Sha256};
        let more = std::fs::read_dir(folder.join("saves")).into_iter().flatten().flatten();
        let more = more.map(|e| format!("saves/{}", e.file_name().to_string_lossy()));
        std::iter::once("save".to_owned())
            .chain(more)
            .map(|name| {
                let dir = folder.join(&name);
                let mut files = Vec::new();
                Before::walk(&dir, &mut files);
                files.sort();
                let mut h = Sha256::new();
                for (p, size, time) in files {
                    let time = time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                    h.update(format!("{}\n{size} {time}\n", p.strip_prefix(&dir).unwrap_or(&p).display()));
                }
                (name, h.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect())
            })
            .collect()
    }

    /// Records a finished session: when, how long, and the last picture
    /// (the exit screenshot, made small). `before`: the saves as the game
    /// found them. One that wrote nothing (closed at the title) leaves the
    /// save as old as it was: taken for new, it replaced what was played
    /// elsewhere meanwhile.
    pub fn finish_session(folder: &Path, id: &str, secs: u64, before: &Before) {
        let after = Before::look(folder);
        let lock = lock_saves(folder);
        let mut all = Slots::load(folder);
        // Another program has the list open: nobody else records this.
        for _ in 0..20 {
            if all.known().is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
            all = Slots::load(folder);
        }
        if let Some(s) = all.slots.iter_mut().find(|s| s.id == id) {
            let dir = folder.join(&s.dir);
            if before.of(&dir) != after.of(&dir) {
                s.advance(now_secs());
            }
            // Shown as last played even when it saved nothing.
            s.opened = now_secs().max(s.opened);
            s.play_secs += secs;
        }
        all.store(folder);
        drop(lock);
        // The picture: where the game last saved this session, else where
        // it was left.
        let saved = folder.join("save_thumbs").join(format!("{id}_saved.bmp"));
        let exit = shot_path(folder, id);
        let source = if saved.is_file() { &saved } else { &exit };
        if let Ok(img) = image::open(source) {
            let small = img.resize(384, 216, image::imageops::FilterType::Triangle);
            let _ = small.save(thumb_path(folder, id));
        }
        let _ = std::fs::remove_file(exit);
    }
}

/// A copy in save_backups/.
#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    pub dir: PathBuf,
    /// The save it is of, and why it was made.
    pub save: String,
    pub why: String,
    /// When (seconds).
    pub at: u64,
    /// Where its files go inside a save folder (None: it is a whole one).
    inside: Option<PathBuf>,
}

pub fn has_files(p: &Path) -> bool {
    std::fs::read_dir(p).into_iter().flatten().flatten().any(|e| e.path().is_file() || has_files(&e.path()))
}

/// A new folder in save_backups/ for a copy of the save called `name`.
pub fn backup_path(folder: &Path, kind: &str, name: &str) -> PathBuf {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    (now_secs()..).map(|t| folder.join("save_backups").join(format!("{kind}_{safe}_{t}"))).find(|p| !p.exists()).unwrap()
}

/// The backups of the game in `folder`, newest first: copies made before a
/// session (auto_), before sync replaced a save, before an older Homeport
/// opened it, before an import, and saves that were removed.
pub fn backups(folder: &Path) -> Vec<Backup> {
    let slots = Slots::load(folder).slots;
    // auto_save_..., auto_2_...: by the save's folder; before_0.4.0_saves_2_....
    let by_dir = |d: &str| {
        let is = |s: &&Slot| s.dir.replace(['/', '\\'], "_") == d || Path::new(&s.dir).file_name().is_some_and(|n| n == d);
        slots.iter().find(is).map_or_else(|| "A save that was removed".to_owned(), |s| s.name.clone())
    };
    let by_name = |n: &str| {
        let safe = |s: &Slot| s.name.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>();
        slots.iter().find(|s| safe(s) == n).map_or_else(|| n.replace('_', " ").trim().to_owned(), |s| s.name.clone())
    };
    let mut all: Vec<Backup> = std::fs::read_dir(folder.join("save_backups"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| has_files(&e.path()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (what, time) = name.rsplit_once('_')?;
            let at = time.split('-').next()?.parse().ok()?;
            let mut inside = None;
            let (save, why) = if let Some(d) = what.strip_prefix("auto_") {
                (by_dir(d), "before a session".to_owned())
            } else if let Some(n) = what.strip_prefix("before_sync_") {
                (by_name(n), "before sync replaced it".to_owned())
            } else if let Some(n) = what.strip_prefix("import_") {
                (by_name(n), "before an import".to_owned())
            } else if let Some(n) = what.strip_prefix("repair_") {
                (by_name(n), "set aside when Homeport repaired its save folders".to_owned())
            } else if let Some(n) = what.strip_prefix("removed_") {
                (by_name(n), "removed".to_owned())
            } else if let Some((version, d)) = what.strip_prefix("before_").and_then(|r| r.split_once('_')) {
                (by_dir(d), format!("before Homeport {version} opened it"))
            } else {
                // An import by 0.4.1 or before: one player's files only.
                let tid = clean_title_id(what)?;
                let user = swrc_profiles::hex(&swrc_profiles::local_user_id(1));
                inside = Some(Path::new(&tid).join(save_kind(&tid, &user)));
                ("Main save".to_owned(), "before an import".to_owned())
            };
            Some(Backup { dir: e.path(), save, why, at, inside })
        })
        .collect();
    all.sort_by_key(|b| std::cmp::Reverse(b.at));
    all
}

/// Where a slot's thumbnail is kept (outside the save folder the game sees).
pub fn thumb_path(folder: &Path, id: &str) -> PathBuf {
    folder.join("save_thumbs").join(format!("{id}.png"))
}

/// Where the game leaves its last picture when it exits (then made small).
pub fn shot_path(folder: &Path, id: &str) -> PathBuf {
    folder.join("save_thumbs").join(format!("{id}_exit.bmp"))
}

/// "4 h 12 min", "35 min", "under a minute".
pub fn play_time_text(secs: u64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    match (h, m) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Whether `p` is a game dump Homeport takes: .nsp (account) or .xci (card).
pub fn is_dump(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| x.eq_ignore_ascii_case("nsp") || x.eq_ignore_ascii_case("xci"))
}

/// The game module in a working folder.
pub fn module_path(folder: &Path) -> PathBuf {
    folder.join("recomp").join(crate::module_file_name())
}

/// Left in a game's folder while Prepare changes it (from its first step
/// after the checks until it has finished): a Prepare stopped part way
/// (cancelled, a full disk, Homeport closed) leaves the module of the
/// earlier one beside the new version's files, which must not count as
/// ready. Written by Homeport's Prepare only: running the steps by hand
/// with `swrc` doesn't.
pub const PREPARING: &str = ".homeport_preparing";

/// Whether the game in `folder` has been prepared (its module is built,
/// and no Prepare stopped part way since).
pub fn is_prepared(folder: &Path) -> bool {
    module_path(folder).is_file() && !folder.join(PREPARING).exists()
}

/// Whether a game's tile shows its own picture: it is prepared, being
/// prepared, or has a build in progress. After Delete build only the
/// control data is left, and the tile goes back to the default card (a
/// darkened cover there read as a broken picture).
pub fn shows_picture(folder: &Path) -> bool {
    is_prepared(folder) || folder.join(PREPARING).exists() || folder.join("recomp").is_dir()
}

/// Clears a file's read-only mark (if it has one; best effort).
pub fn writable(file: &Path) {
    if let Ok(m) = std::fs::metadata(file) {
        let mut p = m.permissions();
        if p.readonly() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.set_mode(p.mode() | 0o200);
            }
            #[cfg(not(unix))]
            #[allow(clippy::permissions_set_readonly_false)]
            p.set_readonly(false);
            let _ = std::fs::set_permissions(file, p);
        }
    }
}

/// Whether `dir` holds the console's shared fonts (.bfttf files).
pub fn has_fonts(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("bfttf")))
}

/// The game's icon as an .ico (control/icon.ico, made from its JPEG icon
/// once): for the game window, the taskbar and shortcuts.
pub fn game_ico(folder: &Path) -> Option<PathBuf> {
    let ico = folder.join("control").join("icon.ico");
    // One made earlier with a single 256x256 image: Windows could not
    // always scale it down for the taskbar and title bar (a blank icon).
    let current = std::fs::read(&ico).ok().is_some_and(|b| b.len() > 6 && u16::from_le_bytes([b[4], b[5]]) > 1);
    if current {
        return Some(ico);
    }
    let jpeg = crate::steam::icon_jpeg(folder)?;
    let img = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok()?;
    // An ICO holding PNGs at the sizes Windows asks for (title bar, taskbar,
    // Explorer, large views).
    const SIZES: [u32; 4] = [16, 32, 48, 256];
    let mut images = Vec::new();
    for size in SIZES {
        let mut png = Vec::new();
        img.resize_exact(size, size, image::imageops::FilterType::Lanczos3)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .ok()?;
        images.push((size, png));
    }
    let mut b = vec![0u8, 0, 1, 0];
    b.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, png) in &images {
        let d = if *size >= 256 { 0 } else { *size as u8 };
        b.extend_from_slice(&[d, d, 0, 0, 1, 0, 32, 0]);
        b.extend_from_slice(&(png.len() as u32).to_le_bytes());
        b.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in &images {
        b.extend_from_slice(png);
    }
    std::fs::write(&ico, b).ok()?;
    Some(ico)
}

/// A supported game's name as SUPPORTED spells it.
pub fn supported_name(folder: &Path) -> Option<String> {
    let tid = title_id(folder)?;
    SUPPORTED.iter().find(|(t, _)| *t == tid).map(|(_, n)| n.to_string())
}

/// The game's name: as SUPPORTED spells it (some games' own names are in
/// capitals: "SUPER MARIO ODYSSEY"), else its own (control.nacp), else the
/// folder's name.
pub fn name(folder: &Path) -> String {
    supported_name(folder)
        .or_else(|| crate::steam::nacp_name(folder))
        .unwrap_or_else(|| folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Game".into()))
}

/// The `swrc run` arguments for the game in `folder`, playing save slot
/// `slot` (its folder as the save data; its picture taken at exit).
pub fn play_args(folder: &Path, slot: &Slot) -> Result<Vec<OsString>, String> {
    let module = module_path(folder);
    if !is_prepared(folder) {
        return Err(format!("{} isn't prepared yet: press Prepare game first.", folder.display()));
    }
    let fonts = folder.join("fonts");
    if !has_fonts(&fonts) {
        return Err("The console's fonts are missing from this game's folder. Press Prepare game again: it extracts them from your console firmware.".into());
    }
    // Lenient: an NVN function not implemented yet logs and returns 0
    // instead of stopping the game.
    // A title of several programs starts the one chosen (Kingdom Hearts:
    // the collection's menu, or one of its games directly).
    let (module, romfs) = match crate::start::chosen(folder) {
        0 => (module, folder.join("romfs.bin")),
        n => crate::start::paths(folder, n),
    };
    let mut c: Vec<OsString> = vec!["run".into(), "--lenient".into(), "--module".into(), module.into()];
    if romfs.is_file() {
        c.extend(["--romfs".into(), romfs.into()]);
    }
    let _ = std::fs::create_dir_all(folder.join("save_thumbs"));
    // The window shows the game's name and icon.
    // The mods that are on (Advanced, on the game's page).
    c.extend(crate::mods::run_args(folder));
    if crate::sixty::on(folder) {
        c.push("--fps60".into());
    }
    // The game's language (language.rs), when it isn't English (US).
    c.extend(crate::language::run_args(folder));
    c.extend(["--title".into(), name(folder).into(), "--choose-save".into()]);
    if let Some(ico) = game_ico(folder) {
        c.extend(["--icon".into(), ico.into()]);
    }
    c.extend([
        "--saves".into(),
        folder.join(&slot.dir).into(),
        "--shared-fonts".into(),
        fonts.into(),
        "--screenshot".into(),
        shot_path(folder, &slot.id).into(),
    ]);
    Ok(c)
}

/// `swrc-gui --launch FOLDER`: starts the game with no console window, its
/// log in last_run.log, and waits for it (so Steam sees the game running).
/// Returns the game's exit code.
/// The shader step to run again before playing the game in `folder`, when
/// its shader cache is from an older Homeport's Prepare and a newer one does
/// more for the game (finds more of its shaders, builds its pipelines
/// ahead: swrc_profiles::shaderprep). Just that step, a minute or two, not
/// a whole Prepare. None: nothing to do.
pub fn shader_refresh(folder: &Path) -> Option<Vec<OsString>> {
    let title = u64::from_str_radix(&title_id(folder)?, 16).ok()?;
    let romfs = folder.join("romfs.bin");
    (is_prepared(folder) && romfs.is_file() && swrc_profiles::shaderprep::outdated(folder, title)).then(|| {
        vec!["shaders".into(), "--romfs".into(), romfs.into(), "--out".into(), folder.join("shader_cache").into()]
    })
}

/// Notes the shader step of the game in `folder` as done (after one that
/// failed: tried again, it would fail again before every play).
pub fn mark_shaders_done(folder: &Path) {
    if let Some(t) = title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok()) {
        let _ = swrc_profiles::shaderprep::stamp(&folder.join("shader_cache"), t);
    }
}

pub fn launch(folder: &Path) -> Result<i32, String> {
    let folder = std::path::absolute(folder).map_err(|e| e.to_string())?;
    // Reports left from before (a session cut off, one that couldn't go):
    // sent while the saves come in, for players who only start games from
    // a shortcut and never open Homeport's window.
    let (early_tx, early) = std::sync::mpsc::channel::<()>();
    let this_game = folder.clone();
    std::thread::spawn(move || {
        crate::gamestats::send_waiting();
        let _ = early_tx.send(());
        // The work after a game whose Homeport was ended with it (Steam's
        // Exit game) and no watcher finished: done now (this game's own
        // goes after this session).
        crate::afterplay::finish_left(Some(&this_game), false);
    });
    crate::net::not_copying(&folder)?;
    // In Steam Deck Game Mode, where Homeport's window never opens: the game
    // stats question, the first time (statsask.rs), while the saves come in.
    let asking = crate::statsask::start();
    crate::net::settle(&folder);
    // Saves played more recently on another machine come in first (this
    // game's only: the window waits for it).
    let t0 = std::time::Instant::now();
    crate::net::sync_before_play(&folder);
    let sync = crate::sync::folder();
    if let Some(root) = &sync {
        crate::sync::pull(&folder, root);
    }
    // The save last played (Homeport's Choose a save picks it).
    let lock = lock_saves(&folder);
    let slots = Slots::load(&folder);
    slots.known()?;
    let slot = slots.get(&slots.current).cloned().ok_or("no save slot")?;
    slots.store(&folder);
    drop(lock);
    let mut args = play_args(&folder, &slot)?;
    let log = folder.join("last_run.log");
    args.extend(["--log".into(), log.clone().into()]);
    let mut picked = runtimes::pick(&folder, &args)?;
    // Before 0.4.1 a log written with --log can't be cut short while the game
    // writes it: it gets the file from here instead (below).
    if !picked.holds_its_own()
        && let Some(i) = picked.args.iter().position(|a| a == "--log")
    {
        picked.args.drain(i..(i + 2).min(picked.args.len()));
    }
    let waited = t0.elapsed();
    // The answer first (the stats switch is read when the game starts).
    if !asking.wait() {
        return Ok(0);
    }
    // From here on it can't be copied, nor its saves synced.
    crate::net::start_playing(&folder)?;
    // Shaders from an older Prepare: the shader step again first, with the
    // newest swrc (a game kept on an older one is left as it is), in a
    // small window of its own (refresh.rs).
    if let Ok(cli) = crate::cli_path()
        && cli == picked.exe
        && shader_refresh(&folder).is_some()
        && !crate::refresh::before_launch(&folder)
    {
        crate::net::set_playing(&folder, false);
        return Ok(0);
    }
    runtimes::starting(&folder, &picked);
    // A moment for them (game_env then holds back the rest).
    let _ = early.recv_timeout(std::time::Duration::from_secs(2));
    let started = std::time::Instant::now();
    let before = Before::look(&folder);
    // Its work after it, done however it ends (afterplay.rs): Steam's Exit
    // game ends this process with the game, often before that work runs.
    let pending = crate::afterplay::begin(&folder);
    let mut cmd = Command::new(&picked.exe);
    cmd.args(&picked.args)
        .current_dir(&folder)
        .envs(crate::online::game_env())
        .envs(crate::warmshare::game_env(&folder))
        .envs(crate::gamestats::game_env(&folder, &picked.version))
        .envs(crate::amiibo::game_env(&folder))
        .envs(crate::ocw::game_env(&folder))
        .envs(crate::discordstatus::game_env())
        .envs(picked.env.iter().cloned());
    if picked.holds_its_own() {
        crate::net::holds_its_own(&folder);
        cmd.env("SWRC_PLAY_LOCK", folder.join(crate::net::RUNNING));
    } else {
        #[cfg(unix)]
        crate::net::pass_on(&folder, &mut cmd);
    }
    // How long the saves took to come in: said in the game's log.
    cmd.env("SWRC_LAUNCH_WAIT_MS", waited.as_millis().to_string());
    // A version without --log here: its words go to the file all the same.
    if !picked.args.iter().any(|a| a == "--log")
        && let Ok(f) = swrc_profiles::rotate_then(&log, || std::fs::File::create(&log)).and_then(|_| std::fs::OpenOptions::new().append(true).open(&log))
        && let Ok(g) = f.try_clone()
    {
        cmd.stdout(f).stderr(g);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // Answers the other computer while the game runs (its saves are left
    // alone until it closes).
    crate::net::serve();
    // After an update, also for a player who never opens Homeport's window:
    // the old version's helper would go on syncing by its own rules.
    std::thread::spawn(crate::net::replace_old_helper);
    let spawned = cmd.spawn();
    // Its copies of the log file go (wait_started_again looks who writes it).
    drop(cmd);
    let status = spawned.and_then(|mut child| {
        // Steam's Exit game (SIGTERM to the game's process group) reaches
        // the game too, which then closes as closing its window does: this
        // waits for it (passing the request on, should it have come here
        // only), so the session and the saves are still recorded and synced.
        #[cfg(unix)]
        stop_signals::pass_on(child.id());
        let (done, ended) = std::sync::mpsc::channel::<()>();
        let long = log.clone();
        std::thread::spawn(move || {
            while ended.recv_timeout(std::time::Duration::from_secs(10)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                cut_log(&long);
            }
        });
        let status = child.wait();
        drop(done);
        #[cfg(unix)]
        stop_signals::ended();
        wait_started_again(&log);
        status
    });
    let secs = started.elapsed().as_secs();
    // The save chosen in the game window. Its session is recorded before
    // sync may touch it again: until then its time is the one from before
    // the game, and a copy from elsewhere could pass for newer.
    let played = Slots::load(&folder).current;
    if status.is_ok() {
        Slots::finish_session(&folder, &played, secs, &before);
    }
    crate::net::set_playing(&folder, false);
    let status = match status {
        Ok(s) => s,
        Err(e) => {
            pending.map(crate::afterplay::Pending::done);
            return Err(format!("Could not start the game: {e}"));
        }
    };
    crate::gamestats::after_play(&folder, status.into(), status.code(), &picked.version, secs);
    // The sends and syncs go to the watcher (afterplay.rs), outside Steam's
    // reach: Steam's Exit game ends this process a moment after the game.
    let handed = pending.as_ref().is_some_and(crate::afterplay::Pending::hand_over);
    let (sent_tx, sent) = std::sync::mpsc::channel::<()>();
    if !handed {
        crate::net::sync_now();
        if let Some(root) = &sync {
            let _ = crate::sync::push(&folder, root, &played);
        }
        // The pipelines it built, shared (when that's on), beside the rest:
        // an unreachable server holds this up 3 seconds at most (below).
        let share = folder.clone();
        std::thread::spawn(move || {
            // The stats first: a few hundred bytes, and this process ends 3
            // seconds after the game (the pipelines can take longer).
            crate::gamestats::send_waiting();
            crate::warmshare::after_play(&share);
            let _ = sent_tx.send(());
        });
    } else {
        drop(sent_tx);
    }
    // After a crash, perhaps a question. Where there is no box to ask it
    // in, Homeport asks the next time it opens.
    let said = std::fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    if let Some(offer) = runtimes::finished(&folder, &picked.version, secs, status.into(), &said) {
        match crate::ask_box("Homeport", &offer.words()) {
            Some(true) => runtimes::choose(&folder, offer.to)?,
            Some(false) => runtimes::decline(&folder),
            None => {}
        }
    }
    // All went: nothing left for the next Homeport. (Cut off by the 3
    // seconds, the marker stays: the next one to start finishes it.)
    if !handed && sent.recv_timeout(std::time::Duration::from_secs(3)).is_ok() {
        pending.map(crate::afterplay::Pending::done);
    }
    Ok(status.code().unwrap_or(1))
}

/// Whether some program has `log` open to write in it (Windows, which says
/// so; elsewhere always false).
pub fn log_written(log: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARING_VIOLATION: i32 = 32;
        // Reading, or deleting, by others is fine: only a writer is in the way.
        let open = std::fs::OpenOptions::new().read(true).share_mode(1 | 4).open(log);
        open.is_err_and(|e| e.raw_os_error() == Some(SHARING_VIOLATION))
    }
    #[cfg(not(windows))]
    {
        let _ = log;
        false
    }
}

/// Switch profile starts the game again: on Linux as the same process, on
/// Windows as a new one, which nobody waited for: its session wasn't
/// recorded and its saves weren't synced. It goes on writing in `log`, so
/// this returns once nothing does.
pub fn wait_started_again(log: &Path) {
    #[cfg(windows)]
    {
        let said = std::fs::read(log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        if !said.contains("Switch profile: starting again") && !said.contains("started again by Switch profile") {
            return;
        }
        // Whatever else may have the file open, a game that says itself that
        // it runs (net::RUNNING) and doesn't any more has ended.
        let running = log.with_file_name(crate::net::RUNNING);
        let mut gone = 0;
        while log_written(log) && gone < 20 {
            gone = if running.exists() && !crate::net::locked(&running) { gone + 1 } else { 0 };
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }
    #[cfg(not(windows))]
    let _ = log;
}

/// The most last_run.log may grow to while Homeport watches it. (A game
/// from 0.4.2 on keeps its own log under swrc_profiles::LOG_MOST, also when
/// Homeport is gone; this is for the ones before.)
const LOG_MOST: u64 = swrc_profiles::LOG_MOST + (8 << 20);

/// Cuts the middle out of `log` when it has grown long; its new length then.
pub fn cut_log(log: &Path) -> Option<u64> {
    swrc_profiles::cut_log(log, LOG_MOST)
}

/// Stop requests (SIGTERM, SIGINT, SIGHUP) while a game launched from
/// Steam runs: sent on to the game, which closes by itself.
#[cfg(unix)]
pub(crate) mod stop_signals {
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNT: AtomicU32 = AtomicU32::new(0);
    /// The game's process (0 once it has ended).
    static PID: AtomicU32 = AtomicU32::new(0);

    extern "C" fn on_signal(_sig: libc::c_int) {
        COUNT.fetch_add(1, Ordering::SeqCst);
    }

    pub fn pass_on(pid: u32) {
        PID.store(pid, Ordering::SeqCst);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
        std::thread::spawn(|| {
            let mut seen = 0;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let n = COUNT.load(Ordering::SeqCst);
                let pid = PID.load(Ordering::SeqCst);
                if pid == 0 {
                    return;
                }
                if n != seen {
                    seen = n;
                    unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
                }
            }
        });
    }

    /// Whether a stop was asked for so far.
    pub fn asked() -> bool {
        COUNT.load(Ordering::SeqCst) != 0
    }

    pub fn ended() {
        PID.store(0, Ordering::SeqCst);
    }

    /// Stop requests end this process again, as before `pass_on` (Homeport's
    /// window, once the game it started has closed).
    pub fn put_back() {
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            unsafe { libc::signal(sig, libc::SIG_DFL) };
        }
    }
}

/// Console firmware an emulator installed (for the fonts): Ryujinx's
/// bis/system and yuzu-family nand/system "Contents/registered" folders.
pub fn find_firmware() -> Option<PathBuf> {
    let mut places = Vec::new();
    for root in crate::emu_roots() {
        places.push(root.join("Ryujinx").join("bis").join("system").join("Contents").join("registered"));
        for emu in ["eden", "yuzu", "citron", "sudachi", "suyu", "fritchii"] {
            places.push(root.join(emu).join("nand").join("system").join("Contents").join("registered"));
        }
    }
    // One with firmware files in it (an emulator started once but without
    // firmware may leave the folder, or bits of an install that stopped).
    let ncas = |p: &PathBuf| {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().to_ascii_lowercase().ends_with(".nca"))
            .count()
    };
    places.into_iter().find(|p| ncas(p) > 0)
}

/// A file name from a game's name: "Pokémon Shield" gives "Pokemon Shield".
pub fn file_name_for(name: &str) -> String {
    let folded: String = name
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'À' | 'Á' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'A',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'È' | 'É' | 'Ê' | 'Ë' => 'E',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'Ò' | 'Ó' | 'Ô' | 'Ö' | 'Õ' => 'O',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
            'ç' => 'c',
            'ñ' => 'n',
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let s = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    let s = s.trim_end_matches('.').to_string();
    if s.is_empty() { "Game".into() } else { s }
}

/// Puts a shortcut to the game on the desktop (Windows: "<name>.lnk" with
/// Homeport's anchor icon; Linux: a .desktop launcher, also in the app
/// menu). Returns where it went.
pub fn desktop_shortcut(folder: &Path) -> Result<String, String> {
    let folder = std::path::absolute(folder).map_err(|e| e.to_string())?;
    if !is_prepared(&folder) {
        return Err("Prepare the game first.".into());
    }
    let name = file_name_for(&name(&folder));
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    shortcut(&name, &exe, &folder)
}

/// Whether the game has a desktop shortcut (made by desktop_shortcut).
pub fn has_desktop_shortcut(folder: &Path) -> bool {
    let name = file_name_for(&name(folder));
    #[cfg(windows)]
    {
        ["USERPROFILE", "OneDrive"]
            .iter()
            .filter_map(std::env::var_os)
            .any(|d| PathBuf::from(d).join("Desktop").join(format!("{name}.lnk")).is_file())
    }
    #[cfg(not(windows))]
    {
        let id: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .collect();
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .is_some_and(|h| h.join(".local/share/applications").join(format!("homeport-{id}.desktop")).is_file())
    }
}

#[cfg(windows)]
fn shortcut(name: &str, exe: &Path, folder: &Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    // Values go in through the environment, never into the script text.
    let script = "$d = [Environment]::GetFolderPath('Desktop'); \
                  $p = Join-Path $d ($env:HP_NAME + '.lnk'); \
                  $s = (New-Object -ComObject WScript.Shell).CreateShortcut($p); \
                  $s.TargetPath = $env:HP_EXE; $s.Arguments = $env:HP_ARGS; \
                  $s.WorkingDirectory = $env:HP_DIR; $s.IconLocation = $env:HP_ICON; \
                  $s.Description = 'Play with Homeport'; $s.Save(); Write-Output $p";
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HP_NAME", name)
        .env("HP_EXE", exe)
        .env("HP_ARGS", format!("--launch \"{}\"", folder.display()))
        .env("HP_DIR", folder)
        // The game's own icon (Homeport's anchor when it has none).
        .env(
            "HP_ICON",
            game_ico(folder)
                .map(|i| i.display().to_string())
                .unwrap_or_else(|| format!("{},0", exe.display())),
        )
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("could not run PowerShell: {e}"))?;
    if !out.status.success() {
        return Err(format!("could not make the shortcut: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(format!("Made a desktop shortcut: {}", String::from_utf8_lossy(&out.stdout).trim()))
}

#[cfg(not(windows))]
fn shortcut(name: &str, exe: &Path, folder: &Path) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("no home folder")?;
    // Homeport's anchor as the icon.
    let icon = home.join(".local/share/icons/homeport.png");
    std::fs::create_dir_all(icon.parent().unwrap()).map_err(|e| e.to_string())?;
    let n = 256;
    image::RgbaImage::from_raw(n as u32, n as u32, crate::icon::anchor_rgba(n))
        .ok_or("icon")?
        .save(&icon)
        .map_err(|e| e.to_string())?;
    let q = |p: &Path| format!("\"{}\"", p.display().to_string().replace('\\', "\\\\").replace('"', "\\\""));
    let text = format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment=Play with Homeport\nExec={} --launch {}\nPath={}\nIcon={}\nTerminal=false\nCategories=Game;\n",
        q(exe),
        q(folder),
        folder.display(),
        icon.display()
    );
    let id: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let mut written = Vec::new();
    for dir in [home.join(".local/share/applications"), home.join("Desktop")] {
        if std::fs::create_dir_all(&dir).is_err() {
            continue;
        }
        let path = dir.join(format!("homeport-{id}.desktop"));
        if std::fs::write(&path, &text).is_ok() {
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            written.push(path.display().to_string());
        }
    }
    if written.is_empty() {
        return Err("could not write the launcher".into());
    }
    Ok(format!("Made a launcher: {}", written.join(", ")))
}

#[cfg(test)]
mod tests {
    fn scratch_game(tag: &str) -> PathBuf {
        let g = std::env::temp_dir().join(format!("hp_slots_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        std::fs::create_dir_all(g.join("save")).unwrap();
        std::fs::write(g.join("save/main"), b"one").unwrap();
        g
    }

    /// The other computer's clock was ahead: a session here still counts as
    /// later. One that wrote nothing doesn't count.
    #[test]
    fn a_session_is_always_later_than_the_one_before() {
        let g = scratch_game("clock");
        let ahead = now_secs() + 3600;
        let mut all = Slots::load(&g);
        (all.slots[0].last_played, all.slots[0].synced) = (ahead, ahead);
        all.store(&g);
        let before = Before::look(&g);
        Slots::finish_session(&g, "1", 60, &before);
        let s = Slots::load(&g).slots[0].clone();
        assert_eq!((s.last_played, s.play_secs, s.base), (ahead, 60, 0));
        std::fs::write(g.join("save/main"), b"longer").unwrap();
        Slots::finish_session(&g, "1", 60, &before);
        let s = Slots::load(&g).slots[0].clone();
        assert_eq!((s.last_played, s.synced, s.base), (ahead + 1, ahead, ahead));
        // Again before a sync: it still goes on from the same copy.
        let before = Before::look(&g);
        std::fs::write(g.join("save/main"), b"longer still").unwrap();
        Slots::finish_session(&g, "1", 60, &before);
        assert_eq!(Slots::load(&g).slots[0].base, ahead);
        let _ = std::fs::remove_dir_all(&g);
    }

    /// Played only to the title screen (nothing saved): the save shows as
    /// played just now, yet save sync's `last_played` stays as it was.
    #[test]
    fn a_session_that_saved_nothing_still_shows_as_played() {
        let g = scratch_game("opened");
        let week_ago = now_secs() - 7 * 24 * 3600;
        let mut all = Slots::load(&g);
        (all.slots[0].last_played, all.slots[0].synced) = (week_ago, week_ago);
        all.store(&g);
        let before = Before::look(&g);
        Slots::finish_session(&g, "1", 30, &before);
        let s = Slots::load(&g).slots[0].clone();
        assert_eq!((s.last_played, s.synced, s.play_secs), (week_ago, week_ago, 30));
        assert!(s.opened.abs_diff(now_secs()) < 5 && s.played() == s.opened, "{s:?}");
        // The library's tile goes by it too.
        let e = &blocks(&[g.display().to_string()])[0][0];
        assert_eq!(e.last_played, s.opened);
        // An older Homeport's list (no "opened") reads as before.
        let mut all = Slots::load(&g);
        all.slots[0].opened = 0;
        all.store(&g);
        assert!(!std::fs::read_to_string(g.join(Slots::NAME)).unwrap().contains("opened"));
        assert_eq!(Slots::load(&g).slots[0].played(), week_ago);
        let _ = std::fs::remove_dir_all(&g);
    }

    /// saves.json there but unreadable: the list in it isn't replaced.
    #[test]
    fn a_list_that_cannot_be_read_stays() {
        let g = scratch_game("unread");
        let mut all = Slots::load(&g);
        all.add(&g, "Second");
        all.store(&g);
        let list = g.join("saves.json");
        let was = std::fs::read(&list).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = std::fs::OpenOptions::new().read(true).share_mode(4).open(&list).unwrap();
            let s = Slots::load(&g);
            assert!(s.known().is_err());
            s.store(&g);
            assert!(Slots::restore(&g, &Backup { dir: g.join("save"), save: "x".into(), why: "".into(), at: 1, inside: None }).is_err());
            drop(held);
            assert_eq!(std::fs::read(&list).unwrap(), was);
        }
        // On every system: not a file.
        std::fs::rename(&list, g.join("kept")).unwrap();
        std::fs::create_dir(&list).unwrap();
        let s = Slots::load(&g);
        assert!(s.known().is_err());
        s.store(&g);
        assert!(list.is_dir());
        std::fs::remove_dir(&list).unwrap();
        std::fs::rename(g.join("kept"), &list).unwrap();
        assert_eq!(Slots::load(&g), all);
        assert_eq!(std::fs::read(&list).unwrap(), was);
        let _ = std::fs::remove_dir_all(&g);
    }

    /// The list was damaged: a new save doesn't take the folder of one that
    /// is no longer listed.
    #[test]
    fn a_new_save_never_opens_an_old_one() {
        let g = scratch_game("ids");
        std::fs::create_dir_all(g.join("saves/2")).unwrap();
        std::fs::write(g.join("saves/2/main"), b"a lost save").unwrap();
        std::fs::write(g.join("saves.json"), b"{oops").unwrap();
        let mut all = Slots::load(&g);
        assert_eq!(all.slots.len(), 1);
        let id = all.add(&g, "New");
        assert_eq!(id, "3");
        assert_eq!(all.copy(&g, "1").unwrap(), "4");
        assert_eq!(std::fs::read(g.join("saves/2/main")).unwrap(), b"a lost save");
        assert!(!has_files(&g.join("saves/3")));
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn backups_are_listed_in_words_and_come_back() {
        let g = scratch_game("backups");
        std::fs::write(g.join("meta.json"), r#"{"title_id":"0100eb500d92e000"}"#).unwrap();
        let mut all = Slots::load(&g);
        let two = all.add(&g, "Try it");
        std::fs::write(g.join("saves/2/main"), b"two").unwrap();
        all.remove(&g, &two).unwrap();
        all.store(&g);
        let put = |name: &str, file: &str| {
            let d = g.join("save_backups").join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("main"), file).unwrap();
        };
        put("auto_save_500", "auto");
        put("auto_save_500-1", "auto too");
        put("before_sync_Main_save_400", "sync");
        put("before_0.4.0_save_300", "older");
        put("0100eb500d92e000_200", "import");
        std::fs::create_dir_all(g.join("save_backups/auto_save_600")).unwrap();
        put("my own folder", "?");
        let list = backups(&g);
        let words: Vec<(&str, &str, u64)> = list.iter().skip(1).map(|b| (&*b.save, &*b.why, b.at)).collect();
        assert_eq!((&*list[0].save, &*list[0].why), ("Try it", "removed"));
        assert_eq!(&words[2..], [("Main save", "before sync replaced it", 400), ("Main save", "before Homeport 0.4.0 opened it", 300), ("Main save", "before an import", 200)]);
        assert_eq!((words.len(), words[0], words[1]), (5, ("Main save", "before a session", 500), words[0]));
        let read = |name: &str, inside: &str| {
            let all = Slots::load(&g);
            let s = all.slots.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("{name}"));
            std::fs::read_to_string(g.join(&s.dir).join(inside)).unwrap()
        };
        assert_eq!(Slots::restore(&g, &list[0]).unwrap(), "Try it (restored)");
        assert_eq!(read("Try it (restored)", "main"), "two");
        let import = list.last().unwrap();
        let name = Slots::restore(&g, import).unwrap();
        assert_eq!(read(&name, "0100eb500d92e000/user_737772632d6c6f63616c2d7573657231/main"), "import");
        assert_ne!(Slots::restore(&g, import).unwrap(), name);
        assert_eq!(read("Main save", "main"), "one");
        assert_eq!(backups(&g).len(), list.len(), "a backup stays after it is restored");
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn an_old_shader_cache_gets_its_step_again_before_play() {
        let dir = std::env::temp_dir().join(format!("swrc-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("recomp")).unwrap();
        std::fs::write(super::module_path(&dir), b"").unwrap();
        std::fs::write(dir.join("romfs.bin"), b"").unwrap();
        // Kirby: its shader step is newer than an unstamped cache.
        std::fs::write(dir.join("meta.json"), br#"{"title_id":"01004d300c5ae000"}"#).unwrap();
        let step = super::shader_refresh(&dir).expect("Kirby's shaders are from an older Prepare");
        assert_eq!(step[0], "shaders");
        assert_eq!(step.last().unwrap(), dir.join("shader_cache").as_os_str());
        swrc_profiles::shaderprep::stamp(&dir.join("shader_cache"), 0x01004d300c5ae000).unwrap();
        assert!(super::shader_refresh(&dir).is_none());
        // A game whose step hasn't changed: nothing to do.
        std::fs::write(dir.join("meta.json"), br#"{"title_id":"0100000000000001"}"#).unwrap();
        let _ = std::fs::remove_file(dir.join("shader_cache").join(swrc_profiles::shaderprep::STAMP));
        assert!(super::shader_refresh(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_filters() {
        use super::ListFilter as F;
        // (hidden, set_up, ready)
        assert!(F::All.shows(false, true, true) && F::All.shows(false, false, false));
        assert!(!F::All.shows(true, true, true));
        assert!(F::Ready.shows(false, true, true) && !F::Ready.shows(false, true, false) && !F::Ready.shows(false, false, false));
        assert!(F::NotReady.shows(false, true, false) && !F::NotReady.shows(false, true, true));
        assert!(F::NotSetUp.shows(false, false, false) && !F::NotSetUp.shows(false, true, false));
        assert!(F::Hidden.shows(true, false, false) && !F::Hidden.shows(false, true, true));
        for f in F::ALL {
            assert_eq!(F::from_key(f.key()), f);
        }
        assert_eq!(F::from_key("nonsense"), F::All);
        let hidden: std::collections::BTreeSet<String> = ["0100A".to_owned()].into();
        assert!(super::is_hidden(&hidden, &["0100B".into(), "0100A".into()]));
        assert!(!super::is_hidden(&hidden, &["0100B".into()]));
    }

    use super::*;

    #[test]
    fn deleted_build_shows_the_default_picture() {
        let dir = std::env::temp_dir().join(format!("homeport-showpic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("control")).unwrap();
        std::fs::create_dir_all(dir.join("recomp")).unwrap();
        assert!(shows_picture(&dir), "build in progress");
        let freed = delete_build(&dir).unwrap();
        assert!(freed.ends_with("GB freed"));
        assert!(!shows_picture(&dir), "only control data left");
        std::fs::write(dir.join(PREPARING), b"").unwrap();
        assert!(shows_picture(&dir), "being prepared again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A game prepared before an update changed how it is converted gets
    /// the note (Play stays); preparing it again clears it.
    #[test]
    fn an_improved_game_says_prepare_again() {
        let root = std::env::temp_dir().join(format!("homeport-improved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = |name: &str, tid: &str| {
            let g = root.join(name);
            std::fs::create_dir_all(g.join("recomp")).unwrap();
            std::fs::write(g.join("meta.json"), format!("{{\"title_id\": \"{tid}\"}}")).unwrap();
            std::fs::write(module_path(&g), b"").unwrap();
            g
        };
        let botw = game("botw", "01007ef00011e000");
        let acnh = game("acnh", "01006f8002326000");
        let games = [botw.display().to_string(), acnh.display().to_string()];
        let entry = |f: &Path| blocks(&games).into_iter().flatten().find(|e| e.folder == f).unwrap();
        let e = entry(&botw);
        assert!(e.ready);
        assert_eq!(e.improved.as_deref(), Some("a faster mouse camera"));
        assert_eq!(improved_note("a faster mouse camera"), "An update improved this game: press Prepare again to get a faster mouse camera.");
        // Never bumped: no note.
        assert_eq!(entry(&acnh).improved, None);
        // Being prepared: not ready, no note.
        std::fs::write(botw.join(PREPARING), b"").unwrap();
        assert_eq!(entry(&botw).improved, None);
        std::fs::remove_file(botw.join(PREPARING)).unwrap();
        // Prepared again (Prepare stamps it when it finishes).
        stamp_conversion(&botw);
        assert_eq!(entry(&botw).improved, None);
        stamp_conversion(&acnh);
        assert_eq!(std::fs::read_to_string(acnh.join(swrc_profiles::conversion::STAMP)).unwrap().trim(), "0");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Everything Prepare made goes, a collection's other games too; the
    /// saves and what the player set stay.
    #[test]
    fn deleting_a_build_leaves_only_what_is_the_players() {
        let g = std::env::temp_dir().join(format!("homeport_delete_build_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        let made = ["recomp/game.dll", "romfs.bin", "exefs/main", "nro/a.nro", "dlc/1/romfs.bin", "programs/1/recomp/game.dll", "programs/5/romfs.bin"];
        let kept = ["save/a.sav", "saves.json", "save_backups/x", "shader_cache/a", "homeport_game.json", "mods/m/romfs/a"];
        for f in made.iter().chain(&kept) {
            let p = g.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b"1234").unwrap();
        }
        delete_build(&g).unwrap();
        for f in kept {
            assert!(g.join(f).is_file(), "{f} went");
        }
        for f in made {
            assert!(!g.join(f.split('/').next().unwrap()).exists(), "{f} stayed");
        }
        std::fs::remove_dir_all(&g).unwrap();
    }

    /// Scarlet and Violet share a block, the one last played first; a game
    /// without its other version has a block to itself.
    #[test]
    fn pairs_share_a_block() {
        let root = std::env::temp_dir().join(format!("hp_pairs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let make = |name: &str, tid: &str, played: u64| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("meta.json"), format!(r#"{{"title_id": "{tid}"}}"#)).unwrap();
            let module = module_path(&dir);
            std::fs::create_dir_all(module.parent().unwrap()).unwrap();
            std::fs::write(module, b"x").unwrap();
            let mut slots = Slots::load(&dir);
            slots.slots[0].last_played = played;
            slots.store(&dir);
            dir.display().to_string()
        };
        let violet = make("Violet", "01008F6008C5E000", 5);
        let shield = make("Shield", "01008DB008C2C000", 1);
        let scarlet = make("Scarlet", "0100A3D008C5C000", 9);
        let names = |games: &[String]| -> Vec<Vec<String>> {
            blocks(games).iter().map(|b| b.iter().map(|e| e.folder.display().to_string()).collect()).collect()
        };
        assert_eq!(
            names(&[violet.clone(), shield.clone(), scarlet.clone()]),
            vec![vec![scarlet, violet.clone()], vec![shield.clone()]]
        );
        assert_eq!(names(&[violet.clone(), shield.clone()]), vec![vec![violet], vec![shield]]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hide_ids_stay_with_the_game() {
        let root = std::env::temp_dir().join(format!("hp_hide_ids_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let game = root.join("New game");
        std::fs::create_dir_all(&game).unwrap();
        // Older homeport_game.json files have no title_id, so read it from
        // the recorded source dump instead.
        let source = root.join("Game [01008DB008C2C000].xci");
        std::fs::write(
            game.join("homeport_game.json"),
            serde_json::json!({ "nsp": source, "update": "" }).to_string(),
        )
        .unwrap();
        let tid = "01008db008c2c000";
        assert_eq!(title_id(&game).as_deref(), Some(tid));
        assert_eq!(hide_id(&blocks(&[game.display().to_string()])[0][0]), tid);

        // A folder key from an older settings file becomes the stable id and
        // remains valid after preparation.
        let mut hidden: std::collections::BTreeSet<String> = [game.display().to_string()].into();
        migrate_hidden(&mut hidden, &[game.display().to_string()]);
        assert_eq!(hidden, [tid.to_owned()].into());
        std::fs::write(game.join("meta.json"), format!(r#"{{"title_id":"{tid}"}}"#)).unwrap();
        assert_eq!(title_id(&game).as_deref(), Some(tid));

        // A game whose id is still unknown keeps following its folder.
        let unknown = root.join("Unknown");
        let moved = root.join("Moved");
        std::fs::create_dir_all(&unknown).unwrap();
        let mut by_folder: std::collections::BTreeSet<String> = [unknown.display().to_string()].into();
        std::fs::rename(&unknown, &moved).unwrap();
        move_hidden(&mut by_folder, &unknown, &moved);
        assert_eq!(by_folder, [moved.display().to_string()].into());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hidden_count_is_cards_not_ids() {
        let entry = |name: &str, tid: &str| Entry {
            folder: PathBuf::from(name),
            title_id: Some(tid.to_owned()),
            name: name.to_owned(),
            version: "1.0".to_owned(),
            ready: false,
            last_played: 0,
            older: Vec::new(),
            improved: None,
        };
        let sword = "0100abf008968000";
        let shield = "01008db008c2c000";
        let hidden: std::collections::BTreeSet<String> = [sword.to_owned(), shield.to_owned(), "old folder".to_owned()].into();
        let paired = vec![vec![entry("Sword", sword), entry("Shield", shield)]];
        assert_eq!(hidden_card_count(&hidden, &paired, &[sword.to_owned(), shield.to_owned()]), 1);
        assert_eq!(hidden_card_count(&hidden, &[], &[]), 1);
    }

    #[test]
    fn save_slots() {
        let dir = std::env::temp_dir().join(format!("hp_slots_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("save").join("x")).unwrap();
        std::fs::write(dir.join("save").join("x").join("main"), b"progress").unwrap();
        let mut s = Slots::load(&dir);
        let fresh = s.add(&dir, "New game");
        let copy = s.copy(&dir, "1").unwrap();
        s.current = copy.clone();
        s.store(&dir);
        let s2 = Slots::load(&dir);
        assert_eq!(s2, s);
        assert_eq!(
            std::fs::read(dir.join(&s2.get(&copy).unwrap().dir).join("x").join("main")).unwrap(),
            b"progress"
        );
        assert!(dir.join(&s2.get(&fresh).unwrap().dir).is_dir());
        // Removing sets the files aside and moves "current" on.
        let mut s3 = s2.clone();
        s3.remove(&dir, &copy).unwrap();
        assert_eq!(s3.current, "1");
        assert!(std::fs::read_dir(dir.join("save_backups")).unwrap().next().is_some());
        let before = Before::look(&dir);
        std::fs::write(dir.join("save").join("session"), b"new").unwrap();
        Slots::finish_session(&dir, "1", 125, &before);
        assert_eq!(Slots::load(&dir).get("1").unwrap().play_secs, 125);
        assert_eq!(play_time_text(125), "2 min");
        assert_eq!(play_time_text(3 * 3600 + 60), "3 h 1 min");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A damaged saves.json is kept aside before a new list replaces it,
    /// and a save folder that would lead outside the game's is ignored.
    #[test]
    fn damaged_save_list_is_kept() {
        let dir = std::env::temp_dir().join(format!("hp_slots_bad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("saves.json"), br#"{"current":"2","slots":[{"id":"1","dir":"save"},{"id":"2","dir":"saves/"#).unwrap();
        let s = Slots::load(&dir);
        assert_eq!(s.slots.len(), 1);
        let aside: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("saves.json.damaged-")).collect();
        assert_eq!(aside.len(), 1);
        assert!(std::fs::read_to_string(aside[0].path()).unwrap().contains("saves/"));
        // The new list is whole JSON.
        assert!(serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(dir.join("saves.json")).unwrap()).is_ok());
        // (Drive and root prefixes are Windows' own.)
        let bad = if cfg!(windows) { vec!["C:x", "\\x", "\\\\x", "/x", "a/../../b"] } else { vec!["/x", "a/../../b"] };
        for bad in bad {
            let v = serde_json::json!({ "current": "1", "slots": [{ "id": "1", "dir": "save", "uid": "a1" }, { "id": "2", "dir": bad, "uid": "b2" }] });
            std::fs::write(dir.join("saves.json"), v.to_string()).unwrap();
            assert_eq!(Slots::load(&dir).slots.len(), 1, "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_names() {
        assert_eq!(file_name_for("Pokémon Shield"), "Pokemon Shield");
        // Tested setups: the base game, or update 1.3.2 with both DLC.
        let shield = 0x01008db008c2c000;
        let (d1, d2) = (0x01008db008c2d001, 0x01008db008c2d002);
        assert!(tested_note(shield, None, &[]).unwrap().1);
        assert!(tested_note(shield, Some(Some(458752)), &[d1, d2]).unwrap().1);
        let (text, ok) = tested_note(shield, Some(Some(458752)), &[d1]).unwrap();
        assert!(!ok && text.ends_with("Missing: The Crown Tundra."));
        let (text, ok) = tested_note(shield, None, &[d1, d2]).unwrap();
        assert!(!ok && text.contains("Missing: update 1.3.2"));
        assert!(tested_note(shield, Some(Some(65536)), &[d1, d2]).unwrap().0.contains("yours is older"));
        assert!(!tested_note(0x01006f8002326000, Some(None), &[]).unwrap().1);
        assert!(tested_note(0x0100000000000001, None, &[]).is_none());
        let listed: Vec<_> = SUPPORTED.iter().filter(|(t, _)| !pair_listed_before(t)).map(|(t, n)| pair_of(t).map_or(*n, |(_, p)| *p)).collect();
        for pair in ["Pokémon Sword / Shield", "Pokémon Scarlet / Violet"] {
            assert_eq!(listed.iter().filter(|n| **n == pair).count(), 1, "{listed:?}");
        }
        let violet = 0x01008f6008c5e000;
        let (text, ok) = tested_note(violet, None, &[]).unwrap();
        assert!(!ok && text.contains("update 4.0.0"), "{text}");
        assert!(tested_note(violet, Some(Some(786432)), &[]).unwrap().1);
        assert!(tested_note(0x01004d300c5ae000, None, &[]).unwrap().1);
        assert_eq!(file_name_for("A: B/C?"), "A B C");
        assert_eq!(file_name_for("  "), "Game");
    }

    #[test]
    fn prepare_is_gated() {
        // A game Homeport doesn't support.
        let (arceus, unsupported) = (0x01001f5010dfa000, 0x0100c3800049c000);
        let upd = |v: u32, h: &str| (Some(v), Some(h.to_owned()));
        // Supported, the right update: prepares.
        assert_eq!(prepare_check(Some(arceus), Some(0), &[upd(262144, "1.1.1")], false), Ok(()));
        // The base game alone where an update is needed.
        let e = prepare_check(Some(arceus), Some(0), &[], false).unwrap_err();
        assert!(e.contains("needs update 1.1.1; your files are 1.0.0 (no update)"), "{e}");
        // Another update; the newest of two counts.
        let e = prepare_check(Some(arceus), Some(0), &[upd(262144, "1.1.1"), upd(327680, "1.2.0")], false).unwrap_err();
        assert!(e.contains("your files are update 1.2.0."), "{e}");
        // Not supported: refused, whatever the version.
        let e = prepare_check(Some(unsupported), Some(0), &[], false).unwrap_err();
        assert!(e.contains("isn't supported by Homeport yet") && e.contains("#game-requests"), "{e}");
        // What can't be read here is left to `swrc extract`.
        assert_eq!(prepare_check(None, None, &[], false), Ok(()));
        assert_eq!(prepare_check(Some(arceus), None, &[], false), Ok(()));
        assert_eq!(prepare_check(Some(arceus), Some(0), &[(None, None)], false), Ok(()));
        assert!(prepare_check(Some(unsupported), None, &[], false).is_err());
        // The developer override.
        assert_eq!(prepare_check(Some(unsupported), Some(0), &[], true), Ok(()));
        assert_eq!(prepare_check(Some(arceus), Some(0), &[], true), Ok(()));
        // Animal Crossing: the game as released, 2.0.6 and 3.0.3.
        let acnh = Some(0x01006f8002326000);
        assert_eq!(prepare_check(acnh, Some(0), &[], false), Ok(()));
        assert_eq!(prepare_check(acnh, Some(0), &[upd(1835008, "2.0.6")], false), Ok(()));
        assert_eq!(prepare_check(acnh, Some(0), &[upd(2228224, "3.0.3")], false), Ok(()));
        assert!(prepare_check(acnh, Some(0), &[upd(2097152, "3.0.1")], false).is_err());
        // Super Mario Galaxy 1 and 2 (2025): with the 1.3.1 update only.
        for g in [Some(0x010099c022b96000), Some(0x0100fd8022daa000)] {
            assert_eq!(prepare_check(g, Some(0), &[upd(327680, "1.3.1")], false), Ok(()));
            assert!(prepare_check(g, Some(0), &[], false).is_err());
        }
    }

    #[test]
    fn unprepared_folder_is_refused() {
        let dir = std::env::temp_dir().join(format!("hp_games_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_prepared(&dir));
        let slot = Slots::load(&dir).slots[0].clone();
        assert_eq!((slot.name.as_str(), slot.dir.as_str()), ("Main save", "save"));
        assert!(play_args(&dir, &slot).unwrap_err().contains("Prepare game"));
        // A module from an earlier Prepare, with one stopped part way since:
        // not ready.
        std::fs::create_dir_all(dir.join("recomp")).unwrap();
        std::fs::write(module_path(&dir), b"x").unwrap();
        assert!(is_prepared(&dir));
        std::fs::write(dir.join(PREPARING), b"").unwrap();
        assert!(!is_prepared(&dir));
        assert!(play_args(&dir, &slot).unwrap_err().contains("Prepare game"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
