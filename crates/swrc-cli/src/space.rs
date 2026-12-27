//! How much disk a Prepare needs, checked before anything is written: a
//! game that doesn't fit stops in seconds with the drive and the sizes,
//! not after copying tens of GB.

use super::{ContentType, Loaded, exefs_index, pfs0_for_section};
use anyhow::{Context, Result, bail};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use swrc_formats::nca::{Section, SubReader};

const GB: u64 = 1 << 30;

/// Converted code beyond the ExeFS's, by title: (title id, bytes).
const EXTRA_CODE: &[(u64, u64)] = &[(0x01006A800016E000, 16 * GB)];

/// What a Prepare writes into the game folder, roughly.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Need {
    /// romfs.bin (expanded when the game stores it compressed).
    pub romfs: u64,
    /// While a compressed RomFS expands, the stored copy is there too.
    pub expand: u64,
    /// The browsable romfs\ copy, when asked for.
    pub browse: u64,
    pub dlc: u64,
    /// The code (ExeFS), its ELF copies, and the converted code and build.
    pub code: u64,
    /// Shaders, fonts, code modules and room to play.
    pub spare: u64,
    /// What an earlier Prepare left there that this one replaces.
    pub reclaim: u64,
}
impl std::ops::AddAssign for Need {
    /// Another program of the same title, prepared after this one.
    fn add_assign(&mut self, o: Need) {
        self.romfs += o.romfs;
        self.browse += o.browse;
        self.dlc += o.dlc;
        self.code += o.code;
        self.reclaim += o.reclaim;
        // One at a time.
        self.expand = self.expand.max(o.expand);
        self.spare = self.spare.max(o.spare);
    }
}
impl Need {
    pub fn total(&self) -> u64 {
        (self.romfs + self.expand + self.browse + self.dlc + self.code + self.spare).saturating_sub(self.reclaim)
    }
    /// The message for a drive with `free` bytes, or None when it fits.
    /// `later`: a later program of a title, the ones before it are there.
    pub fn shortfall(&self, drive: &str, free: u64, later: bool) -> Option<String> {
        let need = self.total();
        if free >= need {
            return None;
        }
        let mut parts = vec![format!("game files {}", gb(self.romfs + self.expand))];
        if self.browse > 0 {
            parts.push(format!("browsable copy {}", gb(self.browse)));
        }
        if self.dlc > 0 {
            parts.push(format!("DLC {}", gb(self.dlc)));
        }
        parts.push(format!("converted code about {}", gb(self.code)));
        parts.push(format!("{} to spare", gb(self.spare)));
        let reused = if self.reclaim > 0 { format!(", less {} an earlier Prepare left that this one replaces", gb(self.reclaim)) } else { String::new() };
        Some(format!(
            "Not enough free space on {drive} to prepare this game: it needs about {} ({}{reused}), and {drive} has {} free. \
             Free up {} there, or choose a games folder on a drive with more room. {}",
            gb(need),
            parts.join(", "),
            gb(free),
            gb(need - free),
            if later { "The parts already prepared are kept." } else { "Nothing was written." }
        ))
    }
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / GB as f64)
}

/// The image's size once expanded, for a compressed RomFS (its table read
/// from the stored layer, as `compressed::expand` does); None otherwise.
fn expanded<R: Read + Seek>(layer: &mut R, section: &Section) -> Option<u64> {
    let (at, len) = section.compression?;
    if len > 64 << 20 {
        return None;
    }
    let mut table = vec![0u8; len as usize];
    layer.seek(SeekFrom::Start(at)).ok()?;
    layer.read_exact(&mut table).ok()?;
    swrc_formats::compressed::blocks(&table).ok().map(|(_, end)| end)
}

/// The RomFS's (stored size, expanded size) through `layer`; a table that
/// can't be read is taken as expanding to twice the stored size.
fn sizes<R: Read + Seek>(layer: &mut R, section: &Section, size: u64) -> (u64, Option<u64>) {
    let big = section.compression.map(|_| expanded(layer, section).unwrap_or(size * 2));
    (size, big)
}

/// Bytes in a folder (or file), links not followed.
pub(crate) fn size_of(p: &Path) -> u64 {
    let Ok(m) = fs::symlink_metadata(p) else { return 0 };
    if m.is_file() {
        return m.len();
    }
    if !m.is_dir() {
        return 0;
    }
    fs::read_dir(p).into_iter().flatten().flatten().map(|e| size_of(&e.path())).sum()
}

/// What extracting `loaded` into `out` needs.
pub(crate) fn estimate(loaded: &mut Loaded, out: &Path, browse: bool) -> Result<Need> {
    let mut need = Need { spare: 2 * GB, ..Default::default() };
    let Some(program) = loaded.ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).cloned() else {
        bail!("the game has no program");
    };
    let update_program = loaded
        .update
        .as_ref()
        .and_then(|(_, ncas)| ncas.iter().find(|(_, n)| n.content_type == ContentType::Program).cloned());
    // The code: its files, an ELF of each (about as large again, or more:
    // NSOs are compressed), and what converting and building it leaves.
    {
        let code = update_program.clone().unwrap_or_else(|| program.clone());
        let file = match loaded.update.as_mut() {
            Some((f, _)) if update_program.is_some() => f,
            _ => &mut loaded.file,
        };
        let exefs: u64 = match exefs_index(&code.1).and_then(|i| pfs0_for_section(file, &code.1, i)) {
            Ok((_, p)) => p.entries.iter().map(|e| e.size).sum(),
            Err(_) => 0,
        };
        // The ELFs are about twice the (compressed) NSOs; our games'
        // recomp folders hold 15 to 140 times them, most 60 to 100.
        need.code = (exefs * 3 + exefs * 100).max(GB);
        // Games that load code of their own convert that too: Smash's
        // fighters are most of its 18 GB recomp folder.
        let title = u64::from_str_radix(&loaded.meta.title_id, 16).unwrap_or(0);
        need.code += EXTRA_CODE.iter().find(|(t, _)| *t == title).map_or(0, |(_, b)| *b);
    }
    let patch = update_program.as_ref().and_then(|u| {
        u.1.sections
            .iter()
            .position(|s| s.fs_type == 0 && s.hash_type == 3 && matches!(s.encryption_type, 4 | 6))
            .map(|i| (u.clone(), i))
    });
    let base_index = program.1.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3);
    let romfs = match (patch, base_index) {
        (Some((u, ui)), Some(bi)) => {
            let (off, size) = u.1.romfs_region(ui)?;
            let base = program.1.section_reader(&mut loaded.file, bi)?;
            let update_file = &mut loaded.update.as_mut().unwrap().0;
            match u.1.bktr(ui, base, update_file) {
                Ok(b) => {
                    let mut layer = SubReader::new(b, off, size)?;
                    Some(sizes(&mut layer, &u.1.sections[ui], size))
                }
                Err(_) => Some((size, u.1.sections[ui].compression.map(|_| size * 2))),
            }
        }
        (_, Some(ri)) => {
            let (off, size) = program.1.romfs_region(ri)?;
            let sr = program.1.section_reader(&mut loaded.file, ri)?;
            let mut layer = SubReader::new(sr, off, size)?;
            Some(sizes(&mut layer, &program.1.sections[ri], size))
        }
        _ => None,
    };
    if let Some((stored, big)) = romfs {
        need.romfs = big.unwrap_or(stored);
        need.expand = if big.is_some() { stored } else { 0 };
        if browse {
            need.browse = need.romfs;
        }
    }
    for (_, file, ncas) in loaded.dlc.iter_mut() {
        for (_, n) in ncas.iter() {
            let Some(ri) = n.sections.iter().position(|s| s.fs_type == 0 && s.hash_type == 3) else { continue };
            let (off, size) = n.romfs_region(ri)?;
            let sr = n.section_reader(file, ri)?;
            let mut layer = SubReader::new(sr, off, size)?;
            let (stored, big) = sizes(&mut layer, &n.sections[ri], size);
            need.dlc += big.unwrap_or(stored);
            // One DLC expands at a time.
            need.expand = need.expand.max(if big.is_some() { stored } else { 0 });
        }
    }
    // An earlier Prepare's files are replaced (or, for the code, written
    // over): their room counts.
    need.reclaim = ["romfs.bin", "romfs.packed", "romfs", "dlc", "exefs", "recomp"].iter().map(|p| size_of(&out.join(p))).sum();
    Ok(need)
}

/// Free bytes on the drive that holds `path` (or its nearest existing
/// parent), and the drive's name for a message.
pub(crate) fn free_at(path: &Path) -> Option<(u64, String)> {
    let mut p: PathBuf = path.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    free_space(&p)
}

#[cfg(windows)]
fn free_space(path: &Path) -> Option<(u64, String)> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let w: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path and three out-pointers to locals.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) };
    if ok == 0 {
        return None;
    }
    // The drive the folder really is on (a link may lead to another).
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let drive = match real.components().next() {
        Some(std::path::Component::Prefix(p)) => match p.kind() {
            std::path::Prefix::VerbatimDisk(d) | std::path::Prefix::Disk(d) => format!("{}:", d as char),
            _ => p.as_os_str().to_string_lossy().trim_start_matches(r"\\?\").to_string(),
        },
        _ => path.display().to_string(),
    };
    Some((avail, format!("drive {drive}")))
}

#[cfg(not(windows))]
fn free_space(path: &Path) -> Option<(u64, String)> {
    let out = std::process::Command::new("df").args(["-B1", "--output=avail,target"]).arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?.trim();
    let (avail, target) = line.split_once(char::is_whitespace)?;
    Some((avail.trim().parse().ok()?, target.trim().to_string()))
}

/// What Prepare's compiler setup will put on a drive before the game's
/// files: where, how much, and what it is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CompilerRoom {
    pub folder: PathBuf,
    pub bytes: u64,
    pub what: &'static str,
}

/// The room Prepare's own compiler setup needs, when it will run one
/// (Windows: Microsoft's C++ Build Tools on the system drive, or only
/// Homeport's fast compiler). None when a compiler is ready.
///
/// Game stats (0.4.8): a Prepare passed this check with the room the game
/// needs, installed the Build Tools on the same drive, and stopped hours
/// later at Extract for want of the 3 GB they had taken.
pub(crate) fn compiler_room() -> Option<CompilerRoom> {
    use swrc_recomp::compile::{self, CompilerState as S};
    if !cfg!(windows) {
        return None;
    }
    match compile::compiler_state() {
        S::SetUpByPrepare { box_: false } => Some(CompilerRoom {
            folder: PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into())),
            bytes: compile::BUILD_TOOLS_BYTES + GB,
            what: "Microsoft's C++ Build Tools and Homeport's fast compiler, which Prepare installs first",
        }),
        S::FastNext(_) => Some(CompilerRoom {
            folder: swrc_recomp::fastcc::tools_dir()?,
            bytes: GB,
            what: "Homeport's fast compiler, which Prepare sets up first",
        }),
        _ => None,
    }
}

/// The message when the compiler setup's room and the game's don't both
/// fit: on the game's own drive they add up; on another drive the setup
/// must fit there. None when they fit.
pub(crate) fn compiler_shortfall(game: &Need, game_drive: &str, game_free: u64, room: &CompilerRoom, room_drive: &str, room_free: u64) -> Option<String> {
    if room_drive == game_drive {
        let need = game.total() + room.bytes;
        if game_free >= need {
            return None;
        }
        // The game alone doesn't fit either: that message says it all.
        if game_free < game.total() {
            return None;
        }
        return Some(format!(
            "Not enough free space on {game_drive} to prepare this game: it needs about {} (the game {}, and {} for {}), and {game_drive} has {} free. \
             Free up {} there, or choose a games folder on another drive (the compiler still needs its {} on {game_drive}). Nothing was written.",
            gb(need),
            gb(game.total()),
            gb(room.bytes),
            room.what,
            gb(game_free),
            gb(need - game_free),
            gb(room.bytes),
        ));
    }
    if room_free >= room.bytes {
        return None;
    }
    Some(format!(
        "Not enough free space on {room_drive} to prepare this game: it needs about {} there for {}, and {room_drive} has {} free. \
         Free up {} on {room_drive}. Nothing was written.",
        gb(room.bytes),
        room.what,
        gb(room_free),
        gb(room.bytes - room_free),
    ))
}

/// Stops when the drive can't hold what preparing `all` writes: the
/// programs of a title, each with its folder. SWRC_NO_SPACE_CHECK=1 skips it.
/// `room`: what the compiler setup will take first (Prepare's first step;
/// `compiler_room`).
pub(crate) fn check(all: &mut [(Loaded, PathBuf)], browse: bool, room: Option<CompilerRoom>) -> Result<()> {
    if swrc_runtime::envs::flag("SWRC_NO_SPACE_CHECK") {
        return Ok(());
    }
    let mut need = Need::default();
    for (loaded, out) in all.iter_mut() {
        need += estimate(loaded, out, browse).context("can't work out the game's size from the dump")?;
    }
    let Some((_, out)) = all.first() else { return Ok(()) };
    let later = out.parent().and_then(Path::file_name).is_some_and(|n| n == "programs");
    let Some((free, drive)) = free_at(out) else {
        println!("Note: the free space on the drive for {} could not be read; going on.", out.display());
        return Ok(());
    };
    if let Some(message) = need.shortfall(&drive, free, later) {
        bail!(message);
    }
    if let Some(room) = room
        && let Some((room_free, room_drive)) = free_at(&room.folder)
    {
        if let Some(message) = compiler_shortfall(&need, &drive, free, &room, &room_drive, room_free) {
            bail!(message);
        }
        println!("Disk space: {} needs about {} on {room_drive}, which has {} free.", room.what.split(',').next().unwrap_or(room.what), gb(room.bytes), gb(room_free));
    }
    println!("Disk space: this game needs about {} on {drive}, which has {} free.", gb(need.total()), gb(free));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_the_drive_and_the_sizes_when_it_doesnt_fit() {
        let need = Need { romfs: 56 * GB, code: 4 * GB, spare: 2 * GB, ..Default::default() };
        assert_eq!(need.total(), 62 * GB);
        assert_eq!(need.shortfall("drive A:", 70 * GB, false), None);
        let m = need.shortfall("drive A:", 41 * GB, false).unwrap();
        assert!(m.starts_with("Not enough free space on drive A: to prepare this game: it needs about 62.0 GB"), "{m}");
        assert!(m.contains("game files 56.0 GB") && m.contains("drive A: has 41.0 GB free") && m.contains("Free up 21.0 GB"), "{m}");
    }

    #[test]
    fn an_earlier_prepare_counts_as_room() {
        let need = Need { romfs: 10 * GB, browse: 10 * GB, code: GB, spare: 2 * GB, reclaim: 21 * GB, ..Default::default() };
        assert_eq!(need.total(), 2 * GB);
        assert!(need.shortfall("x", GB, false).unwrap().contains("less 21.0 GB an earlier Prepare left"));
    }

    /// Kingdom Hearts' six programs: all of them counted, room to spare once;
    /// a later one's message doesn't say nothing was written.
    #[test]
    fn a_collection_is_checked_as_a_whole() {
        let one = || Need { romfs: 10 * GB, expand: 3 * GB, code: 2 * GB, spare: 2 * GB, ..Default::default() };
        let mut all = Need::default();
        for _ in 0..6 {
            all += one();
        }
        assert_eq!(all.total(), 77 * GB);
        assert!(all.shortfall("D:", 40 * GB, false).unwrap().contains("Nothing was written."));
        let m = one().shortfall("D:", GB, true).unwrap();
        assert!(!m.contains("Nothing was written") && m.contains("are kept"), "{m}");
    }

    /// The compiler Prepare installs first takes room too: on the game's
    /// drive the two add up (the 0.4.8 report: 15 GB needed, 12 GB left
    /// after the Build Tools went in); on another drive it must fit there.
    #[test]
    fn the_compiler_setup_counts_as_room() {
        let game = Need { romfs: 10 * GB, code: 3 * GB, spare: 2 * GB, ..Default::default() };
        let room = CompilerRoom { folder: PathBuf::from("C:\\Program Files (x86)"), bytes: 9 * GB, what: "Microsoft's C++ Build Tools and Homeport's fast compiler, which Prepare installs first" };
        // Same drive: 15 + 9 GB.
        assert_eq!(compiler_shortfall(&game, "drive C:", 30 * GB, &room, "drive C:", 30 * GB), None);
        let m = compiler_shortfall(&game, "drive C:", 16 * GB, &room, "drive C:", 16 * GB).unwrap();
        assert!(m.starts_with("Not enough free space on drive C: to prepare this game: it needs about 24.0 GB (the game 15.0 GB, and 9.0 GB for Microsoft's C++ Build Tools"), "{m}");
        assert!(m.contains("drive C: has 16.0 GB free") && m.contains("Free up 8.0 GB there") && m.ends_with("Nothing was written."), "{m}");
        // The game on another drive with room: the system drive must hold
        // the compiler.
        assert_eq!(compiler_shortfall(&game, "drive D:", 100 * GB, &room, "drive C:", 9 * GB), None);
        let m = compiler_shortfall(&game, "drive D:", 100 * GB, &room, "drive C:", 4 * GB).unwrap();
        assert!(m.starts_with("Not enough free space on drive C: to prepare this game: it needs about 9.0 GB there for Microsoft's C++ Build Tools"), "{m}");
        assert!(m.contains("drive C: has 4.0 GB free") && m.contains("Free up 5.0 GB on drive C:"), "{m}");
        // Each message is one the window reads the sizes from.
        assert!(m.contains("to prepare this game: it needs about ") && m.contains(" free."));
    }

    #[test]
    fn reads_free_space_here() {
        let (free, drive) = free_at(&std::env::current_dir().unwrap().join("not/there/yet")).unwrap();
        assert!(free > 0 && !drive.is_empty());
    }
}
