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
fn free_space(path: &Path) -> Option<(u64, u64)> {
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
fn free_space(path: &Path) -> Option<(u64, u64)> {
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

/// Moves the game folder `from` into the library `to_library`, as the
/// folder `name` there. On the same drive it is renamed; across drives
/// every file is copied (`progress(done, total)` in bytes), the copy
/// checked, and only then the original removed. Returns the new folder.
pub fn move_game(from: &Path, to_library: &Path, name: &str, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let to = to_library.join(name);
    if to.exists() {
        return Err(format!("{} already exists: move or rename it first.", to.display()));
    }
    std::fs::create_dir_all(to_library).map_err(|e| format!("could not make {}: {e}", to_library.display()))?;
    if same_drive(from, to_library) && std::fs::rename(from, &to).is_ok() {
        return Ok(to);
    }
    let total = folder_size(from);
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
        let _ = std::fs::remove_dir_all(&to);
        return Err(format!("Moving stopped: {e}. The game is still in {}.", from.display()));
    }
    std::fs::remove_dir_all(from).map_err(|e| {
        format!(
            "The game was copied to {}, but the old folder could not be removed ({e}); delete {} yourself.",
            to.display(),
            from.display()
        )
    })?;
    Ok(to)
}

fn copy_tree(from: &Path, to: &Path, done: &mut u64, total: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| format!("could not make {}: {e}", to.display()))?;
    for e in std::fs::read_dir(from).map_err(|e| format!("could not read {}: {e}", from.display()))? {
        let e = e.map_err(|e| e.to_string())?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_tree(&src, &dst, done, total, progress)?;
        } else {
            *done += std::fs::copy(&src, &dst).map_err(|e| format!("could not copy {}: {e}", src.display()))?;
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
