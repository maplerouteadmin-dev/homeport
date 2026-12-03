use crate::{Result, invalid};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub memory_offset: u32,
    pub bytes: Vec<u8>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nso {
    pub text: Segment,
    pub rodata: Segment,
    pub data: Segment,
    pub bss_size: u32,
    pub module_id: [u8; 32],
}

pub fn parse(bytes: &[u8]) -> Result<Nso> {
    let h = bytes.get(..0x100).ok_or_else(|| invalid("NSO", "truncated header"))?;
    if &h[..4] != b"NSO0" {
        return Err(invalid("NSO", "bad magic"));
    }
    let flags = u32::from_le_bytes(h[0x0c..0x10].try_into().unwrap());
    if flags & (1 << 7) != 0 {
        return Err(crate::Error::Unsupported("NSO ZbiC compression".into()));
    }
    let mut segs = Vec::with_capacity(3);
    for i in 0..3 {
        let sh = 0x10 + i * 0x10;
        let file_off = u32::from_le_bytes(h[sh..sh + 4].try_into().unwrap()) as usize;
        let mem = u32::from_le_bytes(h[sh + 4..sh + 8].try_into().unwrap());
        let unpacked = u32::from_le_bytes(h[sh + 8..sh + 12].try_into().unwrap()) as usize;
        let stored = u32::from_le_bytes(h[0x60 + i * 4..0x64 + i * 4].try_into().unwrap()) as usize;
        let src = bytes
            .get(file_off..file_off + stored)
            .ok_or_else(|| invalid("NSO", format!("segment {i} exceeds file")))?;
        let out = if flags & (1 << i) != 0 {
            lz4_flex::block::decompress(src, unpacked).map_err(|e| invalid("NSO", format!("segment {i} LZ4: {e}")))?
        } else {
            if stored != unpacked {
                return Err(invalid("NSO", format!("uncompressed segment {i} size mismatch")));
            }
            src.to_vec()
        };
        if flags & (1 << (i + 3)) != 0 {
            let got = Sha256::digest(&out);
            if got.as_slice() != &h[0xa0 + i * 0x20..0xc0 + i * 0x20] {
                return Err(invalid("NSO", format!("segment {i} hash mismatch")));
            }
        }
        segs.push(Segment {
            memory_offset: mem,
            bytes: out,
        });
    }
    Ok(Nso {
        text: segs.remove(0),
        rodata: segs.remove(0),
        data: segs.remove(0),
        bss_size: u32::from_le_bytes(h[0x3c..0x40].try_into().unwrap()),
        module_id: h[0x40..0x60].try_into().unwrap(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_plain_nso_and_checks_hash() {
        let parts: [&[u8]; 3] = [b"TEXT", b"RO", b"DATA"];
        let mut b = vec![0u8; 0x100];
        b[..4].copy_from_slice(b"NSO0");
        b[0x0c..0x10].copy_from_slice(&0x38u32.to_le_bytes());
        let mut off = 0x100;
        for (i, p) in parts.iter().enumerate() {
            let sh = 0x10 + i * 0x10;
            b[sh..sh + 4].copy_from_slice(&(off as u32).to_le_bytes());
            b[sh + 4..sh + 8].copy_from_slice(&((i as u32) * 0x1000).to_le_bytes());
            b[sh + 8..sh + 12].copy_from_slice(&(p.len() as u32).to_le_bytes());
            b[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&(p.len() as u32).to_le_bytes());
            b[0xa0 + i * 0x20..0xc0 + i * 0x20].copy_from_slice(&Sha256::digest(p));
            b.extend_from_slice(p);
            off += p.len();
        }
        assert_eq!(parse(&b).unwrap().rodata.bytes, b"RO");
        b[0xa0] = 1;
        assert!(parse(&b).is_err());
    }
}
