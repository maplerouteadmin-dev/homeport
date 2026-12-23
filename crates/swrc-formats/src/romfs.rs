use crate::{Result, invalid};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const NONE: u32 = 0xffff_ffff;
#[derive(Clone, Debug)]
struct Dir {
    sibling: u32,
    child_dir: u32,
    child_file: u32,
    name: String,
}
#[derive(Clone, Debug)]
struct FileEntry {
    sibling: u32,
    offset: u64,
    size: u64,
    name: String,
}
#[derive(Clone, Debug)]
pub struct RomFs {
    dir_meta: u64,
    dir_meta_size: u64,
    file_meta: u64,
    file_meta_size: u64,
    file_data: u64,
}

fn u64at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}
impl RomFs {
    pub fn parse<R: Read + Seek>(r: &mut R) -> Result<Self> {
        r.seek(SeekFrom::Start(0))?;
        let mut h = [0u8; 0x50];
        r.read_exact(&mut h)?;
        let hs = u64at(&h, 0);
        if hs < 0x50 {
            return Err(invalid("RomFS", "header is too small"));
        }
        Ok(Self {
            dir_meta: u64at(&h, 0x18),
            dir_meta_size: u64at(&h, 0x20),
            file_meta: u64at(&h, 0x38),
            file_meta_size: u64at(&h, 0x40),
            file_data: u64at(&h, 0x48),
        })
    }
    fn dir<R: Read + Seek>(&self, r: &mut R, off: u32) -> Result<Dir> {
        let off = off as u64;
        if off + 0x18 > self.dir_meta_size {
            return Err(invalid("RomFS", "directory metadata offset out of bounds"));
        }
        r.seek(SeekFrom::Start(self.dir_meta + off))?;
        let mut h = [0u8; 0x18];
        r.read_exact(&mut h)?;
        let n = u32::from_le_bytes(h[0x14..0x18].try_into().unwrap()) as usize;
        if off + 0x18 + n as u64 > self.dir_meta_size {
            return Err(invalid("RomFS", "directory name out of bounds"));
        }
        let mut name = vec![0; n];
        r.read_exact(&mut name)?;
        Ok(Dir {
            sibling: u32::from_le_bytes(h[4..8].try_into().unwrap()),
            child_dir: u32::from_le_bytes(h[8..12].try_into().unwrap()),
            child_file: u32::from_le_bytes(h[12..16].try_into().unwrap()),
            name: std::str::from_utf8(&name).map_err(|_| invalid("RomFS", "directory name is not UTF-8"))?.into(),
        })
    }
    fn file<R: Read + Seek>(&self, r: &mut R, off: u32) -> Result<FileEntry> {
        let off = off as u64;
        if off + 0x20 > self.file_meta_size {
            return Err(invalid("RomFS", "file metadata offset out of bounds"));
        }
        r.seek(SeekFrom::Start(self.file_meta + off))?;
        let mut h = [0u8; 0x20];
        r.read_exact(&mut h)?;
        let n = u32::from_le_bytes(h[0x1c..0x20].try_into().unwrap()) as usize;
        if off + 0x20 + n as u64 > self.file_meta_size {
            return Err(invalid("RomFS", "file name out of bounds"));
        }
        let mut name = vec![0; n];
        r.read_exact(&mut name)?;
        Ok(FileEntry {
            sibling: u32::from_le_bytes(h[4..8].try_into().unwrap()),
            offset: u64at(&h, 8),
            size: u64at(&h, 16),
            name: std::str::from_utf8(&name).map_err(|_| invalid("RomFS", "file name is not UTF-8"))?.into(),
        })
    }
    /// For reading only: names that nothing is written under.
    fn listed(name: &str) -> bool {
        !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
    }
    fn safe(parent: &Path, name: &str, good: fn(&str) -> bool) -> Result<PathBuf> {
        if !good(name) {
            return Err(invalid("RomFS", format!("unsafe path component `{name}`")));
        }
        Ok(parent.join(name))
    }
    /// Calls `visit` with every folder (None) and file (its place in the
    /// image and its size) below `dir_off`. `good`: which names pass
    /// (`plain_name` when files are written under them).
    fn walk<R: Read + Seek>(
        &self,
        r: &mut R,
        dir_off: u32,
        path: &Path,
        good: fn(&str) -> bool,
        seen: &mut HashSet<u32>,
        visit: &mut impl FnMut(&mut R, &Path, Option<(u64, u64)>) -> Result<()>,
    ) -> Result<()> {
        if !seen.insert(dir_off) {
            return Err(invalid("RomFS", "directory cycle"));
        }
        let d = self.dir(r, dir_off)?;
        let mut f = d.child_file;
        let mut fseen = HashSet::new();
        while f != NONE {
            if !fseen.insert(f) {
                return Err(invalid("RomFS", "file sibling cycle"));
            }
            let e = self.file(r, f)?;
            let p = Self::safe(path, &e.name, good)?;
            let at = self.file_data.checked_add(e.offset).ok_or_else(|| invalid("RomFS", "file offset overflow"))?;
            visit(r, &p, Some((at, e.size)))?;
            f = e.sibling;
        }
        let mut child = d.child_dir;
        let mut dseen = HashSet::new();
        while child != NONE {
            if !dseen.insert(child) {
                return Err(invalid("RomFS", "directory sibling cycle"));
            }
            let e = self.dir(r, child)?;
            let p = Self::safe(path, &e.name, good)?;
            visit(r, &p, None)?;
            self.walk(r, child, &p, good, seen, visit)?;
            child = e.sibling;
        }
        Ok(())
    }
    pub fn extract<R: Read + Seek>(&self, r: &mut R, out: &Path, mut progress: impl FnMut(u64, &Path)) -> Result<u64> {
        fs::create_dir_all(out)?;
        let mut files = 0;
        self.walk(r, 0, out, crate::plain_name, &mut HashSet::new(), &mut |r, path, file| {
            let Some((at, size)) = file else {
                return Ok(fs::create_dir_all(path)?);
            };
            let mut dst = fs::File::create(path)?;
            r.seek(SeekFrom::Start(at))?;
            std::io::copy(&mut r.take(size), &mut dst)?;
            files += 1;
            progress(files, path);
            Ok(())
        })?;
        Ok(files)
    }
    /// Every file: its path in the RomFS, where its data starts in the
    /// image and its size (nothing is read but the tables).
    pub fn files<R: Read + Seek>(&self, r: &mut R) -> Result<Vec<(PathBuf, u64, u64)>> {
        let mut found = Vec::new();
        self.walk(r, 0, Path::new(""), Self::listed, &mut HashSet::new(), &mut |_, path, file| {
            if let Some((at, size)) = file {
                found.push((path.to_owned(), at, size));
            }
            Ok(())
        })?;
        Ok(found)
    }
    /// The files with this extension (any case), read into memory: path in
    /// the RomFS and contents.
    pub fn read_with_ext<R: Read + Seek>(&self, r: &mut R, ext: &str) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        let mut found = Vec::new();
        self.walk(r, 0, Path::new(""), Self::listed, &mut HashSet::new(), &mut |r, path, file| {
            if let Some((at, size)) = file
                && path.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext))
            {
                let mut data = Vec::new();
                r.seek(SeekFrom::Start(at))?;
                r.take(size).read_to_end(&mut data)?;
                found.push((path.to_owned(), data));
            }
            Ok(())
        })?;
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    /// An image with one file, `name` (at most 24 bytes), holding "hey".
    fn tiny(name: &str) -> Cursor<Vec<u8>> {
        let mut b = vec![0u8; 0x120];
        b[0..8].copy_from_slice(&0x50u64.to_le_bytes());
        b[0x18..0x20].copy_from_slice(&0x50u64.to_le_bytes());
        b[0x20..0x28].copy_from_slice(&0x18u64.to_le_bytes());
        b[0x38..0x40].copy_from_slice(&0x68u64.to_le_bytes());
        b[0x40..0x48].copy_from_slice(&(0x20 + name.len() as u64).to_le_bytes());
        b[0x48..0x50].copy_from_slice(&0x100u64.to_le_bytes());
        b[0x54..0x58].copy_from_slice(&NONE.to_le_bytes());
        b[0x58..0x5c].copy_from_slice(&NONE.to_le_bytes());
        b[0x5c..0x60].copy_from_slice(&0u32.to_le_bytes());
        b[0x6c..0x70].copy_from_slice(&NONE.to_le_bytes());
        b[0x70..0x78].copy_from_slice(&0u64.to_le_bytes());
        b[0x78..0x80].copy_from_slice(&3u64.to_le_bytes());
        b[0x84..0x88].copy_from_slice(&(name.len() as u32).to_le_bytes());
        b[0x88..0x88 + name.len()].copy_from_slice(name.as_bytes());
        b[0x100..0x103].copy_from_slice(b"hey");
        Cursor::new(b)
    }
    #[test]
    fn reads_files_by_extension() {
        let mut c = tiny("list.NRR");
        let fs = RomFs::parse(&mut c).unwrap();
        assert_eq!(fs.read_with_ext(&mut c, "nrr").unwrap(), [(PathBuf::from("list.NRR"), b"hey".to_vec())]);
        assert!(fs.read_with_ext(&mut c, "nro").unwrap().is_empty());
    }
    #[test]
    fn lists_files_with_their_place() {
        let mut c = tiny("shader.bnsh");
        let fs = RomFs::parse(&mut c).unwrap();
        assert_eq!(fs.files(&mut c).unwrap(), [(PathBuf::from("shader.bnsh"), 0x100, 3)]);
    }
    #[test]
    fn refuses_names_that_leave_the_folder() {
        let d = std::env::temp_dir().join(format!("swrc-romfs-names-{}", std::process::id()));
        for name in ["Q:", "Q:x", "x:y", "nul", "a.", "..", "a/b", "a\\b"] {
            let mut c = tiny(name);
            let fs = RomFs::parse(&mut c).unwrap();
            assert!(fs.extract(&mut c, &d, |_, _| {}).is_err(), "{name}");
            assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0, "{name}");
        }
        std::fs::remove_dir_all(d).unwrap();
    }
    /// By hand, on real games: SWRC_ROMFS_LIST=<romfs.bin;romfs.bin;...>.
    /// Reads their listings only, and names what the rule would refuse.
    #[test]
    #[ignore]
    fn real_games_keep_their_names() {
        let list = std::env::var("SWRC_ROMFS_LIST").expect("set SWRC_ROMFS_LIST");
        let mut refused = 0;
        for path in list.split(';').filter(|p| !p.is_empty()) {
            let mut f = std::io::BufReader::new(std::fs::File::open(path).unwrap());
            let fs = RomFs::parse(&mut f).unwrap();
            let mut n = 0;
            let all = fs.walk(&mut f, 0, Path::new(""), crate::plain_name, &mut HashSet::new(), &mut |_, _, _| {
                n += 1;
                Ok(())
            });
            match all {
                Ok(()) => println!("{path}: {n} files and folders, all fine"),
                Err(e) => {
                    refused += 1;
                    println!("{path}: {e}");
                }
            }
        }
        assert_eq!(refused, 0);
    }
    #[test]
    fn extracts_tiny_tree() {
        let mut c = tiny("a");
        let fs = RomFs::parse(&mut c).unwrap();
        let d = std::env::temp_dir().join(format!("swrc-romfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(fs.extract(&mut c, &d, |_, _| {}).unwrap(), 1);
        assert_eq!(std::fs::read(d.join("a")).unwrap(), b"hey");
        std::fs::remove_dir_all(d).unwrap();
    }
}
