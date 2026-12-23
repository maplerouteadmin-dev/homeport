//! A game's RomFS image with files from mod folders laid over it ("layered
//! RomFS", as Atmosphère's LayeredFS and the emulators do it).
//!
//! The game reads its RomFS as one image and walks its tables itself, so
//! the mods are laid over at the image level: a new image whose tables list
//! the merged tree, whose file data is the original image's (unchanged
//! files keep their places) and, after it, the mods' files, read from the
//! host folders when the game reads them. Nothing is copied: only the new
//! tables are kept in memory.
//!
//! Each mod is a folder laid out like the RomFS (`romfs/` of a mod). Later
//! mods win over earlier ones; a file a mod has replaces the game's, a file
//! the game doesn't have is added (folders too), and folder listings show
//! both.

use crate::{Result, invalid};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const NONE: u32 = 0xffff_ffff;
const HEADER: u64 = 0x50;
/// Tables bigger than this are not a RomFS (a big game's are a few MB).
const MAX_TABLE: u64 = 512 << 20;

enum Src {
    /// In the original image, at this offset in its file data.
    Base { off: u64, size: u64 },
    /// A mod's file.
    Host { path: PathBuf, size: u64 },
}

struct D {
    name: Vec<u8>,
    dirs: Vec<usize>,
    files: Vec<usize>,
}

struct F {
    name: Vec<u8>,
    src: Src,
}

/// What laying the mods over the image changed: RomFS paths
/// (`/ui/font.bfttf`).
#[derive(Debug, Default, Clone)]
pub struct Changes {
    pub replaced: Vec<String>,
    pub added: Vec<String>,
    /// Mod files left out, and why (a file where the game has a folder).
    pub skipped: Vec<String>,
}

struct Added {
    at: u64,
    size: u64,
    path: PathBuf,
    /// Read at least once (for `first_reads`).
    read: std::sync::atomic::AtomicBool,
}

/// The layered image. `read_at` serves it; `size` is its length.
pub struct Layered {
    base: File,
    header: [u8; HEADER as usize],
    /// Image bytes [HEADER, base_end) are the original image's.
    base_end: u64,
    /// The mods' files, by place in the image.
    added: Vec<Added>,
    meta_at: u64,
    meta: Vec<u8>,
    size: u64,
    pub changes: Changes,
}

fn u32at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}
fn u64at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

/// The RomFS path hash (as Nintendo's file system driver computes it).
pub fn path_hash(parent: u32, name: &[u8]) -> u32 {
    let mut h = parent ^ 123456789;
    for &c in name {
        h = h.rotate_right(5);
        h ^= c as u32;
    }
    h
}

/// How many hash buckets a table of `n` entries gets.
fn bucket_count(n: usize) -> u32 {
    let n = n as u32;
    if n < 3 {
        return 3;
    }
    if n < 19 {
        return n | 1;
    }
    let mut c = n;
    while [2, 3, 5, 7, 11, 13, 17].iter().any(|p| c % p == 0) {
        c += 1;
    }
    c
}

fn align(v: u64, a: u64) -> u64 {
    v.div_ceil(a) * a
}

/// Reads `buf.len()` bytes at `offset` without a shared position.
pub fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
    }
    #[cfg(windows)]
    {
        let mut done = 0;
        while done < buf.len() {
            match std::os::windows::fs::FileExt::seek_read(file, &mut buf[done..], offset + done as u64)? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(())
    }
}

/// Names that file browsers leave in folders, never part of a mod.
fn junk(name: &str) -> bool {
    name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db") || name == ".DS_Store"
}

struct Tree {
    dirs: Vec<D>,
    files: Vec<F>,
}

impl Tree {
    fn read(base: &mut File) -> Result<(Tree, [u8; HEADER as usize])> {
        let mut h = [0u8; HEADER as usize];
        base.seek(SeekFrom::Start(0))?;
        base.read_exact(&mut h)?;
        let at = |o| u64at(&h, o).unwrap_or(0);
        if at(0) < HEADER {
            return Err(invalid("RomFS", "header is too small"));
        }
        let table = |base: &mut File, off: u64, size: u64| -> Result<Vec<u8>> {
            if size > MAX_TABLE {
                return Err(invalid("RomFS", "table is too big"));
            }
            let mut v = vec![0u8; size as usize];
            base.seek(SeekFrom::Start(off))?;
            base.read_exact(&mut v)?;
            Ok(v)
        };
        let dmeta = table(base, at(0x18), at(0x20))?;
        let fmeta = table(base, at(0x38), at(0x40))?;
        let mut t = Tree { dirs: Vec::new(), files: Vec::new() };
        let mut seen = std::collections::HashSet::new();
        t.read_dir(&dmeta, &fmeta, 0, &mut seen)?;
        Ok((t, h))
    }

    fn read_dir(&mut self, dmeta: &[u8], fmeta: &[u8], off: u32, seen: &mut std::collections::HashSet<u32>) -> Result<usize> {
        let bad = || invalid("RomFS", "directory entry out of bounds");
        if !seen.insert(off) {
            return Err(invalid("RomFS", "directory cycle"));
        }
        let o = off as usize;
        let n = u32at(dmeta, o + 0x14).ok_or_else(bad)? as usize;
        let name = dmeta.get(o + 0x18..o + 0x18 + n).ok_or_else(bad)?.to_vec();
        let (child_dir, mut child_file) = (u32at(dmeta, o + 8).ok_or_else(bad)?, u32at(dmeta, o + 12).ok_or_else(bad)?);
        let me = self.dirs.len();
        self.dirs.push(D { name, dirs: Vec::new(), files: Vec::new() });
        let mut fseen = std::collections::HashSet::new();
        while child_file != NONE {
            if !fseen.insert(child_file) {
                return Err(invalid("RomFS", "file sibling cycle"));
            }
            let bad = || invalid("RomFS", "file entry out of bounds");
            let o = child_file as usize;
            let n = u32at(fmeta, o + 0x1c).ok_or_else(bad)? as usize;
            let name = fmeta.get(o + 0x20..o + 0x20 + n).ok_or_else(bad)?.to_vec();
            let (off, size) = (u64at(fmeta, o + 8).ok_or_else(bad)?, u64at(fmeta, o + 16).ok_or_else(bad)?);
            self.dirs[me].files.push(self.files.len());
            self.files.push(F { name, src: Src::Base { off, size } });
            child_file = u32at(fmeta, o + 4).ok_or_else(bad)?;
        }
        let mut child = child_dir;
        while child != NONE {
            let d = self.read_dir(dmeta, fmeta, child, seen)?;
            self.dirs[me].dirs.push(d);
            child = u32at(dmeta, child as usize + 4).ok_or_else(bad)?;
        }
        Ok(me)
    }

    /// The child folder (`dir`) or file of `d` named `name`: exactly, else
    /// in any case (a mod unpacked on Windows can differ in case).
    fn find(&self, d: usize, name: &[u8], dir: bool) -> Option<usize> {
        let names: Vec<(usize, &[u8])> = if dir {
            self.dirs[d].dirs.iter().map(|&i| (i, &self.dirs[i].name[..])).collect()
        } else {
            self.dirs[d].files.iter().map(|&i| (i, &self.files[i].name[..])).collect()
        };
        // In any case: Unicode case folding for UTF-8 names (`CAFÉ` is
        // `café`); a name that isn't UTF-8 only matches byte for byte.
        let fold = |b: &[u8]| std::str::from_utf8(b).ok().map(str::to_lowercase);
        names.iter().find(|(_, n)| *n == name).or_else(|| {
            let want = fold(name)?;
            names.iter().find(|(_, n)| fold(n).as_ref() == Some(&want))
        })
        .map(|(i, _)| *i)
    }

    fn overlay(&mut self, d: usize, host: &Path, guest: &str, changes: &mut Changes) -> io::Result<()> {
        let mut entries: Vec<_> = std::fs::read_dir(host)?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let Some(name) = e.file_name().to_str().map(str::to_owned) else {
                changes.skipped.push(format!("{}: the name isn't Unicode", e.path().display()));
                continue;
            };
            if junk(&name) {
                continue;
            }
            let path = e.path();
            let gpath = format!("{guest}/{name}");
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            let key = name.as_bytes();
            if meta.is_dir() {
                if self.find(d, key, false).is_some() {
                    changes.skipped.push(format!("{gpath}: a folder where the game has a file"));
                    continue;
                }
                let child = match self.find(d, key, true) {
                    Some(c) => c,
                    None => {
                        let c = self.dirs.len();
                        self.dirs.push(D { name: key.to_vec(), dirs: Vec::new(), files: Vec::new() });
                        self.dirs[d].dirs.push(c);
                        c
                    }
                };
                let gpath = format!("{guest}/{}", String::from_utf8_lossy(&self.dirs[child].name));
                self.overlay(child, &path, &gpath, changes)?;
            } else {
                if self.find(d, key, true).is_some() {
                    changes.skipped.push(format!("{gpath}: a file where the game has a folder"));
                    continue;
                }
                let src = Src::Host { path, size: meta.len() };
                match self.find(d, key, false) {
                    Some(f) => {
                        // A file an earlier mod already replaced or added is
                        // counted once (the later mod still wins).
                        let first = matches!(self.files[f].src, Src::Base { .. });
                        self.files[f].src = src;
                        if first {
                            changes.replaced.push(format!("{guest}/{}", String::from_utf8_lossy(&self.files[f].name)));
                        }
                    }
                    None => {
                        self.dirs[d].files.push(self.files.len());
                        self.files.push(F { name: key.to_vec(), src });
                        changes.added.push(gpath);
                    }
                }
            }
        }
        Ok(())
    }
}

fn entry_len(fixed: u64, name: &[u8]) -> u64 {
    fixed + align(name.len() as u64, 4)
}

impl Layered {
    /// The image at `base` with the mod folders `mods` (each laid out like
    /// the RomFS; later ones win) laid over it.
    pub fn build(base: &Path, mods: &[PathBuf]) -> Result<Layered> {
        let mut file = File::open(base)?;
        let (mut t, header) = Tree::read(&mut file)?;
        let data_off = u64at(&header, 0x48).unwrap_or(0);
        // The file data starts after the header (the mods' files are placed
        // relative to it).
        if data_off < HEADER {
            return Err(invalid("RomFS", "file data starts inside the header"));
        }
        let mut changes = Changes::default();
        for m in mods {
            t.overlay(0, m, "", &mut changes)?;
        }
        // Order of the entries: folders depth first from the root (at 0).
        let mut dorder = Vec::new();
        let mut stack = vec![0usize];
        while let Some(d) = stack.pop() {
            dorder.push(d);
            stack.extend(t.dirs[d].dirs.iter().rev());
        }
        let mut doff = vec![0u32; t.dirs.len()];
        let mut at = 0u64;
        for &d in &dorder {
            doff[d] = at as u32;
            at += entry_len(0x18, &t.dirs[d].name);
        }
        let dmeta_size = at;
        let mut foff = vec![0u32; t.files.len()];
        let mut fparent = vec![0u32; t.files.len()];
        let mut forder = Vec::new();
        at = 0;
        for &d in &dorder {
            for &f in &t.dirs[d].files {
                foff[f] = at as u32;
                fparent[f] = doff[d];
                forder.push(f);
                at += entry_len(0x20, &t.files[f].name);
            }
        }
        let fmeta_size = at;
        if dmeta_size > u32::MAX as u64 || fmeta_size > u32::MAX as u64 {
            return Err(invalid("RomFS", "too many files"));
        }
        // File data: the original's as it is, then the mods' files.
        let base_rel_end = t
            .files
            .iter()
            .filter_map(|f| match f.src {
                Src::Base { off, size } => Some(off + size),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        // At least up to the file data's start: with every original file
        // replaced (or none at all) the original's part ends there.
        let base_end = data_off.checked_add(base_rel_end).ok_or_else(|| invalid("RomFS", "file entry out of bounds"))?.max(data_off);
        let mut next = align(base_end, 0x10) - data_off;
        let mut data = vec![0u64; t.files.len()];
        let mut added = Vec::new();
        for &f in &forder {
            data[f] = match &t.files[f].src {
                Src::Base { off, .. } => *off,
                Src::Host { path, size } => {
                    let o = next;
                    added.push(Added { at: data_off + o, size: *size, path: path.clone(), read: Default::default() });
                    next = align(o + size, 0x10);
                    o
                }
            };
        }
        let meta_at = align(data_off + next, 0x10).max(align(base_end, 0x10));
        // The tables: folder hashes, folders, file hashes, files.
        let (dcount, fcount) = (bucket_count(t.dirs.len()), bucket_count(t.files.len()));
        let mut dhash = vec![NONE; dcount as usize];
        let mut fhash = vec![NONE; fcount as usize];
        let mut dmeta = Vec::with_capacity(dmeta_size as usize);
        let mut dparent = vec![0u32; t.dirs.len()];
        let mut dsibling = vec![NONE; t.dirs.len()];
        for d in 0..t.dirs.len() {
            let kids = &t.dirs[d].dirs;
            for (i, &k) in kids.iter().enumerate() {
                dparent[k] = doff[d];
                dsibling[k] = kids.get(i + 1).map_or(NONE, |&s| doff[s]);
            }
        }
        let put = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
        for &d in &dorder {
            let e = &t.dirs[d];
            let b = (path_hash(dparent[d], &e.name) % dcount) as usize;
            put(&mut dmeta, dparent[d]);
            put(&mut dmeta, dsibling[d]);
            put(&mut dmeta, e.dirs.first().map_or(NONE, |&c| doff[c]));
            put(&mut dmeta, e.files.first().map_or(NONE, |&c| foff[c]));
            put(&mut dmeta, dhash[b]);
            dhash[b] = doff[d];
            put(&mut dmeta, e.name.len() as u32);
            dmeta.extend_from_slice(&e.name);
            dmeta.resize(align(dmeta.len() as u64, 4) as usize, 0);
        }
        let mut fmeta = Vec::with_capacity(fmeta_size as usize);
        let mut fsibling = vec![NONE; t.files.len()];
        for d in &t.dirs {
            for (i, &f) in d.files.iter().enumerate() {
                fsibling[f] = d.files.get(i + 1).map_or(NONE, |&s| foff[s]);
            }
        }
        for &f in &forder {
            let e = &t.files[f];
            let size = match e.src {
                Src::Base { size, .. } | Src::Host { size, .. } => size,
            };
            let b = (path_hash(fparent[f], &e.name) % fcount) as usize;
            put(&mut fmeta, fparent[f]);
            put(&mut fmeta, fsibling[f]);
            fmeta.extend_from_slice(&data[f].to_le_bytes());
            fmeta.extend_from_slice(&size.to_le_bytes());
            put(&mut fmeta, fhash[b]);
            fhash[b] = foff[f];
            put(&mut fmeta, e.name.len() as u32);
            fmeta.extend_from_slice(&e.name);
            fmeta.resize(align(fmeta.len() as u64, 4) as usize, 0);
        }
        let mut meta = Vec::new();
        let mut h = [0u8; HEADER as usize];
        let mut field = |o: usize, v: u64| h[o..o + 8].copy_from_slice(&v.to_le_bytes());
        field(0, HEADER);
        let mut place = |meta: &mut Vec<u8>, part: &[u8], o: usize| {
            field(o, meta_at + meta.len() as u64);
            field(o + 8, part.len() as u64);
            meta.extend_from_slice(part);
        };
        let words = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        place(&mut meta, &words(&dhash), 0x08);
        place(&mut meta, &dmeta, 0x18);
        place(&mut meta, &words(&fhash), 0x28);
        place(&mut meta, &fmeta, 0x38);
        field(0x48, data_off);
        let size = meta_at + meta.len() as u64;
        Ok(Layered { base: file, header: h, base_end, added, meta_at, meta, size, changes })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Fills `buf` from the image at `offset`.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.read_noting(offset, buf, &mut |_| {})
    }

    /// `read_at`, calling `first` with each mod file read for the first
    /// time (to say in the log that a mod's file was used).
    pub fn read_noting(&self, offset: u64, buf: &mut [u8], first: &mut dyn FnMut(&Path)) -> io::Result<()> {
        let mut done = 0usize;
        while done < buf.len() {
            let off = offset + done as u64;
            let out = &mut buf[done..];
            let left = out.len() as u64;
            let n = if off < HEADER {
                let n = left.min(HEADER - off) as usize;
                out[..n].copy_from_slice(&self.header[off as usize..off as usize + n]);
                n
            } else if off < self.base_end {
                let n = left.min(self.base_end - off) as usize;
                read_exact_at(&self.base, off, &mut out[..n])?;
                n
            } else if off >= self.meta_at {
                let i = (off - self.meta_at) as usize;
                if i >= self.meta.len() {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                let n = (left as usize).min(self.meta.len() - i);
                out[..n].copy_from_slice(&self.meta[i..i + n]);
                n
            } else {
                let i = self.added.partition_point(|a| a.at + a.size <= off);
                match self.added.get(i) {
                    Some(a) if a.at <= off => {
                        let n = left.min(a.at + a.size - off) as usize;
                        let f = File::open(&a.path)?;
                        read_exact_at(&f, off - a.at, &mut out[..n])?;
                        if !a.read.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            first(&a.path);
                        }
                        n
                    }
                    // Padding between files.
                    next => {
                        let end = next.map_or(self.meta_at, |a| a.at);
                        let n = left.min(end - off) as usize;
                        out[..n].fill(0);
                        n
                    }
                }
            };
            done += n;
        }
        Ok(())
    }
}

/// Finds a file through the image's hash tables, as the game's file system
/// driver does: its offset in the file data and size. (A check that the
/// tables are right.)
pub fn lookup<R: Read + Seek>(r: &mut R, path: &str) -> Result<Option<(u64, u64)>> {
    let mut h = [0u8; HEADER as usize];
    r.seek(SeekFrom::Start(0))?;
    r.read_exact(&mut h)?;
    let at = |o| u64at(&h, o).unwrap_or(0);
    let mut table = |off: u64, size: u64| -> Result<Vec<u8>> {
        if size > MAX_TABLE {
            return Err(invalid("RomFS", "table is too big"));
        }
        let mut v = vec![0u8; size as usize];
        r.seek(SeekFrom::Start(off))?;
        r.read_exact(&mut v)?;
        Ok(v)
    };
    let (dh, dm, fh, fm) = (table(at(0x08), at(0x10))?, table(at(0x18), at(0x20))?, table(at(0x28), at(0x30))?, table(at(0x38), at(0x40))?);
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let Some(file) = parts.pop() else { return Ok(None) };
    let bad = || invalid("RomFS", "hash chain out of bounds");
    let mut dir = 0u32;
    for p in parts {
        let mut e = u32at(&dh, (path_hash(dir, p.as_bytes()) % (dh.len() as u32 / 4)) as usize * 4).ok_or_else(bad)?;
        loop {
            if e == NONE {
                return Ok(None);
            }
            let o = e as usize;
            let n = u32at(&dm, o + 0x14).ok_or_else(bad)? as usize;
            if u32at(&dm, o).ok_or_else(bad)? == dir && dm.get(o + 0x18..o + 0x18 + n) == Some(p.as_bytes()) {
                break;
            }
            e = u32at(&dm, o + 0x10).ok_or_else(bad)?;
        }
        dir = e;
    }
    let mut e = u32at(&fh, (path_hash(dir, file.as_bytes()) % (fh.len() as u32 / 4)) as usize * 4).ok_or_else(bad)?;
    while e != NONE {
        let o = e as usize;
        let n = u32at(&fm, o + 0x1c).ok_or_else(bad)? as usize;
        if u32at(&fm, o).ok_or_else(bad)? == dir && fm.get(o + 0x20..o + 0x20 + n) == Some(file.as_bytes()) {
            return Ok(Some((u64at(&fm, o + 8).ok_or_else(bad)?, u64at(&fm, o + 16).ok_or_else(bad)?)));
        }
        e = u32at(&fm, o + 0x18).ok_or_else(bad)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romfs::RomFs;
    use std::io::Cursor;

    /// A scratch folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-layer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(root: &Path, rel: &str, data: &[u8]) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    /// A RomFS image of the files under `src`, built with no mods laid
    /// over an empty image (so the builder makes the base too).
    fn image_of(dir: &Path, src: &Path) -> PathBuf {
        // An empty image: just a root folder.
        let mut b = vec![0u8; 0x200];
        let field = |b: &mut Vec<u8>, o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        field(&mut b, 0, 0x50);
        field(&mut b, 0x08, 0x100);
        field(&mut b, 0x10, 12);
        field(&mut b, 0x18, 0x110);
        field(&mut b, 0x20, 0x18);
        field(&mut b, 0x28, 0x130);
        field(&mut b, 0x30, 12);
        field(&mut b, 0x38, 0x140);
        field(&mut b, 0x40, 0);
        field(&mut b, 0x48, 0x200);
        b[0x100..0x10c].fill(0xff);
        b[0x130..0x13c].fill(0xff);
        b[0x110..0x114].copy_from_slice(&0u32.to_le_bytes());
        b[0x114..0x128].fill(0xff);
        b[0x124..0x128].copy_from_slice(&0u32.to_le_bytes());
        let empty = dir.join("empty.bin");
        std::fs::write(&empty, &b).unwrap();
        let l = Layered::build(&empty, &[src.to_path_buf()]).unwrap();
        let out = dir.join("base.bin");
        std::fs::write(&out, whole(&l)).unwrap();
        out
    }

    fn whole(l: &Layered) -> Vec<u8> {
        let mut v = vec![0u8; l.size() as usize];
        l.read_at(0, &mut v).unwrap();
        v
    }

    /// Every file of the image: path, contents.
    fn files(img: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut c = Cursor::new(img.to_vec());
        let rom = RomFs::parse(&mut c).unwrap();
        let mut out: Vec<_> = rom
            .files(&mut c)
            .unwrap()
            .into_iter()
            .map(|(p, at, size)| {
                let p = p.to_string_lossy().replace('\\', "/");
                // The hash tables find it too, at the same place.
                let (off, sz) = lookup(&mut c, &p).unwrap().unwrap_or_else(|| panic!("{p} not found by hash"));
                assert_eq!((off + u64at(img, 0x48).unwrap(), sz), (at, size), "{p}");
                (p, img[at as usize..(at + size) as usize].to_vec())
            })
            .collect();
        out.sort();
        out
    }

    fn base(dir: &Path) -> PathBuf {
        let src = dir.join("src");
        write(&src, "ui/font.bin", b"original font");
        write(&src, "ui/title.png", b"title picture");
        write(&src, "data/a.txt", b"aaaa");
        write(&src, "top.txt", b"top");
        image_of(dir, &src)
    }

    #[test]
    fn no_mods_keeps_every_file() {
        let d = scratch("none");
        let b = base(&d);
        let l = Layered::build(&b, &[]).unwrap();
        let f = files(&whole(&l));
        assert_eq!(f, files(&std::fs::read(&b).unwrap()));
        assert_eq!(f.len(), 4);
        assert!(l.changes.replaced.is_empty() && l.changes.added.is_empty());
    }

    #[test]
    fn mod_file_replaces_and_adds() {
        let d = scratch("over");
        let b = base(&d);
        let m1 = d.join("m1");
        write(&m1, "ui/font.bin", b"a bigger replacement font than before");
        write(&m1, "ui/new/extra.dat", b"new file");
        write(&m1, "data/b.txt", b"bbb");
        let m2 = d.join("m2");
        write(&m2, "ui/font.bin", b"second wins");
        write(&m2, "UI/title.png", b"case differs"); // matches ui/ in any case
        let l = Layered::build(&b, &[m1, m2]).unwrap();
        let f = files(&whole(&l));
        let get = |p: &str| f.iter().find(|(n, _)| n == p).map(|(_, d)| d.clone());
        assert_eq!(get("ui/font.bin").unwrap(), b"second wins");
        assert_eq!(get("ui/title.png").unwrap(), b"case differs");
        assert_eq!(get("ui/new/extra.dat").unwrap(), b"new file");
        assert_eq!(get("data/a.txt").unwrap(), b"aaaa");
        assert_eq!(get("top.txt").unwrap(), b"top");
        // Merged listing: data/ has the game's file and the mod's.
        assert_eq!(get("data/b.txt").unwrap(), b"bbb");
        assert_eq!(f.len(), 6);
        assert!(l.changes.added.contains(&"/ui/new/extra.dat".to_string()));
        assert!(l.changes.replaced.contains(&"/ui/title.png".to_string()));
        // Each file counted once: ui/font.bin is in both mods, but one file
        // of the game was replaced; ui/new/extra.dat is only added.
        assert_eq!(l.changes.replaced.iter().filter(|p| p.as_str() == "/ui/font.bin").count(), 1);
        assert_eq!(l.changes.replaced.len(), 2, "{:?}", l.changes.replaced);
        assert_eq!(l.changes.added.len(), 2, "{:?}", l.changes.added);
    }

    #[test]
    fn reads_across_pieces() {
        let d = scratch("pieces");
        let b = base(&d);
        let m = d.join("m");
        write(&m, "ui/font.bin", b"0123456789abcdefXYZ");
        let l = Layered::build(&b, &[m]).unwrap();
        let all = whole(&l);
        // Any piece read on its own matches the whole.
        for start in (0..all.len()).step_by(7) {
            for len in [1usize, 3, 16, 100] {
                let len = len.min(all.len() - start);
                let mut v = vec![0u8; len];
                l.read_at(start as u64, &mut v).unwrap();
                assert_eq!(v, all[start..start + len]);
            }
        }
        let mut past = [0u8; 4];
        assert!(l.read_at(l.size() - 2, &mut past).is_err());
    }

    #[test]
    fn every_original_file_replaced() {
        let d = scratch("allrep");
        let src = d.join("src");
        write(&src, "ui/font.bin", b"original font");
        let b = image_of(&d, &src);
        let m = d.join("m");
        write(&m, "ui/font.bin", b"the only file, replaced");
        let l = Layered::build(&b, &[m]).unwrap();
        assert_eq!(files(&whole(&l)), [("ui/font.bin".to_string(), b"the only file, replaced".to_vec())]);
        // An empty game RomFS with a mod.
        let e = d.join("e");
        write(&e, "added.bin", b"added");
        let l = Layered::build(&d.join("empty.bin"), &[e]).unwrap();
        assert_eq!(files(&whole(&l)), [("added.bin".to_string(), b"added".to_vec())]);
        // File data said to start inside the header: refused, not wrapped.
        let mut bad = std::fs::read(&b).unwrap();
        bad[0x48..0x50].copy_from_slice(&0x10u64.to_le_bytes());
        std::fs::write(d.join("bad.bin"), &bad).unwrap();
        assert!(Layered::build(&d.join("bad.bin"), &[]).is_err());
    }

    #[test]
    fn case_differs_beyond_ascii() {
        let d = scratch("unicode");
        let src = d.join("src");
        write(&src, "ui/café.bin", b"original");
        let b = image_of(&d, &src);
        let m = d.join("m");
        write(&m, "UI/CAFÉ.bin", b"replaced");
        let l = Layered::build(&b, &[m]).unwrap();
        assert_eq!(files(&whole(&l)), [("ui/café.bin".to_string(), b"replaced".to_vec())]);
        assert_eq!(l.changes.replaced, ["/ui/café.bin"]);
    }

    #[test]
    fn file_where_game_has_folder_is_skipped() {
        let d = scratch("clash");
        let b = base(&d);
        let m = d.join("m");
        write(&m, "ui", b"not a folder");
        let l = Layered::build(&b, &[m]).unwrap();
        assert_eq!(files(&whole(&l)).len(), 4);
        assert_eq!(l.changes.skipped.len(), 1);
    }

    /// SWRC_TEST_ROMFS=<a game's romfs.bin>: the hash function and the
    /// rebuilt tables agree with Nintendo's (every file found by hash, in
    /// the original and the rebuilt image).
    #[test]
    #[ignore]
    fn real_image() {
        let Some(p) = std::env::var_os("SWRC_TEST_ROMFS") else { return };
        let p = PathBuf::from(p);
        let mut f = File::open(&p).unwrap();
        let rom = RomFs::parse(&mut f).unwrap();
        let list = rom.files(&mut f).unwrap();
        let data_off = {
            let mut h = [0u8; 0x50];
            f.seek(SeekFrom::Start(0)).unwrap();
            f.read_exact(&mut h).unwrap();
            u64at(&h, 0x48).unwrap()
        };
        for (path, at, size) in &list {
            let s = path.to_string_lossy().replace('\\', "/");
            assert_eq!(lookup(&mut f, &s).unwrap(), Some((at - data_off, *size)), "{s} in the original");
        }
        let t = std::time::Instant::now();
        let l = Layered::build(&p, &[]).unwrap();
        eprintln!("{} files, rebuilt in {:?}, tables {} KB", list.len(), t.elapsed(), l.meta.len() / 1024);
        // The rebuilt tables, read through a reader over the layered image.
        struct R<'a>(&'a Layered, u64);
        impl Read for R<'_> {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                let n = (b.len() as u64).min(self.0.size() - self.1) as usize;
                self.0.read_at(self.1, &mut b[..n])?;
                self.1 += n as u64;
                Ok(n)
            }
        }
        impl Seek for R<'_> {
            fn seek(&mut self, s: SeekFrom) -> io::Result<u64> {
                if let SeekFrom::Start(o) = s {
                    self.1 = o;
                }
                Ok(self.1)
            }
        }
        let mut r = R(&l, 0);
        let rom2 = RomFs::parse(&mut r).unwrap();
        let mut list2 = rom2.files(&mut r).unwrap();
        let mut list1 = list.clone();
        list1.sort();
        list2.sort();
        assert_eq!(list1, list2);
        for (path, at, size) in list1.iter().step_by(37) {
            let s = path.to_string_lossy().replace('\\', "/");
            assert_eq!(lookup(&mut r, &s).unwrap(), Some((at - data_off, *size)), "{s} rebuilt");
            let n = (*size).min(4096) as usize;
            let (mut a, mut b) = (vec![0u8; n], vec![0u8; n]);
            read_exact_at(&f, *at, &mut a).unwrap();
            l.read_at(*at, &mut b).unwrap();
            assert_eq!(a, b, "{s} data");
        }
    }
}
