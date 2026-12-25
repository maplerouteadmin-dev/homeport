use crate::{Error, Result, invalid, keys::KeySet};
use aes::{
    Aes128,
    cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use serde::Serialize;
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
};
use xts_mode::Xts128;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ContentType {
    Program,
    Meta,
    Control,
    Manual,
    Data,
    PublicData,
}
#[derive(Clone, Debug)]
pub struct Section {
    pub start: u64,
    pub size: u64,
    pub fs_type: u8,
    pub hash_type: u8,
    pub encryption_type: u8,
    pub hash_data: [u8; 0xf8],
    /// Update (BKTR) table info: fs header 0x100..0x140.
    pub patch_info: [u8; 0x40],
    pub section_ctr: [u8; 8],
    /// The (offset, size) of the compression table in the RomFS layer (fs
    /// header 0x178..0x1a0), when the image is stored compressed
    /// (`crate::compressed`).
    pub compression: Option<(u64, u64)>,
}
#[derive(Clone, Debug)]
pub struct Nca {
    pub base: u64,
    pub content_type: ContentType,
    pub content_size: u64,
    pub program_id: u64,
    pub key_generation: u8,
    pub rights_id: [u8; 16],
    pub sections: Vec<Section>,
    content_key: [u8; 16],
}

fn decrypt_block(key: &[u8; 16], block: &mut [u8; 16]) {
    let c = Aes128::new(GenericArray::from_slice(key));
    c.decrypt_block(GenericArray::from_mut_slice(block));
}
impl Nca {
    pub fn parse<R: Read + Seek>(r: &mut R, base: u64, available: u64, keys: &KeySet, ticket_keys: Option<&HashMap<[u8; 16], [u8; 16]>>) -> Result<Self> {
        if available < 0xc00 {
            return Err(invalid("NCA", "file is smaller than its header"));
        }
        r.seek(SeekFrom::Start(base))?;
        let mut h = [0u8; 0xc00];
        r.read_exact(&mut h)?;
        let hk = keys.get::<32>("header_key")?;
        let xts = Xts128::new(
            Aes128::new(GenericArray::from_slice(&hk[..16])),
            Aes128::new(GenericArray::from_slice(&hk[16..])),
        );
        for (i, s) in h.as_chunks_mut::<0x200>().0.iter_mut().enumerate() {
            xts.decrypt_sector(s, (i as u128).to_be_bytes());
        }
        if &h[0x200..0x204] != b"NCA3" {
            if matches!(&h[0x200..0x204], b"NCA2" | b"NCA1" | b"NCA0") {
                return Err(Error::Unsupported("legacy NCA header".into()));
            }
            return Err(Error::Crypto("header_key is incorrect (decrypted header has no NCA3 magic)".into()));
        }
        let content_type = match h[0x205] {
            0 => ContentType::Program,
            1 => ContentType::Meta,
            2 => ContentType::Control,
            3 => ContentType::Manual,
            4 => ContentType::Data,
            5 => ContentType::PublicData,
            x => return Err(invalid("NCA", format!("unknown content type {x}"))),
        };
        let content_size = u64::from_le_bytes(h[0x208..0x210].try_into().unwrap());
        if content_size > available {
            return Err(invalid("NCA", "declared size exceeds PFS0 entry"));
        }
        let program_id = u64::from_le_bytes(h[0x210..0x218].try_into().unwrap());
        let key_generation = h[0x206].max(h[0x220]);
        let rev = key_generation.saturating_sub(1);
        let rights_id = h[0x230..0x240].try_into().unwrap();
        let content_key = if rights_id == [0; 16] {
            let kind = match h[0x207] {
                0 => "application",
                1 => "ocean",
                2 => "system",
                x => return Err(invalid("NCA", format!("unknown key area index {x}"))),
            };
            let name = format!("key_area_key_{kind}_{rev:02x}");
            let area = keys.get::<16>(&name)?;
            let mut slots = [[0u8; 16]; 4];
            for (i, slot) in slots.iter_mut().enumerate() {
                slot.copy_from_slice(&h[0x300 + i * 16..0x310 + i * 16]);
                decrypt_block(&area, slot);
            }
            slots[2]
        } else {
            let mut encrypted = ticket_keys
                .and_then(|m| m.get(&rights_id).copied())
                .or_else(|| keys.title_key(&rights_id))
                .ok_or_else(|| Error::MissingKey(format!("title key for rights id {}", hex::encode(rights_id))))?;
            let kek = keys.get::<16>(&format!("titlekek_{rev:02x}"))?;
            decrypt_block(&kek, &mut encrypted);
            encrypted
        };
        let mut sections = Vec::new();
        for i in 0..4 {
            let e = 0x240 + i * 0x10;
            let first = u32::from_le_bytes(h[e..e + 4].try_into().unwrap()) as u64;
            let end = u32::from_le_bytes(h[e + 4..e + 8].try_into().unwrap()) as u64;
            if first == 0 && end == 0 {
                continue;
            }
            if end <= first || end * 0x200 > content_size {
                return Err(invalid("NCA", format!("invalid section {i} bounds")));
            }
            let f = 0x400 + i * 0x200;
            let encryption = h[f + 4];
            sections.push(Section {
                start: first * 0x200,
                size: (end - first) * 0x200,
                fs_type: h[f + 2],
                hash_type: h[f + 3],
                encryption_type: encryption,
                hash_data: h[f + 8..f + 0x100].try_into().unwrap(),
                patch_info: h[f + 0x100..f + 0x140].try_into().unwrap(),
                section_ctr: h[f + 0x140..f + 0x148].try_into().unwrap(),
                compression: crate::compressed::table_region(h[f + 0x178..f + 0x1a0].try_into().unwrap()),
            });
        }
        Ok(Self {
            base,
            content_type,
            content_size,
            program_id,
            key_generation,
            rights_id,
            sections,
            content_key,
        })
    }
    pub fn section_reader<'a, R: Read + Seek>(&self, r: &'a mut R, index: usize) -> Result<CtrReader<'a, R>> {
        let s = self.sections.get(index).ok_or_else(|| invalid("NCA", "section index out of bounds"))?;
        // 4 and 6 (an update's AES-CTR-Ex section): its tables are plain
        // AES-CTR; its data is read through `bktr`.
        if !matches!(s.encryption_type, 1 | 3 | 4 | 6) {
            return Err(Error::Unsupported(format!("NCA section encryption type {}", s.encryption_type)));
        }
        let mut prefix = s.section_ctr;
        prefix.reverse();
        Ok(CtrReader {
            inner: r,
            base: self.base + s.start,
            counter_base: s.start,
            len: s.size,
            pos: 0,
            key: self.content_key,
            prefix,
            encrypted: s.encryption_type != 1,
        })
    }

    /// Whether section `index` is an update's RomFS (read through `bktr`).
    pub fn is_patch_section(&self, index: usize) -> bool {
        self.sections.get(index).is_some_and(|s| matches!(s.encryption_type, 4 | 6))
    }

    /// The updated RomFS section of this update NCA (section `index`):
    /// `base` reads the base game's RomFS section (decrypted), `patch` the
    /// file holding this NCA.
    pub fn bktr<B: Read + Seek, P: Read + Seek>(&self, index: usize, base: B, mut patch: P) -> Result<crate::bktr::BktrReader<B, P>> {
        let s = self.sections.get(index).ok_or_else(|| invalid("NCA", "section index out of bounds"))?;
        let ((roff, rsize), (soff, ssize)) = crate::bktr::table_regions(&s.patch_info)?;
        if rsize > 64 << 20 || ssize > 64 << 20 {
            return Err(invalid("BKTR", "tables are unreasonably large"));
        }
        let mut read = |off: u64, size: u64| -> Result<Vec<u8>> {
            let mut r = self.section_reader(&mut patch, index)?;
            r.seek(SeekFrom::Start(off))?;
            let mut v = vec![0u8; size as usize];
            r.read_exact(&mut v)?;
            Ok(v)
        };
        let (relocations, len) = crate::bktr::relocations(&read(roff, rsize)?)?;
        let subsections = crate::bktr::subsections(&read(soff, ssize)?)?;
        let mut prefix = s.section_ctr;
        prefix.reverse();
        Ok(crate::bktr::BktrReader::new(
            base,
            patch,
            self.base + s.start,
            s.start,
            self.content_key,
            prefix,
            relocations,
            subsections,
            len,
        ))
    }
    pub fn pfs0_region(&self, index: usize) -> Result<(u64, u64)> {
        let s = self.sections.get(index).ok_or_else(|| invalid("NCA", "section index out of bounds"))?;
        if s.hash_type != 2 {
            return Err(invalid("NCA", "PFS0 section does not use hierarchical SHA-256"));
        }
        let off = u64::from_le_bytes(s.hash_data[0x38..0x40].try_into().unwrap());
        let size = u64::from_le_bytes(s.hash_data[0x40..0x48].try_into().unwrap());
        if off.checked_add(size).is_none_or(|e| e > s.size) {
            return Err(invalid("NCA", "PFS0 layer exceeds section"));
        }
        Ok((off, size))
    }
    /// The hash tree of the RomFS in section `index`: its levels (the last
    /// is the RomFS image itself) and the hash of the first.
    pub fn ivfc(&self, index: usize) -> Result<Ivfc> {
        let s = self.sections.get(index).ok_or_else(|| invalid("NCA", "section index out of bounds"))?;
        if s.hash_type != 3 || &s.hash_data[..4] != b"IVFC" {
            return Err(invalid("NCA", "RomFS section does not use IVFC"));
        }
        let layers = u32::from_le_bytes(s.hash_data[0x0c..0x10].try_into().unwrap()) as usize;
        if !(2..=7).contains(&layers) {
            return Err(invalid("NCA", format!("unsupported IVFC layer count {layers}")));
        }
        let levels = (0..layers - 1)
            .map(|i| {
                let at = 0x10 + i * 0x18;
                let u = |o: usize| u64::from_le_bytes(s.hash_data[at + o..at + o + 8].try_into().unwrap());
                let log2 = u32::from_le_bytes(s.hash_data[at + 0x10..at + 0x14].try_into().unwrap());
                if !(9..=24).contains(&log2) {
                    return Err(invalid("NCA", format!("unreasonable IVFC block size 2^{log2}")));
                }
                Ok(IvfcLevel {
                    offset: u(0),
                    size: u(8),
                    block: 1 << log2,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Ivfc {
            levels,
            master_hash: s.hash_data[0xc0..0xe0].try_into().unwrap(),
        })
    }
    pub fn romfs_region(&self, index: usize) -> Result<(u64, u64)> {
        let s = self.sections.get(index).ok_or_else(|| invalid("NCA", "section index out of bounds"))?;
        if s.hash_type != 3 {
            return Err(invalid("NCA", "RomFS section does not use IVFC"));
        }
        if &s.hash_data[..4] != b"IVFC" {
            return Err(invalid("NCA", "bad IVFC magic"));
        }
        let layers = u32::from_le_bytes(s.hash_data[0x0c..0x10].try_into().unwrap()) as usize;
        if !(2..=7).contains(&layers) {
            return Err(invalid("NCA", format!("unsupported IVFC layer count {layers}")));
        }
        let at = 0x10 + (layers - 2) * 0x18;
        let off = u64::from_le_bytes(s.hash_data[at..at + 8].try_into().unwrap());
        let size = u64::from_le_bytes(s.hash_data[at + 8..at + 16].try_into().unwrap());
        // An update's RomFS describes the patched image (read through
        // `bktr`, which checks its own bounds), not this section's bytes.
        let patched = matches!(s.encryption_type, 4 | 6);
        if off.checked_add(size).is_none_or(|e| e > s.size && !patched) {
            return Err(invalid("NCA", "RomFS layer exceeds section"));
        }
        Ok((off, size))
    }
}

pub struct CtrReader<'a, R> {
    inner: &'a mut R,
    base: u64,
    counter_base: u64,
    len: u64,
    pos: u64,
    key: [u8; 16],
    prefix: [u8; 8],
    encrypted: bool,
}
impl<R: Read + Seek> Read for CtrReader<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let want = out.len().min((self.len - self.pos) as usize);
        if want == 0 {
            return Ok(0);
        }
        self.inner.seek(SeekFrom::Start(self.base + self.pos))?;
        let n = self.inner.read(&mut out[..want])?;
        if self.encrypted {
            let aes = Aes128::new(GenericArray::from_slice(&self.key));
            let absolute = self.counter_base + self.pos;
            let mut done = 0;
            while done < n {
                let off = absolute + done as u64;
                let block = off / 16;
                let skip = (off % 16) as usize;
                let mut ctr = [0u8; 16];
                ctr[..8].copy_from_slice(&self.prefix);
                ctr[8..].copy_from_slice(&block.to_be_bytes());
                aes.encrypt_block(GenericArray::from_mut_slice(&mut ctr));
                let take = (16 - skip).min(n - done);
                for j in 0..take {
                    out[done + j] ^= ctr[skip + j];
                }
                done += take;
            }
        }
        self.pos += n as u64;
        Ok(n)
    }
}
impl<R: Read + Seek> Seek for CtrReader<'_, R> {
    fn seek(&mut self, s: SeekFrom) -> std::io::Result<u64> {
        let p = match s {
            SeekFrom::Start(v) => v as i128,
            SeekFrom::Current(v) => self.pos as i128 + v as i128,
            SeekFrom::End(v) => self.len as i128 + v as i128,
        };
        if p < 0 || p > self.len as i128 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek outside section"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

pub struct SubReader<R> {
    inner: R,
    base: u64,
    len: u64,
    pos: u64,
}
impl<R: Read + Seek> SubReader<R> {
    pub fn new(mut inner: R, base: u64, len: u64) -> Result<Self> {
        inner.seek(SeekFrom::Start(base))?;
        Ok(Self { inner, base, len, pos: 0 })
    }
    pub fn into_inner(self) -> R {
        self.inner
    }
}
impl<R: Read + Seek> Read for SubReader<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = b.len().min((self.len - self.pos) as usize);
        self.inner.seek(SeekFrom::Start(self.base + self.pos))?;
        let got = self.inner.read(&mut b[..n])?;
        self.pos += got as u64;
        Ok(got)
    }
}
impl<R: Read + Seek> Seek for SubReader<R> {
    fn seek(&mut self, s: SeekFrom) -> std::io::Result<u64> {
        let p = match s {
            SeekFrom::Start(v) => v as i128,
            SeekFrom::Current(v) => self.pos as i128 + v as i128,
            SeekFrom::End(v) => self.len as i128 + v as i128,
        };
        if p < 0 || p > self.len as i128 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek outside subreader"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;
    use std::io::Cursor;
    #[test]
    fn decrypts_header_and_ctr() {
        let hk = [0x11u8; 32];
        let area = [0x22u8; 16];
        let mut h = [0u8; 0xc00];
        h[0x200..0x204].copy_from_slice(b"NCA3");
        h[0x208..0x210].copy_from_slice(&0xe00u64.to_le_bytes());
        h[0x240..0x244].copy_from_slice(&6u32.to_le_bytes());
        h[0x244..0x248].copy_from_slice(&7u32.to_le_bytes());
        h[0x402] = 1;
        h[0x403] = 2;
        h[0x404] = 3;
        let key = [0x33u8; 16];
        let aes = Aes128::new(GenericArray::from_slice(&area));
        let mut enc = key;
        aes.encrypt_block(GenericArray::from_mut_slice(&mut enc));
        h[0x320..0x330].copy_from_slice(&enc);
        let xts = Xts128::new(
            Aes128::new(GenericArray::from_slice(&hk[..16])),
            Aes128::new(GenericArray::from_slice(&hk[16..])),
        );
        for (i, s) in h.as_chunks_mut::<0x200>().0.iter_mut().enumerate() {
            xts.encrypt_sector(s, (i as u128).to_be_bytes());
        }
        let mut section = [1u8; 0x200];
        let section_cipher = Aes128::new(GenericArray::from_slice(&key));
        for (i, block) in section.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            let mut counter = [0u8; 16];
            counter[8..].copy_from_slice(&(0xc0u64 + i as u64).to_be_bytes());
            section_cipher.encrypt_block(GenericArray::from_mut_slice(&mut counter));
            for (byte, stream) in block.iter_mut().zip(counter) {
                *byte ^= stream;
            }
        }
        let mut bytes = vec![0u8; 0x100];
        bytes.extend_from_slice(&h);
        bytes.extend_from_slice(&section);
        let text = format!("header_key={}\nkey_area_key_application_00={}\n", hex::encode(hk), hex::encode(area));
        let keys = KeySet::parse_prod(&text).unwrap();
        let mut c = Cursor::new(bytes);
        let n = Nca::parse(&mut c, 0x100, 0xe00, &keys, None).unwrap();
        assert_eq!(n.content_type, ContentType::Program);
        let mut sr = n.section_reader(&mut c, 0).unwrap();
        let mut out = [0u8; 4];
        sr.read_exact(&mut out).unwrap();
        assert_eq!(out, [1; 4]);
    }
}

/// One level of a RomFS hash tree: where it is in its section, and the
/// size of the blocks the level above hashes it in.
#[derive(Clone, Debug)]
pub struct IvfcLevel {
    pub offset: u64,
    pub size: u64,
    pub block: u64,
}

/// A RomFS's hash tree (IVFC): each level holds the SHA-256 of every block
/// of the next, the header the hash of the first, and the last level is the
/// RomFS image. Checking it proves every byte of the image is what the
/// console would read.
#[derive(Clone, Debug)]
pub struct Ivfc {
    pub levels: Vec<IvfcLevel>,
    pub master_hash: [u8; 32],
}

impl Ivfc {
    /// Reads and checks every level above the image (`r` reads the section,
    /// through `bktr` for an update), and returns a checker for the image's
    /// own blocks as they are copied.
    pub fn checker<R: Read + Seek>(&self, r: &mut R) -> Result<BlockCheck> {
        let mut hashes = self.master_hash.to_vec();
        let (image, above) = self.levels.split_last().ok_or_else(|| invalid("IVFC", "no levels"))?;
        for (i, level) in above.iter().enumerate() {
            if level.size > 1 << 30 {
                return Err(invalid("IVFC", "a hash level is unreasonably large"));
            }
            let mut data = vec![0u8; level.size as usize];
            r.seek(SeekFrom::Start(level.offset))?;
            r.read_exact(&mut data)?;
            // Only the hashes the next level has blocks for are checked: a
            // level may be larger than that (Kingdom Hearts HD 1.5+2.5
            // ReMIX's last hash level is 32.5 MB for a 14 GB image that needs
            // 27.3 MB), and the blocks past it are not in the tree above.
            let next = &self.levels[i + 1];
            let needed = (next.size.div_ceil(next.block) * 32).min(level.size) as usize;
            let mut check = BlockCheck::new(hashes, level.block as usize);
            check.update(&data[..needed]);
            if let Some(at) = check.finish() {
                return Err(invalid(
                    "IVFC",
                    format!("hash level {i} does not match at 0x{at:x}: the dump is damaged or the wrong keys were used"),
                ));
            }
            hashes = data;
        }
        Ok(BlockCheck::new(hashes, image.block as usize))
    }

    /// Whether the image's blocks covering `len` bytes from image offset
    /// `from` match this tree (`r` reads the section). The offset of the
    /// first that doesn't, if one doesn't.
    pub fn check_range<R: Read + Seek>(&self, r: &mut R, from: u64, len: u64) -> Result<Option<u64>> {
        let image = self.levels.last().ok_or_else(|| invalid("IVFC", "no levels"))?.clone();
        let all = self.checker(r)?;
        let first = from / image.block;
        let end = (from + len.max(1)).min(image.size).div_ceil(image.block).max(first + 1);
        let hashes = all.hashes.get(first as usize * 32..end as usize * 32).unwrap_or(&[]).to_vec();
        let mut check = BlockCheck::new(hashes, image.block as usize);
        let start = first * image.block;
        let want = ((end - first) * image.block).min(image.size - start.min(image.size));
        let mut data = vec![0u8; want as usize];
        r.seek(SeekFrom::Start(image.offset + start))?;
        r.read_exact(&mut data)?;
        check.update(&data);
        Ok(check.finish().map(|at| start + at))
    }
}

/// Checks a stream of data, block by block, against a table of SHA-256
/// hashes (the last block zero-padded, as the console does).
pub struct BlockCheck {
    hashes: Vec<u8>,
    block: usize,
    pending: Vec<u8>,
    index: usize,
    bad: Option<u64>,
}

impl BlockCheck {
    fn new(hashes: Vec<u8>, block: usize) -> Self {
        Self {
            hashes,
            block,
            pending: Vec::new(),
            index: 0,
            bad: None,
        }
    }
    fn one(&mut self, block: &[u8]) {
        use sha2::{Digest, Sha256};
        let want = self.hashes.get(self.index * 32..self.index * 32 + 32);
        if self.bad.is_none() && want != Some(Sha256::digest(block).as_slice()) {
            self.bad = Some((self.index * self.block) as u64);
        }
        self.index += 1;
    }
    pub fn update(&mut self, mut data: &[u8]) {
        if !self.pending.is_empty() {
            let take = (self.block - self.pending.len()).min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() < self.block {
                return;
            }
            let block = std::mem::take(&mut self.pending);
            self.one(&block);
        }
        let mut chunks = data.chunks_exact(self.block);
        for b in &mut chunks {
            self.one(b);
        }
        self.pending.extend_from_slice(chunks.remainder());
    }
    /// The offset of the first whole block so far that did not match.
    pub fn first_bad(&self) -> Option<u64> {
        self.bad
    }
    /// The offset of the first block that did not match, if any.
    pub fn finish(mut self) -> Option<u64> {
        if !self.pending.is_empty() {
            let mut block = std::mem::take(&mut self.pending);
            block.resize(self.block, 0);
            self.one(&block);
        }
        self.bad
    }
}

#[cfg(test)]
mod check_tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Cursor;

    /// A two-level tree: 0x200 bytes of hashes, then an image of 6 blocks
    /// of 0x200 (the last one short).
    fn tree(image: &[u8]) -> (Ivfc, Vec<u8>) {
        let hashes: Vec<u8> = image.chunks(0x200).flat_map(|b| {
            let mut b = b.to_vec();
            b.resize(0x200, 0);
            Sha256::digest(&b).to_vec()
        }).collect();
        let mut level0 = hashes.clone();
        level0.resize(0x200, 0);
        let ivfc = Ivfc {
            levels: vec![
                IvfcLevel { offset: 0, size: hashes.len() as u64, block: 0x200 },
                IvfcLevel { offset: 0x200, size: image.len() as u64, block: 0x200 },
            ],
            master_hash: Sha256::digest(&level0).into(),
        };
        let mut section = level0;
        section.extend_from_slice(image);
        (ivfc, section)
    }

    #[test]
    fn checks_one_range_and_stops_at_the_first_bad_block() {
        let image: Vec<u8> = (0..0xb00u32).map(|i| (i * 7) as u8).collect();
        let (ivfc, mut section) = tree(&image);
        assert_eq!(ivfc.check_range(&mut Cursor::new(&section), 0x450, 0x200).unwrap(), None);
        assert_eq!(ivfc.check_range(&mut Cursor::new(&section), 0xa00, 0x200).unwrap(), None);
        section[0x200 + 0x610] ^= 1;
        assert_eq!(ivfc.check_range(&mut Cursor::new(&section), 0x0, 0x200).unwrap(), None);
        assert_eq!(ivfc.check_range(&mut Cursor::new(&section), 0x500, 0x200).unwrap(), Some(0x600));
        let mut check = ivfc.checker(&mut Cursor::new(&section)).unwrap();
        check.update(&section[0x200..0x200 + 0x600]);
        assert_eq!(check.first_bad(), None);
        check.update(&section[0x200 + 0x600..0x200 + 0x800]);
        assert_eq!(check.first_bad(), Some(0x600));
    }
}
