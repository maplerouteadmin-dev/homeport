//! Game updates (patch RomFS, "BKTR"). An update's RomFS section holds only
//! what changed; two bucket-tree tables at the end of the section describe
//! the updated section as a whole:
//!
//! - the indirect (relocation) table maps each range of the updated section
//!   to the base game's RomFS section or to the update's own section;
//! - the AES-CTR-Ex table gives, per range of the update's section, the
//!   counter generation its data is encrypted with.
//!
//! Both tables are stored in the update's section with its normal AES-CTR
//! encryption. Each is a bucket tree of 16 KiB nodes: a header node
//! (u32 index, u32 entry-set count, u64 end offset, then the entry sets'
//! first offsets), then entry-set nodes (u32 index, u32 entry count, u64
//! end offset, then entries): 0x14 bytes per indirect entry (virtual
//! offset, physical offset, storage index: 0 base, 1 update), 0x10 per
//! AES-CTR-Ex entry (offset, encryption, reserved, generation).

use crate::{Result, invalid};
use aes::{
    Aes128,
    cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray},
};
use std::io::{Read, Seek, SeekFrom};

const NODE: usize = 0x4000;

/// Where a range of the updated section comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relocation {
    pub virtual_offset: u64,
    pub physical_offset: u64,
    /// From the update (else from the base game).
    pub from_update: bool,
}

/// The counter generation of a range of the update's section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subsection {
    pub offset: u64,
    pub generation: u32,
}

/// Reads a bucket tree's entries (each `entry` bytes) and its end offset.
pub(crate) fn bucket_tree(table: &[u8], entry: usize) -> Result<(Vec<&[u8]>, u64)> {
    if table.len() < NODE {
        return Err(invalid("BKTR", "table is smaller than one node"));
    }
    let sets = u32::from_le_bytes(table[4..8].try_into().unwrap()) as usize;
    let end = u64::from_le_bytes(table[8..16].try_into().unwrap());
    let mut out = Vec::new();
    for s in 0..sets {
        let node = table
            .get(NODE * (s + 1)..NODE * (s + 2))
            .ok_or_else(|| invalid("BKTR", "entry set beyond the table"))?;
        let count = u32::from_le_bytes(node[4..8].try_into().unwrap()) as usize;
        if 0x10 + count * entry > NODE {
            return Err(invalid("BKTR", "entry set overflows its node"));
        }
        for i in 0..count {
            out.push(&node[0x10 + i * entry..0x10 + (i + 1) * entry]);
        }
    }
    Ok((out, end))
}

/// The indirect table's entries, sorted, and the updated section's size.
pub fn relocations(table: &[u8]) -> Result<(Vec<Relocation>, u64)> {
    let (entries, end) = bucket_tree(table, 0x14)?;
    let mut v: Vec<Relocation> = entries
        .iter()
        .map(|e| Relocation {
            virtual_offset: u64::from_le_bytes(e[0..8].try_into().unwrap()),
            physical_offset: u64::from_le_bytes(e[8..16].try_into().unwrap()),
            from_update: u32::from_le_bytes(e[16..20].try_into().unwrap()) != 0,
        })
        .collect();
    v.sort_by_key(|r| r.virtual_offset);
    if v.first().is_some_and(|r| r.virtual_offset != 0) {
        return Err(invalid("BKTR", "relocations don't start at 0"));
    }
    Ok((v, end))
}

/// The AES-CTR-Ex table's entries, sorted.
pub fn subsections(table: &[u8]) -> Result<Vec<Subsection>> {
    let (entries, _) = bucket_tree(table, 0x10)?;
    let mut v: Vec<Subsection> = entries
        .iter()
        .map(|e| Subsection {
            offset: u64::from_le_bytes(e[0..8].try_into().unwrap()),
            generation: u32::from_le_bytes(e[12..16].try_into().unwrap()),
        })
        .collect();
    v.sort_by_key(|s| s.offset);
    Ok(v)
}

/// The patch info of an update's RomFS section header (0x40 bytes at
/// fs header + 0x100): the two tables' (offset, size) in the section.
pub fn table_regions(patch_info: &[u8; 0x40]) -> Result<((u64, u64), (u64, u64))> {
    let at = |o: usize| u64::from_le_bytes(patch_info[o..o + 8].try_into().unwrap());
    if &patch_info[0x10..0x14] != b"BKTR" || &patch_info[0x30..0x34] != b"BKTR" {
        return Err(invalid("BKTR", "no BKTR tables in the section header"));
    }
    Ok(((at(0), at(8)), (at(0x20), at(0x28))))
}

/// The updated RomFS section: base game ranges read from `base` (the base
/// game's decrypted RomFS section), update ranges read raw from `patch`
/// (the update file) at `patch_start` (the section's file offset) and
/// decrypted with AES-CTR-Ex.
pub struct BktrReader<B, P> {
    base: B,
    patch: P,
    patch_start: u64,
    /// The section's offset in its NCA (the counter's offset part).
    counter_base: u64,
    key: [u8; 16],
    /// The section counter's upper 8 bytes, as the counter's first bytes.
    prefix: [u8; 8],
    relocations: Vec<Relocation>,
    subsections: Vec<Subsection>,
    len: u64,
    pos: u64,
}

impl<B: Read + Seek, P: Read + Seek> BktrReader<B, P> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        base: B,
        patch: P,
        patch_start: u64,
        counter_base: u64,
        key: [u8; 16],
        prefix: [u8; 8],
        relocations: Vec<Relocation>,
        subsections: Vec<Subsection>,
        len: u64,
    ) -> Self {
        BktrReader {
            base,
            patch,
            patch_start,
            counter_base,
            key,
            prefix,
            relocations,
            subsections,
            len,
            pos: 0,
        }
    }

    /// Where the updated section's byte at `pos` comes from: the update's
    /// own data (else the base game's), and its offset in that section.
    pub fn source(&self, pos: u64) -> (bool, u64) {
        let pos = pos.min(self.len.saturating_sub(1));
        let (r, _) = self.relocation(pos);
        (r.from_update, r.physical_offset + (pos - r.virtual_offset))
    }

    /// The relocation covering `pos`, and how many bytes from `pos` it covers.
    fn relocation(&self, pos: u64) -> (Relocation, u64) {
        let i = self.relocations.partition_point(|r| r.virtual_offset <= pos).saturating_sub(1);
        let r = self.relocations[i];
        let end = self.relocations.get(i + 1).map(|n| n.virtual_offset).unwrap_or(self.len);
        (r, end - pos)
    }

    /// Reads update bytes at section offset `phys` into `out`, decrypted.
    fn read_patch(&mut self, phys: u64, out: &mut [u8]) -> std::io::Result<usize> {
        // Within one subsection (one counter generation).
        let i = self.subsections.partition_point(|s| s.offset <= phys).saturating_sub(1);
        let generation = self.subsections.get(i).map(|s| s.generation).unwrap_or(0);
        let sub_end = self.subsections.get(i + 1).map(|s| s.offset).unwrap_or(u64::MAX);
        let want = out.len().min((sub_end - phys) as usize);
        self.patch.seek(SeekFrom::Start(self.patch_start + phys))?;
        let n = self.patch.read(&mut out[..want])?;
        let aes = Aes128::new(GenericArray::from_slice(&self.key));
        let mut done = 0;
        while done < n {
            let off = self.counter_base + phys + done as u64;
            let skip = (off % 16) as usize;
            let mut ctr = [0u8; 16];
            ctr[..4].copy_from_slice(&self.prefix[..4]);
            ctr[4..8].copy_from_slice(&generation.to_be_bytes());
            ctr[8..].copy_from_slice(&(off / 16).to_be_bytes());
            aes.encrypt_block(GenericArray::from_mut_slice(&mut ctr));
            let take = (16 - skip).min(n - done);
            for j in 0..take {
                out[done + j] ^= ctr[skip + j];
            }
            done += take;
        }
        Ok(n)
    }
}

impl<B: Read + Seek, P: Read + Seek> Read for BktrReader<B, P> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let want = out.len().min(self.len.saturating_sub(self.pos) as usize);
        if want == 0 {
            return Ok(0);
        }
        let (r, left) = self.relocation(self.pos);
        let want = want.min(left as usize);
        let phys = r.physical_offset + (self.pos - r.virtual_offset);
        let n = if r.from_update {
            self.read_patch(phys, &mut out[..want])?
        } else {
            self.base.seek(SeekFrom::Start(phys))?;
            self.base.read(&mut out[..want])?
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl<B: Read + Seek, P: Read + Seek> Seek for BktrReader<B, P> {
    fn seek(&mut self, s: SeekFrom) -> std::io::Result<u64> {
        let p = match s {
            SeekFrom::Start(v) => v as i128,
            SeekFrom::Current(v) => self.pos as i128 + v as i128,
            SeekFrom::End(v) => self.len as i128 + v as i128,
        };
        if p < 0 || p > self.len as i128 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek outside the updated section"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn tree(entries: &[Vec<u8>], end: u64) -> Vec<u8> {
        let mut t = vec![0u8; NODE * 2];
        t[4..8].copy_from_slice(&1u32.to_le_bytes());
        t[8..16].copy_from_slice(&end.to_le_bytes());
        let node = &mut t[NODE..];
        node[4..8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        node[8..16].copy_from_slice(&end.to_le_bytes());
        let mut o = 0x10;
        for e in entries {
            node[o..o + e.len()].copy_from_slice(e);
            o += e.len();
        }
        t
    }

    fn reloc(v: u64, p: u64, update: bool) -> Vec<u8> {
        [v.to_le_bytes().as_slice(), &p.to_le_bytes(), &(update as u32).to_le_bytes()].concat()
    }

    fn sub(offset: u64, generation: u32) -> Vec<u8> {
        [offset.to_le_bytes().as_slice(), &[0u8; 4], &generation.to_le_bytes()].concat()
    }

    /// AES-CTR-Ex encryption of `data` at section offset `phys`.
    fn encrypt(data: &mut [u8], key: [u8; 16], prefix: [u8; 8], generation: u32, counter_base: u64, phys: u64) {
        let aes = Aes128::new(GenericArray::from_slice(&key));
        for (i, b) in data.iter_mut().enumerate() {
            let off = counter_base + phys + i as u64;
            let mut ctr = [0u8; 16];
            ctr[..4].copy_from_slice(&prefix[..4]);
            ctr[4..8].copy_from_slice(&generation.to_be_bytes());
            ctr[8..].copy_from_slice(&(off / 16).to_be_bytes());
            aes.encrypt_block(GenericArray::from_mut_slice(&mut ctr));
            *b ^= ctr[(off % 16) as usize];
        }
    }

    #[test]
    fn reads_base_and_update_ranges() {
        // Updated section (64 bytes): 0..16 from base 100..116, 16..40 from
        // the update at 0 (two generations), 40..64 from base 0..24.
        let base: Vec<u8> = (0..200u32).map(|i| i as u8).collect();
        let (rels, len) = relocations(&tree(&[reloc(0, 100, false), reloc(16, 0, true), reloc(40, 0, false)], 64)).unwrap();
        assert_eq!(len, 64);
        let subs = subsections(&tree(&[sub(0, 5), sub(16, 9)], 24)).unwrap();
        let (key, prefix, counter_base) = ([7u8; 16], [1, 2, 3, 4, 0, 0, 0, 0], 0x4000);
        let plain: Vec<u8> = (0..24).map(|i| 0xA0 + i as u8).collect();
        let mut patch = vec![0xEEu8; 8];
        let mut enc = plain.clone();
        encrypt(&mut enc[..16], key, prefix, 5, counter_base, 0);
        encrypt(&mut enc[16..], key, prefix, 9, counter_base, 16);
        patch.extend_from_slice(&enc);
        let mut r = BktrReader::new(Cursor::new(base.clone()), Cursor::new(patch), 8, counter_base, key, prefix, rels, subs, len);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        let mut want = base[100..116].to_vec();
        want.extend_from_slice(&plain);
        want.extend_from_slice(&base[0..24]);
        assert_eq!(out, want);
        // Reads from the middle of a range.
        r.seek(SeekFrom::Start(30)).unwrap();
        let mut b = [0u8; 4];
        r.read_exact(&mut b).unwrap();
        assert_eq!(b, [0xAE, 0xAF, 0xB0, 0xB1]);
        // Where each byte comes from.
        assert_eq!(r.source(5), (false, 105));
        assert_eq!(r.source(20), (true, 4));
        assert_eq!(r.source(63), (false, 23));
    }

    #[test]
    fn rejects_bad_tables() {
        assert!(relocations(&[0u8; 16]).is_err());
        let mut info = [0u8; 0x40];
        assert!(table_regions(&info).is_err());
        info[0x10..0x14].copy_from_slice(b"BKTR");
        info[0x30..0x34].copy_from_slice(b"BKTR");
        info[0..8].copy_from_slice(&0x100u64.to_le_bytes());
        assert_eq!(table_regions(&info).unwrap().0, (0x100, 0));
    }
}
