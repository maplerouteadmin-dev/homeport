//! Bringing in a save from anywhere: an emulator's folder (yuzu, Eden,
//! Citron and the rest of that family; Ryujinx), a Switch backup (JKSV,
//! Checkpoint; a folder or a .zip), a save folder copied by hand, or a
//! folder holding several of these. `scan` finds the real save folders in
//! what was chosen; `import` copies one into the game's current save,
//! backing up what was there (save_backups) and repairing a save folder
//! that was changed by hand (`repair`) first. Nothing is ever deleted.

use std::path::{Path, PathBuf};

use crate::games;

/// One save found in what the player chose.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// The folder whose contents are the save (main.dat, Villager0, ...).
    pub dir: PathBuf,
    /// The game it is for, when that can be told (16 lowercase hex digits).
    pub title_id: Option<String>,
    /// Where it came from: "Eden", "Ryujinx", "JKSV", "a copied folder", ...
    pub from: String,
    pub files: u64,
    pub bytes: u64,
    /// The newest file's time (seconds); 0 if unknown.
    pub newest: u64,
}

/// What a choice held.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub found: Vec<Found>,
    /// Saves of system programs and the like, left out.
    pub skipped: usize,
    /// Where a chosen .zip was unpacked (removed by `forget`).
    pub unpacked: Option<PathBuf>,
}

impl Scan {
    /// Removes what was unpacked for it.
    pub fn forget(&mut self) {
        if let Some(d) = self.unpacked.take() {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

fn hex16(s: &str) -> bool {
    s.len() == 16 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// A title id in a folder's name: "01006F8002326000", "0x01006F8002326000
/// Animal Crossing" (Checkpoint), "Animal Crossing [01006F8002326000]".
fn title_in_name(name: &str) -> Option<String> {
    let n = name.trim();
    let n = n.strip_prefix("0x").or_else(|| n.strip_prefix("0X")).unwrap_or(n);
    if let (Some(head), Some(rest)) = (n.get(..16), n.get(16..))
        && hex16(head)
        && rest.chars().next().is_none_or(|c| !c.is_ascii_hexdigit())
    {
        return Some(head.to_ascii_lowercase());
    }
    let (_, rest) = name.split_once('[')?;
    let (inside, _) = rest.split_once(']')?;
    hex16(inside).then(|| inside.to_ascii_lowercase())
}

/// A game's title id, not a system program's (8000...: system saves).
fn is_game_title(tid: &str) -> bool {
    tid.starts_with("01")
}

/// Files that are never part of a save.
fn junk(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.starts_with('.') || l == "desktop.ini" || l == "thumbs.db" || l.ends_with(".log") || l.ends_with(".keys") || l.ends_with(".zip")
}

/// Folders inside an emulator's or Homeport's own folder that hold no
/// saves: never looked into.
fn not_saves(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "config" | "log" | "logs" | "keys" | "cache" | "shader" | "shaders" | "shader_cache" | "load" | "dump" | "screenshots"
            | "amiibo" | "crash_dumps" | "tas" | "icons" | "games" | "registered" | "contents" | "exefs" | "romfs" | "recomp"
            | "fonts" | "mods" | "save_thumbs" | "save_backups" | "dlc" | "programs" | "nro" | "system"
    )
}

/// Folders that show the one holding them is not a save itself but an
/// emulator's, a console's or Homeport's folder.
fn marks_a_root(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "bis" | "nand" | "sdmc" | "exefs" | "romfs" | "recomp" | "save_backups" | "config" | "profiles")
}

/// The emulator or tool named on the way to `p`, if any. An emulator's
/// name counts only above its own nand/ or bis/ folder (a player's folder
/// called "Eden" isn't the emulator).
fn source_name(p: &Path) -> Option<&'static str> {
    const NAMES: [(&str, &str); 11] = [
        ("ryujinx", "Ryujinx"),
        ("yuzu", "yuzu"),
        ("eden", "Eden"),
        ("citron", "Citron"),
        ("suyu", "suyu"),
        ("sudachi", "Sudachi"),
        ("torzu", "torzu"),
        ("fritchii", "Fritchii"),
        ("jksv", "JKSV (Switch backup)"),
        ("checkpoint", "Checkpoint (Switch backup)"),
        ("save_backups", "a Homeport backup"),
    ];
    let parts: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase()).collect();
    let layout = parts.iter().position(|c| c == "nand" || c == "bis");
    for (i, c) in parts.iter().enumerate().rev() {
        let hit = NAMES.iter().find(|(k, _)| c == k || c.starts_with(&format!("{k}-")) || c.starts_with(&format!("{k} ")) || c.starts_with(&format!("{k}_")));
        if let Some((k, n)) = hit {
            let tool = matches!(*k, "jksv" | "checkpoint" | "save_backups");
            if tool || layout.is_some_and(|l| i < l) {
                return Some(n);
            }
        }
    }
    None
}

/// How many files, how big, and the newest file's time.
fn measure(dir: &Path) -> (u64, u64, u64) {
    let (mut n, mut bytes, mut newest) = (0, 0, 0);
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                todo.push(e.path());
            } else if !junk(&e.file_name().to_string_lossy()) {
                n += 1;
                bytes += m.len();
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                newest = newest.max(t);
            }
        }
    }
    (n, bytes, newest)
}

/// Ryujinx's save index (bis/system/save/8000000000000000/0/imkvdb.arc):
/// save id -> (program id, save type).
pub fn ryujinx_index(bytes: &[u8]) -> Vec<(u64, u64, u8)> {
    let u32_at = |o: usize| bytes.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let u64_at = |o: usize| bytes.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    let mut out = Vec::new();
    if bytes.get(..4) != Some(b"IMKV") {
        return out;
    }
    let count = u32_at(8).unwrap_or(0) as usize;
    let mut at = 12;
    for _ in 0..count.min(100_000) {
        if bytes.get(at..at + 4) != Some(b"IMEN") {
            break;
        }
        let (Some(ks), Some(vs)) = (u32_at(at + 4), u32_at(at + 8)) else { break };
        let (key, value) = (at + 12, at + 12 + ks as usize);
        if ks >= 0x21 && vs >= 8 {
            if let (Some(program), Some(&kind), Some(id)) = (u64_at(key), bytes.get(key + 0x20), u64_at(value)) {
                out.push((id, program, kind));
            }
        }
        at = value + vs as usize;
    }
    out
}

/// Where Ryujinx's index is, for a save folder `bis/user/save/<id>`.
fn index_for(save_id_dir: &Path) -> Option<PathBuf> {
    let bis = save_id_dir.parent()?.parent()?.parent()?;
    Some(bis.join("system").join("save").join("8000000000000000").join("0").join("imkvdb.arc"))
}

struct Walk {
    found: Vec<Found>,
    skipped: usize,
    zips: Vec<PathBuf>,
    seen: usize,
    index: Vec<(PathBuf, Vec<(u64, u64, u8)>)>,
}

impl Walk {
    /// The title and type of Ryujinx save folder `d` (bis/user/save/<id>).
    fn ryujinx_title(&mut self, d: &Path, id: u64) -> Option<(u64, u8)> {
        if let Ok(extra) = std::fs::read(d.join("ExtraData0"))
            && extra.len() >= 33
        {
            return Some((u64::from_le_bytes(extra[..8].try_into().unwrap()), extra[32]));
        }
        let index = index_for(d)?;
        if !self.index.iter().any(|(p, _)| *p == index) {
            let entries = std::fs::read(&index).map(|b| ryujinx_index(&b)).unwrap_or_default();
            self.index.push((index.clone(), entries));
        }
        let (_, entries) = self.index.iter().find(|(p, _)| *p == index)?;
        entries.iter().find(|e| e.0 == id).map(|e| (e.1, e.2))
    }

    fn push(&mut self, dir: PathBuf, title_id: Option<String>, from: String) {
        let (files, bytes, newest) = measure(&dir);
        if files == 0 {
            return;
        }
        if title_id.as_deref().is_some_and(|t| !is_game_title(t)) {
            self.skipped += 1;
            return;
        }
        if !self.found.iter().any(|f| f.dir == dir) {
            self.found.push(Found { dir, title_id, from, files, bytes, newest });
        }
    }

    fn walk(&mut self, d: &Path, depth: usize, title: Option<String>) {
        self.seen += 1;
        if depth > 12 || self.seen > 20_000 || self.found.len() >= 200 {
            return;
        }
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Ok(read) = std::fs::read_dir(d) else { return };
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for e in read.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            match e.file_type() {
                Ok(t) if t.is_dir() => dirs.push((n, e.path())),
                Ok(_) => {
                    if n.to_ascii_lowercase().ends_with(".zip") {
                        self.zips.push(e.path());
                    } else if !junk(&n) {
                        files.push(n);
                    }
                }
                Err(_) => {}
            }
        }
        dirs.sort();
        let has_dir = |want: &str| dirs.iter().any(|(n, _)| n == want);
        // Ryujinx: bis/user/save/<save id>/0 (committed) and 1 (being written).
        let parent_is_save = d.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("save"));
        if hex16(&name) && (has_dir("0") || has_dir("1")) && (files.iter().any(|f| f.starts_with("ExtraData")) || (parent_is_save && files.is_empty())) {
            let id = u64::from_str_radix(&name, 16).unwrap_or(0);
            let tid = self.ryujinx_title(d, id).and_then(|(program, kind)| {
                // Only a game's own saves: a user's (1) or the console's (3).
                (kind == 1 || kind == 3).then(|| format!("{program:016x}"))
            });
            let known = self.ryujinx_title(d, id).is_some();
            if known && tid.is_none() {
                self.skipped += 1;
                return;
            }
            let zero = d.join("0");
            let dir = if games::has_files(&zero) { zero } else { d.join("1") };
            let from = source_name(d).unwrap_or("Ryujinx").to_owned();
            self.push(dir, tid, from);
            return;
        }
        // A Homeport-shaped save folder: <title id>/<device | user_...>.
        if (name == "device" || name.strip_prefix("user_").is_some_and(|u| u.len() == 32)) && let Some(t) = title.clone().filter(|_| d.parent().and_then(|p| p.file_name()).is_some_and(|p| hex16(&p.to_string_lossy()))) {
            let from = source_name(d).unwrap_or("a Homeport save").to_owned();
            self.push(d.to_path_buf(), Some(t), from);
            return;
        }
        let here = title_in_name(&name).or(title);
        if !files.is_empty() && !dirs.iter().any(|(n, _)| marks_a_root(n)) && !(files.iter().any(|f| f == "meta.json") && (has_dir("exefs") || has_dir("romfs") || has_dir("save"))) {
            let lower = d.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
            let from = source_name(d)
                .map(str::to_owned)
                .unwrap_or_else(|| if lower.contains("nand/user/save") { "an emulator".to_owned() } else { "a copied folder".to_owned() });
            self.push(d.to_path_buf(), here, from);
            return;
        }
        for (n, p) in dirs {
            if not_saves(&n) {
                continue;
            }
            self.walk(&p, depth + 1, here.clone());
        }
    }
}

/// Unpacks .zip `zip` into `to` (made fresh). Stored and deflated files;
/// names leading outside `to` are refused.
pub fn unzip(zip: &Path, to: &Path) -> Result<u64, String> {
    use std::io::Read;
    let data = std::fs::read(zip).map_err(|e| format!("Could not read {}: {e}", zip.display()))?;
    let bad = || format!("{} isn't a .zip Homeport can open: unpack it yourself, then choose the folder.", zip.display());
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()) as usize);
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    // The end of the central directory: within the last 64 KiB.
    let from = data.len().saturating_sub(22 + 65_536);
    let end = (from..data.len().saturating_sub(21)).rev().find(|&i| data[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]).ok_or_else(bad)?;
    let count = u16_at(end + 10).ok_or_else(bad)?;
    let mut at = u32_at(end + 16).ok_or_else(bad)? as usize;
    let _ = std::fs::remove_dir_all(to);
    std::fs::create_dir_all(to).map_err(|e| format!("Could not unpack the .zip: {e}"))?;
    let mut total: u64 = 0;
    let mut n = 0;
    for _ in 0..count {
        if u32_at(at) != Some(0x0201_4b50) {
            return Err(bad());
        }
        let method = u16_at(at + 10).ok_or_else(bad)?;
        let (packed, size) = (u32_at(at + 20).ok_or_else(bad)?, u32_at(at + 24).ok_or_else(bad)?);
        let (name_len, extra_len, comment_len) = (u16_at(at + 28).ok_or_else(bad)?, u16_at(at + 30).ok_or_else(bad)?, u16_at(at + 32).ok_or_else(bad)?);
        let local = u32_at(at + 42).ok_or_else(bad)? as usize;
        let name = String::from_utf8_lossy(data.get(at + 46..at + 46 + name_len).ok_or_else(bad)?).replace('\\', "/");
        at += 46 + name_len + extra_len + comment_len;
        if packed == u32::MAX || size == u32::MAX {
            return Err(bad());
        }
        // Never outside `to`: no absolute names, drives or "..".
        let rel = Path::new(&name);
        if name.starts_with('/') || name.contains(':') || !rel.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
            return Err(format!("{} has a file outside its own folder ({name}): not unpacked.", zip.display()));
        }
        let out = to.join(rel);
        if name.ends_with('/') {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        total += size as u64;
        if total > 8_000_000_000 {
            return Err("That .zip is too big for a save (over 8 GB).".into());
        }
        if u32_at(local) != Some(0x0403_4b50) {
            return Err(bad());
        }
        let start = local + 30 + u16_at(local + 26).ok_or_else(bad)? + u16_at(local + 28).ok_or_else(bad)?;
        let raw = data.get(start..start + packed as usize).ok_or_else(bad)?;
        let bytes = match method {
            0 => raw.to_vec(),
            8 => {
                let mut v = Vec::with_capacity(size as usize);
                flate2::read::DeflateDecoder::new(raw).read_to_end(&mut v).map_err(|_| bad())?;
                v
            }
            _ => return Err(bad()),
        };
        if bytes.len() != size as usize {
            return Err(bad());
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        std::fs::write(&out, bytes).map_err(|e| format!("Could not unpack the .zip: {e}"))?;
        n += 1;
    }
    Ok(n)
}

/// Every save in `source` (a folder or a .zip); .zip files are unpacked
/// under `scratch` (a new folder in it).
pub fn scan(source: &Path, scratch: &Path) -> Result<Scan, String> {
    let is_zip = source.is_file() && source.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !source.exists() {
        return Err(format!("Nothing is at {}: choose the folder (or .zip) that holds the save.", source.display()));
    }
    if source.is_file() && !is_zip {
        return Err("Choose the folder that holds the save files, or a .zip of it (not a single file).".into());
    }
    let mut scan = Scan::default();
    let mut w = Walk { found: Vec::new(), skipped: 0, zips: Vec::new(), seen: 0, index: Vec::new() };
    let unpack_base = scratch.join(format!("save_import_{}", games::now_secs()));
    let mut zips = if is_zip { vec![source.to_path_buf()] } else { Vec::new() };
    if !is_zip {
        w.walk(source, 0, None);
        zips.append(&mut w.zips);
    }
    let mut zip_errors = Vec::new();
    for (i, z) in zips.iter().take(30).enumerate() {
        let to = unpack_base.join(i.to_string());
        match unzip(z, &to) {
            Ok(_) => {
                let before = w.found.len();
                w.zips.clear();
                // The zip's own name tells where it came from and the game.
                let title = z.file_stem().and_then(|n| title_in_name(&n.to_string_lossy()));
                w.walk(&to, 0, title.or_else(|| z.parent().and_then(|p| p.file_name()).and_then(|n| title_in_name(&n.to_string_lossy()))));
                let from = source_name(z).map_or_else(|| format!("{}", z.file_name().unwrap_or_default().to_string_lossy()), |s| format!("{s}, {}", z.file_name().unwrap_or_default().to_string_lossy()));
                for f in &mut w.found[before..] {
                    f.from = from.clone();
                }
            }
            Err(e) => zip_errors.push(e),
        }
        scan.unpacked = Some(unpack_base.clone());
    }
    scan.found = w.found;
    scan.skipped = w.skipped;
    // Newest first.
    scan.found.sort_by_key(|f| std::cmp::Reverse(f.newest));
    if scan.found.is_empty() {
        scan.forget();
        if let Some(e) = zip_errors.into_iter().next() {
            return Err(e);
        }
        return Err(if games::has_files(source) || is_zip {
            "No save files found there. Choose the folder that holds the game's save (for Animal Crossing: main.dat, Villager0 ...), an emulator's folder, or a JKSV or Checkpoint backup.".into()
        } else {
            "That folder is empty: choose the folder that holds the save files.".into()
        });
    }
    Ok(scan)
}

/// Files that mark a game's save, to tell a save of another game.
const MARKS: &[(&str, &str, &[&str])] = &[("01006f8002326000", "Animal Crossing: New Horizons", &["main.dat", "mainheader.dat"])];

/// Which known game the files look like (by MARKS), if any.
fn looks_like(dir: &Path) -> Option<&'static str> {
    let names: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_ascii_lowercase()).collect();
    MARKS.iter().find(|(_, _, files)| files.iter().all(|f| names.iter().any(|n| n == f))).map(|m| m.0)
}

/// Why `f` is not for the game `tid` (None: it is, or can't be told).
pub fn other_game(f: &Found, tid: &str) -> Option<String> {
    let tid = tid.to_ascii_lowercase();
    let name_of = |t: &str| {
        games::SUPPORTED
            .iter()
            .find(|(s, _)| s.eq_ignore_ascii_case(t))
            .map(|(_, n)| n.to_string())
            .or_else(|| MARKS.iter().find(|m| m.0 == t).map(|m| m.1.to_owned()))
            .unwrap_or_else(|| format!("game {}", t.to_ascii_uppercase()))
    };
    if let Some(t) = &f.title_id {
        return (*t != tid).then(|| format!("This save is for {}, not this game.", name_of(t)));
    }
    if let Some(m) = MARKS.iter().find(|m| m.0 == tid) {
        let has = std::fs::read_dir(&f.dir).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(m.2[0]));
        return (!has).then(|| format!("This doesn't look like a save of {}: it has no {}.", m.1, m.2[0]));
    }
    match looks_like(&f.dir) {
        Some(t) if t != tid => Some(format!("This looks like a save of {}, not this game.", name_of(t))),
        _ => None,
    }
}

/// "3 files, 1.2 MB".
pub fn size_text(files: u64, bytes: u64) -> String {
    let size = if bytes >= 1_000_000 { format!("{:.1} MB", bytes as f64 / 1e6) } else { format!("{} KB", bytes.div_ceil(1000).max(1)) };
    format!("{files} file{}, {size}", if files == 1 { "" } else { "s" })
}

/// "JKSV (Switch backup) · Player - 2026.12.01 · 5 files, 1.2 MB · 2 days
/// ago": where from, the save's own folder name when it says something
/// (a backup's name or date, not a title id), how big, how new.
pub fn label(f: &Found) -> String {
    let when = if f.newest == 0 { String::new() } else { format!(" · {}", crate::ago_text(f.newest)) };
    let name = f.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let plain = hex16(&name) || title_in_name(&name).is_some() || matches!(name.as_str(), "0" | "1" | "device" | "save") || name.starts_with("user_") || name.starts_with("save_import_");
    let name = if plain || name.is_empty() { String::new() } else { format!(" · {name}") };
    format!("{}{name} · {}{when}", f.from, size_text(f.files, f.bytes))
}

/// Is `n` a folder name the game makes in a save's `<title id>/` folder?
fn save_kind_name(n: &str) -> bool {
    let n = n.split('.').next().unwrap_or(n);
    n == "device" || n == "bcat" || n == "temporary" || n.starts_with("system_") || n.starts_with("cache_") || n.strip_prefix("user_").is_some_and(|u| u.len() == 32 && u.chars().all(|c| c.is_ascii_hexdigit()))
}

/// What `repair` did.
#[derive(Debug, Default, PartialEq)]
pub struct Repaired {
    /// The folder in save_backups where misplaced files went (None: none).
    pub backup: Option<PathBuf>,
    /// (where a file or folder was, where it is now).
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// Save folders that weren't in the list any more, listed again.
    pub relisted: usize,
    /// The list of saves (saves.json) was unreadable and rebuilt.
    pub list_rebuilt: bool,
}

impl Repaired {
    #[cfg(test)]
    pub fn any(&self) -> bool {
        self.backup.is_some() || self.relisted > 0 || self.list_rebuilt
    }

    /// Where `p` is now (it may have been moved aside).
    pub fn now_at(&self, p: &Path) -> PathBuf {
        for (from, to) in &self.moved {
            if let Ok(rest) = p.strip_prefix(from) {
                return to.join(rest);
            }
        }
        // Its files were moved one by one: where they went.
        for (from, to) in &self.moved {
            if let Ok(rel) = from.strip_prefix(p) {
                let mut t = to.clone();
                for _ in rel.components() {
                    t.pop();
                }
                return t;
            }
        }
        p.to_path_buf()
    }
}

/// Puts the game's save folders right after they were changed by hand:
/// a list of saves (saves.json) that can't be read is set aside and made
/// again; files put straight into a save folder (save/, saves/<n>, or
/// saves/ itself) instead of `<title id>/<user or device>/` move to
/// save_backups/repair_...; save folders missing from the list are listed
/// again. Nothing is deleted. Call with the saves lock held, the game not
/// running.
pub fn repair(out: &Path) -> Result<Repaired, String> {
    let mut r = Repaired::default();
    let list = out.join("saves.json");
    let mut backup: Option<PathBuf> = None;
    let mut aside = |from: &Path, rel: &Path, r: &mut Repaired| -> Result<(), String> {
        let b = backup.get_or_insert_with(|| games::backup_path(out, "repair", "Homeport save folder")).clone();
        let to = b.join(rel);
        std::fs::create_dir_all(to.parent().unwrap_or(&b)).map_err(|e| format!("Could not set misplaced save files aside: {e}"))?;
        if std::fs::rename(from, &to).is_err() {
            // Another drive or a held file: copied, then removed.
            if from.is_dir() {
                crate::sync::copy_dir(from, &to).map_err(|e| format!("Could not set misplaced save files aside: {e}"))?;
                std::fs::remove_dir_all(from).map_err(|e| format!("Could not set misplaced save files aside: {e}"))?;
            } else {
                std::fs::copy(from, &to).map_err(|e| format!("Could not set misplaced save files aside: {e}"))?;
                std::fs::remove_file(from).map_err(|e| format!("Could not set misplaced save files aside: {e}"))?;
            }
        }
        r.moved.push((from.to_path_buf(), to));
        r.backup = Some(b);
        Ok(())
    };
    // The list: a folder in its place, or a file that can't be read at all.
    if list.is_dir() || (list.exists() && swrc_profiles::read_text(&list).is_err()) {
        if list.is_dir() || std::fs::metadata(&list).is_ok() {
            aside(&list, Path::new("saves.json"), &mut r)?;
            r.list_rebuilt = true;
        }
    }
    // save/ or saves/ as a file.
    for name in ["save", "saves"] {
        let p = out.join(name);
        if p.is_file() {
            aside(&p, Path::new(name), &mut r)?;
        }
    }
    let mut slots = games::Slots::load(out);
    if slots.known().is_err() {
        return Err("This game's list of saves can't be read just now (another program may have it open). Close it and try again.".into());
    }
    // Each save folder: only <title id>/<kind>/ inside.
    let mut dirs: Vec<String> = slots.slots.iter().map(|s| s.dir.clone()).collect();
    dirs.push("save".into());
    dirs.sort();
    dirs.dedup();
    for d in &dirs {
        let base = out.join(d);
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            let rel = Path::new(d).join(&n);
            if path.is_dir() && hex16(n.split('.').next().unwrap_or(&n)) {
                for k in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                    let kn = k.file_name().to_string_lossy().into_owned();
                    if !(k.path().is_dir() && save_kind_name(&kn)) {
                        aside(&k.path(), &rel.join(&kn), &mut r)?;
                    }
                }
            } else if !junk(&n) && !n.ends_with(".incoming") && !n.ends_with(".replaced") {
                aside(&path, &rel, &mut r)?;
            }
        }
    }
    // saves/: one folder per save, named by its number.
    let listed = |p: &str, slots: &games::Slots| slots.slots.iter().any(|s| Path::new(&s.dir) == Path::new(p));
    let mut entries: Vec<_> = std::fs::read_dir(out.join("saves")).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let n = e.file_name().to_string_lossy().into_owned();
        let rel = format!("saves/{n}");
        if listed(&rel, &slots) || junk(&n) || n.ends_with(".incoming") || n.ends_with(".replaced") {
            continue;
        }
        let shaped = e.path().is_dir()
            && n.chars().all(|c| c.is_ascii_digit())
            && std::fs::read_dir(e.path()).into_iter().flatten().flatten().all(|t| t.path().is_dir() && hex16(&t.file_name().to_string_lossy()));
        if shaped && games::has_files(&e.path()) {
            // A save the list lost: listed again (the list wasn't readable).
            let name = slots.unique_name("Recovered save", "", "");
            let id = slots.add(out, &name);
            let new_dir = slots.get(&id).map(|s| s.dir.clone()).unwrap_or_default();
            if new_dir != rel {
                let _ = std::fs::remove_dir_all(out.join(&new_dir));
                if let Some(s) = slots.slots.iter_mut().find(|s| s.id == id) {
                    s.dir = rel.clone();
                }
            }
            r.relisted += 1;
        } else if !e.path().is_dir() || games::has_files(&e.path()) {
            aside(&e.path(), Path::new(&rel), &mut r)?;
        }
    }
    if r.relisted > 0 || r.list_rebuilt {
        slots.store(out);
    }
    Ok(r)
}

/// What an import did, to tell the player.
#[derive(Debug)]
pub struct Imported {
    pub files: u64,
    pub bytes: u64,
    pub from: String,
    pub newest: u64,
    /// Where the save that was there went (None: there was none).
    pub backup: Option<PathBuf>,
    pub repaired: Repaired,
    /// Into which save (its name).
    pub slot: String,
    /// Animal Crossing: the island's residents, as profiles to play as
    /// (see `adopt_residents`).
    pub residents: Residents,
}

/// Animal Crossing links each resident to the console account that made
/// them: an island from a Switch or an emulator plays as its residents only
/// with their account ids (else the game starts someone new at Nook Inc.'s
/// desk, which looks like a brand-new island). Homeport's profile ids are
/// those account ids, so each resident becomes (or is) a profile.
#[derive(Debug, Default, PartialEq)]
pub struct Residents {
    /// Their names, as profiles now (new or already there).
    pub names: Vec<String>,
    /// Residents no profile could be made for (8 profiles already).
    pub left_out: Vec<String>,
}

impl Imported {
    pub fn summary(&self, out: &Path) -> String {
        let when = if self.newest == 0 { String::new() } else { format!(", last changed {}", crate::ago_text(self.newest)) };
        let size = size_text(self.files, self.bytes);
        let size = size.split_once(", ").map_or("", |x| x.1);
        let mut s = vec![format!("Imported {} save file(s) ({size}) from {}{when}, into \"{}\".", self.files, self.from, self.slot)];
        let rel = |p: &Path| p.strip_prefix(out).unwrap_or(p).display().to_string();
        s.push(match &self.backup {
            Some(b) => format!("Your previous save is in {}.", rel(b)),
            None => "There was no save here before.".into(),
        });
        if let Some(b) = &self.repaired.backup {
            s.push(format!("Files put into Homeport's save folder by hand were moved to {} (nothing was deleted).", rel(b)));
        }
        if self.repaired.relisted > 0 {
            s.push(format!("{} save(s) missing from the list were listed again.", self.repaired.relisted));
        }
        let r = &self.residents;
        if !r.names.is_empty() {
            let names = r.names.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(" or ");
            s.push(format!(
                "The island's residents are profiles now: press Play and choose {names} at \"Who's playing?\" (another profile starts as someone new)."
            ));
        }
        if !r.left_out.is_empty() {
            s.push(format!(
                "No profile could be made for {} (there are 8 already): remove one in Profiles, then import again.",
                r.left_out.join(", ")
            ));
        }
        s.push("Press Play to continue.".into());
        s.join(" ")
    }
}

/// Copies save `f` into the current save of the game in `out` (title
/// `tid`, the save kind of `user`), after repairing its save folders and
/// backing up what was there.
pub fn import(out: &Path, tid: &str, f: &Found, user_for: impl FnOnce(&games::Slot) -> String) -> Result<Imported, String> {
    crate::net::not_copying(out)?;
    crate::net::not_running(out)?;
    let _lock = games::lock_saves(out);
    let repaired = repair(out)?;
    // The chosen save may have been one of the misplaced ones.
    let source = repaired.now_at(&f.dir);
    if !games::has_files(&source) {
        return Err("The chosen save has no files any more: choose it again.".into());
    }
    let mut slots = games::Slots::load(out);
    slots.known()?;
    let slot = slots.get(&slots.current).cloned().ok_or("no save to import into")?;
    let user = user_for(&slot);
    let base = out.join(&slot.dir);
    let tid = tid.to_ascii_lowercase();
    let target = base.join(&tid).join(games::save_kind(&tid, &user));
    let same = |a: &Path, b: &Path| a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
    if same(&source, &target) {
        return Err("That is the save this game already uses: nothing to import.".into());
    }
    let mut backup = None;
    if games::has_files(&base) {
        let b = games::backup_path(out, "import", &slot.name);
        std::fs::create_dir_all(b.parent().unwrap()).map_err(|e| format!("Could not back up the current save: {e}"))?;
        crate::sync::copy_dir(&base, &b).map_err(|e| {
            let _ = std::fs::remove_dir_all(&b);
            format!("Could not back up the current save: {e}. Nothing was changed.")
        })?;
        backup = Some(b);
    }
    // A source holding the target (its whole save folder chosen): copied
    // out first, so the copy doesn't take itself in.
    let mut staged = None;
    let from = if target.starts_with(&source) || source.canonicalize().ok().zip(base.canonicalize().ok()).is_some_and(|(s, b)| b.starts_with(&s)) {
        let s = out.join(format!("save_import_{}.staged", games::now_secs()));
        crate::sync::copy_dir(&source, &s).map_err(|e| format!("Could not copy the save: {e}. Your current save is unchanged."))?;
        staged = Some(s.clone());
        s
    } else {
        source.clone()
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not copy the save: {e}"))?;
    }
    let copied = crate::sync::replace_dir(&from, &target, None).map_err(|e| format!("Could not copy the save: {e}. Your current save is unchanged."));
    if let Some(s) = staged {
        let _ = std::fs::remove_dir_all(s);
    }
    copied?;
    let residents = match (games::DEVICE_SAVE.contains(&tid.as_str()), profiles_file()) {
        (true, Some(file)) => {
            let found = swrc_formats::acnh::residents(&target);
            let (residents, ids) = adopt_residents(&file, &found);
            // The island is shown to them in the game window's list.
            if let Some(s) = slots.slots.iter_mut().find(|s| s.id == slot.id) {
                s.players = swrc_profiles::union_players(&s.players, &ids);
            }
            residents
        }
        _ => Residents::default(),
    };
    // Something new, as playing makes: sync sends it, and doesn't replace it
    // with a copy played elsewhere.
    slots.changed(&slot.id);
    slots.store(out);
    let (files, bytes, _) = measure(&target);
    Ok(Imported { files, bytes, from: f.from.clone(), newest: f.newest, backup, repaired, slot: slot.name, residents })
}

/// Homeport's profiles file (tests: none, unless one sets it).
#[cfg(not(test))]
fn profiles_file() -> Option<PathBuf> {
    swrc_profiles::store_path()
}

#[cfg(test)]
thread_local! {
    static PROFILES: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn profiles_file() -> Option<PathBuf> {
    PROFILES.with(|p| p.borrow().clone())
}

/// Makes each resident of an imported island a profile with their account
/// id (named as in the game), in the profiles file `file`, and the first
/// one the profile chosen next. Returns what to tell, and their ids (hex).
pub fn adopt_residents(file: &Path, found: &[swrc_formats::acnh::Resident]) -> (Residents, Vec<String>) {
    let mut r = Residents::default();
    let mut ids = Vec::new();
    if found.is_empty() {
        return (r, ids);
    }
    let _lock = swrc_profiles::FileLock::acquire(file, swrc_profiles::LOCK_WAIT);
    let mut store = swrc_profiles::Store::load(file);
    store.ensure_one();
    let mut first = None;
    for p in found {
        let id = p.account;
        if id == [0; 16] {
            continue;
        }
        let name = if swrc_profiles::clean_name(&p.name).is_empty() { "Islander".to_string() } else { p.name.clone() };
        let there = store.get(&id).is_some_and(|p| !p.hidden);
        if !there && store.visible().len() >= swrc_profiles::MAX {
            r.left_out.push(name);
            continue;
        }
        store.add_with_id(id, &name);
        r.names.push(store.get(&id).map_or(name, |p| p.name.clone()));
        ids.push(swrc_profiles::hex(&id));
        first.get_or_insert(id);
    }
    if first.is_some() {
        store.last = first;
        let _ = store.save(file);
    }
    (r, ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACNH: &str = "01006f8002326000";

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("homeport_saveimport_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// An Animal Crossing save in `d`.
    fn island(d: &Path) {
        put(&d.join("main.dat"), b"island");
        put(&d.join("mainHeader.dat"), b"h");
        put(&d.join("landname.dat"), b"n");
        put(&d.join("Villager0").join("personal.dat"), b"me");
    }

    fn game(root: &Path, tid: &str) -> PathBuf {
        let out = root.join("game");
        put(&out.join("meta.json"), format!(r#"{{"title_id": "{}"}}"#, tid.to_ascii_uppercase()).as_bytes());
        out
    }

    fn one(src: &Path, scratch: &Path) -> Found {
        let s = scan(src, scratch).unwrap();
        assert_eq!(s.found.len(), 1, "{:?}", s.found);
        s.found[0].clone()
    }

    /// The player's case (Dec 28): an island from Eden (its own user id),
    /// imported in Homeport, started as a brand-new island because the game
    /// played as profile "Player", whose id isn't the island resident's.
    #[test]
    fn an_emulators_island_plays_as_its_residents() {
        let d = dir("residents");
        let eden = *b"\x9f\x10eden-default\x01\x02";
        let user: String = eden.iter().rev().map(|b| format!("{b:02X}")).collect();
        let tid_dir = d.join("eden/nand/user/save/0000000000000000").join(&user).join("01006F8002326000");
        for (name, bytes) in swrc_formats::acnh::test_island(&[(eden, "Paula")]) {
            put(&tid_dir.join(name), &bytes);
        }
        put(&tid_dir.join("Villager0").join("personal.dat"), b"me");
        let out = game(&d, ACNH);
        let profiles = d.join("profiles.json");
        let mut store = swrc_profiles::Store::default();
        store.ensure_one();
        store.save(&profiles).unwrap();
        PROFILES.with(|p| *p.borrow_mut() = Some(profiles.clone()));
        // Chosen as the player did: the title-id folder.
        let f = one(&tid_dir, &d.join("scratch"));
        let done = import(&out, ACNH, &f, |_| "x".into()).unwrap();
        PROFILES.with(|p| *p.borrow_mut() = None);
        // Where the game reads it: <slot>/<title id>/device/, nothing nested.
        let at = out.join("save/01006f8002326000/device");
        assert!(at.join("main.dat").is_file() && at.join("mainHeader.dat").is_file() && at.join("Villager0/personal.dat").is_file());
        // The resident is a profile with the island's account id, chosen next,
        // and the island is theirs in the game window's list.
        let store = swrc_profiles::Store::load(&profiles);
        assert_eq!(store.get(&eden).map(|p| p.name.as_str()), Some("Paula"));
        assert_eq!(store.last, Some(eden));
        assert_eq!(store.visible().len(), 2, "Player stays");
        let slots = games::Slots::load(&out);
        let slot = slots.get(&slots.current).unwrap();
        assert!(slot.players.contains(&swrc_profiles::hex(&eden)), "{:?}", slot.players);
        assert_eq!(done.residents.names, ["Paula"]);
        assert!(done.summary(&out).contains("choose \"Paula\" at \"Who's playing?\""), "{}", done.summary(&out));
        // Imported again: no second profile.
        let (r, _) = adopt_residents(&profiles, &swrc_formats::acnh::residents(&at));
        assert_eq!((r.names.len(), swrc_profiles::Store::load(&profiles).visible().len()), (1, 2));
    }

    #[test]
    fn residents_beyond_eight_profiles_are_named() {
        let d = dir("residents_full");
        let profiles = d.join("profiles.json");
        let mut store = swrc_profiles::Store::default();
        store.ensure_count(swrc_profiles::MAX);
        store.save(&profiles).unwrap();
        let known = swrc_profiles::local_user_id(3);
        let found = [
            swrc_formats::acnh::Resident { account: known, name: "Three".into() },
            swrc_formats::acnh::Resident { account: [7; 16], name: "Newcomer".into() },
        ];
        let (r, ids) = adopt_residents(&profiles, &found);
        // An island made in Homeport: its residents are profiles already.
        assert_eq!(r.names, ["Player 3"]);
        assert_eq!(r.left_out, ["Newcomer"]);
        assert_eq!(ids, [swrc_profiles::hex(&known)]);
        assert_eq!(swrc_profiles::Store::load(&profiles).visible().len(), swrc_profiles::MAX);
        // Not an island (or unreadable): nothing changes.
        assert_eq!(adopt_residents(&d.join("none.json"), &[]), (Residents::default(), Vec::new()));
        assert!(!d.join("none.json").exists());
    }

    #[test]
    fn a_bare_folder_and_one_named_by_its_title() {
        let d = dir("bare");
        island(&d.join("Downloads/Compressed/01006F8002326000"));
        let f = one(&d.join("Downloads/Compressed/01006F8002326000"), &d);
        assert_eq!((f.title_id.as_deref(), f.files, f.from.as_str()), (Some(ACNH), 4, "a copied folder"));
        // Its parent: the same save.
        let f = one(&d.join("Downloads"), &d);
        assert_eq!(f.dir, d.join("Downloads/Compressed/01006F8002326000"));
        // No title id in the name: told by its files.
        island(&d.join("mine"));
        let f = one(&d.join("mine"), &d);
        assert_eq!(f.title_id, None);
        assert_eq!(other_game(&f, ACNH), None);
        assert!(other_game(&f, "0100000000010000").unwrap().contains("Animal Crossing"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn yuzu_family_layouts() {
        let d = dir("yuzu");
        let eden = d.join("eden");
        let user = eden.join("nand/user/save/0000000000000000/0123456789ABCDEF0123456789ABCDEF");
        island(&user.join("01006F8002326000"));
        put(&user.join("0100A3D008C5C000/main"), b"other game");
        put(&eden.join("nand/system/save/8000000000000010/su/avators/profiles.dat"), b"system");
        put(&eden.join("config/qt-config.ini"), b"[ui]");
        put(&eden.join("keys/prod.keys"), b"secret");
        let s = scan(&eden, &d).unwrap();
        let tids: Vec<_> = s.found.iter().map(|f| f.title_id.clone().unwrap()).collect();
        assert_eq!(s.found.len(), 2, "{:?}", s.found);
        assert!(tids.contains(&ACNH.to_owned()) && tids.contains(&"0100a3d008c5c000".to_owned()));
        assert!(s.found.iter().all(|f| f.from == "Eden"));
        let other = s.found.iter().find(|f| f.title_id.as_deref() != Some(ACNH)).unwrap();
        assert!(other_game(other, ACNH).is_some());
        // Citron, chosen at nand.
        island(&d.join("citron/nand/user/save/0000000000000000/00000000000000000000000000000000/01006F8002326000"));
        let f = one(&d.join("citron/nand"), &d);
        assert_eq!((f.from.as_str(), f.title_id.as_deref()), ("Citron", Some(ACNH)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ryujinx_by_extra_data_and_by_its_index() {
        let d = dir("ryu");
        let bis = d.join("Ryujinx/bis");
        let extra = |program: u64, kind: u8| {
            let mut v = vec![0u8; 0x40];
            v[..8].copy_from_slice(&program.to_le_bytes());
            v[32] = kind;
            v
        };
        // With ExtraData0: a device save (Animal Crossing's kind).
        island(&bis.join("user/save/0000000000000001/0"));
        put(&bis.join("user/save/0000000000000001/ExtraData0"), &extra(0x01006F8002326000, 3));
        // A system save: left out.
        put(&bis.join("user/save/0000000000000002/0/x"), b"sys");
        put(&bis.join("user/save/0000000000000002/ExtraData0"), &extra(0x0100000000001000, 0));
        // Without ExtraData0, only "1" written: told by imkvdb.arc.
        put(&bis.join("user/save/0000000000000003/1/main"), b"shield");
        let mut kv = b"IMKV".to_vec();
        kv.extend_from_slice(&0u32.to_le_bytes());
        kv.extend_from_slice(&1u32.to_le_bytes());
        kv.extend_from_slice(b"IMEN");
        kv.extend_from_slice(&0x40u32.to_le_bytes());
        kv.extend_from_slice(&0x40u32.to_le_bytes());
        kv.extend_from_slice(&extra(0x01008DB008C2C000, 1));
        let mut value = vec![0u8; 0x40];
        value[..8].copy_from_slice(&3u64.to_le_bytes());
        kv.extend_from_slice(&value);
        put(&bis.join("system/save/8000000000000000/0/imkvdb.arc"), &kv);
        assert_eq!(ryujinx_index(&kv), [(3, 0x01008DB008C2C000, 1)]);
        let s = scan(&d.join("Ryujinx"), &d).unwrap();
        assert_eq!(s.found.len(), 2, "{:?}", s.found);
        let acnh = s.found.iter().find(|f| f.title_id.as_deref() == Some(ACNH)).unwrap();
        assert_eq!((acnh.dir.clone(), acnh.from.as_str()), (bis.join("user/save/0000000000000001/0"), "Ryujinx"));
        let shield = s.found.iter().find(|f| f.title_id.as_deref() == Some("01008db008c2c000")).unwrap();
        assert_eq!(shield.dir, bis.join("user/save/0000000000000003/1"));
        assert!(s.skipped >= 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn switch_backups_folders_and_zips() {
        let d = dir("jksv");
        // Checkpoint: the title id is in the game's folder name.
        island(&d.join("switch/Checkpoint/saves/0x01006F8002326000 Animal Crossing/20261201-101010 Player"));
        let f = one(&d.join("switch/Checkpoint"), &d);
        assert_eq!((f.title_id.as_deref(), f.from.as_str()), (Some(ACNH), "Checkpoint (Switch backup)"));
        // JKSV: two backups of one game, both offered.
        let game = d.join("JKSV/Animal Crossing_ New Horizons");
        island(&game.join("Player - 2026.11.01 @ 10.00.00"));
        island(&game.join("Player - 2026.12.01 @ 10.00.00"));
        let s = scan(&d.join("JKSV"), &d).unwrap();
        assert_eq!(s.found.len(), 2);
        assert!(s.found.iter().all(|f| f.from.starts_with("JKSV")));
        // A .zip (as JKSV makes), stored and deflated files.
        let mut z = crate::report::Zip::default();
        z.add("main.dat", b"island");
        z.add("mainHeader.dat", b"h");
        z.add("Villager0/personal.dat", b"me");
        let zip = game.join("Player - 2026.12.02.zip");
        put(&zip, &z.finish());
        let mut s = scan(&zip, &d).unwrap();
        assert_eq!(s.found.len(), 1);
        assert_eq!((s.found[0].files, s.found[0].from.contains("JKSV")), (3, true));
        assert_eq!(std::fs::read(s.found[0].dir.join("Villager0/personal.dat")).unwrap(), b"me");
        let unpacked = s.unpacked.clone().unwrap();
        s.forget();
        assert!(!unpacked.exists());
        // In a folder of them: the zip's save is found too.
        let s = scan(&d.join("JKSV"), &d).unwrap();
        assert_eq!(s.found.len(), 3, "{:?}", s.found);
        // Deflated.
        let deflated = {
            use std::io::Write;
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&[7u8; 5000]).unwrap();
            e.finish().unwrap()
        };
        let mut zipped = crate::report::Zip::default();
        zipped.add_raw("save/main", &deflated, 5000, crate::report::crc32(&[7u8; 5000]));
        put(&d.join("deflated.zip"), &zipped.finish());
        let f = one(&d.join("deflated.zip"), &d);
        assert_eq!(std::fs::read(f.dir.join("main")).unwrap(), vec![7u8; 5000]);
        // A name leading outside is refused.
        let mut evil = crate::report::Zip::default();
        evil.add("../escape.txt", b"x");
        put(&d.join("evil.zip"), &evil.finish());
        assert!(scan(&d.join("evil.zip"), &d).unwrap_err().contains("outside"));
        assert!(!d.join("escape.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_and_unrelated_folders_say_so() {
        let d = dir("empty");
        std::fs::create_dir_all(d.join("nothing")).unwrap();
        assert!(scan(&d.join("nothing"), &d).unwrap_err().contains("empty"));
        put(&d.join("notes/readme.log"), b"x");
        put(&d.join("notes/keys/prod.keys"), b"x");
        assert!(scan(&d.join("notes"), &d).unwrap_err().contains("No save files"));
        assert!(scan(&d.join("missing"), &d).unwrap_err().contains("Nothing is at"));
        put(&d.join("one.dat"), b"x");
        assert!(scan(&d.join("one.dat"), &d).is_err());
        // A Homeport game folder: only its saves count.
        let out = game(&d, ACNH);
        std::fs::create_dir_all(out.join("exefs")).unwrap();
        island(&out.join("save/01006f8002326000/device"));
        let f = one(&out, &d);
        assert_eq!((f.dir.clone(), f.title_id.as_deref()), (out.join("save/01006f8002326000/device"), Some(ACNH)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hand_placed_saves_are_repaired_without_losing_a_file() {
        // As a player did: their save copied over save/ and saves/.
        let d = dir("repair");
        let out = game(&d, ACNH);
        island(&out.join("save"));
        island(&out.join("saves"));
        put(&out.join("save/01006f8002326000/main.dat"), b"one level too high");
        let lost = out.join("saves/7/01006f8002326000/device");
        put(&lost.join("main.dat"), b"lost slot");
        std::fs::create_dir_all(out.join("saves.json")).unwrap();
        let r = repair(&out).unwrap();
        assert!(r.list_rebuilt && r.relisted == 1, "{r:?}");
        let b = r.backup.clone().unwrap();
        assert_eq!(std::fs::read(b.join("save/main.dat")).unwrap(), b"island");
        assert_eq!(std::fs::read(b.join("saves/main.dat")).unwrap(), b"island");
        assert_eq!(std::fs::read(b.join("saves/Villager0/personal.dat")).unwrap(), b"me");
        assert_eq!(std::fs::read(b.join("save/01006f8002326000/main.dat")).unwrap(), b"one level too high");
        assert!(b.join("saves.json").is_dir());
        assert!(!out.join("save/main.dat").exists() && !out.join("saves/main.dat").exists());
        let slots = games::Slots::load(&out);
        assert!(slots.slots.iter().any(|s| s.dir == "saves/7"), "{slots:?}");
        assert_eq!(std::fs::read(lost.join("main.dat")).unwrap(), b"lost slot");
        // Shown with the other backups.
        assert!(games::backups(&out).iter().any(|x| x.dir == b));
        // Nothing more the second time.
        assert!(!repair(&out).unwrap().any());
        // And importing the set-aside files works.
        let f = one(&b.join("save"), &d);
        let done = import(&out, ACNH, &f, |_| "x".into()).unwrap();
        assert_eq!(done.files, 5);
        assert_eq!(std::fs::read(out.join("save/01006f8002326000/device/main.dat")).unwrap(), b"island");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn importing_a_hand_placed_save_finds_it_where_repair_put_it() {
        let d = dir("moved");
        let out = game(&d, ACNH);
        island(&out.join("save"));
        put(&out.join("save/01006f8002326000/device/main.dat"), b"old");
        // The player chose the game's own save/ folder.
        let f = Found { dir: out.join("save"), title_id: None, from: "a copied folder".into(), files: 4, bytes: 10, newest: 0 };
        let done = import(&out, ACNH, &f, |_| "x".into()).unwrap();
        assert_eq!(std::fs::read(out.join("save/01006f8002326000/device/main.dat")).unwrap(), b"island");
        let text = done.summary(&out);
        assert!(text.starts_with("Imported 4 save file(s)") && text.contains("save_backups") && text.ends_with("Press Play to continue."), "{text}");
        assert!(done.backup.is_some() && done.repaired.backup.is_some());
        // The old save is in the import backup.
        let old = done.backup.unwrap().join("01006f8002326000/device/main.dat");
        assert_eq!(std::fs::read(old).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn user_saves_go_to_the_profile_device_saves_to_device() {
        let d = dir("kinds");
        let out = game(&d, "01008DB008C2C000");
        put(&d.join("src/main"), b"shield");
        let f = one(&d.join("src"), &d);
        let user = "0123456789abcdef0123456789abcdef";
        import(&out, "01008DB008C2C000", &f, |_| user.into()).unwrap();
        assert_eq!(std::fs::read(out.join(format!("save/01008db008c2c000/user_{user}/main"))).unwrap(), b"shield");
        let out2 = d.join("acnh");
        put(&out2.join("meta.json"), br#"{"title_id": "01006F8002326000"}"#);
        island(&d.join("isl"));
        let f = one(&d.join("isl"), &d);
        import(&out2, ACNH, &f, |_| user.into()).unwrap();
        assert!(out2.join("save/01006f8002326000/device/Villager0/personal.dat").is_file());
        let _ = std::fs::remove_dir_all(&d);
    }
}
