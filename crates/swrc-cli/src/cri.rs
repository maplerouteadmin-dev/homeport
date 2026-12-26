//! CRI Middleware's CPK archives (Tokyo Mirage Sessions #FE Encore keeps
//! all of its RomFS in 17 of them): the file list, read from the archive's
//! @UTF tables, and CRILAYLA, the compression of the files inside. Prepare
//! reads the game's shaders out of them.

/// A value of an @UTF table cell.
#[derive(Clone, Debug, PartialEq)]
pub enum Cell {
    Int(u64),
    Float(f32),
    Str(String),
    Data(usize, usize),
    None,
}

impl Cell {
    pub fn int(&self) -> Option<u64> {
        if let Cell::Int(v) = self { Some(*v) } else { None }
    }
    pub fn str(&self) -> &str {
        if let Cell::Str(s) = self { s } else { "" }
    }
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The rows of an @UTF table (`b` starts at "@UTF"), each as (column name,
/// value) pairs. An encrypted table (some CRI games XOR theirs) is undone
/// first.
pub fn utf_table(b: &[u8]) -> Option<Vec<Vec<(String, Cell)>>> {
    let plain;
    let b = if b.get(..4)? == b"@UTF" {
        b
    } else {
        // CRI's table cipher: XOR with a running multiplier.
        let (mut m, t) = (0x655fu32, 0x4115u32);
        plain = b
            .iter()
            .map(|&x| {
                let y = x ^ (m as u8);
                m = m.wrapping_mul(t);
                y
            })
            .collect::<Vec<u8>>();
        if plain.get(..4)? != b"@UTF" {
            return None;
        }
        &plain
    };
    let size = be32(b, 4)? as usize;
    let t = b.get(8..8 + size)?;
    let rows_at = be32(t, 0)? as usize;
    let strings_at = be32(t, 4)? as usize;
    let data_at = be32(t, 8)? as usize;
    let columns = u16::from_be_bytes(t.get(16..18)?.try_into().ok()?) as usize;
    let row_len = u16::from_be_bytes(t.get(18..20)?.try_into().ok()?) as usize;
    let rows = be32(t, 20)? as usize;
    let string = |o: u32| -> String {
        let s = t.get(strings_at + o as usize..).unwrap_or(&[]);
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf8_lossy(&s[..end]).into_owned()
    };
    let width = |ty: u8| -> Option<usize> {
        Some(match ty {
            0 | 1 => 1,
            2 | 3 => 2,
            4 | 5 | 8 | 0xA => 4,
            6 | 7 | 0xB => 8,
            _ => return None,
        })
    };
    let value = |ty: u8, at: usize| -> Option<Cell> {
        let g = |n: usize| t.get(at..at + n);
        Some(match ty {
            0 => Cell::Int(*g(1)?.first()? as u64),
            1 => Cell::Int(*g(1)?.first()? as i8 as i64 as u64),
            2 => Cell::Int(u16::from_be_bytes(g(2)?.try_into().ok()?) as u64),
            3 => Cell::Int(i16::from_be_bytes(g(2)?.try_into().ok()?) as i64 as u64),
            4 => Cell::Int(be32(t, at)? as u64),
            5 => Cell::Int(be32(t, at)? as i32 as i64 as u64),
            6 | 7 => Cell::Int(u64::from_be_bytes(g(8)?.try_into().ok()?)),
            8 => Cell::Float(f32::from_bits(be32(t, at)?)),
            0xA => Cell::Str(string(be32(t, at)?)),
            0xB => Cell::Data(data_at + be32(t, at)? as usize, be32(t, at + 4)? as usize),
            _ => return None,
        })
    };
    // Columns: flags (storage << 4 | type), name; a constant's value follows.
    let mut cols = Vec::with_capacity(columns);
    let mut p = 24;
    for _ in 0..columns {
        let flags = *t.get(p)?;
        let name = string(be32(t, p + 1)?);
        p += 5;
        let (storage, ty) = (flags & 0xF0, flags & 0x0F);
        let constant = if matches!(storage, 0x30 | 0x70) {
            let v = value(ty, p)?;
            p += width(ty)?;
            Some(v)
        } else {
            None
        };
        cols.push((name, storage, ty, constant));
    }
    let mut out = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut q = rows_at + r * row_len;
        let mut row = Vec::with_capacity(cols.len());
        for (name, storage, ty, constant) in &cols {
            let v = match (storage, constant) {
                (0x50, _) => {
                    let v = value(*ty, q)?;
                    q += width(*ty)?;
                    v
                }
                (_, Some(c)) => c.clone(),
                _ => Cell::None,
            };
            row.push((name.clone(), v));
        }
        out.push(row);
    }
    Some(out)
}

fn cell<'a>(row: &'a [(String, Cell)], name: &str) -> &'a Cell {
    row.iter().find(|(n, _)| n == name).map_or(&Cell::None, |(_, v)| v)
}

/// A file inside a CPK: its path, where it starts (from the archive's
/// start), its stored size and its size once decompressed.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
    pub extract_size: u64,
}

/// The files a CPK lists. `read(at, len)` reads the archive's bytes (the
/// whole archive needn't be in memory). None: not a CPK, or no TOC.
pub fn entries(mut read: impl FnMut(u64, usize) -> Option<Vec<u8>>) -> Option<Vec<Entry>> {
    let head = read(0, 0x800)?;
    if head.get(..4)? != b"CPK " {
        return None;
    }
    let header = utf_table(head.get(0x10..)?)?;
    let header = header.first()?;
    let toc = cell(header, "TocOffset").int().filter(|&t| t != 0)?;
    let toc_head = read(toc, 0x10)?;
    if toc_head.get(..4)? != b"TOC " {
        return None;
    }
    let size = u32::from_le_bytes(toc_head.get(8..12)?.try_into().ok()?) as usize;
    let rows = utf_table(&read(toc + 0x10, size)?)?;
    // FileOffset counts from 0x800, where CRI's tools put the TOC (Tokyo
    // Mirage Sessions' TOC is at 0x2000, its files still from 0x800).
    Some(
        rows.iter()
            .filter_map(|r| {
                let dir = cell(r, "DirName").str();
                let name = cell(r, "FileName").str();
                let size = cell(r, "FileSize").int()?;
                Some(Entry {
                    path: if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") },
                    offset: 0x800 + cell(r, "FileOffset").int()?,
                    size,
                    extract_size: cell(r, "ExtractSize").int().unwrap_or(size),
                })
            })
            .collect(),
    )
}

/// A file as stored, decompressed if it is CRILAYLA (else as it is).
pub fn unpack(b: Vec<u8>) -> Vec<u8> {
    crilayla(&b).unwrap_or(b)
}

/// CRILAYLA: an LZ variant read backwards, bit by bit from the end, with
/// the first 0x100 bytes stored plainly after the compressed data.
pub fn crilayla(d: &[u8]) -> Option<Vec<u8>> {
    if d.get(..8)? != b"CRILAYLA" {
        return None;
    }
    let size = u32::from_le_bytes(d.get(8..12)?.try_into().ok()?) as usize;
    let header_at = u32::from_le_bytes(d.get(12..16)?.try_into().ok()?) as usize;
    let mut out = vec![0u8; size + 0x100];
    out[..0x100].copy_from_slice(d.get(0x10 + header_at..0x10 + header_at + 0x100)?);
    let mut pos = 0x10 + header_at; // one past the next byte to read
    let (mut pool, mut left) = (0u32, 0u32);
    let mut bits = |n: u32| -> Option<u32> {
        while left < n {
            pos = pos.checked_sub(1)?;
            pool = (pool << 8) | *d.get(pos)? as u32;
            left += 8;
        }
        left -= n;
        Some((pool >> left) & ((1 << n) - 1))
    };
    let end = 0x100 + size - 1;
    let mut done = 0usize;
    while done < size {
        if bits(1)? == 1 {
            let mut from = end - done + bits(13)? as usize + 3;
            let mut n = 3usize;
            let mut more = true;
            for w in [2u32, 3, 5, 8] {
                let v = bits(w)?;
                n += v as usize;
                if v != (1 << w) - 1 {
                    more = false;
                    break;
                }
            }
            while more {
                let v = bits(8)?;
                n += v as usize;
                more = v == 255;
            }
            for _ in 0..n {
                if done >= size {
                    break;
                }
                *out.get_mut(end - done)? = *out.get(from)?;
                from = from.checked_sub(1)?;
                done += 1;
            }
        } else {
            out[end - done] = bits(8)? as u8;
            done += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A CRILAYLA stream of literals only, made the way the format reads:
    /// bits from the end backwards, a 0 flag then 8 bits per byte.
    fn literals(data: &[u8]) -> Vec<u8> {
        assert!(data.len() > 0x100);
        let (head, body) = data.split_at(0x100);
        // Bytes are produced from the end of the output backwards.
        let mut bits: Vec<bool> = Vec::new();
        for &b in body.iter().rev() {
            bits.push(false);
            for i in (0..8).rev() {
                bits.push(b >> i & 1 == 1);
            }
        }
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        // The reader takes bytes from the end towards the start, MSB first.
        let mut stream: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8)).collect();
        stream.reverse();
        let mut f = b"CRILAYLA".to_vec();
        f.extend((body.len() as u32).to_le_bytes());
        f.extend((stream.len() as u32).to_le_bytes());
        f.extend(&stream);
        f.extend(head);
        f
    }

    #[test]
    fn crilayla_literals_round_trip() {
        let data: Vec<u8> = (0..0x340u32).map(|i| (i * 7 + i / 3) as u8).collect();
        assert_eq!(crilayla(&literals(&data)).unwrap(), data);
        assert_eq!(unpack(data.clone()), data);
    }

    #[test]
    fn crilayla_back_reference() {
        // 0x100 plain bytes, then a body of 6 bytes: literal 'x', 'y', 'z'
        // at the end, then a 3-byte copy of them in front.
        let head = vec![0xAAu8; 0x100];
        // Bits in reading order: three literals (z, y, x: the end first),
        // then a copy: flag 1, offset 0 (13 bits), length 3 (2 bits of 0).
        let mut bits: Vec<bool> = Vec::new();
        for b in [b'z', b'y', b'x'] {
            bits.push(false);
            for i in (0..8).rev() {
                bits.push(b >> i & 1 == 1);
            }
        }
        bits.push(true);
        bits.extend([false; 13]);
        bits.extend([false; 2]);
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let mut stream: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8)).collect();
        stream.reverse();
        let mut f = b"CRILAYLA".to_vec();
        f.extend(6u32.to_le_bytes());
        f.extend((stream.len() as u32).to_le_bytes());
        f.extend(&stream);
        f.extend(&head);
        let out = crilayla(&f).unwrap();
        assert_eq!(&out[..0x100], &head[..]);
        assert_eq!(&out[0x100..], b"xyzxyz");
    }

    #[test]
    fn utf_table_reads_rows_and_constants() {
        // One constant column (u32 7) and two per-row ones (string, u16).
        let strings = b"<NULL>\0T\0C\0Name\0N\0a\0bb\0";
        let off = |s: &str| strings.windows(s.len() + 1).position(|w| &w[..s.len()] == s.as_bytes() && w[s.len()] == 0).unwrap() as u32;
        let mut cols = Vec::new();
        cols.push(0x34u8);
        cols.extend(off("C").to_be_bytes());
        cols.extend(7u32.to_be_bytes());
        cols.push(0x5A);
        cols.extend(off("Name").to_be_bytes());
        cols.push(0x52);
        cols.extend(off("N").to_be_bytes());
        let mut rows = Vec::new();
        for (s, n) in [("a", 1u16), ("bb", 2)] {
            rows.extend(off(s).to_be_bytes());
            rows.extend(n.to_be_bytes());
        }
        let rows_at = 24 + cols.len();
        let strings_at = rows_at + rows.len();
        let mut t = Vec::new();
        t.extend((rows_at as u32).to_be_bytes());
        t.extend((strings_at as u32).to_be_bytes());
        t.extend(((strings_at + strings.len()) as u32).to_be_bytes());
        t.extend(off("T").to_be_bytes());
        t.extend(3u16.to_be_bytes());
        t.extend(6u16.to_be_bytes());
        t.extend(2u32.to_be_bytes());
        t.extend(&cols);
        t.extend(&rows);
        t.extend(strings);
        let mut b = b"@UTF".to_vec();
        b.extend((t.len() as u32).to_be_bytes());
        b.extend(&t);
        let r = utf_table(&b).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(cell(&r[1], "Name").str(), "bb");
        assert_eq!(cell(&r[1], "N").int(), Some(2));
        assert_eq!(cell(&r[0], "C").int(), Some(7));
    }
}
