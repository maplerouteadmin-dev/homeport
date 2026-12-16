//! Compressed RomFS images (games built with newer SDKs: Echoes of Wisdom).
//! The innermost layer of the section's hash tree then holds, instead of the
//! image, its blocks stored back to back and a bucket-tree table (the layout
//! in `bktr`) that says where each range of the image is: 0x18 bytes per
//! entry (offset in the image, offset in the layer, u8 method, 3 bytes
//! unused here, u32 stored size). Methods: 0 as it is, 1 zeros, 3 LZ4.

use crate::{Result, bktr::bucket_tree, invalid};
use std::io::{Read, Seek, SeekFrom, Write};

/// The longest block accepted (the ones seen are 64 KiB at most, stored
/// ranges up to some megabytes).
const MAX_PACKED: usize = 256 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// Where it goes in the image, and its size there.
    pub offset: u64,
    pub size: u64,
    /// Where it is in the stored layer, and its size there.
    pub stored: u64,
    pub stored_size: u32,
    pub method: u8,
}

/// The table's (offset, size) from a section header's compression info
/// (0x28 bytes); None when the section is not compressed.
pub(crate) fn table_region(info: &[u8; 0x28]) -> Option<(u64, u64)> {
    let at = |o: usize| u64::from_le_bytes(info[o..o + 8].try_into().unwrap());
    (&info[0x10..0x14] == b"BKTR" && at(8) != 0).then(|| (at(0), at(8)))
}

/// The table's blocks, in order, and the image's size.
pub fn blocks(table: &[u8]) -> Result<(Vec<Block>, u64)> {
    let (entries, end) = bucket_tree(table, 0x18)?;
    let mut v: Vec<Block> = entries
        .iter()
        .map(|e| Block {
            offset: u64::from_le_bytes(e[0..8].try_into().unwrap()),
            size: 0,
            stored: u64::from_le_bytes(e[8..16].try_into().unwrap()),
            stored_size: u32::from_le_bytes(e[20..24].try_into().unwrap()),
            method: e[16],
        })
        .collect();
    if v.first().is_none_or(|b| b.offset != 0) {
        return Err(invalid("compressed RomFS", "the blocks don't start at 0"));
    }
    for i in 0..v.len() {
        let next = v.get(i + 1).map_or(end, |n| n.offset);
        v[i].size = next
            .checked_sub(v[i].offset)
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("compressed RomFS", "the blocks are out of order"))?;
    }
    Ok((v, end))
}

/// Writes the whole image from the stored layer `src` (its table at
/// `region`) to `dst`; `progress` gets (bytes written, the image's size).
/// Returns the image's size.
pub fn expand<R: Read + Seek, W: Write>(src: &mut R, region: (u64, u64), dst: &mut W, mut progress: impl FnMut(u64, u64)) -> Result<u64> {
    if region.1 > 64 << 20 {
        return Err(invalid("compressed RomFS", "the table is unreasonably large"));
    }
    let mut table = vec![0u8; region.1 as usize];
    src.seek(SeekFrom::Start(region.0))?;
    src.read_exact(&mut table)?;
    let (blocks, end) = blocks(&table)?;
    let (mut packed, mut plain) = (Vec::new(), Vec::new());
    for b in &blocks {
        match b.method {
            0 => {
                src.seek(SeekFrom::Start(b.stored))?;
                if std::io::copy(&mut (&mut *src).take(b.size), dst)? != b.size {
                    return Err(invalid("compressed RomFS", format!("the block at {:#x} is cut short", b.offset)));
                }
            }
            1 => {
                std::io::copy(&mut std::io::repeat(0).take(b.size), dst)?;
            }
            3 => {
                if b.stored_size as usize > MAX_PACKED || b.size as usize > MAX_PACKED {
                    return Err(invalid("compressed RomFS", "unreasonably large block"));
                }
                packed.resize(b.stored_size as usize, 0);
                plain.resize(b.size as usize, 0);
                src.seek(SeekFrom::Start(b.stored))?;
                src.read_exact(&mut packed)?;
                let n = lz4_flex::block::decompress_into(&packed, &mut plain)
                    .map_err(|e| invalid("compressed RomFS", format!("the block at {:#x}: {e}", b.offset)))?;
                if n as u64 != b.size {
                    return Err(invalid("compressed RomFS", format!("the block at {:#x} unpacks to {n} bytes, not {}", b.offset, b.size)));
                }
                dst.write_all(&plain)?;
            }
            m => return Err(invalid("compressed RomFS", format!("unknown compression method {m}"))),
        }
        progress(b.offset + b.size, end);
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn expands_stored_zero_and_lz4_blocks() {
        let text = b"hyrule ".repeat(100);
        let packed = lz4_flex::block::compress(&text);
        let mut layer = b"head".to_vec();
        layer.extend_from_slice(&packed);
        let table_at = layer.len() as u64;
        let end = 4 + 32 + text.len() as u64;
        let mut t = vec![0u8; 0x8000];
        t[4..8].copy_from_slice(&1u32.to_le_bytes());
        t[8..16].copy_from_slice(&end.to_le_bytes());
        t[0x4004..0x4008].copy_from_slice(&3u32.to_le_bytes());
        for (i, (at, stored, method, size)) in [(0u64, 0u64, 0u8, 4u32), (4, 0, 1, 0), (36, 4, 3, packed.len() as u32)].into_iter().enumerate() {
            let e = &mut t[0x4010 + i * 0x18..][..0x18];
            e[0..8].copy_from_slice(&at.to_le_bytes());
            e[8..16].copy_from_slice(&stored.to_le_bytes());
            e[16] = method;
            e[20..24].copy_from_slice(&size.to_le_bytes());
        }
        layer.extend_from_slice(&t);
        let mut out = Vec::new();
        assert_eq!(expand(&mut Cursor::new(layer), (table_at, 0x8000), &mut out, |_, _| {}).unwrap(), end);
        let mut want = b"head".to_vec();
        want.extend_from_slice(&[0; 32]);
        want.extend_from_slice(&text);
        assert_eq!(out, want);
    }
}
