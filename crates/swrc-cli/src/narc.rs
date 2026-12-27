//! Camelot's NARC archives (Mario Tennis Aces: every model, effect and
//! texture file, `.narc`, `.nptl`, `.ntex`): the Nitro archive layout (a
//! BTAF table of where each file starts and ends in the GMIF section), each
//! file compressed by itself. The first byte of a file says how:
//! - 0x20: a 16-byte header, then a zlib stream;
//! - 0x30: a 16-byte header, then a raw deflate stream (most model files);
//! - 0x94: an 8-byte header with the plain size as a 32-bit word at +4,
//!   then an LZ4 block (the engine's own shader archives, ssg_system);
//! - 0x50: an 8-byte header with the plain size big-endian at +4, then the
//!   game's own LZ (the effects, .nptl, whose VFXBs carry their shaders):
//!   read as the game's decoder at 0x820f4d8 reads it.
//!
//! Models carry their shaders as .bfsha archives (BNSHs inside), which is
//! where nearly all of what a match draws with comes from: Prepare found 26
//! programs in the loose shader files before.

use std::io::Read;

/// The files of a NARC, as stored (None: not a NARC).
pub fn files(b: &[u8]) -> Option<Vec<&[u8]>> {
    if b.get(0..4)? != b"NARC" {
        return None;
    }
    let u16at = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes(x.try_into().unwrap()) as usize);
    let u32at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    let (mut btaf, mut gmif) = (None, None);
    let mut p = u16at(12)?;
    for _ in 0..8 {
        let (magic, size) = (b.get(p..p + 4)?, u32at(p + 4)?);
        match magic {
            b"BTAF" => btaf = Some(p),
            b"GMIF" => gmif = Some(p + 8),
            _ => {}
        }
        if size < 8 || p + size >= b.len() {
            break;
        }
        p += size;
    }
    let (btaf, base) = (btaf?, gmif?);
    let n = u32at(btaf + 8)?.min(1 << 20);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (s, e) = (u32at(btaf + 12 + 8 * i)?, u32at(btaf + 16 + 8 * i)?);
        out.push(b.get(base + s..base + e)?);
    }
    Some(out)
}

/// One stored file, decompressed (None: a kind not read, or broken).
pub fn unpack(f: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match *f.first()? {
        0x20 => {
            flate2::read::ZlibDecoder::new(f.get(16..)?).take(1 << 30).read_to_end(&mut out).ok()?;
        }
        0x30 => {
            flate2::read::DeflateDecoder::new(f.get(16..)?).take(1 << 30).read_to_end(&mut out).ok()?;
        }
        0x94 => {
            let size = u32::from_le_bytes(f.get(4..8)?.try_into().ok()?) as usize;
            if size > 1 << 30 {
                return None;
            }
            out = lz4_flex::block::decompress(f.get(8..)?, size).ok()?;
        }
        0x50 => out = lz50(f)?,
        _ => return None,
    }
    Some(out)
}

/// The 0x50 kind: a flag byte for each group of eight (its negation's bits,
/// high first: 0 a byte as it is, 1 a copy; a flag byte of 0 is eight bytes
/// as they are), a copy being two bytes of distance (12 bits) and length
/// (4 bits: 2-15 as it is, 0 and a byte + 16, 1 and two bytes + 0x110).
fn lz50(f: &[u8]) -> Option<Vec<u8>> {
    let size = u32::from_be_bytes(f.get(4..8)?.try_into().ok()?) as usize;
    if size > 1 << 30 {
        return None;
    }
    let mut out = Vec::with_capacity(size);
    let mut s = 8;
    while s < f.len() && out.len() < size {
        let flags = f[s].wrapping_neg();
        s += 1;
        if flags == 0 {
            out.extend_from_slice(f.get(s..s + 8)?);
            s += 8;
            continue;
        }
        for i in 0..8 {
            if flags & (0x80 >> i) == 0 {
                out.push(*f.get(s)?);
                s += 1;
            } else {
                let (b0, b1) = (*f.get(s)? as usize, *f.get(s + 1)? as usize);
                let dist = b0 >> 4 | b1 << 4;
                if dist == 0 {
                    return Some(out);
                }
                let len = match b0 & 15 {
                    0 => {
                        s += 3;
                        *f.get(s - 1)? as usize + 16
                    }
                    1 => {
                        s += 4;
                        *f.get(s - 2)? as usize + ((*f.get(s - 1)? as usize) << 8) + 0x110
                    }
                    n => {
                        s += 2;
                        n
                    }
                };
                let from = out.len().checked_sub(dist)?;
                for k in 0..len {
                    out.push(out[from + k]);
                }
            }
            if out.len() >= size || s >= f.len() {
                break;
            }
        }
    }
    (out.len() == size).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A NARC of two files, one raw deflate (0x30) and one LZ4 (0x94).
    #[test]
    fn reads_both_kinds() {
        use std::io::Write;
        let plain = b"FSHA    some shader archive bytes, FSHA again".to_vec();
        let mut def = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        def.write_all(&plain).unwrap();
        let mut f1 = vec![0x30, 0, 0, plain.len() as u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        f1.extend(def.finish().unwrap());
        let mut f2 = vec![0x94, 0, 0, 0];
        f2.extend((plain.len() as u32).to_le_bytes());
        f2.extend(lz4_flex::block::compress(&plain));
        let mut gmif = f1.clone();
        let start2 = gmif.len();
        gmif.extend(&f2);
        let mut btaf = b"BTAF".to_vec();
        btaf.extend(28u32.to_le_bytes());
        btaf.extend(2u32.to_le_bytes());
        for (s, e) in [(0, f1.len()), (start2, gmif.len())] {
            btaf.extend((s as u32).to_le_bytes());
            btaf.extend((e as u32).to_le_bytes());
        }
        let mut b = b"NARC\xfe\xff\0\0\0\0\0\0\x10\0\x03\0".to_vec();
        b.extend(btaf);
        b.extend(b"BTNF\x10\0\0\0\x08\0\0\0\0\0\x01\0");
        b.extend(b"GMIF");
        b.extend(((gmif.len() + 8) as u32).to_le_bytes());
        b.extend(gmif);
        let fs = files(&b).unwrap();
        assert_eq!(fs.len(), 2);
        assert_eq!(unpack(fs[0]).unwrap(), plain);
        assert_eq!(unpack(fs[1]).unwrap(), plain);
        // 0x50: "abc", then a copy of 6 from 3 back, then "d".
        let f3 = [0x50, 0, 0, 0, 0, 0, 0, 10, 0u8.wrapping_sub(0x10), b'a', b'b', b'c', 0x36, 0, b'd'];
        assert_eq!(unpack(&f3).unwrap(), b"abcabcabcd");
    }
}
