//! Monolith Soft's archive (Xenoblade Chronicles 3 keeps nearly all of its
//! RomFS in bf3.ard, indexed by bf3.arh; each DLC has one more), its xbc1
//! compression, and the programs in its files. Prepare reads the game's
//! shaders out of them: the files and the shaders a run asked for showed
//! the layout (xc3_lib documents the containers).

use swrc_runtime::vk::shader::{CONTROL_SIZE, Program};

fn u32at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

/// A file in the archive: where it is in the .ard and how many bytes it
/// takes there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub offset: u64,
    pub stored: u64,
}

/// The files of an index ("arh1"): its file table has 24 bytes a file, the
/// offset (8 bytes), the compressed size without the 0x30-byte xbc1 header
/// (0: stored as it is), the size and two more words. (The name tables
/// before it are scrambled; the files are found without names.)
pub fn entries(arh: &[u8]) -> Vec<Entry> {
    let mut out = Vec::new();
    if arh.get(0..4) != Some(b"arh1") {
        return out;
    }
    let (Some(table), Some(count)) = (u32at(arh, 0x1c), u32at(arh, 0x20)) else {
        return out;
    };
    for i in 0..count {
        let at = table + i * 24;
        let (Some(lo), Some(hi), Some(packed), Some(size)) = (u32at(arh, at), u32at(arh, at + 4), u32at(arh, at + 8), u32at(arh, at + 12)) else {
            break;
        };
        let stored = if packed != 0 { packed as u64 + 0x30 } else { size as u64 };
        out.push(Entry { offset: lo as u64 | (hi as u64) << 32, stored });
    }
    out
}

/// What an xbc1 header at the start of `b` says: the compression (1 zlib,
/// otherwise Zstandard), the sizes unpacked and packed, and the file's
/// name (up to 28 bytes at 0x14).
pub fn xbc1_header(b: &[u8]) -> Option<(usize, usize, usize, String)> {
    if b.get(0..4) != Some(b"xbc1") {
        return None;
    }
    let name = b.get(0x14..0x30)?;
    let name = String::from_utf8_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())]).to_string();
    Some((u32at(b, 4)?, u32at(b, 8)?, u32at(b, 12)?, name))
}

/// An xbc1 stream at the start of `b`, decompressed (None if it isn't one,
/// is cut short or says it is larger than `limit`).
pub fn unxbc1(b: &[u8], limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let (kind, size, packed, _) = xbc1_header(b)?;
    if size > limit {
        return None;
    }
    let body = b.get(0x30..0x30usize.checked_add(packed)?)?;
    let mut out = Vec::with_capacity(size);
    if kind == 1 {
        flate2::read::ZlibDecoder::new(body).take(size as u64).read_to_end(&mut out).ok()?;
    } else {
        ruzstd::decoding::StreamingDecoder::new(body).ok()?.take(size as u64).read_to_end(&mut out).ok()?;
    }
    Some(out)
}

/// The programs in `b`, a file as the game reads it. Its shader containers
/// ("Spch", magic HCPS: in shader files, models, map and effect files),
/// its effect packs and its executable all keep them the same way: control
/// sections (0x880 bytes, magic 0x98761234), then as many pieces of code
/// (each starts with 0x1234567x and twelve zero bytes; its length is in its
/// control section at 0x704, as in a BNSH), the n-th control section going
/// with the n-th code. A group whose two counts differ gives nothing.
pub fn programs(b: &[u8], out: &mut Vec<Program>) {
    // (Where, and whether it is code.)
    let mut marks: Vec<(usize, bool)> = Vec::new();
    let mut i = 0;
    while i + 16 <= b.len() {
        match b[i] {
            0x34 if b[i + 1..i + 4] == [0x12, 0x76, 0x98] => {
                marks.push((i, false));
                i += 4;
            }
            0x70..=0x7f if b[i + 1..i + 4] == [0x56, 0x34, 0x12] && b[i + 4..i + 16].iter().all(|&x| x == 0) => {
                marks.push((i, true));
                i += 16;
            }
            _ => i += 1,
        }
    }
    let mut at = 0;
    while at < marks.len() {
        let controls = marks[at..].iter().take_while(|m| !m.1).count();
        let codes = marks[at + controls..].iter().take_while(|m| m.1).count();
        if controls != 0 && controls == codes {
            for n in 0..controls {
                let (ctl, code) = (marks[at + n].0, marks[at + controls + n].0);
                let Some(control) = b.get(ctl..ctl + CONTROL_SIZE) else { continue };
                let Some(len) = u32at(control, 0x704).filter(|&n| n >= 0x40 && code + n <= b.len()) else {
                    continue;
                };
                if let Ok(prog) = Program::parse(control, &b[code..code + len]) {
                    out.push(prog);
                }
            }
        }
        at += (controls + codes).max(1);
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, x)| x.to_ascii_lowercase()).unwrap_or_default()
}

/// Whether a file of the archive is read, by its first 0x30 bytes and its
/// stored size: not a file that is one xbc1 stream of a kind that never
/// holds programs (textures, animations, text, layouts: most of the
/// archive).
pub fn wanted(head: &[u8], stored: u64) -> bool {
    match xbc1_header(head) {
        Some((_, _, packed, name)) => packed as u64 + 0x40 < stored || !matches!(extension(&name).as_str(), "witx" | "witex" | "mot" | "bdat" | "wilay"),
        None => true,
    }
}

/// The programs in one file of the archive, given its bytes as stored.
/// Most files are one xbc1 stream. A model's stream file ("DRSM") has its
/// shaders in its first stream (textures in the others). Map files are
/// many streams one after the other: those named as map parts (.te),
/// shader files, models and effects are read, the rest (7 GB of geometry
/// and textures) aren't.
pub fn file_programs(b: &[u8], out: &mut Vec<Program>) {
    const LIMIT: usize = 512 << 20;
    if b.get(0..4) == Some(b"DRSM") {
        if let Some(i) = b.windows(4).position(|w| w == b"xbc1")
            && let Some(plain) = unxbc1(&b[i..], LIMIT)
        {
            programs(&plain, out);
        }
        return;
    }
    if b.get(0..4) != Some(b"xbc1") {
        programs(b, out);
    }
    let mut at = 0;
    while let Some(i) = b[at..].windows(4).position(|w| w == b"xbc1") {
        let p = at + i;
        at = p + 4;
        let Some((_, _, packed, name)) = xbc1_header(&b[p..]) else { break };
        if packed > b.len() - p - 0x30 {
            continue;
        }
        let ext = extension(&name);
        let read = if p == 0 { wanted(&b[..0x30], 0) } else { matches!(ext.as_str(), "te" | "temp_wi" | "wimdo" | "wishp" | "wipac" | "wiefxa") };
        if read && let Some(plain) = unxbc1(&b[p..], LIMIT) {
            programs(&plain, out);
        }
        if packed > 0x100 {
            at = p + 0x30 + packed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_lists_stored_sizes() {
        let mut arh = vec![0u8; 0x30];
        arh[0..4].copy_from_slice(b"arh1");
        arh[0x1c..0x20].copy_from_slice(&0x30u32.to_le_bytes());
        arh[0x20..0x24].copy_from_slice(&2u32.to_le_bytes());
        for (offset, packed, size) in [(0x1_0000_0010u64, 0x100u32, 0x400u32), (0x20, 0, 0x55)] {
            arh.extend_from_slice(&offset.to_le_bytes());
            arh.extend_from_slice(&packed.to_le_bytes());
            arh.extend_from_slice(&size.to_le_bytes());
            arh.extend_from_slice(&[0; 8]);
        }
        assert_eq!(entries(&arh), [Entry { offset: 0x1_0000_0010, stored: 0x130 }, Entry { offset: 0x20, stored: 0x55 }]);
        assert!(entries(b"nope").is_empty());
    }

    #[test]
    fn xbc1_zlib_round_trip() {
        use std::io::Write;
        let plain = b"HCPS and the rest of a file, HCPS and the rest of a file".to_vec();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&plain).unwrap();
        let body = z.finish().unwrap();
        let mut b = b"xbc1".to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&(plain.len() as u32).to_le_bytes());
        b.extend_from_slice(&(body.len() as u32).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        let mut name = b"shd_post.wishp".to_vec();
        name.resize(28, 0);
        b.extend_from_slice(&name);
        b.extend_from_slice(&body);
        assert_eq!(xbc1_header(&b).unwrap().3, "shd_post.wishp");
        assert_eq!(unxbc1(&b, 1 << 20), Some(plain));
        assert_eq!(unxbc1(&b, 8), None);
        assert_eq!(unxbc1(&b[..0x34], 1 << 20), None);
    }

    /// A control section saying `len` bytes of code, and such code.
    fn pair(len: usize, stage_word: u32) -> (Vec<u8>, Vec<u8>) {
        let mut control = vec![0u8; CONTROL_SIZE];
        control[0..4].copy_from_slice(&[0x34, 0x12, 0x76, 0x98]);
        control[0x700..0x704].copy_from_slice(&(len as u32).to_le_bytes());
        control[0x704..0x708].copy_from_slice(&(len as u32).to_le_bytes());
        let mut code = vec![0u8; len];
        code[0..4].copy_from_slice(&[0x78, 0x56, 0x34, 0x12]);
        code[0x30..0x34].copy_from_slice(&stage_word.to_le_bytes());
        for (i, x) in code[0x40..].iter_mut().enumerate() {
            *x = (i % 7) as u8 + 1;
        }
        (control, code)
    }

    #[test]
    fn programs_pair_controls_and_code_in_order() {
        // Two control sections, then their two pieces of code (a fragment
        // and a vertex program), with other bytes between.
        let (c1, k1) = pair(0x100, 2);
        let (c2, k2) = pair(0x200, 1 | 1 << 10);
        let mut b = vec![0xeeu8; 8];
        b.extend_from_slice(&c1);
        b.extend_from_slice(&c2);
        b.extend_from_slice(&[0xee; 24]);
        b.extend_from_slice(&k1);
        b.extend_from_slice(&k2);
        b.extend_from_slice(&[0xee; 32]);
        let mut out = Vec::new();
        programs(&b, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].code.len(), out[1].code.len()), (0x100 - 0x30, 0x200 - 0x30));
        assert_eq!(out[0].stage, swrc_runtime::vk::shader::Stage::Fragment);
        assert_eq!(out[1].stage, swrc_runtime::vk::shader::Stage::Vertex);
        // A group with a control section too many gives nothing.
        let mut odd = c1.clone();
        odd.extend_from_slice(&b);
        out.clear();
        programs(&odd, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn single_streams_of_textures_are_not_wanted() {
        let head = |name: &[u8], packed: u32| {
            let mut b = b"xbc1".to_vec();
            b.extend_from_slice(&[0; 8]);
            b.extend_from_slice(&packed.to_le_bytes());
            b.extend_from_slice(&[0; 4]);
            let mut n = name.to_vec();
            n.resize(28, 0);
            b.extend_from_slice(&n);
            b
        };
        assert!(!wanted(&head(b"a_middle.witx", 0x1000), 0x1030));
        assert!(wanted(&head(b"shd_post.wishp", 0x1000), 0x1030));
        // Many streams, the first a texture: read.
        assert!(wanted(&head(b"a_middle.witx", 0x1000), 0x90000));
        assert!(wanted(b"DRSM", 0x1000));
    }
}
