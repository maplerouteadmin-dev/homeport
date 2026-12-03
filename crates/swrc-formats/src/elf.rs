use crate::nso::Nso;

fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes())
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes())
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes())
}
fn align(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

pub fn from_nso(n: &Nso) -> Vec<u8> {
    let segs = [(&n.text, 5u32), (&n.rodata, 4), (&n.data, 6)];
    let mut offsets = [0usize; 3];
    let mut cursor = 0x1000usize;
    for (i, (s, _)) in segs.iter().enumerate() {
        cursor = align(cursor, 0x1000) + (s.memory_offset as usize & 0xfff);
        offsets[i] = cursor;
        cursor += s.bytes.len();
    }
    let shstr = b"\0.text\0.rodata\0.data\0.bss\0.shstrtab\0";
    let shstr_off = cursor;
    cursor += shstr.len();
    let shoff = align(cursor, 8);
    let total = shoff + 6 * 64;
    let mut out = vec![0u8; total];
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = 2;
    out[5] = 1;
    out[6] = 1;
    put16(&mut out, 16, 3);
    put16(&mut out, 18, 183);
    put32(&mut out, 20, 1);
    put64(&mut out, 32, 64);
    put64(&mut out, 40, shoff as u64);
    put16(&mut out, 52, 64);
    put16(&mut out, 54, 56);
    put16(&mut out, 56, 3);
    put16(&mut out, 58, 64);
    put16(&mut out, 60, 6);
    put16(&mut out, 62, 5);
    for (i, (s, flags)) in segs.iter().enumerate() {
        let p = 64 + i * 56;
        put32(&mut out, p, 1);
        put32(&mut out, p + 4, *flags);
        put64(&mut out, p + 8, offsets[i] as u64);
        put64(&mut out, p + 16, s.memory_offset as u64);
        put64(&mut out, p + 24, s.memory_offset as u64);
        put64(&mut out, p + 32, s.bytes.len() as u64);
        let mem = s.bytes.len() as u64 + if i == 2 { n.bss_size as u64 } else { 0 };
        put64(&mut out, p + 40, mem);
        put64(&mut out, p + 48, 0x1000);
        out[offsets[i]..offsets[i] + s.bytes.len()].copy_from_slice(&s.bytes);
    }
    out[shstr_off..shstr_off + shstr.len()].copy_from_slice(shstr);
    let names = [0u32, 1, 7, 15, 21, 26];
    for (i, name) in names.iter().enumerate().skip(1) {
        let s = shoff + i * 64;
        put32(&mut out, s, *name);
        let (ty, flags, addr, off, size, alignv) = match i {
            1 => (1, 6, n.text.memory_offset as u64, offsets[0] as u64, n.text.bytes.len() as u64, 16),
            2 => (1, 2, n.rodata.memory_offset as u64, offsets[1] as u64, n.rodata.bytes.len() as u64, 16),
            3 => (1, 3, n.data.memory_offset as u64, offsets[2] as u64, n.data.bytes.len() as u64, 16),
            4 => (8, 3, (n.data.memory_offset as usize + n.data.bytes.len()) as u64, 0, n.bss_size as u64, 16),
            _ => (3, 0, 0, shstr_off as u64, shstr.len() as u64, 1),
        };
        put32(&mut out, s + 4, ty);
        put64(&mut out, s + 8, flags);
        put64(&mut out, s + 16, addr);
        put64(&mut out, s + 24, off);
        put64(&mut out, s + 32, size);
        put64(&mut out, s + 48, alignv);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nso::Segment;
    #[test]
    fn emits_aarch64_elf() {
        let n = Nso {
            text: Segment {
                memory_offset: 0,
                bytes: vec![1; 4],
            },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: vec![2; 4],
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![3; 4],
            },
            bss_size: 8,
            module_id: [0; 32],
        };
        let e = from_nso(&n);
        assert_eq!(&e[..4], b"\x7fELF");
        assert_eq!(u16::from_le_bytes(e[18..20].try_into().unwrap()), 183);
        assert_eq!(u16::from_le_bytes(e[56..58].try_into().unwrap()), 3);
    }
}
