//! Reader for Super Smash Bros. Ultimate's `data.arc`.
//!
//! The layout notes and lookup chain are based on the MIT-licensed ArcExplorer
//! (<https://github.com/ScanMountGoat/ArcExplorer>) and nxnative
//! (<https://github.com/seedds/nxnative>) readers, and on the smash-arc format
//! documentation.

use crate::{Result, checked_add, invalid};
use ruzstd::decoding::StreamingDecoder;
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    path::Path,
    sync::Mutex,
};

const ARC_MAGIC: u64 = 0xABCD_EF98_7654_3210;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
const FS_HEADER_SIZE: usize = 0x58;
const MAX_FS_TABLE_SIZE: usize = 512 * 1024 * 1024;

/// A current file reached through a path entry in the archive's file system.
///
/// `data.arc` stores hashes for paths and extensions, not their text labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArcEntry {
    pub hash40: u64,
    pub extension_hash40: u64,
    pub stored_size: u32,
    pub size: u32,
    offset: u64,
}

/// A lazy reader for `data.arc`. Only the file-system table is held in memory.
pub struct Arc {
    file: Mutex<File>,
    /// Where the archive starts in `file` (a RomFS image holds it).
    base: u64,
    entries: Vec<ArcEntry>,
    by_hash: HashMap<u64, usize>,
}

impl Arc {
    /// Opens an archive and reads its compressed file-system table.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Self::from_file(file, 0, len)
    }

    /// Opens the archive held in `path` at `base`, `len` bytes long: a
    /// RomFS image's data.arc, read in place.
    pub fn open_at(path: impl AsRef<Path>, base: u64, len: u64) -> Result<Self> {
        let file = File::open(path)?;
        if base.checked_add(len).is_none_or(|end| end > file.metadata().map(|m| m.len()).unwrap_or(0)) {
            return Err(invalid("data.arc", "the archive is outside the image"));
        }
        Self::from_file(file, base, len)
    }

    fn from_file(mut file: File, base: u64, file_len: u64) -> Result<Self> {
        file.seek(SeekFrom::Start(base))?;
        if file_len < 0x38 {
            return Err(invalid("data.arc", "header is truncated"));
        }

        let mut header = [0u8; 0x38];
        file.read_exact(&mut header)?;
        if u64::from_le_bytes(header[0..8].try_into().unwrap()) != ARC_MAGIC {
            return Err(invalid("data.arc", "bad magic"));
        }
        let file_section = u64::from_le_bytes(header[0x10..0x18].try_into().unwrap());
        let fs_offset = u64::from_le_bytes(header[0x20..0x28].try_into().unwrap());
        let fs_header_end = checked_add(fs_offset, 16, "data.arc")?;
        if fs_header_end > file_len {
            return Err(invalid("data.arc", "file-system section header is outside the archive"));
        }

        file.seek(SeekFrom::Start(base + fs_offset))?;
        let mut compressed_header = [0u8; 16];
        file.read_exact(&mut compressed_header)?;
        if le_u32(&compressed_header, 0)? != 0x10 {
            return Err(invalid("data.arc", "bad file-system section magic"));
        }
        let decompressed_size = le_u32(&compressed_header, 4)? as usize;
        let compressed_size = le_u32(&compressed_header, 8)? as usize;
        if decompressed_size < FS_HEADER_SIZE || decompressed_size > MAX_FS_TABLE_SIZE {
            return Err(invalid("data.arc", format!("unreasonable file-system table size {decompressed_size:#x}")));
        }
        let compressed_end = checked_add(fs_header_end, compressed_size as u64, "data.arc")?;
        if compressed_end > file_len {
            return Err(invalid("data.arc", "compressed file-system table is truncated"));
        }
        let mut compressed = vec![0u8; compressed_size];
        file.read_exact(&mut compressed)?;
        let fs = decode_zstd(compressed, decompressed_size, "file-system table")?;
        let entries = parse_file_system(&fs, file_section, file_len)?;
        let by_hash = entries.iter().enumerate().map(|(i, entry)| (entry.hash40, i)).collect();

        Ok(Self {
            file: Mutex::new(file),
            base,
            entries,
            by_hash,
        })
    }

    /// Reads the current file associated with a textual archive path.
    pub fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        self.read_hash(hash40(path))
    }

    /// Reads the current file associated with a Hash40 path.
    pub fn read_hash(&self, path_hash: u64) -> Result<Vec<u8>> {
        let index = self
            .by_hash
            .get(&path_hash)
            .copied()
            .ok_or_else(|| invalid("data.arc", format!("path hash {path_hash:010x} was not found")))?;
        self.read_entry(&self.entries[index])
    }

    /// Reads an entry returned by [`Arc::entries`] or
    /// [`Arc::list_paths_with_ext`].
    pub fn read_entry(&self, entry: &ArcEntry) -> Result<Vec<u8>> {
        let mut file = self.file.lock().map_err(|_| invalid("data.arc", "file lock was poisoned"))?;
        file.seek(SeekFrom::Start(self.base + entry.offset))?;
        let mut stored = vec![0u8; entry.stored_size as usize];
        file.read_exact(&mut stored)?;
        if stored.starts_with(&ZSTD_MAGIC) {
            decode_zstd(stored, entry.size as usize, "file payload")
        } else {
            if stored.len() < entry.size as usize {
                return Err(invalid(
                    "data.arc",
                    format!("stored file {:010x} is {} bytes, expected {}", entry.hash40, stored.len(), entry.size),
                ));
            }
            stored.truncate(entry.size as usize);
            Ok(stored)
        }
    }

    /// Every current path entry in the archive.
    pub fn entries(&self) -> &[ArcEntry] {
        &self.entries
    }

    /// Current path entries whose stored extension hash matches `extension`.
    /// A leading dot is accepted.
    pub fn list_paths_with_ext(&self, extension: &str) -> Vec<&ArcEntry> {
        let extension = extension.strip_prefix('.').unwrap_or(extension);
        let extension_hash = hash40(extension);
        self.entries.iter().filter(|entry| entry.extension_hash40 == extension_hash).collect()
    }
}

fn parse_file_system(fs: &[u8], file_section: u64, archive_size: u64) -> Result<Vec<ArcEntry>> {
    if fs.len() < FS_HEADER_SIZE {
        return Err(invalid("data.arc", "file-system table header is truncated"));
    }
    let table_size = le_u32(fs, 0)? as usize;
    if table_size > fs.len() || table_size < FS_HEADER_SIZE {
        return Err(invalid("data.arc", "invalid file-system table size"));
    }

    let path_count = le_u32(fs, 0x04)? as usize;
    let info_index_count = le_u32(fs, 0x08)? as usize;
    let directory_count = le_u32(fs, 0x0C)? as usize;
    let directory_offset_count = le_u32(fs, 0x10)? as usize;
    let child_hash_count = le_u32(fs, 0x14)? as usize;
    let file_info_count = le_u32(fs, 0x18)? as usize;
    let info_to_data_count = le_u32(fs, 0x1C)? as usize;
    let file_data_count = le_u32(fs, 0x20)? as usize;
    let second_directory_offset_count = le_u32(fs, 0x24)? as usize;
    let second_file_data_count = le_u32(fs, 0x28)? as usize;
    let region_count = fs[0x38] as usize;
    let extra_directory_offsets = le_u32(fs, 0x40)? as usize;
    let extra_files = le_u32(fs, 0x44)? as usize;
    let extra_info_to_data = le_u32(fs, 0x50)? as usize;
    let extra_file_data = le_u32(fs, 0x54)? as usize;

    let mut cursor = checked_table_add(FS_HEADER_SIZE, checked_mul(region_count, 12)?)?;
    cursor = align_up(cursor, 0x100)?;
    ensure_range(fs, cursor, 16)?;
    let quick_directory_count = le_u32(fs, cursor)? as usize;
    let stream_hash_count = le_u32(fs, cursor + 4)? as usize;
    let stream_file_index_count = le_u32(fs, cursor + 8)? as usize;
    let stream_offset_count = le_u32(fs, cursor + 12)? as usize;
    cursor = checked_table_add(cursor, 16)?;
    cursor = advance(cursor, quick_directory_count, 12)?;
    cursor = advance(cursor, stream_hash_count, 20)?;
    cursor = advance(cursor, stream_file_index_count, 4)?;
    cursor = advance(cursor, stream_offset_count, 16)?;

    ensure_range(fs, cursor, 8)?;
    let hash_group_count = le_u32(fs, cursor)? as usize;
    let bucket_count = le_u32(fs, cursor + 4)? as usize;
    cursor = checked_table_add(cursor, 8)?;
    cursor = advance(cursor, bucket_count, 8)?;
    cursor = advance(cursor, hash_group_count, 8)?;

    let paths_offset = cursor;
    cursor = advance(cursor, path_count, 32)?;
    let info_indices_offset = cursor;
    cursor = advance(cursor, info_index_count, 8)?;
    cursor = advance(cursor, directory_count, 8)?;
    cursor = advance(cursor, directory_count, 0x34)?;
    let directory_offsets_offset = cursor;
    let total_directory_offsets = checked_count_add(
        checked_count_add(directory_offset_count, second_directory_offset_count)?,
        extra_directory_offsets,
    )?;
    cursor = advance(cursor, total_directory_offsets, 0x1C)?;
    cursor = advance(cursor, child_hash_count, 8)?;
    let file_infos_offset = cursor;
    let total_file_infos = checked_count_add(checked_count_add(file_info_count, second_file_data_count)?, extra_files)?;
    cursor = advance(cursor, total_file_infos, 16)?;
    let info_to_data_offset = cursor;
    let total_info_to_data = checked_count_add(checked_count_add(info_to_data_count, second_file_data_count)?, extra_info_to_data)?;
    cursor = advance(cursor, total_info_to_data, 12)?;
    let file_data_offset = cursor;
    let total_file_data = checked_count_add(checked_count_add(file_data_count, second_file_data_count)?, extra_file_data)?;
    cursor = advance(cursor, total_file_data, 16)?;
    if cursor > table_size {
        return Err(invalid(
            "data.arc",
            format!("known file-system tables end at {cursor:#x}, after table end {table_size:#x}"),
        ));
    }

    let mut entries = Vec::with_capacity(path_count);
    for path_index in 0..path_count {
        let path_at = indexed(paths_offset, path_index, 32)?;
        let path_crc = le_u32(fs, path_at)?;
        let path_word = le_u32(fs, path_at + 4)?;
        let info_index = (path_word >> 8) as usize;
        if info_index >= info_index_count {
            continue;
        }

        let index_at = indexed(info_indices_offset, info_index, 8)?;
        let file_info_index = le_u32(fs, index_at + 4)? as usize;
        if file_info_index >= total_file_infos {
            continue;
        }
        let file_info_at = indexed(file_infos_offset, file_info_index, 16)?;
        let info_to_data_index = le_u32(fs, file_info_at + 8)? as usize;
        if info_to_data_index >= total_info_to_data {
            continue;
        }

        let mapping_at = indexed(info_to_data_offset, info_to_data_index, 12)?;
        let directory_offset_index = le_u32(fs, mapping_at)? as usize;
        let file_data_index = le_u32(fs, mapping_at + 4)? as usize;
        if directory_offset_index >= total_directory_offsets || file_data_index >= total_file_data {
            continue;
        }

        let directory_at = indexed(directory_offsets_offset, directory_offset_index, 0x1C)?;
        let directory_offset = le_u64(fs, directory_at)?;
        let data_at = indexed(file_data_offset, file_data_index, 16)?;
        let quarter_offset = le_u32(fs, data_at)? as u64;
        let stored_size = le_u32(fs, data_at + 4)?;
        let size = le_u32(fs, data_at + 8)?;
        if stored_size == 0 {
            continue;
        }
        let offset = checked_add(
            checked_add(file_section, directory_offset, "data.arc")?,
            quarter_offset.checked_mul(4).ok_or_else(|| invalid("data.arc", "file offset overflow"))?,
            "data.arc",
        )?;
        if checked_add(offset, stored_size as u64, "data.arc")? > archive_size {
            return Err(invalid("data.arc", format!("current file {path_crc:08x} extends past the archive")));
        }
        let extension_crc = le_u32(fs, path_at + 8)?;
        let extension_word = le_u32(fs, path_at + 12)?;
        entries.push(ArcEntry {
            hash40: path_crc as u64 | ((path_word & 0xFF) as u64) << 32,
            extension_hash40: extension_crc as u64 | ((extension_word & 0xFF) as u64) << 32,
            stored_size,
            size,
            offset,
        });
    }
    entries.sort_unstable_by_key(|entry| entry.offset);
    Ok(entries)
}

fn decode_zstd(compressed: Vec<u8>, expected_size: usize, what: &str) -> Result<Vec<u8>> {
    let cursor = Cursor::new(compressed);
    let mut decoder = StreamingDecoder::new(cursor).map_err(|error| invalid("data.arc", format!("invalid zstd {what}: {error}")))?;
    let mut output = Vec::with_capacity(expected_size);
    decoder
        .by_ref()
        .take(expected_size as u64 + 1)
        .read_to_end(&mut output)
        .map_err(|error| invalid("data.arc", format!("decompressing zstd {what}: {error}")))?;
    if output.len() != expected_size {
        return Err(invalid(
            "data.arc",
            format!("zstd {what} produced {} bytes, expected {expected_size}", output.len()),
        ));
    }
    Ok(output)
}

fn le_u32(data: &[u8], offset: usize) -> Result<u32> {
    let bytes = data
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| invalid("data.arc", "file-system table is truncated"))?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

fn le_u64(data: &[u8], offset: usize) -> Result<u64> {
    let bytes = data
        .get(offset..offset.saturating_add(8))
        .ok_or_else(|| invalid("data.arc", "file-system table is truncated"))?;
    Ok(u64::from_le_bytes(bytes.try_into().unwrap()))
}

fn ensure_range(data: &[u8], offset: usize, size: usize) -> Result<()> {
    let end = offset.checked_add(size).ok_or_else(|| invalid("data.arc", "table offset overflow"))?;
    if end > data.len() {
        return Err(invalid("data.arc", "file-system table is truncated"));
    }
    Ok(())
}

fn checked_mul(count: usize, width: usize) -> Result<usize> {
    count.checked_mul(width).ok_or_else(|| invalid("data.arc", "table size overflow"))
}

fn checked_table_add(offset: usize, size: usize) -> Result<usize> {
    offset.checked_add(size).ok_or_else(|| invalid("data.arc", "table offset overflow"))
}

fn checked_count_add(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b).ok_or_else(|| invalid("data.arc", "table count overflow"))
}

fn advance(offset: usize, count: usize, width: usize) -> Result<usize> {
    checked_table_add(offset, checked_mul(count, width)?)
}

fn indexed(offset: usize, index: usize, width: usize) -> Result<usize> {
    checked_table_add(offset, checked_mul(index, width)?)
}

fn align_up(value: usize, alignment: usize) -> Result<usize> {
    let mask = alignment - 1;
    value
        .checked_add(mask)
        .map(|value| value & !mask)
        .ok_or_else(|| invalid("data.arc", "table alignment overflow"))
}

/// Computes Smash's Hash40: CRC-32 of the lowercase UTF-8 path in the low
/// 32 bits and its byte length in bits 32..40.
pub fn hash40(path: &str) -> u64 {
    let lowercase = path.to_ascii_lowercase();
    let bytes = lowercase.as_bytes();
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    (!crc) as u64 | ((bytes.len() as u64 & 0xFF) << 32)
}

/// Parses the SHA-256 allowlist in a Nintendo Switch `NRR0` file.
pub fn nrr_hashes(data: &[u8]) -> Result<Vec<[u8; 32]>> {
    if data.get(..4) != Some(b"NRR0") {
        return Err(invalid("NRR", "bad or missing NRR0 magic"));
    }
    if data.len() < 0x350 {
        return Err(invalid("NRR", "header is truncated"));
    }
    let declared_size = nrr_u32(data, 0x338)? as usize;
    let hash_offset = nrr_u32(data, 0x340)? as usize;
    let hash_count = nrr_u32(data, 0x344)? as usize;
    let hashes_size = hash_count.checked_mul(32).ok_or_else(|| invalid("NRR", "hash count overflow"))?;
    let hashes_end = hash_offset
        .checked_add(hashes_size)
        .ok_or_else(|| invalid("NRR", "hash table offset overflow"))?;
    let usable_size = if declared_size == 0 {
        data.len()
    } else {
        if declared_size > data.len() {
            return Err(invalid("NRR", "declared file size exceeds the buffer"));
        }
        declared_size
    };
    if hash_offset < 0x350 || hashes_end > usable_size {
        return Err(invalid("NRR", "hash table is outside the file"));
    }
    Ok(data[hash_offset..hashes_end].chunks_exact(32).map(|hash| hash.try_into().unwrap()).collect())
}

fn nrr_u32(data: &[u8], offset: usize) -> Result<u32> {
    let bytes = data.get(offset..offset + 4).ok_or_else(|| invalid("NRR", "header is truncated"))?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash40_known_values_and_lowercases_paths() {
        assert_eq!(hash40("fighter"), 0x077A_08C3FC);
        assert_eq!(hash40("nro"), 0x037D_0C5885);
        assert_eq!(hash40("fighter/mario/model/body/c00/model.numatb"), 0x2995_4022ED);
        assert_eq!(hash40("FIGHTER"), hash40("fighter"));
    }

    #[test]
    fn parses_synthetic_nrr_hash_list() {
        let first = [0x11; 32];
        let second = [0xA5; 32];
        let mut nrr = vec![0u8; 0x390];
        nrr[..4].copy_from_slice(b"NRR0");
        let nrr_len = nrr.len() as u32;
        nrr[0x338..0x33C].copy_from_slice(&nrr_len.to_le_bytes());
        nrr[0x340..0x344].copy_from_slice(&0x350u32.to_le_bytes());
        nrr[0x344..0x348].copy_from_slice(&2u32.to_le_bytes());
        nrr[0x350..0x370].copy_from_slice(&first);
        nrr[0x370..0x390].copy_from_slice(&second);

        assert_eq!(nrr_hashes(&nrr).unwrap(), vec![first, second]);
    }

    #[test]
    fn follows_current_file_lookup_chain() {
        fn put_u32(data: &mut [u8], offset: usize, value: u32) {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }

        let mut fs = vec![0u8; 0x188];
        put_u32(&mut fs, 0x00, 0x188); // table size
        put_u32(&mut fs, 0x04, 1); // paths
        put_u32(&mut fs, 0x08, 1); // path-to-info indices
        put_u32(&mut fs, 0x10, 1); // directory offsets
        put_u32(&mut fs, 0x18, 1); // file infos
        put_u32(&mut fs, 0x1C, 1); // info-to-data entries
        put_u32(&mut fs, 0x20, 1); // file data entries
        // Stream header at 0x100 and group/bucket counts at 0x110 are zero.
        let path = hash40("fighter/test.nro");
        let extension = hash40("nro");
        put_u32(&mut fs, 0x118, path as u32);
        put_u32(&mut fs, 0x11C, (path >> 32) as u32); // info index zero
        put_u32(&mut fs, 0x120, extension as u32);
        put_u32(&mut fs, 0x124, (extension >> 32) as u32);
        // Path-to-info at 0x138 selects file info zero.
        fs[0x140..0x148].copy_from_slice(&0x200u64.to_le_bytes());
        // File info at 0x15c selects info-to-data zero, which selects directory
        // offset zero and file data zero.
        put_u32(&mut fs, 0x178, 3); // offset in directory, in four-byte units
        put_u32(&mut fs, 0x17C, 0x20);
        put_u32(&mut fs, 0x180, 0x20);

        let entries = parse_file_system(&fs, 0x1000, 0x2000).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].hash40, path);
        assert_eq!(entries[0].extension_hash40, extension);
        assert_eq!(entries[0].offset, 0x120C);
        assert_eq!(entries[0].stored_size, 0x20);
        assert_eq!(entries[0].size, 0x20);
    }
}
