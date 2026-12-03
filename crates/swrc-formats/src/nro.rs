//! NRO0 executables (homebrew). Segments are stored uncompressed and are loaded
//! at the same offset they occupy in the file. See switchbrew "NRO".

use crate::nso::{Nso, Segment};
use crate::{Result, invalid};

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// Parses an NRO into the same in-memory module shape used for NSOs.
pub fn parse(bytes: &[u8]) -> Result<Nso> {
    let h = bytes.get(..0x80).ok_or_else(|| invalid("NRO", "truncated header"))?;
    if &h[0x10..0x14] != b"NRO0" {
        return Err(invalid("NRO", "bad magic"));
    }
    let total = u32_at(h, 0x18) as usize;
    if total > bytes.len() {
        return Err(invalid("NRO", "declared size exceeds file"));
    }
    let mut segs = Vec::with_capacity(3);
    for i in 0..3 {
        let off = u32_at(h, 0x20 + i * 8) as usize;
        let size = u32_at(h, 0x24 + i * 8) as usize;
        let data = off
            .checked_add(size)
            .and_then(|end| bytes.get(off..end))
            .ok_or_else(|| invalid("NRO", format!("segment {i} exceeds file")))?;
        segs.push(Segment {
            memory_offset: off as u32,
            bytes: data.to_vec(),
        });
    }
    Ok(Nso {
        text: segs.remove(0),
        rodata: segs.remove(0),
        data: segs.remove(0),
        bss_size: u32_at(h, 0x38),
        module_id: h[0x40..0x60].try_into().unwrap(),
    })
}

/// Builds a minimal NRO from raw segments. Used by tests and tooling that
/// produces synthetic modules; segments are laid out page-aligned.
pub fn build(text: &[u8], rodata: &[u8], data: &[u8], bss_size: u32) -> Vec<u8> {
    let align = |v: usize| (v + 0xfff) & !0xfff;
    let text_off = 0usize;
    let ro_off = align(text.len().max(0x80));
    let data_off = align(ro_off + rodata.len());
    let total = data_off + data.len();
    let mut out = vec![0u8; total];
    out[..text.len()].copy_from_slice(text);
    out[ro_off..ro_off + rodata.len()].copy_from_slice(rodata);
    out[data_off..data_off + data.len()].copy_from_slice(data);
    // The header overlays the start of .text (after the first two words), as
    // in real NROs where text begins with a branch and the MOD0 offset.
    out[0x10..0x14].copy_from_slice(b"NRO0");
    out[0x18..0x1c].copy_from_slice(&(total as u32).to_le_bytes());
    let segs = [(text_off, text.len()), (ro_off, rodata.len()), (data_off, data.len())];
    for (i, (o, s)) in segs.iter().enumerate() {
        out[0x20 + i * 8..0x24 + i * 8].copy_from_slice(&(*o as u32).to_le_bytes());
        out[0x24 + i * 8..0x28 + i * 8].copy_from_slice(&(*s as u32).to_le_bytes());
    }
    out[0x38..0x3c].copy_from_slice(&bss_size.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrips_segments() {
        let mut text = vec![0u8; 0x100];
        text[0x80..0x84].copy_from_slice(&0xd65f03c0u32.to_le_bytes());
        let nro = build(&text, b"RODATA", b"DATA", 0x40);
        let n = parse(&nro).unwrap();
        assert_eq!(n.text.memory_offset, 0);
        assert_eq!(&n.text.bytes[0x80..0x84], &0xd65f03c0u32.to_le_bytes());
        assert_eq!(n.rodata.bytes, b"RODATA");
        assert_eq!(n.rodata.memory_offset, 0x1000);
        assert_eq!(n.data.bytes, b"DATA");
        assert_eq!(n.bss_size, 0x40);
    }
    #[test]
    fn rejects_bad_magic() {
        assert!(parse(&[0u8; 0x100]).is_err());
    }
}
