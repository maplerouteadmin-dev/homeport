//! A game's mods: drop-in folders that replace or add game files.
//!
//! Each mod is a folder in `<game folder>/mods/` (kept when the game is
//! prepared again), laid out as the mods people download are: a `romfs`
//! folder (`<mod>/romfs/...`), Atmosphère's `atmosphere/contents/<title
//! id>/romfs/...`, either of them one or two folders down (as a zip often
//! unpacks). Which are on, and their order (later ones win when two change
//! the same file), is in `mods/mods.json`; a folder not listed there is on.
//! `swrc run --mod <romfs folder>` lays them over the game's RomFS.
//!
//! A mod may hold code patches too (60 fps patches and the like): IPS or
//! pchtxt files in `<mod>/exefs/`, in Atmosphère's
//! `atmosphere/exefs_patches/<name>/`, or loose in the mod's folder. Those
//! change the game's code, so they are applied when the game is prepared
//! (`swrc recomp --patches`), not when it starts; recomp_report.json keeps
//! which ones (with their hashes) a build was made with, and the page says
//! when the ones on now differ.

use std::path::{Path, PathBuf};

pub const FILE: &str = "mods.json";

#[derive(Clone, Debug, PartialEq)]
pub struct Mod {
    pub name: String,
    pub on: bool,
    /// The folder laid out like the RomFS; None: the mod has none (only
    /// code patches, say), so it changes nothing here.
    pub romfs: Option<PathBuf>,
    /// Folders of code patches to pass to `swrc recomp --patches` (empty:
    /// none).
    pub patch_dirs: Vec<PathBuf>,
    /// The code patch files read from them: (file name, SHA-256), or why
    /// they can't be read (then they aren't used).
    pub patches: Result<Vec<(String, String)>, String>,
}

impl Mod {
    fn at(dir: &Path, name: String, on: bool, tid: Option<&str>) -> Mod {
        let m = dir.join(&name);
        let patch_dirs = patch_dirs_of(&m);
        let patches = read_patches(&patch_dirs);
        Mod { romfs: romfs_of(&m, tid), patch_dirs, patches, name, on }
    }

    /// Whether it has code patches Homeport can use.
    pub fn has_code(&self) -> bool {
        self.patches.as_ref().is_ok_and(|p| !p.is_empty())
    }
}

fn is_patch(p: &Path) -> bool {
    p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ips") || x.eq_ignore_ascii_case("pchtxt"))
}

fn has_patches(d: &Path) -> bool {
    std::fs::read_dir(d).into_iter().flatten().flatten().any(|e| is_patch(&e.path()))
}

/// A folder's child of this name, in any case.
fn child(d: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(d)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name) && e.path().is_dir())
        .map(|e| e.path())
}

/// The folders of a mod that hold code patches, each as `swrc recomp
/// --patches` takes it (it reads the folder and its `exefs` child):
/// `<mod>` itself (loose files or `<mod>/exefs/`), each
/// `atmosphere/exefs_patches/<name>/` (or `exefs_patches/<name>/`), either
/// of them one or two folders down (as a zip often unpacks).
pub fn patch_dirs_of(m: &Path) -> Vec<PathBuf> {
    fn find(m: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        if has_patches(m) || child(m, "exefs").is_some_and(|e| has_patches(&e)) {
            out.push(m.to_path_buf());
        }
        let sets = child(m, "atmosphere").and_then(|a| child(&a, "exefs_patches")).or_else(|| child(m, "exefs_patches"));
        if let Some(sets) = sets {
            let mut dirs: Vec<PathBuf> = std::fs::read_dir(&sets).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir() && has_patches(p)).collect();
            dirs.sort();
            out.extend(dirs);
        }
        if out.is_empty() && depth < 2 {
            let dirs: Vec<PathBuf> = std::fs::read_dir(m).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            if let [only] = &dirs[..]
                && !only.file_name().is_some_and(|n| n.eq_ignore_ascii_case("romfs"))
            {
                find(only, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    find(m, 0, &mut out);
    out
}

/// The code patch files in these folders, as `swrc recomp` reads them.
fn read_patches(dirs: &[PathBuf]) -> Result<Vec<(String, String)>, String> {
    if dirs.is_empty() {
        return Ok(Vec::new());
    }
    let patches = swrc_recomp::patch::read_dirs(dirs).map_err(|e| e.to_string())?;
    Ok(patches.into_iter().map(|p| (file_name(&p.file.to_string_lossy()), p.sha256)).collect())
}

/// A path's file name, lower case (for comparing with a report's paths).
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase()
}

pub fn dir(game: &Path) -> PathBuf {
    game.join("mods")
}

/// A mod's folder laid out like the RomFS.
pub fn romfs_of(m: &Path, title_id: Option<&str>) -> Option<PathBuf> {
    fn find(m: &Path, tid: Option<&str>, depth: u32) -> Option<PathBuf> {
        if m.file_name().is_some_and(|n| n.eq_ignore_ascii_case("romfs")) && m.is_dir() {
            return Some(m.to_path_buf());
        }
        let sub = |name: &str| {
            std::fs::read_dir(m)
                .ok()?
                .flatten()
                .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name) && e.path().is_dir())
                .map(|e| e.path())
        };
        if let Some(r) = sub("romfs") {
            return Some(r);
        }
        // atmosphere/contents/<title id>/romfs (or contents/... alone):
        // this game's title id, else the only one there.
        let contents = sub("atmosphere").and_then(|a| {
            std::fs::read_dir(&a).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("contents")).map(|e| e.path())
        });
        if let Some(c) = contents.or_else(|| sub("contents")) {
            let ids: Vec<PathBuf> = std::fs::read_dir(&c)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.join("romfs").is_dir())
                .collect();
            let mine = tid.and_then(|t| ids.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(t))));
            if let Some(p) = mine.or(if ids.len() == 1 { ids.first() } else { None }) {
                return Some(p.join("romfs"));
            }
        }
        // Unpacked into a folder of its own: look one folder down.
        if depth < 2 {
            let dirs: Vec<PathBuf> = std::fs::read_dir(m).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            if let [only] = &dirs[..] {
                return find(only, tid, depth + 1);
            }
        }
        None
    }
    find(m, title_id, 0)
}

/// The game's mods, in order.
pub fn list(game: &Path) -> Vec<Mod> {
    let dir = dir(game);
    // A mods folder that is a link to somewhere else isn't used (Remove
    // would delete in the folder it points to).
    if is_link(&dir) {
        return Vec::new();
    }
    let tid = crate::games::title_id(game);
    let saved: Vec<(String, bool)> = std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("mods")?.as_array().map(|a| {
                a.iter()
                    .filter_map(|m| Some((m.get("name")?.as_str()?.to_owned(), m.get("on").and_then(|o| o.as_bool()).unwrap_or(true))))
                    .collect()
            })
        })
        .unwrap_or_default();
    let mut here: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        // Mods still being copied in (STAGING) and other hidden folders.
        .filter(|n| !n.starts_with('.'))
        .collect();
    here.sort_by_key(|n| n.to_lowercase());
    let mut out = Vec::new();
    for (name, on) in &saved {
        if here.contains(name) && !out.iter().any(|m: &Mod| m.name == *name) {
            out.push(Mod::at(&dir, name.clone(), *on, tid.as_deref()));
        }
    }
    for name in here {
        if !out.iter().any(|m| m.name == name) {
            out.push(Mod::at(&dir, name, true, tid.as_deref()));
        }
    }
    out
}

/// One writer of mods.json at a time (the page, and a copy finishing on the
/// side).
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Prefix of the folder a mod is copied into before it is renamed into
/// place (not listed, so a half-copied mod is never used or removed).
const STAGING: &str = ".adding-";

/// Whether `p` is a symbolic link or (Windows) a junction or other reparse
/// point.
fn is_link(p: &Path) -> bool {
    let Ok(m) = std::fs::symlink_metadata(p) else { return false };
    if m.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// The real `<game>/mods` folder (made if missing), refused when it is a
/// link: everything written or deleted must be in it.
fn real_dir(game: &Path) -> Result<PathBuf, String> {
    let dir = dir(game);
    if is_link(&dir) {
        return Err(format!("{} is a link to another folder, so Homeport doesn't change anything in it.", dir.display()));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not make {}: {e}", dir.display()))?;
    std::fs::canonicalize(&dir).map_err(|e| format!("Could not open {}: {e}", dir.display()))
}

/// Why the game's mods folder isn't used, if it isn't (it is a link).
pub fn refused(game: &Path) -> Option<String> {
    let dir = dir(game);
    is_link(&dir).then(|| format!("{} is a link to another folder, so Homeport doesn't use or change it.", dir.display()))
}

/// Whether `p` (made real) is in `root` (real), and isn't `root` itself.
fn inside(root: &Path, p: &Path) -> bool {
    std::fs::canonicalize(p).is_ok_and(|p| p != root && p.starts_with(root))
}

fn write_json(dir: &Path, mods: &[Mod]) -> Result<(), String> {
    let v = serde_json::json!({ "mods": mods.iter().map(|m| serde_json::json!({ "name": m.name, "on": m.on })).collect::<Vec<_>>() });
    // A whole file or the old one, never half of one.
    let tmp = dir.join(format!(".{FILE}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Keeps which mods are on and their order.
pub fn store(game: &Path, mods: &[Mod]) -> Result<(), String> {
    let dir = real_dir(game)?;
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    write_json(&dir, mods)
}

/// Reads the mods, changes them and keeps them, with no other write in
/// between.
fn update(game: &Path, change: impl FnOnce(&mut Vec<Mod>)) -> Result<(), String> {
    let dir = real_dir(game)?;
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut mods = list(game);
    change(&mut mods);
    write_json(&dir, &mods)
}

/// `swrc run` arguments for the mods that are on (none when there are none).
pub fn run_args(game: &Path) -> Vec<std::ffi::OsString> {
    if !dir(game).is_dir() {
        return Vec::new();
    }
    list(game).into_iter().filter(|m| m.on).filter_map(|m| m.romfs).flat_map(|r| ["--mod".into(), r.into_os_string()]).collect()
}

/// `swrc recomp` arguments for the code patches of the mods that are on.
pub fn recomp_args(game: &Path) -> Vec<std::ffi::OsString> {
    if !dir(game).is_dir() {
        return Vec::new();
    }
    list(game)
        .into_iter()
        .filter(|m| m.on && m.has_code())
        .flat_map(|m| m.patch_dirs)
        .flat_map(|d| ["--patches".into(), d.into_os_string()])
        .collect()
}

/// The code patches a prepared game was built with, against the ones on now.
#[derive(Clone, Debug, PartialEq)]
pub enum CodeState {
    /// The same ones (maybe none). Those whose build ID matched none of the
    /// game's code, by file name: they change nothing. Those left out
    /// although they matched: (file name, why).
    Current { unmatched: Vec<String>, left_out: Vec<(String, String)> },
    /// Different: Prepare again to apply them.
    Changed,
}

/// What recomp_report.json says a build was given (`code_patches`), the
/// main program's and every other program's (programs/<n>/recomp).
fn built(game: &Path) -> Vec<swrc_recomp::patch::GivenPatch> {
    let mut reports = vec![game.join("recomp").join("recomp_report.json")];
    if let Ok(rd) = std::fs::read_dir(game.join("programs")) {
        let mut more: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("recomp").join("recomp_report.json")).filter(|p| p.is_file()).collect();
        more.sort();
        reports.extend(more);
    }
    let mut out: Vec<swrc_recomp::patch::GivenPatch> = Vec::new();
    for (i, r) in reports.iter().enumerate() {
        let given = cached_report(r);
        if i == 0 {
            out = given;
        } else {
            // A patch for one of the other programs is applied there.
            for g in given.into_iter().filter(|g| g.applied) {
                for o in out.iter_mut().filter(|o| o.sha256 == g.sha256) {
                    o.applied = true;
                }
            }
        }
    }
    out
}

/// A report's `code_patches`, read again only when the file changes (a big
/// game's report is megabytes, and the page asks every frame).
fn cached_report(path: &Path) -> Vec<swrc_recomp::patch::GivenPatch> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Seen = HashMap<PathBuf, (Option<std::time::SystemTime>, u64, Vec<swrc_recomp::patch::GivenPatch>)>;
    static CACHE: Mutex<Option<Seen>> = Mutex::new(None);
    let meta = std::fs::metadata(path).ok();
    let stamp = (meta.as_ref().and_then(|m| m.modified().ok()), meta.as_ref().map_or(0, |m| m.len()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some((t, n, v)) = cache.get(path)
        && (*t, *n) == stamp
    {
        return v.clone();
    }
    let v: Vec<swrc_recomp::patch::GivenPatch> = std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|mut v| v.get_mut("code_patches").map(serde_json::Value::take))
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    cache.insert(path.to_path_buf(), (stamp.0, stamp.1, v.clone()));
    v
}

/// Whether the code patches on now are the ones the game was prepared with.
pub fn code_state(game: &Path, mods: &[Mod]) -> CodeState {
    let mut want: Vec<(String, String)> = mods.iter().filter(|m| m.on).filter_map(|m| m.patches.as_ref().ok()).flatten().cloned().collect();
    let given = built(game);
    let mut have: Vec<(String, String)> = given.iter().map(|g| (file_name(&g.file), g.sha256.clone())).collect();
    want.sort();
    have.sort();
    if want != have {
        return CodeState::Changed;
    }
    let mut unmatched: Vec<String> = given.iter().filter(|g| !g.applied && g.left_out.is_none()).map(|g| file_name(&g.file)).collect();
    unmatched.dedup();
    let left_out = given.iter().filter_map(|g| Some((file_name(&g.file), g.left_out.clone()?))).collect();
    CodeState::Current { unmatched, left_out }
}

/// Said after "Prepare again" when the game kept its compiled code from the
/// last Prepare (0.4.5 on): only the code a patch changes is compiled
/// again. Empty otherwise (an older Prepare, build files removed).
pub fn quick_note(game: &Path) -> &'static str {
    if swrc_recomp::incremental::looks_reusable(&game.join("recomp")) {
        " That's quick: only the code the patches change is compiled again (minutes, not a full Prepare's hours)."
    } else {
        ""
    }
}

/// Copies a folder's files and folders (not links: a link to a folder could
/// lead anywhere, even into the copy).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(to)?;
    let mut n = 0;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let p = e.path();
        if is_link(&p) {
            continue;
        }
        let t = e.file_type()?;
        if t.is_dir() {
            n += copy_tree(&p, &to.join(e.file_name()))?;
        } else if t.is_file() {
            std::fs::copy(&p, to.join(e.file_name()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Copies the mod folder `from` into the game's mods (a bare `romfs`
/// folder becomes `<its parent's name>/romfs`). Returns the mod's name.
/// It is copied into a hidden folder first and renamed into place when
/// complete, so a half-copied mod is never listed, used or removed.
pub fn add(game: &Path, from: &Path) -> Result<String, String> {
    let tid = crate::games::title_id(game);
    let bare = from.file_name().is_some_and(|n| n.eq_ignore_ascii_case("romfs"));
    let named = if bare { from.parent().unwrap_or(from) } else { from };
    let base = named.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Mod".into());
    if !bare && romfs_of(from, tid.as_deref()).is_none() && patch_dirs_of(from).is_empty() {
        return Err(format!(
            "{base} has no romfs folder (as in {base}\\romfs\\... or atmosphere\\contents\\<title id>\\romfs\\...) and no code patches (.ips or .pchtxt files, as in {base}\\exefs\\... or atmosphere\\exefs_patches\\...), so it can't change the game."
        ));
    }
    let dir = real_dir(game)?;
    let src = std::fs::canonicalize(from).map_err(|e| format!("Could not open {}: {e}", from.display()))?;
    if src.starts_with(&dir) {
        return Err("That folder is already in the game's mods.".into());
    }
    // The game's own folder (or one holding it): copying it would copy the
    // copy into itself.
    if dir.starts_with(&src) {
        return Err(format!("{} holds the game's mods folder: choose the mod's own folder.", from.display()));
    }
    let mut name = base.clone();
    let mut i = 2;
    while dir.join(&name).exists() {
        name = format!("{base} ({i})");
        i += 1;
    }
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let staging = dir.join(format!("{STAGING}{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&staging);
    let to = if bare { staging.join("romfs") } else { staging.clone() };
    if let Err(e) = copy_tree(&src, &to) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Could not copy {}: {e}", from.display()));
    }
    // Another mod of that name may have come meanwhile.
    while dir.join(&name).exists() {
        name = format!("{base} ({i})");
        i += 1;
    }
    if let Err(e) = std::fs::rename(&staging, dir.join(&name)) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("Could not put {name} in the game's mods: {e}"));
    }
    // On, after the ones already there (so it wins over them).
    update(game, |mods| {
        if let Some(i) = mods.iter().position(|m| m.name == name) {
            let m = mods.remove(i);
            mods.push(Mod { on: true, ..m });
        }
    })?;
    Ok(name)
}

/// Deletes a mod's folder.
pub fn remove(game: &Path, name: &str) -> Result<(), String> {
    let lexical = dir(game).join(name);
    if name.is_empty() || name.contains(['/', '\\']) || name == ".." || name.starts_with('.') || !lexical.is_dir() {
        return Err(format!("{name} isn't one of the game's mods."));
    }
    let dir = real_dir(game)?;
    let p = dir.join(name);
    if is_link(&p) {
        // A link put there by hand: only the link goes, not what it points to.
        std::fs::remove_dir(&p).or_else(|_| std::fs::remove_file(&p)).map_err(|e| format!("Could not remove {name}: {e}"))?;
    } else {
        if !inside(&dir, &p) {
            return Err(format!("{name} isn't one of the game's mods."));
        }
        std::fs::remove_dir_all(&p).map_err(|e| format!("Could not remove {name}: {e}"))?;
    }
    update(game, |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-mods-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    /// "Prepare again" says it's quick only when the last Prepare kept
    /// its compiled code.
    #[test]
    fn prepare_again_is_quick_with_kept_objects() {
        let g = scratch("quick");
        assert_eq!(quick_note(&g), "");
        let r = g.join("recomp");
        std::fs::create_dir_all(&r).unwrap();
        std::fs::write(r.join("swrc_funcs_0.obj"), b"object").unwrap();
        let m = swrc_recomp::incremental::Manifest::load(&r);
        m.record(&r, "swrc_funcs_0.obj", &"a".repeat(32));
        m.compact(&r).unwrap();
        assert!(quick_note(&g).contains("quick"));
        let _ = std::fs::remove_dir_all(&g);
    }

    #[test]
    fn finds_each_layout() {
        let d = scratch("layouts");
        touch(&d.join("plain/romfs/ui/a.bin"));
        assert_eq!(romfs_of(&d.join("plain"), None), Some(d.join("plain/romfs")));
        touch(&d.join("atmo/atmosphere/contents/0100abcdef000000/romfs/ui/a.bin"));
        assert_eq!(romfs_of(&d.join("atmo"), None), Some(d.join("atmo/atmosphere/contents/0100abcdef000000/romfs")));
        // Two games' folders: this game's.
        touch(&d.join("two/atmosphere/contents/0100000000000001/romfs/a"));
        touch(&d.join("two/atmosphere/contents/0100000000000002/romfs/a"));
        assert_eq!(romfs_of(&d.join("two"), Some("0100000000000002")), Some(d.join("two/atmosphere/contents/0100000000000002/romfs")));
        assert_eq!(romfs_of(&d.join("two"), None), None);
        // Unpacked into a folder of its own.
        touch(&d.join("zip/Xbox Buttons v2/romfs/a"));
        touch(&d.join("zip/readme.txt"));
        assert_eq!(romfs_of(&d.join("zip"), None), Some(d.join("zip/Xbox Buttons v2/romfs")));
        // A bare romfs folder.
        assert_eq!(romfs_of(&d.join("plain/romfs"), None), Some(d.join("plain/romfs")));
        // Code patches only.
        touch(&d.join("code/exefs/main.pchtxt"));
        assert_eq!(romfs_of(&d.join("code"), None), None);
    }

    #[test]
    fn mods_on_off_and_order() {
        let g = scratch("game");
        assert!(run_args(&g).is_empty());
        let src = scratch("src");
        touch(&src.join("Buttons/romfs/ui/a.bin"));
        touch(&src.join("Textures/romfs/tex/b.bin"));
        touch(&src.join("Loose/romfs/c.bin"));
        assert_eq!(add(&g, &src.join("Buttons")).unwrap(), "Buttons");
        assert_eq!(add(&g, &src.join("Textures")).unwrap(), "Textures");
        // A bare romfs folder takes its parent's name.
        assert_eq!(add(&g, &src.join("Loose/romfs")).unwrap(), "Loose");
        assert_eq!(add(&g, &src.join("Buttons")).unwrap(), "Buttons (2)");
        assert!(g.join("mods/Loose/romfs/c.bin").is_file());
        let mut mods = list(&g);
        assert_eq!(mods.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Buttons", "Textures", "Loose", "Buttons (2)"]);
        // A mod turned off isn't passed; the order is kept.
        mods[1].on = false;
        mods.swap(0, 2);
        store(&g, &mods).unwrap();
        let args: Vec<String> = run_args(&g).into_iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
        let gs = g.to_string_lossy().replace('\\', "/");
        assert_eq!(
            args,
            [
                "--mod".to_string(),
                format!("{gs}/mods/Loose/romfs"),
                "--mod".into(),
                format!("{gs}/mods/Buttons/romfs"),
                "--mod".into(),
                format!("{gs}/mods/Buttons (2)/romfs"),
            ]
        );
        // A folder dropped in by hand is on.
        touch(&g.join("mods/Dropped/romfs/d.bin"));
        assert!(list(&g).iter().any(|m| m.name == "Dropped" && m.on));
        remove(&g, "Textures").unwrap();
        assert!(!g.join("mods/Textures").exists());
        assert!(remove(&g, "..").is_err());
        // Not a mod: no romfs anywhere.
        touch(&src.join("Nothing/readme.txt"));
        assert!(add(&g, &src.join("Nothing")).is_err());
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&src);
    }

    const BID: &str = "00112233445566778899AABBCCDDEEFF";
    fn write(p: &Path, b: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    }
    fn pchtxt(p: &Path) {
        write(p, format!("@nsobid-{BID}\n@enabled\n100 00\n").as_bytes());
    }

    #[test]
    fn finds_code_patches_in_each_layout() {
        let d = scratch("code-layouts");
        pchtxt(&d.join("yuzu/exefs/60fps.pchtxt"));
        assert_eq!(patch_dirs_of(&d.join("yuzu")), [d.join("yuzu")]);
        write(&d.join(format!("atmo/atmosphere/exefs_patches/60fps/{BID}.ips")), b"PATCHEOF");
        write(&d.join(format!("atmo/atmosphere/exefs_patches/nodof/{BID}.ips")), b"PATCHEOF");
        assert_eq!(
            patch_dirs_of(&d.join("atmo")),
            [d.join("atmo/atmosphere/exefs_patches/60fps"), d.join("atmo/atmosphere/exefs_patches/nodof")]
        );
        pchtxt(&d.join("loose/main.pchtxt"));
        assert_eq!(patch_dirs_of(&d.join("loose")), [d.join("loose")]);
        // Unpacked into a folder of its own.
        pchtxt(&d.join("zip/60 FPS v1.2/exefs/main.pchtxt"));
        assert_eq!(patch_dirs_of(&d.join("zip")), [d.join("zip/60 FPS v1.2")]);
        // Files only, and a replaced ExeFS (no patches): none.
        touch(&d.join("files/romfs/a.bin"));
        touch(&d.join("files/exefs/main"));
        assert!(patch_dirs_of(&d.join("files")).is_empty());
        // Both: files and code.
        touch(&d.join("both/romfs/a.bin"));
        pchtxt(&d.join("both/exefs/x.pchtxt"));
        let g = scratch("code-game");
        for m in ["yuzu", "atmo", "files", "both"] {
            add(&g, &d.join(m)).unwrap();
        }
        let mods = list(&g);
        let by = |n: &str| mods.iter().find(|m| m.name == n).unwrap().clone();
        assert!(by("yuzu").has_code() && by("yuzu").romfs.is_none());
        assert_eq!(by("atmo").patches.as_ref().unwrap().len(), 2);
        assert!(!by("files").has_code() && by("files").romfs.is_some());
        assert!(by("both").has_code() && by("both").romfs.is_some());
        // A patch that can't be read: shown, and not used.
        write(&d.join("bad/exefs/broken.pchtxt"), b"no build id here\n");
        add(&g, &d.join("bad")).unwrap();
        let bad = list(&g).into_iter().find(|m| m.name == "bad").unwrap();
        assert!(bad.patches.is_err() && !bad.has_code());
        let args: Vec<String> = recomp_args(&g).into_iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
        let gs = g.to_string_lossy().replace('\\', "/");
        assert_eq!(
            args,
            [
                "--patches".to_string(),
                format!("{gs}/mods/yuzu"),
                "--patches".into(),
                format!("{gs}/mods/atmo/atmosphere/exefs_patches/60fps"),
                "--patches".into(),
                format!("{gs}/mods/atmo/atmosphere/exefs_patches/nodof"),
                "--patches".into(),
                format!("{gs}/mods/both"),
            ]
        );
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn says_when_code_patches_need_prepare_again() {
        let g = scratch("code-state");
        let src = scratch("code-src");
        let report = g.join("recomp/recomp_report.json");
        write(&report, b"{\"functions\": 1}");
        // No code patches, none built: nothing to say.
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec![], left_out: vec![] });
        // A files-only mod changes nothing here.
        touch(&src.join("Files/romfs/a.bin"));
        add(&g, &src.join("Files")).unwrap();
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec![], left_out: vec![] });
        // A code patch turned on: Prepare again.
        pchtxt(&src.join("Fps/exefs/60fps.pchtxt"));
        add(&g, &src.join("Fps")).unwrap();
        assert_eq!(code_state(&g, &list(&g)), CodeState::Changed);
        // Prepared with it (the recompiler's report, with its own full path).
        let hash = list(&g).into_iter().find(|m| m.name == "Fps").unwrap().patches.unwrap()[0].1.clone();
        let given = |applied: bool, sha: &str| {
            serde_json::json!({ "functions": 1, "code_patches": [{ "file": "D:\\Old place\\mods\\Fps\\exefs\\60fps.pchtxt", "sha256": sha, "build_id": BID.to_lowercase(), "applied": applied }] })
                .to_string()
        };
        write(&report, given(true, &hash).as_bytes());
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec![], left_out: vec![] });
        // For another version: says so.
        write(&report, given(false, &hash).as_bytes());
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec!["60fps.pchtxt".into()], left_out: vec![] });
        // Matched but left out (bytes outside the code): says why.
        let left = serde_json::json!({ "functions": 1, "code_patches": [{ "file": "x/60fps.pchtxt", "sha256": hash, "build_id": BID.to_lowercase(), "applied": false, "left_out": "it changes bytes outside" }] }).to_string();
        write(&report, format!("{left}   ").as_bytes());
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec![], left_out: vec![("60fps.pchtxt".into(), "it changes bytes outside".into())] });
        // Turned off again: Prepare again.
        let mut mods = list(&g);
        mods.iter_mut().find(|m| m.name == "Fps").unwrap().on = false;
        store(&g, &mods).unwrap();
        assert_eq!(code_state(&g, &list(&g)), CodeState::Changed);
        mods.iter_mut().find(|m| m.name == "Fps").unwrap().on = true;
        store(&g, &mods).unwrap();
        // The file edited since: Prepare again.
        write(&g.join("mods/Fps/exefs/60fps.pchtxt"), format!("@nsobid-{BID}\n@enabled\n104 00\n").as_bytes());
        assert_eq!(code_state(&g, &list(&g)), CodeState::Changed);
        // A patch for one of the other programs (Kingdom Hearts' games).
        let hash = list(&g).into_iter().find(|m| m.name == "Fps").unwrap().patches.unwrap()[0].1.clone();
        // (Longer than the last report: the page reads it again when it changes.)
        write(&report, format!("{}  ", given(false, &hash)).as_bytes());
        write(&g.join("programs/2/recomp/recomp_report.json"), given(true, &hash).as_bytes());
        assert_eq!(code_state(&g, &list(&g)), CodeState::Current { unmatched: vec![], left_out: vec![] });
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&src);
    }

    /// A junction (no special rights needed on Windows, unlike a symlink).
    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) {
        let o = std::process::Command::new("cmd").args(["/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output().unwrap();
        assert!(o.status.success(), "mklink /J {} {}: {}{}", link.display(), target.display(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn copies_are_staged_and_settings_kept() {
        let g = scratch("staged");
        let src = scratch("staged-src");
        touch(&src.join("A/romfs/a.bin"));
        touch(&src.join("B/romfs/b.bin"));
        add(&g, &src.join("A")).unwrap();
        // A copy still going on: not listed, so not used or removable.
        touch(&g.join("mods/.adding-1-0/romfs/half.bin"));
        assert_eq!(list(&g).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["A"]);
        assert!(remove(&g, ".adding-1-0").is_err());
        // A switched off before B's copy ends: still off after it.
        let mut mods = list(&g);
        mods[0].on = false;
        store(&g, &mods).unwrap();
        add(&g, &src.join("B")).unwrap();
        let mods = list(&g);
        assert_eq!(mods.iter().map(|m| (m.name.as_str(), m.on)).collect::<Vec<_>>(), [("A", false), ("B", true)]);
        // No staging or temporary file left by finished copies and writes.
        let left: Vec<String> = std::fs::read_dir(g.join("mods")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(left.iter().all(|n| !n.ends_with(".tmp")), "{left:?}");
        assert!(left.iter().filter(|n| n.starts_with(STAGING)).count() == 1, "{left:?}"); // only the hand-made one
        // Many writers at once: mods.json is always whole.
        let threads: Vec<_> = (0..4)
            .map(|i| {
                let g = g.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        update(&g, |m| m[0].on = i % 2 == 0).unwrap();
                    }
                })
            })
            .collect();
        for _ in 0..20 {
            let text = std::fs::read_to_string(g.join("mods").join(FILE)).unwrap();
            assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok(), "{text}");
        }
        threads.into_iter().for_each(|t| t.join().unwrap());
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&src);
    }

    #[test]
    fn refuses_a_folder_holding_the_game() {
        let parent = scratch("holder");
        let g = parent.join("Game");
        touch(&g.join("romfs/a.bin"));
        touch(&g.join("mods/Old/romfs/x.bin"));
        assert!(add(&g, &g).is_err());
        assert!(add(&g, &parent).is_err());
        assert!(add(&g, &g.join("mods/Old")).is_err());
        assert!(!g.join("mods/Game").exists() && !g.join("mods/swrc-mods-holder").exists());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[cfg(windows)]
    #[test]
    fn links_are_not_followed() {
        let g = scratch("linked");
        let elsewhere = scratch("linked-elsewhere");
        touch(&elsewhere.join("Precious/romfs/keep.bin"));
        // The mods folder is a junction to another folder: not used, not changed.
        junction(&g.join("mods"), &elsewhere);
        assert!(list(&g).is_empty() && run_args(&g).is_empty());
        assert!(refused(&g).is_some());
        assert!(remove(&g, "Precious").is_err());
        let src = scratch("linked-src");
        touch(&src.join("M/romfs/m.bin"));
        assert!(add(&g, &src.join("M")).is_err());
        assert!(store(&g, &[]).is_err());
        assert!(elsewhere.join("Precious/romfs/keep.bin").is_file() && !elsewhere.join("M").exists() && !elsewhere.join(FILE).exists());
        std::fs::remove_dir(g.join("mods")).unwrap();
        // A link inside a mod being copied: left out.
        junction(&src.join("M/romfs/outside"), &elsewhere);
        add(&g, &src.join("M")).unwrap();
        assert!(g.join("mods/M/romfs/m.bin").is_file() && !g.join("mods/M/romfs/outside").exists());
        // A mod that is itself a link: Remove takes the link only.
        junction(&g.join("mods/Linked"), &elsewhere.join("Precious"));
        remove(&g, "Linked").unwrap();
        assert!(!g.join("mods/Linked").exists() && elsewhere.join("Precious/romfs/keep.bin").is_file());
        std::fs::remove_dir(src.join("M/romfs/outside")).unwrap();
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&src);
        let _ = std::fs::remove_dir_all(&elsewhere);
    }
}
