//! Game card images (.xci): a header, then an HFS0 holding the card's
//! partitions (`update`, `normal`, `secure`, sometimes `logo`), each an
//! HFS0 itself. The game's NCAs are in `secure`; a card may carry an
//! update's NCAs there too. The NCAs are ordinary NCAs (key-area
//! encryption, no tickets), so the rest of the pipeline is the same as for
//! an NSP. The card's own encrypted header (its gamecard info) isn't needed
//! and isn't read.
//!
//! HFS0: magic, u32 file count, u32 string table size, u32 reserved, then
//! 0x40-byte entries (u64 offset, u64 size, u32 name offset, u32 hashed
//! size, u64 reserved, 0x20 hash), the string table, then the data (entry
//! offsets are relative to its start).

use crate::pfs0::Entry;
use crate::{Result, checked_add, invalid};
use std::io::{Read, Seek, SeekFrom};

const HEADER_MAGIC_AT: u64 = 0x100;
const PARTITION_OFFSET_AT: u64 = 0x130;

/// Whether the file starts like a game card image ("HEAD" at 0x100).
pub fn is_xci<R: Read + Seek>(r: &mut R) -> bool {
    let mut m = [0u8; 4];
    r.seek(SeekFrom::Start(HEADER_MAGIC_AT)).is_ok() && r.read_exact(&mut m).is_ok() && &m == b"HEAD"
}

/// An HFS0's entries with absolute offsets. With `clamp`, an entry that
/// runs past the container is cut at its end instead of refused: some
/// trimmed card images end a little before the size the root table gives
/// the `secure` partition (padding after its last NCA was cut off); the
/// partition's own table is still checked against the real file.
fn hfs0<R: Read + Seek>(r: &mut R, base: u64, available: u64, clamp: bool) -> Result<Vec<Entry>> {
    r.seek(SeekFrom::Start(base))?;
    let mut h = [0u8; 0x10];
    r.read_exact(&mut h)?;
    if &h[..4] != b"HFS0" {
        return Err(invalid("HFS0", "bad magic"));
    }
    let count = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
    let strings_size = u32::from_le_bytes(h[8..12].try_into().unwrap()) as usize;
    if count > 100_000 || strings_size > 16 * 1024 * 1024 {
        return Err(invalid("HFS0", "unreasonable table size"));
    }
    let table_size = count * 0x40;
    let metadata_size = 0x10 + table_size + strings_size;
    if metadata_size as u64 > available {
        return Err(invalid("HFS0", "metadata exceeds container"));
    }
    let mut table = vec![0; table_size];
    let mut strings = vec![0; strings_size];
    r.read_exact(&mut table)?;
    r.read_exact(&mut strings)?;
    let data_offset = checked_add(base, metadata_size as u64, "HFS0")?;
    let mut entries = Vec::with_capacity(count);
    for raw in table.as_chunks::<0x40>().0 {
        let rel = u64::from_le_bytes(raw[0..8].try_into().unwrap());
        let size = u64::from_le_bytes(raw[8..16].try_into().unwrap());
        let at = u32::from_le_bytes(raw[16..20].try_into().unwrap()) as usize;
        let suffix = strings.get(at..).ok_or_else(|| invalid("HFS0", "name offset out of bounds"))?;
        let nul = suffix.iter().position(|&b| b == 0).ok_or_else(|| invalid("HFS0", "unterminated name"))?;
        let name = std::str::from_utf8(&suffix[..nul])
            .map_err(|_| invalid("HFS0", "filename is not UTF-8"))?
            .to_owned();
        let end = rel.checked_add(size).ok_or_else(|| invalid("HFS0", "entry overflow"))?;
        let mut size = size;
        if metadata_size as u64 + end > available {
            if !clamp {
                return Err(invalid("HFS0", format!("entry `{name}` exceeds container")));
            }
            size = available.saturating_sub(metadata_size as u64).saturating_sub(rel);
        }
        entries.push(Entry {
            name,
            offset: data_offset + rel,
            size,
        });
    }
    Ok(entries)
}

/// The card's partitions: (name, entries with absolute offsets).
pub fn partitions<R: Read + Seek>(r: &mut R, available: u64) -> Result<Vec<(String, Vec<Entry>)>> {
    if !is_xci(r) {
        return Err(invalid("XCI", "not a game card image (no HEAD magic)"));
    }
    r.seek(SeekFrom::Start(PARTITION_OFFSET_AT))?;
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    let root_at = u64::from_le_bytes(b);
    if root_at >= available {
        return Err(invalid("XCI", "partition table beyond the file"));
    }
    let root = hfs0(r, root_at, available - root_at, true)?;
    let mut out = Vec::new();
    for p in root {
        // A trimmed image may end before the update partition's data.
        if p.offset >= available {
            continue;
        }
        let entries = hfs0(r, p.offset, (available - p.offset).min(p.size.max(0x10)), false)?;
        out.push((p.name, entries));
    }
    Ok(out)
}

/// The game's files: the `secure` partition's NCAs (and `normal`'s, when
/// a card has any there).
pub fn game_entries<R: Read + Seek>(r: &mut R, available: u64) -> Result<Vec<Entry>> {
    let parts = partitions(r, available)?;
    let mut out = Vec::new();
    for name in ["secure", "normal"] {
        if let Some((_, entries)) = parts.iter().find(|(n, _)| n == name) {
            out.extend(entries.iter().filter(|e| e.name.to_ascii_lowercase().ends_with(".nca")).cloned());
        }
    }
    if out.is_empty() {
        return Err(invalid("XCI", "no NCAs in the secure partition"));
    }
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Cursor;

    /// An HFS0 of (name, bytes).
    pub fn hfs0_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut strings = Vec::new();
        let mut table = Vec::new();
        let mut data = Vec::new();
        for (name, bytes) in files {
            table.extend_from_slice(&(data.len() as u64).to_le_bytes());
            table.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            table.extend_from_slice(&(strings.len() as u32).to_le_bytes());
            table.extend_from_slice(&[0u8; 0x40 - 20]);
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
            data.extend_from_slice(bytes);
        }
        let mut b = b"HFS0".to_vec();
        b.extend_from_slice(&(files.len() as u32).to_le_bytes());
        b.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend(table);
        b.extend(strings);
        b.extend(data);
        b
    }

    /// A game card image whose secure partition holds `files`.
    pub fn xci_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let secure = hfs0_bytes(files);
        let update = hfs0_bytes(&[]);
        let root = hfs0_bytes(&[("update", &update), ("secure", &secure)]);
        let mut b = vec![0u8; 0x200];
        b[0x100..0x104].copy_from_slice(b"HEAD");
        let root_at = 0xF000u64;
        b[0x130..0x138].copy_from_slice(&root_at.to_le_bytes());
        b[0x138..0x140].copy_from_slice(&(0x10 + 2 * 0x40 + 14u64).to_le_bytes());
        b.resize(root_at as usize, 0);
        b.extend(root);
        b
    }

    #[test]
    fn finds_the_secure_partitions_files() {
        let img = xci_bytes(&[("a.nca", b"AAAA"), ("notes.txt", b"n"), ("b.nca", b"BB")]);
        let len = img.len() as u64;
        let mut c = Cursor::new(img);
        assert!(is_xci(&mut c));
        let entries = game_entries(&mut c, len).unwrap();
        assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a.nca", "b.nca"]);
        let mut out = vec![0u8; 2];
        c.seek(SeekFrom::Start(entries[1].offset)).unwrap();
        c.read_exact(&mut out).unwrap();
        assert_eq!(&out, b"BB");
        assert!(game_entries(&mut Cursor::new(vec![0u8; 0x300]), 0x300).is_err());
    }

    #[test]
    fn reads_a_card_trimmed_inside_its_secure_partitions_padding() {
        // Rhythm Heaven Groove's dump: the root table gives `secure` 0x200
        // more bytes than the file has after its last NCA.
        let mut img = xci_bytes(&[("a.nca", b"AAAA")]);
        let size_at = 0xF000 + 0x10 + 0x40 + 8; // root entry 1 (`secure`), its size
        let size = u64::from_le_bytes(img[size_at..size_at + 8].try_into().unwrap()) + 0x200;
        img[size_at..size_at + 8].copy_from_slice(&size.to_le_bytes());
        let len = img.len() as u64;
        let entries = game_entries(&mut Cursor::new(img.clone()), len).unwrap();
        assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a.nca"]);
        // An NCA cut off by the trim is still refused.
        img.truncate(img.len() - 2);
        assert!(game_entries(&mut Cursor::new(img), len - 2).is_err());
    }
}
