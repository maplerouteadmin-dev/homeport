use crate::{Result, checked_add, invalid};
use std::io::{Read, Seek, SeekFrom, Write};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}
#[derive(Clone, Debug)]
pub struct Pfs0 {
    pub base: u64,
    pub data_offset: u64,
    pub entries: Vec<Entry>,
}

impl Pfs0 {
    pub fn parse<R: Read + Seek>(r: &mut R, base: u64, available: u64) -> Result<Self> {
        r.seek(SeekFrom::Start(base))?;
        let mut h = [0u8; 0x10];
        r.read_exact(&mut h)?;
        if &h[..4] != b"PFS0" {
            return Err(invalid("PFS0", "bad magic"));
        }
        let count = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
        let strings_size = u32::from_le_bytes(h[8..12].try_into().unwrap()) as usize;
        if count > 1_000_000 || strings_size > 256 * 1024 * 1024 {
            return Err(invalid("PFS0", "unreasonable table size"));
        }
        let table_size = count.checked_mul(0x18).ok_or_else(|| invalid("PFS0", "table overflow"))?;
        let metadata_size = 0x10usize
            .checked_add(table_size)
            .and_then(|n| n.checked_add(strings_size))
            .ok_or_else(|| invalid("PFS0", "metadata overflow"))?;
        if metadata_size as u64 > available {
            return Err(invalid("PFS0", "metadata exceeds container"));
        }
        let mut table = vec![0; table_size];
        let mut strings = vec![0; strings_size];
        r.read_exact(&mut table)?;
        r.read_exact(&mut strings)?;
        let data_offset = checked_add(base, metadata_size as u64, "PFS0")?;
        let mut entries = Vec::with_capacity(count);
        for raw in table.as_chunks::<0x18>().0 {
            let rel = u64::from_le_bytes(raw[0..8].try_into().unwrap());
            let size = u64::from_le_bytes(raw[8..16].try_into().unwrap());
            let at = u32::from_le_bytes(raw[16..20].try_into().unwrap()) as usize;
            let suffix = strings.get(at..).ok_or_else(|| invalid("PFS0", "name offset out of bounds"))?;
            let nul = suffix.iter().position(|&b| b == 0).ok_or_else(|| invalid("PFS0", "unterminated name"))?;
            let name = std::str::from_utf8(&suffix[..nul])
                .map_err(|_| invalid("PFS0", "filename is not UTF-8"))?
                .to_owned();
            let end = rel.checked_add(size).ok_or_else(|| invalid("PFS0", "entry overflow"))?;
            if metadata_size as u64 + end > available {
                return Err(invalid("PFS0", format!("entry `{name}` exceeds container")));
            }
            entries.push(Entry {
                name,
                offset: data_offset + rel,
                size,
            });
        }
        Ok(Self { base, data_offset, entries })
    }
    pub fn copy_entry<R: Read + Seek, W: Write>(&self, r: &mut R, e: &Entry, out: &mut W) -> Result<u64> {
        r.seek(SeekFrom::Start(e.offset))?;
        Ok(std::io::copy(&mut r.take(e.size), out)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    #[test]
    fn parses_and_extracts() {
        let mut b = Vec::new();
        b.extend_from_slice(b"PFS0");
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&3u64.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(b"a\0xyz");
        let mut c = Cursor::new(b);
        let p = Pfs0::parse(&mut c, 0, 45).unwrap();
        let mut o = vec![];
        p.copy_entry(&mut c, &p.entries[0], &mut o).unwrap();
        assert_eq!(o, b"xyz");
    }
}
