//! `fsp-srv`: the SD card file system, backed by a host folder.
//!
//! Guest paths are confined to the folder: `..`, drive prefixes and absolute
//! host paths are rejected.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const fn fs_err(desc: u32) -> u32 {
    2 | (desc << 9)
}
pub const PATH_NOT_FOUND: u32 = fs_err(1);
pub const PATH_ALREADY_EXISTS: u32 = fs_err(2);
pub const DIRECTORY_NOT_EMPTY: u32 = fs_err(8);
pub const INVALID_PATH: u32 = fs_err(6001);
pub const UNSUPPORTED: u32 = fs_err(6300);
const MAX_PATH: usize = 0x301;

/// Maps a guest path like `/switch/app/save.dat` to a host path under `root`.
pub fn resolve(root: &Path, guest: &str) -> Option<PathBuf> {
    // Strip a device prefix such as `sdmc:/` (a leading name without slashes).
    let guest = match guest.split_once(":/") {
        Some((dev, rest)) if !dev.is_empty() && !dev.contains('/') => rest,
        _ => guest,
    };
    let mut out = root.to_path_buf();
    for comp in Path::new(guest.trim_start_matches('/')).components() {
        match comp {
            Component::Normal(c) => {
                let s = c.to_str()?;
                if s.contains(':') || s.contains('\\') {
                    return None;
                }
                out.push(s);
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Program 0's folder of a multi-program title: SWRC_PROGRAMS_BASE once
/// another program runs (`swrc run` sets it), else the folder of `romfs`, or
/// for a later program started directly (programs/<N>/romfs.bin) the folder
/// that holds programs/. Kingdom Hearts HD 1.5+2.5's KH1 started without its
/// launcher was handed its own RomFS as program 0's and crashed before its
/// first frame.
pub fn programs_base(romfs: &Path) -> Option<PathBuf> {
    if let Some(b) = std::env::var_os("SWRC_PROGRAMS_BASE") {
        return Some(PathBuf::from(b));
    }
    let dir = romfs.parent()?;
    let up = dir.parent().filter(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("programs")));
    let num = dir.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.parse::<u32>().is_ok());
    match up.and_then(Path::parent) {
        Some(base) if num => Some(base.to_path_buf()),
        _ => Some(dir.to_path_buf()),
    }
}

fn io_err(e: &std::io::Error) -> u32 {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => PATH_NOT_FOUND,
        AlreadyExists => PATH_ALREADY_EXISTS,
        DirectoryNotEmpty => DIRECTORY_NOT_EMPTY,
        _ => fs_err(1000),
    }
}

fn reply<T>(r: Result<T, u32>, f: impl FnOnce(T) -> Reply) -> Reply {
    match r {
        Ok(v) => f(v),
        Err(e) => Reply::err(e),
    }
}

/// The save data asked for doesn't exist.
const TARGET_NOT_FOUND: u32 = fs_err(1002);

/// Opening another title's save data fails when there is none, as on the
/// console, instead of giving an empty one. Opt-in (quirks.rs): the titles
/// that look for other titles' saves were all tested with empty ones.
static FOREIGN_SAVES_MUST_EXIST: AtomicBool = AtomicBool::new(false);
pub fn set_foreign_saves_must_exist(on: bool) {
    FOREIGN_SAVES_MUST_EXIST.store(on, Ordering::Relaxed);
}

/// A host file shown at a fixed guest path (e.g. the running NRO, so libnx
/// can mount its embedded RomFS).
pub type Overlays = std::sync::Arc<Vec<(String, PathBuf)>>;

pub struct FspSrv {
    root: PathBuf,
    overlays: Overlays,
    save_root: PathBuf,
    romfs: Option<PathBuf>,
    /// System data archives from the console's firmware (`<id>.romfs`,
    /// written by `swrc fonts` beside the fonts).
    system_data: Option<PathBuf>,
    /// Mod folders laid over the program's own RomFS (`swrc run --mod`).
    mods: Mods,
}

/// The mod folders (each laid out like the RomFS; later ones win) and the
/// layered image, made the first time the game opens its RomFS.
#[derive(Clone, Default)]
pub struct Mods {
    pub folders: std::sync::Arc<Vec<PathBuf>>,
    image: std::sync::Arc<std::sync::OnceLock<Option<std::sync::Arc<swrc_formats::romfs_layer::Layered>>>>,
}

impl Mods {
    pub fn new(folders: Vec<PathBuf>) -> Self {
        Mods { folders: std::sync::Arc::new(folders), image: Default::default() }
    }
}

impl FspSrv {
    pub fn new(root: PathBuf, overlays: Overlays, save_root: PathBuf, romfs: Option<PathBuf>, system_data: Option<PathBuf>, mods: Mods) -> Self {
        FspSrv {
            root,
            overlays,
            save_root,
            romfs,
            system_data,
            mods,
        }
    }

    /// The program's own RomFS: the image, or with mods the layered image
    /// (the plain image if laying them over fails: said in the log).
    fn own_storage(&self, ctx: &mut Ctx, path: &Path) -> std::io::Result<Storage> {
        let mut s = self.laid_over(ctx, path)?;
        let edits = EDITS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !edits.is_empty() {
            static FOUND: std::sync::OnceLock<Edits> = std::sync::OnceLock::new();
            s.edits = FOUND
                .get_or_init(|| {
                    let (bytes, log) = find_edits(&s, &edits);
                    ctx.log.extend(log);
                    std::sync::Arc::new(bytes)
                })
                .clone();
        }
        Ok(s)
    }

    fn laid_over(&self, ctx: &mut Ctx, path: &Path) -> std::io::Result<Storage> {
        if !self.mods.folders.is_empty() {
            let image = self.mods.image.get_or_init(|| {
                let t = std::time::Instant::now();
                match swrc_formats::romfs_layer::Layered::build(path, &self.mods.folders) {
                    Ok(l) => {
                        let c = &l.changes;
                        ctx.log.push(format!(
                            "[mods] {} mod folder(s): {} file(s) replaced, {} added ({} ms)",
                            self.mods.folders.len(),
                            c.replaced.len(),
                            c.added.len(),
                            t.elapsed().as_millis()
                        ));
                        for (what, list) in [("replaced", &c.replaced), ("added", &c.added), ("skipped", &c.skipped)] {
                            for p in list.iter().take(40) {
                                ctx.log.push(format!("[mods] {what} {p}"));
                            }
                            if list.len() > 40 {
                                ctx.log.push(format!("[mods] ... and {} more {what}", list.len() - 40));
                            }
                        }
                        Some(std::sync::Arc::new(l))
                    }
                    Err(e) => {
                        ctx.log.push(format!("[mods] cannot lay the mods over {}: {e}; playing without them", path.display()));
                        None
                    }
                }
            });
            if let Some(l) = image {
                return Ok(Storage { size: l.size(), src: Src::Layered(l.clone()), edits: Default::default() });
            }
        }
        Storage::open(path)
    }

    /// Host folder of the save data a SaveDataAttribute names:
    /// `<save root>/<program id>/<kind>` (user saves per user ID).
    fn save_dir(&self, ctx: &Ctx, attr: &[u8]) -> PathBuf {
        let u64_at = |o: usize| attr.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
        // The programs of a multi-program title (ids base + index) share the
        // application's (index 0's) saves. Other titles' ids end in 000.
        let program = match u64_at(0) {
            0 => ctx.program_id & !0xF,
            id => id,
        };
        let uid = attr.get(8..24).unwrap_or(&[]);
        let kind = match attr.get(32).copied().unwrap_or(0) {
            0 => format!("system_{:016x}", u64_at(24)),
            1 => format!("user_{}", uid.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            2 => "bcat".to_string(),
            3 => "device".to_string(),
            4 => "temporary".to_string(),
            _ => format!("cache_{}", attr.get(34..36).map(|b| u16::from_le_bytes([b[0], b[1]])).unwrap_or(0)),
        };
        self.save_root.join(format!("{program:016x}")).join(kind)
    }

    /// SaveDataInfo records (0x60 bytes each) of the program's save folders
    /// that exist: its users' saves and its cache storages (`cache_<index>`).
    fn save_infos(&self, ctx: &Ctx, cache_only: bool) -> Vec<[u8; 0x60]> {
        let program = ctx.program_id & !0xF;
        let mut out = Vec::new();
        let Ok(dir) = fs::read_dir(self.save_root.join(format!("{program:016x}"))) else {
            return out;
        };
        let mut names: Vec<String> = dir.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        for name in names {
            let mut rec = [0u8; 0x60];
            if let Some(i) = name.strip_prefix("cache_").and_then(|i| i.parse::<u16>().ok()) {
                rec[9] = 5;
                rec[0x38..0x3A].copy_from_slice(&i.to_le_bytes());
            } else if let Some(uid) = name.strip_prefix("user_").filter(|u| u.len() == 32 && !cache_only) {
                rec[9] = 1;
                for k in 0..16 {
                    rec[0x10 + k] = u8::from_str_radix(&uid[2 * k..2 * k + 2], 16).unwrap_or(0);
                }
            } else {
                continue;
            }
            let id = 0x8000_0000_0000_0000u64 | (out.len() as u64 + 1);
            rec[0..8].copy_from_slice(&id.to_le_bytes());
            rec[8] = 1; // user space
            rec[0x28..0x30].copy_from_slice(&program.to_le_bytes());
            out.push(rec);
        }
        out
    }

    fn open_save(&self, ctx: &mut Ctx, attr: &[u8]) -> Reply {
        let dir = self.save_dir(ctx, attr);
        // Another title's save (a demo's, an earlier game's): only there if
        // that title made one. The own save is made when first opened.
        if FOREIGN_SAVES_MUST_EXIST.load(Ordering::Relaxed)
            && !dir.starts_with(self.save_root.join(format!("{:016x}", ctx.program_id & !0xF)))
            && fs::read_dir(&dir).map_or(true, |mut d| d.next().is_none())
        {
            return Reply::err(TARGET_NOT_FOUND);
        }
        if let Err(e) = fs::create_dir_all(&dir) {
            ctx.log.push(format!("[swrc] fsp-srv: cannot create {}: {e}", dir.display()));
            return Reply::err(io_err(&e));
        }
        ctx.log.push(format!("[swrc] fsp-srv: save data is {}", dir.display()));
        Reply::ok().move_service(Box::new(FileSystem {
            root: dir,
            overlays: Default::default(),
            save: true,
        }))
    }
}

/// IStorage over a host file (a program's RomFS image), read-only.
struct Storage {
    src: Src,
    size: u64,
    /// Bytes read as another value (`edit_file`).
    edits: Edits,
}

/// (offset in the image, the byte the game reads there), in order.
type Edits = std::sync::Arc<Vec<(u64, u8)>>;

/// What to change in a file, from its contents: (offset, byte), or why not.
pub type Edit = fn(&[u8]) -> Result<Vec<(usize, u8)>, String>;

static EDITS: std::sync::Mutex<Vec<(&'static str, Edit)>> = std::sync::Mutex::new(Vec::new());

/// The game reads the RomFS file `path` with a few bytes changed (a per-game
/// setting, quirks.rs). Nothing on disk changes, and a mod's copy of the
/// file is changed the same way.
pub fn edit_file(path: &'static str, edit: Edit) {
    EDITS.lock().unwrap_or_else(|e| e.into_inner()).push((path, edit));
}

/// `Read` + `Seek` over a storage, for the RomFS tables.
struct Reader<'a>(&'a Storage, u64);

impl Read for Reader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = (buf.len() as u64).min(self.0.size.saturating_sub(self.1)) as usize;
        self.0.src.read_at(self.1, &mut buf[..n], &mut Vec::new())?;
        self.1 += n as u64;
        Ok(n)
    }
}

impl Seek for Reader<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.1 = match to {
            SeekFrom::Start(n) => n,
            SeekFrom::End(n) => self.0.size.saturating_add_signed(n),
            SeekFrom::Current(n) => self.1.saturating_add_signed(n),
        };
        Ok(self.1)
    }
}

/// The bytes `edits` change, as offsets in the image, and what to log. A
/// file that isn't there or isn't as expected stays as it is.
fn find_edits(s: &Storage, edits: &[(&'static str, Edit)]) -> (Vec<(u64, u8)>, Vec<String>) {
    let (mut out, mut log) = (Vec::new(), Vec::new());
    for (path, edit) in edits {
        let found = || -> Result<Vec<(u64, u8)>, String> {
            let mut r = Reader(s, 0);
            let (off, size) = swrc_formats::romfs_layer::lookup(&mut r, path).map_err(|e| e.to_string())?.ok_or("not in the game's files")?;
            let mut base = [0u8; 8];
            s.src.read_at(0x48, &mut base, &mut Vec::new()).map_err(|e| e.to_string())?;
            let at = u64::from_le_bytes(base) + off;
            if size > 256 << 20 {
                return Err("too big".into());
            }
            let mut data = vec![0u8; size as usize];
            s.src.read_at(at, &mut data, &mut Vec::new()).map_err(|e| e.to_string())?;
            Ok(edit(&data)?.into_iter().map(|(i, b)| (at + i as u64, b)).collect())
        };
        match found() {
            Ok(b) => {
                log.push(format!("[fs] {path}: {} byte(s) read as another value (a setting)", b.len()));
                out.extend(b);
            }
            Err(why) => log.push(format!("[fs] {path}: left as it is ({why})")),
        }
    }
    out.sort_unstable();
    (out, log)
}

fn apply_edits(edits: &[(u64, u8)], offset: u64, data: &mut [u8]) {
    let from = edits.partition_point(|(at, _)| *at < offset);
    let end = offset + data.len() as u64;
    for (at, b) in edits[from..].iter().take_while(|(at, _)| *at < end) {
        data[(at - offset) as usize] = *b;
    }
}

#[derive(Clone)]
enum Src {
    File(std::sync::Arc<File>),
    /// The RomFS with mods laid over it.
    Layered(std::sync::Arc<swrc_formats::romfs_layer::Layered>),
}

impl Src {
    /// Fills `buf`; the mod files read for the first time go in `first`.
    fn read_at(&self, offset: u64, buf: &mut [u8], first: &mut Vec<PathBuf>) -> std::io::Result<()> {
        read_log(offset, buf.len());
        match self {
            Src::File(f) => read_exact_at(f, offset, buf),
            Src::Layered(l) => l.read_noting(offset, buf, &mut |p| first.push(p.to_path_buf())),
        }
    }
}

/// SWRC_ROMFS_READLOG=<file> (debugging): every storage read's offset and
/// length, one "offset length" line each (to copy only what a run reads).
fn read_log(offset: u64, len: usize) {
    use std::io::Write;
    static FILE: std::sync::LazyLock<Option<std::sync::Mutex<File>>> =
        std::sync::LazyLock::new(|| crate::envs::var("SWRC_ROMFS_READLOG").and_then(|p| File::create(p).ok()).map(std::sync::Mutex::new));
    if let Some(f) = &*FILE {
        let _ = writeln!(f.lock().unwrap_or_else(|e| e.into_inner()), "{offset} {len}");
    }
}

impl Storage {
    fn open(path: &Path) -> std::io::Result<Storage> {
        let file = File::open(path)?;
        Ok(Storage { size: file.metadata()?.len(), src: Src::File(std::sync::Arc::new(file)), edits: Default::default() })
    }
}

/// Reads at or above this size run with the kernel lock released: a large
/// read of the game's data (a cutscene's assets) held every other thread's
/// system calls for its whole length, and the thread feeding the music was
/// late with its next buffer (Scarlet/Violet's music cut out in busy
/// scenes). On a Switch the file system is another process, so the game's
/// other threads keep running while one reads.
const UNLOCKED_READ: usize = 64 * 1024;

/// SWRC_DELAY_READS=ms[:MB/s] (debugging): the game's larger reads take this
/// much longer, as from a card, to see whether a fault hangs on their timing.
fn delay_read(n: usize) {
    static DELAY: std::sync::LazyLock<Option<(f64, f64)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_DELAY_READS")?;
        let (ms, rate) = v.split_once(':').unwrap_or((v, "0"));
        Some((ms.parse().ok()?, rate.parse().ok()?))
    });
    if let Some((ms, rate)) = *DELAY {
        let more = if rate > 0.0 { n as f64 / rate / 1e6 } else { 0.0 };
        std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1e3 + more));
    }
}

/// Reads `buf.len()` bytes at `offset` without moving a shared position, so
/// reads on several threads don't race.
fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
    }
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < buf.len() {
            match std::os::windows::fs::FileExt::seek_read(file, &mut buf[done..], offset + done as u64)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }
}

impl Service for Storage {
    fn name(&self) -> &str {
        "fsp-srv IStorage"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Read(offset, size) -> buffer
            0 => {
                let (offset, size) = (req.arg_u64(0), req.arg_u64(8));
                let Some(b) = req.out_buffer(0) else {
                    return Reply::err(crate::result::INVALID_POINTER);
                };
                let n = size.min(b.size).min(self.size.saturating_sub(offset)) as usize;
                let addr = b.addr;
                let asked = std::time::Instant::now();
                let edits = self.edits.clone();
                let read = move |file: &Src| {
                    let mut data = vec![0u8; n];
                    let t = std::time::Instant::now();
                    if n >= UNLOCKED_READ {
                        delay_read(n);
                    }
                    let mut first = Vec::new();
                    file.read_at(offset, &mut data, &mut first).map(|()| {
                        apply_edits(&edits, offset, &mut data);
                        (data, t.elapsed(), first)
                    })
                };
                let done = move |ctx: &mut Ctx, r: std::io::Result<(Vec<u8>, std::time::Duration, Vec<PathBuf>)>| match r {
                    Ok((data, took, first)) => {
                        for p in first {
                            ctx.log.push(format!("[mods] the game read {}", p.display()));
                        }
                        // SWRC_SLOW_READS: reads that took over 20 ms, asked to answered.
                        let all = asked.elapsed();
                        if crate::env_flag!("SWRC_IPCTIME") {
                            eprintln!("[fsread] frame {} {:.3} s: {n} bytes at 0x{offset:x}, {:.1} ms asked to answered ({:.1} ms reading)", crate::nvn::presents(), crate::services::audren_engine::clock_us() as f64 / 1e6, all.as_secs_f64() * 1e3, took.as_secs_f64() * 1e3);
                        }
                        if all.as_millis() >= 20 && crate::env_flag!("SWRC_SLOW_READS") {
                            ctx.log.push(format!(
                                "[fs] slow read: {n} bytes at 0x{offset:x}, {} ms ({} ms reading)",
                                all.as_millis(),
                                took.as_millis()
                            ));
                        }
                        match ctx.mem.write(addr, &data) {
                            Ok(()) => Reply::ok(),
                            Err(e) => Reply::err(e),
                        }
                    }
                    Err(e) => Reply::err(io_err(&e)),
                };
                if n < UNLOCKED_READ {
                    return done(ctx, read(&self.src));
                }
                let file = self.src.clone();
                Reply::block(move |_exit| read(&file), move |ctx, r, _req| done(ctx, r))
            }
            // Write / SetSize: read-only
            1 | 3 => Reply::err(UNSUPPORTED),
            // Flush
            2 => Reply::ok(),
            // GetSize
            4 => Reply::ok().u64(self.size),
            c => unknown(ctx, "fsp-srv IStorage", c),
        }
    }
}

impl Service for FspSrv {
    fn name(&self) -> &str {
        "fsp-srv"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // SetCurrentProcess / DisableAutoSaveDataCreation / OutputAccessLogToSdCard / SetGlobalAccessLogMode
            1 | 1003 | 1004 | 1006 => Reply::ok(),
            // OpenSdCardFileSystem
            18 => {
                if let Err(e) = fs::create_dir_all(&self.root) {
                    ctx.log.push(format!("[swrc] fsp-srv: cannot create {}: {e}", self.root.display()));
                    return Reply::err(io_err(&e));
                }
                ctx.log.push(format!("[swrc] fsp-srv: sdmc:/ is {}", self.root.display()));
                Reply::ok().move_service(Box::new(FileSystem {
                    root: self.root.clone(),
                    overlays: self.overlays.clone(),
                    save: false,
                }))
            }
            // OpenSaveDataInfoReader / ...BySaveDataSpaceId /
            // ...OnlyCacheStorage / ...WithFilter: the program's own saves
            // that exist (cache storage only for 62). Tears of the Kingdom
            // lists its cache storage before it mounts it, and stops when
            // the reader is missing.
            // (Tears of the Kingdom only, for now: other titles keep the
            // unknown-command answer they were tested with.)
            60 | 61 | 62 | 68 if ctx.program_id & !0xF == crate::quirks::TEARS_OF_THE_KINGDOM => {
                let entries = self.save_infos(ctx, req.cmd == 62);
                ctx.log.push(format!("[swrc] fsp-srv: save data list ({}): {} entries", req.cmd, entries.len()));
                Reply::ok().move_service(Box::new(SaveDataInfoReader { entries, next: 0 }))
            }
            // GetGlobalAccessLogMode
            1005 => Reply::ok().u32(0),
            // CreateSaveDataFileSystem(attribute, ...) / ...BySystemSaveDataId
            22 | 23 => match fs::create_dir_all(self.save_dir(ctx, &req.args)) {
                Ok(()) => Reply::ok(),
                Err(e) => Reply::err(io_err(&e)),
            },
            // OpenSaveDataFileSystem / ...BySystemSaveDataId / OpenReadOnlySaveDataFileSystem
            // (space id, then the SaveDataAttribute at offset 8)
            51..=53 => {
                let attr = req.args.get(8..).unwrap_or(&[]).to_vec();
                self.open_save(ctx, &attr)
            }
            // OpenDataStorageByCurrentProcess: the program's RomFS image.
            // OpenPatchDataStorageByCurrentProcess: the same, asked for by old
            // SDKs (Breath of the Wild 1.0.0); ours has the update in it.
            200 | 203 => {
                let Some(path) = &self.romfs else {
                    ctx.log.push("[swrc] fsp-srv: the program asked for its RomFS; pass it with --romfs".into());
                    return Reply::err(PATH_NOT_FOUND);
                };
                let path = path.clone();
                match self.own_storage(ctx, &path) {
                    Ok(s) => Reply::ok().move_service(Box::new(s)),
                    Err(e) => {
                        ctx.log.push(format!("[swrc] fsp-srv: cannot open RomFS {}: {e}", path.display()));
                        Reply::err(io_err(&e))
                    }
                }
            }
            // OpenDataStorageWithProgramIndex(u8 index): the RomFS of one of the
            // programs of a multi-program title (KINGDOM HEARTS HD 1.5+2.5
            // ReMIX: a launcher and its games, program ids base + index). Its
            // own is the image passed with --romfs, another's is in
            // programs/<index>/ beside program 0's.
            205 => {
                let index = req.args.first().copied().unwrap_or(0) as u64;
                let own = ctx.program_id & 0xF;
                let base = self.romfs.as_deref().and_then(programs_base);
                let path = if index == own {
                    self.romfs.clone()
                } else if index == 0 {
                    base.map(|d| d.join("romfs.bin"))
                } else {
                    base.map(|d| d.join("programs").join(index.to_string()).join("romfs.bin"))
                };
                let Some(path) = path else {
                    ctx.log.push(format!("[swrc] fsp-srv: the program asked for the RomFS of program {index}; pass its own with --romfs"));
                    return Reply::err(PATH_NOT_FOUND);
                };
                let opened = if index == own { self.own_storage(ctx, &path) } else { Storage::open(&path) };
                match opened {
                    Ok(s) => Reply::ok().move_service(Box::new(s)),
                    Err(e) => {
                        ctx.log.push(format!("[swrc] fsp-srv: cannot open the RomFS of program {index} ({}): {e}", path.display()));
                        Reply::err(io_err(&e))
                    }
                }
            }
            // OpenDataStorageByDataId(storage id, data id): the game's DLC
            // (dlc/<id>.bin beside its RomFS), or system data archives from
            // the console's firmware.
            202 if req.args.len() >= 16 => {
                let id = req.arg_u64(8);
                let dlc = super::dlc_files(self.romfs.as_deref()).into_iter().find(|(i, _)| *i == id).map(|(_, p)| p);
                if let Some(path) = &dlc {
                    match Storage::open(path) {
                        Ok(s) => {
                            ctx.log.push(format!("[swrc] fsp-srv: DLC {id:016x} from {}", path.display()));
                            return Reply::ok().move_service(Box::new(s));
                        }
                        Err(e) => return Reply::err(io_err(&e)),
                    }
                }
                let path = self.system_data.as_ref().map(|d| d.join(format!("{id:016x}.romfs")));
                if let Some(Ok(s)) = path.as_deref().map(Storage::open) {
                    return Reply::ok().move_service(Box::new(s));
                }
                ctx.log.push(format!(
                    "[swrc] fsp-srv: data {id:016x} is not here (system data comes from the console firmware with `swrc fonts`; DLC with Prepare game)"
                ));
                Reply::err(PATH_NOT_FOUND)
            }
            // OpenDataStorageByDataId (others)
            201 | 202 => {
                ctx.log.push(format!("[swrc] fsp-srv: storage command {} is not supported yet", req.cmd));
                Reply::err(UNSUPPORTED)
            }
            // OpenMultiCommitManager: the game commits several save file
            // systems at once (ACNH, when it saves).
            1200 => Reply::ok().move_service(Box::new(MultiCommitManager { added: 0 })),
            c => unknown(ctx, "fsp-srv", c),
        }
    }
}

/// IMultiCommitManager. Writes go straight to the host files, so a commit
/// has nothing left to do except count the save and have it put on the drive
/// (saveinfo.rs).
struct MultiCommitManager {
    added: u32,
}

/// fs result 2074 (MultiCommitFileSystemLimit): more than ten added.
const MULTI_COMMIT_LIMIT: u32 = 2 | (2074 << 9);

impl Service for MultiCommitManager {
    fn name(&self) -> &str {
        "IMultiCommitManager"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Add(IFileSystem)
            1 => {
                if self.added >= 10 {
                    return Reply::err(MULTI_COMMIT_LIMIT);
                }
                self.added += 1;
                Reply::ok()
            }
            // Commit
            2 => {
                crate::saveinfo::committed(None);
                crate::saveinfo::game_saved();
                Reply::ok()
            }
            c => unknown(ctx, "IMultiCommitManager", c),
        }
    }
}

struct FileSystem {
    root: PathBuf,
    overlays: Overlays,
    /// The game's save data (a commit is the game saving).
    save: bool,
}

impl FileSystem {
    fn path(&self, ctx: &mut Ctx, req: &Request, i: usize) -> Result<PathBuf, u32> {
        let b = req.in_buffer(i).ok_or(INVALID_PATH)?;
        let s = ctx.mem.read_cstr(b.addr, (b.size as usize).clamp(1, MAX_PATH))?;
        let host = resolve(&self.root, &s).ok_or(INVALID_PATH)?;
        // Overlays match on the normalised path relative to the SD root.
        for (guest, file) in self.overlays.iter() {
            if resolve(&self.root, guest).as_ref() == Some(&host) {
                return Ok(file.clone());
            }
        }
        Ok(host)
    }
}

impl Service for FileSystem {
    fn name(&self) -> &str {
        "IFileSystem"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        // Changes to save data (create, delete, rename, clean).
        if self.save && matches!(req.cmd, 0..=6 | 13) {
            let root = self.root.clone();
            return crate::saveinfo::write(&root, || self.run(ctx, req)).unwrap_or_else(Reply::ok);
        }
        self.run(ctx, req)
    }
}

impl FileSystem {
    /// Does `change` (a removal, a rename); on save data, again once the last
    /// commit is on the drive if Windows refused it (`saveinfo::settled`).
    fn settled(&self, mut change: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
        if self.save { crate::saveinfo::settled(change) } else { change() }
    }

    fn run(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let p = self.path(ctx, req, 0);
        match req.cmd {
            // CreateFile(option, size, path)
            0 => reply(p, |p| {
                if p.exists() {
                    return Reply::err(PATH_ALREADY_EXISTS);
                }
                let r = File::create(&p).and_then(|f| f.set_len(req.arg_u64(8)));
                if self.save {
                    crate::saveinfo::changed_file(&p);
                    crate::saveinfo::changed_entry(&p);
                }
                unit(r)
            }),
            1..=4 => reply(p, |p| {
                let r = self.settled(|| match req.cmd {
                    1 => fs::remove_file(&p),
                    2 => fs::create_dir(&p),
                    3 => fs::remove_dir(&p),
                    _ => fs::remove_dir_all(&p),
                });
                if self.save {
                    crate::saveinfo::changed_entry(&p);
                }
                unit(r)
            }),
            // RenameFile / RenameDirectory(old, new)
            5 | 6 => {
                let to = self.path(ctx, req, 1);
                reply(p.and_then(|a| to.map(|b| (a, b))), |(a, b)| {
                    if b.exists() {
                        Reply::err(PATH_ALREADY_EXISTS)
                    } else {
                        let r = self.settled(|| fs::rename(&a, &b));
                        if self.save && r.is_ok() {
                            crate::saveinfo::renamed(&a, &b);
                        }
                        unit(r)
                    }
                })
            }
            // GetEntryType -> 0 directory, 1 file
            7 => reply(p, |p| match fs::metadata(p) {
                Ok(m) => Reply::ok().u32(if m.is_dir() { 0 } else { 1 }),
                Err(e) => Reply::err(io_err(&e)),
            }),
            // OpenFile(mode, path)
            8 => reply(p, |p| {
                let mode = req.arg_u32(0);
                let f = OpenOptions::new().read(true).write(mode & 6 != 0).open(&p);
                match f {
                    Ok(f) if f.metadata().map(|m| m.is_file()).unwrap_or(false) => Reply::ok().move_service(Box::new(OpenFile {
                        file: f,
                        save: self.save.then(|| (self.root.clone(), p.clone())),
                    })),
                    Ok(_) => Reply::err(PATH_NOT_FOUND),
                    // Windows refuses to open a folder as a file ("Access is
                    // denied"); Linux opens it, which the line above answers.
                    // The console says the path isn't there (Super Mario
                    // Galaxy tries one before it makes its files).
                    Err(_) if p.is_dir() => Reply::err(PATH_NOT_FOUND),
                    Err(e) => {
                        if !matches!(e.kind(), std::io::ErrorKind::NotFound) {
                            ctx.log.push(format!("[swrc] fs: opening {} failed: {e}", p.strip_prefix(&self.root).unwrap_or(&p).display()));
                        }
                        Reply::err(io_err(&e))
                    }
                }
            }),
            // OpenDirectory(mode, path)
            9 => reply(p, |p| match Directory::open(&p, req.arg_u32(0)) {
                Ok(d) => Reply::ok().move_service(Box::new(d)),
                Err(e) => Reply::err(e),
            }),
            // Commit: on save data, the game just saved.
            10 => {
                if self.save {
                    crate::saveinfo::committed(Some(&self.root));
                    crate::saveinfo::game_saved();
                }
                Reply::ok()
            }
            // GetFreeSpaceSize / GetTotalSpaceSize
            11 => Reply::ok().u64(32 << 30),
            12 => Reply::ok().u64(64 << 30),
            // CleanDirectoryRecursively
            13 => reply(p, |p| match fs::read_dir(&p) {
                Ok(rd) => {
                    for e in rd.flatten() {
                        let path = e.path();
                        if self.save {
                            crate::saveinfo::changed_entry(&path);
                        }
                        let r = self.settled(|| if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) });
                        if let Err(e) = r {
                            return Reply::err(io_err(&e));
                        }
                    }
                    Reply::ok()
                }
                Err(e) => Reply::err(io_err(&e)),
            }),
            // GetFileTimeStampRaw -> {created, modified, accessed, is_valid}
            14 => reply(p, |p| match fs::metadata(p) {
                Ok(m) => {
                    let secs = |t: std::io::Result<std::time::SystemTime>| {
                        t.ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0)
                    };
                    let mut v = Vec::with_capacity(0x20);
                    v.extend_from_slice(&secs(m.created()).to_le_bytes());
                    v.extend_from_slice(&secs(m.modified()).to_le_bytes());
                    v.extend_from_slice(&secs(m.accessed()).to_le_bytes());
                    v.extend_from_slice(&[1, 0, 0, 0, 0, 0, 0, 0]);
                    Reply::ok().with_data(&v)
                }
                Err(e) => Reply::err(io_err(&e)),
            }),
            // GetFileSystemAttribute (0xC0 bytes): no name or path length
            // limits given (SDK 20 asks; KINGDOM HEARTS HD 1.5+2.5 ReMIX read
            // the empty reply's leftovers as one and crashed).
            16 => Reply::ok().with_data(&[0u8; 0xC0]),
            c => unknown(ctx, "IFileSystem", c),
        }
    }
}

fn unit(r: std::io::Result<()>) -> Reply {
    match r {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(io_err(&e)),
    }
}

struct OpenFile {
    file: File,
    /// The save data it belongs to, and its path.
    save: Option<(PathBuf, PathBuf)>,
}

impl OpenFile {
    fn change(&mut self, f: impl FnOnce(&mut File) -> std::io::Result<()>) -> Reply {
        let file = &mut self.file;
        match &self.save {
            Some((root, path)) => crate::saveinfo::write(root, || {
                crate::saveinfo::changed_file(path);
                unit(f(file))
            })
            .unwrap_or_else(Reply::ok),
            None => unit(f(file)),
        }
    }
}

impl Service for OpenFile {
    fn name(&self) -> &str {
        "IFile"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        // Read/Write args: u32 option, u32 pad, s64 offset, s64 size
        let (offset, size) = (req.arg_u64(8), req.arg_u64(16));
        match req.cmd {
            0 => {
                let Some(b) = req.out_buffer(0) else { return Reply::err(INVALID_PATH) };
                let n = size.min(b.size) as usize;
                let mut buf = vec![0u8; n];
                let read = self.file.seek(SeekFrom::Start(offset)).and_then(|_| {
                    let mut total = 0;
                    while total < n {
                        match self.file.read(&mut buf[total..])? {
                            0 => break,
                            k => total += k,
                        }
                    }
                    Ok(total)
                });
                match read {
                    Ok(k) => match ctx.mem.write(b.addr, &buf[..k]) {
                        Ok(()) => Reply::ok().u64(k as u64),
                        Err(e) => Reply::err(e),
                    },
                    Err(e) => Reply::err(io_err(&e)),
                }
            }
            1 => {
                let Some(b) = req.in_buffer(0) else { return Reply::err(INVALID_PATH) };
                let data = match ctx.mem.read_vec(b.addr, size.min(b.size) as usize) {
                    Ok(d) => d,
                    Err(e) => return Reply::err(e),
                };
                self.change(|f| f.seek(SeekFrom::Start(offset)).and_then(|_| f.write_all(&data)))
            }
            2 => unit(self.file.flush()),
            3 => self.change(|f| f.set_len(req.arg_u64(0))),
            4 => match self.file.metadata() {
                Ok(m) => Reply::ok().u64(m.len()),
                Err(e) => Reply::err(io_err(&e)),
            },
            c => unknown(ctx, "IFile", c),
        }
    }
}

struct Directory {
    /// Pre-encoded FsDirectoryEntry records (0x310 bytes each).
    entries: Vec<Vec<u8>>,
    next: usize,
}

impl Directory {
    fn open(p: &Path, mode: u32) -> Result<Directory, u32> {
        let rd = fs::read_dir(p).map_err(|e| io_err(&e))?;
        let mut entries = Vec::new();
        for e in rd.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            let is_dir = meta.is_dir();
            if (is_dir && mode & 1 == 0) || (!is_dir && mode & 2 == 0) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let mut rec = vec![0u8; 0x310];
            let n = name.len().min(MAX_PATH - 1);
            rec[..n].copy_from_slice(&name.as_bytes()[..n]);
            rec[0x304] = if is_dir { 0 } else { 1 };
            let size = if is_dir || mode & 0x8000_0000 != 0 { 0 } else { meta.len() };
            rec[0x308..0x310].copy_from_slice(&size.to_le_bytes());
            entries.push(rec);
        }
        Ok(Directory { entries, next: 0 })
    }
}

/// ISaveDataInfoReader: the records of save_infos, handed out in turn.
struct SaveDataInfoReader {
    entries: Vec<[u8; 0x60]>,
    next: usize,
}

impl Service for SaveDataInfoReader {
    fn name(&self) -> &str {
        "ISaveDataInfoReader"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // ReadSaveDataInfo: as many as fit, then 0 when all were read.
            0 => {
                let cap = req.out_buffer(0).map(|b| b.size as usize / 0x60).unwrap_or(0);
                let take = cap.min(self.entries.len() - self.next);
                let data: Vec<u8> = self.entries[self.next..self.next + take].concat();
                if take > 0
                    && let Err(e) = write_out(ctx, req, 0, &data)
                {
                    return Reply::err(e);
                }
                self.next += take;
                Reply::ok().u64(take as u64)
            }
            c => unknown(ctx, "ISaveDataInfoReader", c),
        }
    }
}

impl Service for Directory {
    fn name(&self) -> &str {
        "IDirectory"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => {
                let cap = req.out_buffer(0).map(|b| b.size as usize / 0x310).unwrap_or(0);
                let take = cap.min(self.entries.len() - self.next);
                let data: Vec<u8> = self.entries[self.next..self.next + take].concat();
                if take > 0
                    && let Err(e) = write_out(ctx, req, 0, &data)
                {
                    return Reply::err(e);
                }
                self.next += take;
                Reply::ok().u64(take as u64)
            }
            1 => Reply::ok().u64(self.entries.len() as u64),
            c => unknown(ctx, "IDirectory", c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_stay_inside_root() {
        let root = Path::new("root");
        assert_eq!(resolve(root, "/switch/a.txt"), Some(root.join("switch").join("a.txt")));
        assert_eq!(resolve(root, "sdmc:/x/./y"), Some(root.join("x").join("y")));
        assert_eq!(resolve(root, "/"), Some(root.to_path_buf()));
        assert_eq!(resolve(root, "/../etc/passwd"), None);
        assert_eq!(resolve(root, "/a/../../b"), None);
        assert_eq!(resolve(root, "/C:/Windows"), None);
        assert_eq!(resolve(root, "/a\\..\\b"), None);
    }
}
