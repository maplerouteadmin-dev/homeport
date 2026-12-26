//! Where games are kept, as Steam does it: a library folder on a drive the
//! player picks the first time (the one with most room is suggested), which
//! they can change later; and moving a prepared game to another drive.

use std::path::{Path, PathBuf};

/// A drive games could go on.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    /// "A:\" on Windows, a mount point elsewhere.
    pub root: PathBuf,
    /// Free and total bytes.
    pub free: u64,
    pub total: u64,
}

impl Drive {
    /// "A:\  447 GB free of 1.8 TB".
    pub fn label(&self) -> String {
        format!("{}   {} free of {}", self.root.display(), size_text(self.free), size_text(self.total))
    }

    /// The library folder Homeport makes on this drive.
    pub fn library(&self) -> PathBuf {
        self.root.join("Homeport Games")
    }
}

/// "447 GB", "1.8 TB", "620 MB".
pub fn size_text(b: u64) -> String {
    const GB: f64 = (1u64 << 30) as f64;
    let g = b as f64 / GB;
    if g >= 1024.0 {
        format!("{:.1} TB", g / 1024.0)
    } else if g >= 1.0 {
        format!("{g:.0} GB")
    } else {
        format!("{:.0} MB", b as f64 / (1u64 << 20) as f64)
    }
}

/// The drives games could go on, most free space first: fixed drives on
/// Windows (not network or removable), real file systems elsewhere.
pub fn drives() -> Vec<Drive> {
    let mut d = list_drives();
    d.sort_by_key(|x| std::cmp::Reverse(x.free));
    d
}

/// Free bytes on the drive holding `path` (or its nearest existing parent).
pub fn free_at(path: &Path) -> Option<u64> {
    let mut p = path;
    loop {
        if p.exists() {
            return free_space(p).map(|(free, _)| free);
        }
        p = p.parent()?;
    }
}

#[cfg(windows)]
mod win {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn GetLogicalDrives() -> u32;
        pub fn GetDriveTypeW(root: *const u16) -> u32;
        pub fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    pub const DRIVE_FIXED: u32 = 3;
    pub fn wide(s: &std::path::Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.as_os_str().encode_wide().chain([0]).collect()
    }
}

#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let w = win::wide(path);
    // SAFETY: a NUL-terminated path and three out-pointers to locals.
    let ok = unsafe { win::GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some((avail, total))
}

#[cfg(windows)]
fn list_drives() -> Vec<Drive> {
    // SAFETY: no arguments; a bit mask of drive letters.
    let mask = unsafe { win::GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| {
            let root = PathBuf::from(format!("{}:\\", (b'A' + i) as char));
            let w = win::wide(&root);
            // SAFETY: a NUL-terminated root path.
            if unsafe { win::GetDriveTypeW(w.as_ptr()) } != win::DRIVE_FIXED {
                return None;
            }
            let (free, total) = free_space(&root)?;
            Some(Drive { root, free, total })
        })
        .collect()
}

#[cfg(not(windows))]
fn df(args: &[&std::ffi::OsStr]) -> Vec<(PathBuf, u64, u64)> {
    let Ok(out) = std::process::Command::new("df").args(["-B1", "--output=target,avail,size"]).args(args).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split_whitespace().rev();
            let total = f.next()?.parse().ok()?;
            let free = f.next()?.parse().ok()?;
            let target: Vec<&str> = f.collect::<Vec<_>>().into_iter().rev().collect();
            Some((PathBuf::from(target.join(" ")), free, total))
        })
        .collect()
}

#[cfg(not(windows))]
pub fn free_space(path: &Path) -> Option<(u64, u64)> {
    df(&[path.as_os_str()]).into_iter().next().map(|(_, f, t)| (f, t))
}

#[cfg(not(windows))]
fn list_drives() -> Vec<Drive> {
    // The home folder's file system, and drives mounted for the user (a
    // Steam Deck's SD card is under /run/media).
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    let mut out: Vec<Drive> = Vec::new();
    for (root, free, total) in df(&[]) {
        let s = root.to_string_lossy();
        let user_mount = s.starts_with("/run/media/") || s.starts_with("/media/") || s.starts_with("/mnt/");
        if user_mount && total > (8u64 << 30) {
            out.push(Drive { root, free, total });
        }
    }
    if let Some((free, total)) = free_space(&home) {
        out.push(Drive { root: home, free, total });
    }
    out
}

/// Whether two paths are on the same drive (a move is then a rename).
fn same_drive(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        let letter = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_ascii_uppercase());
        letter(a) == letter(b)
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| {
            let mut p = p;
            loop {
                if let Ok(m) = std::fs::metadata(p) {
                    return Some(m.dev());
                }
                p = p.parent()?;
            }
        };
        dev(a).is_some() && dev(a) == dev(b)
    }
}

/// Total bytes of the files under `p`.
pub fn folder_size(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

const MARKERS: [&str; 2] = [crate::net::PLAYING, crate::net::RUNNING];

/// Moves the game folder `from` into the library `to_library`, as the
/// folder `name` there. On the same drive it is renamed; across drives
/// every file is copied (`progress(done, total)` in bytes), the copy
/// checked, and only then the original removed. Returns the new folder.
pub fn move_game(from: &Path, to_library: &Path, name: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    move_game_via(from, to_library, name, progress, same_drive(from, to_library))
}

/// Err while the game is copied, played (from Steam too) or being prepared.
/// On Linux nothing else stops the move: a running game went on saving into
/// the folder that was then deleted.
pub fn free_to_move(game: &Path) -> Result<(), String> {
    crate::net::not_copying(game)?;
    crate::net::settle(game);
    if crate::net::playing(game) {
        return Err("This game is being played or moved. Close it first, then move it. (Not open? Play it once and close it.)".into());
    }
    // (One stopped part way may move, to a drive with more room.)
    if crate::net::preparing(game) {
        return Err("This game is being prepared. Move it when that's done.".into());
    }
    Ok(())
}

/// As `move_game`; `rename` false copies as across drives (tests).
fn move_game_via(from: &Path, to_library: &Path, name: &str, progress: &mut dyn FnMut(u64, u64), rename: bool) -> Result<PathBuf, String> {
    free_to_move(from)?;
    let to = to_library.join(name);
    if to.exists() {
        return Err(format!("{} already exists: move or rename it first.", to.display()));
    }
    // Into a folder inside the game's own: it would copy itself until the
    // drive filled.
    let real = |p: &Path| {
        let mut p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let mut rest = Vec::new();
        while std::fs::canonicalize(&p).is_err() {
            match (p.file_name().map(|n| n.to_owned()), p.parent()) {
                (Some(n), Some(up)) => {
                    rest.push(n);
                    p = up.to_path_buf();
                }
                _ => break,
            }
        }
        let mut c = std::fs::canonicalize(&p).unwrap_or(p);
        c.extend(rest.into_iter().rev());
        c
    };
    if real(to_library).starts_with(real(from)) {
        return Err(format!("{} is inside the game's own folder: choose a library outside it.", to_library.display()));
    }
    std::fs::create_dir_all(to_library).map_err(|e| format!("could not make {}: {e}", to_library.display()))?;
    if rename && std::fs::rename(from, &to).is_ok() {
        return Ok(to);
    }
    // Without the markers, which aren't copied.
    let markers: u64 = MARKERS.iter().filter_map(|m| std::fs::metadata(from.join(m)).ok()).map(|m| m.len()).sum();
    let total = folder_size(from) - markers;
    if let Some(free) = free_at(to_library)
        && free < total + (1u64 << 30)
    {
        return Err(format!(
            "Not enough room: the game needs {} and {} has {} free.",
            size_text(total),
            to_library.display(),
            size_text(free)
        ));
    }
    // Save sync (Homeport's helper runs on its own) leaves the game alone
    // while it's copied, as while it's played: a save brought in after its
    // folder was copied would go with the old folder.
    crate::net::start_playing(from)?;
    let mut done = 0u64;
    let copied = copy_tree(from, &to, &mut done, total, progress);
    let check = copied.and_then(|_| {
        let now = folder_size(&to);
        if now == total {
            Ok(())
        } else {
            Err(format!("the copy has {} of {}", size_text(now), size_text(total)))
        }
    });
    if let Err(e) = check {
        // The original is untouched; the partial copy goes.
        crate::net::set_playing(from, false);
        let _ = std::fs::remove_dir_all(&to);
        return Err(format!("Moving stopped: {e}. The game is still in {}.", from.display()));
    }
    // The old folder is set aside whole first: if something has its files
    // open, nothing of it is deleted (deleting it in place could stop half
    // way, leaving Homeport's entry on a game with some of its saves gone).
    let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let aside = from.with_file_name(format!(".{name}.moved-away"));
    let _ = std::fs::remove_dir_all(&aside);
    // Windows doesn't rename a folder with a file open in it: the marker
    // stays, not held for this moment.
    crate::net::let_go(from);
    if let Err(e) = std::fs::rename(from, &aside) {
        crate::net::set_playing(from, false);
        let _ = std::fs::remove_dir_all(&to);
        return Err(format!(
            "Moving stopped: the old folder is in use ({e}). Close whatever has its files open (a game, a folder window) and try again. The game is still in {}.",
            from.display()
        ));
    }
    // What can't be removed now stays set aside (Homeport doesn't list it).
    let _ = std::fs::remove_dir_all(&aside);
    Ok(to)
}

fn copy_tree(from: &Path, to: &Path, done: &mut u64, total: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("could not make {}: {e}", to.display()))?;
    for e in std::fs::read_dir(from).map_err(|e| format!("could not read {}: {e}", from.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        // The markers belong to where the game is now (and are held locked).
        if MARKERS.iter().any(|m| e.file_name() == *m) {
            continue;
        }
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_tree(&src, &dst, done, total, progress)?;
        } else {
            *done += std::fs::copy(&src, &dst).map_err(|e| format!("could not copy {}: {e}", src.display()))?;
            // On the disk before the original goes (a power cut after the
            // move must not find short files).
            std::fs::OpenOptions::new()
                .write(true)
                .open(&dst)
                .and_then(|f| f.sync_all())
                .map_err(|e| format!("could not write {}: {e}", dst.display()))?;
            progress(*done, total);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_a_game_folder() {
        let base = std::env::temp_dir().join(format!("hp_lib_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("old").join("My Game");
        std::fs::create_dir_all(game.join("save")).unwrap();
        std::fs::write(game.join("meta.json"), b"{}").unwrap();
        std::fs::write(game.join("save").join("main"), vec![7u8; 5000]).unwrap();
        let mut last = (0, 0);
        let moved = move_game(&game, &base.join("new"), "My Game", &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(moved, base.join("new").join("My Game"));
        assert!(!game.exists());
        assert_eq!(std::fs::read(moved.join("save").join("main")).unwrap().len(), 5000);
        // Into a library that already has it: refused, nothing touched.
        std::fs::create_dir_all(&game).unwrap();
        assert!(move_game(&game, &base.join("new"), "My Game", &mut |_, _| {}).is_err());
        assert!(moved.join("meta.json").is_file());
        let _ = last;
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Across drives: copied, checked, the old folder gone; with a file of
    /// it held open (Windows), nothing deleted and the copy taken back.
    #[test]
    fn moves_a_game_across_drives() {
        let base = std::env::temp_dir().join(format!("hp_lib_x_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("old").join("My Game");
        std::fs::create_dir_all(game.join("save").join("x")).unwrap();
        std::fs::write(game.join("meta.json"), b"{}").unwrap();
        std::fs::write(game.join("save").join("x").join("main"), vec![7u8; 5000]).unwrap();
        let mut last = (0, 0);
        let moved = move_game_via(&game, &base.join("new"), "My Game", &mut |d, t| last = (d, t), false).unwrap();
        assert_eq!(last, (5002, 5002));
        assert!(!game.exists());
        assert_eq!(std::fs::read(moved.join("save").join("x").join("main")).unwrap().len(), 5000);
        assert!(!moved.join(".homeport_playing").exists(), "sync isn't held off the new folder");
        assert!(!base.join("old").join(".My Game.moved-away").exists());
        // Into a folder inside itself: refused before anything is copied.
        let e = move_game_via(&moved, &moved.join("save"), "My Game", &mut |_, _| {}, false).unwrap_err();
        assert!(e.contains("inside the game's own folder"), "{e}");
        assert!(!moved.join("save").join("My Game").exists());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let back = move_game_via(&moved, &base.join("old"), "My Game", &mut |_, _| {}, true).unwrap();
            // Held open (others may read, not delete): the folder can't be set aside.
            let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(back.join("save").join("x").join("main")).unwrap();
            let e = move_game_via(&back, &base.join("new"), "My Game", &mut |_, _| {}, false).unwrap_err();
            assert!(e.contains("in use"), "{e}");
            drop(held);
            assert_eq!(std::fs::read(back.join("save").join("x").join("main")).unwrap().len(), 5000);
            assert!(back.join("meta.json").is_file() && !back.join(".homeport_playing").exists());
            assert!(!base.join("new").join("My Game").exists(), "the copy is taken back");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Played, or being prepared: not moved, whichever way the move goes.
    #[test]
    fn a_game_in_use_stays_where_it_is() {
        use crate::net;
        let base = std::env::temp_dir().join(format!("hp_lib_used_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let game = base.join("old").join("My Game");
        std::fs::create_dir_all(game.join("save")).unwrap();
        std::fs::write(game.join("save").join("main"), b"mine").unwrap();
        let go = |rename| move_game_via(&game, &base.join("new"), "My Game", &mut |_, _| {}, rename);
        for rename in [true, false] {
            net::start_playing(&game).unwrap();
            assert!(go(rename).unwrap_err().contains("being played"));
            assert!(net::playing(&game));
            net::set_playing(&game, false);
            let marker = std::fs::File::create(game.join(crate::games::PREPARING)).unwrap();
            marker.try_lock().unwrap();
            assert!(go(rename).unwrap_err().contains("being prepared"));
            drop(marker);
            assert_eq!(std::fs::read(game.join("save").join("main")).unwrap(), b"mine");
            assert!(!base.join("new").join("My Game").exists());
        }
        // One that stopped part way moves (to a drive with room for it), and
        // so does one with a marker of a session that was cut off.
        std::fs::write(game.join(net::PLAYING), "own 5\n").unwrap();
        let moved = go(false).unwrap();
        assert!(moved.join(crate::games::PREPARING).exists() && !moved.join(net::PLAYING).exists());
        assert!(!game.exists() && !net::playing(&moved));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size_text(447 << 30), "447 GB");
        assert_eq!(size_text(1900u64 << 30), "1.9 TB");
        assert_eq!(size_text(600 << 20), "600 MB");
    }

    #[test]
    fn lists_some_drive() {
        let d = drives();
        assert!(!d.is_empty());
        assert!(d.windows(2).all(|w| w[0].free >= w[1].free));
    }
}
