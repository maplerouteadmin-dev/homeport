//! C++ exception landing pads of 32-bit ARM modules, from the EHABI tables:
//! `.ARM.exidx` (MOD0's "eh_frame_hdr" fields point at it in 32-bit
//! modules) -> `.ARM.extab` entries with the generic personality model
//! (`__gxx_personality_v0`) -> their LSDA (`.gcc_except_table`, the same
//! format as on AArch64) -> call-site landing pads.
//!
//! Entries with the compact models (inline data, `__aeabi_unwind_cpp_pr0-2`)
//! are unwind-only: the code surveyed (Tokyo Mirage Sessions) has no catch
//! or cleanup descriptors in them.

use std::collections::BTreeSet;

fn rd32(m: &[u8], o: u64) -> Option<u32> {
    let o = usize::try_from(o).ok()?;
    Some(u32::from_le_bytes(m.get(o..o.checked_add(4)?)?.try_into().ok()?))
}

/// A prel31 field at module offset `o`: the module offset it points at.
fn prel31(m: &[u8], o: u64) -> Option<u64> {
    let v = rd32(m, o)? & 0x7FFF_FFFF;
    let v = ((v << 1) as i32 >> 1) as i64;
    Some((o as i64).wrapping_add(v) as u64 & 0xFFFF_FFFF)
}

struct Cur<'a> {
    m: &'a [u8],
    p: u64,
}

impl Cur<'_> {
    fn u8(&mut self) -> Option<u8> {
        let b = *self.m.get(usize::try_from(self.p).ok()?)?;
        self.p += 1;
        Some(b)
    }
    fn fixed(&mut self, n: u64) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..n {
            v |= (self.u8()? as u64) << (8 * i);
        }
        Some(v)
    }
    fn uleb(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            v |= ((b & 0x7F) as u64).checked_shl(7 * i).unwrap_or(0);
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    fn sleb(&mut self) -> Option<i64> {
        let (mut v, mut shift) = (0i64, 0u32);
        for _ in 0..10 {
            let b = self.u8()?;
            v |= ((b & 0x7F) as i64).checked_shl(shift).unwrap_or(0);
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 && b & 0x40 != 0 {
                    v |= -1i64 << shift;
                }
                return Some(v);
            }
        }
        None
    }
    /// A DW_EH_PE-encoded value (32-bit target: absptr is 4 bytes).
    /// Absolute values are module offsets (the module is read unrelocated).
    fn encoded(&mut self, enc: u8, func: u64) -> Option<u64> {
        if enc == 0xFF {
            return None;
        }
        let field = self.p;
        let raw = match enc & 0x0F {
            0x00 | 0x03 => self.fixed(4)?,
            0x01 => self.uleb()?,
            0x02 => self.fixed(2)?,
            0x04 => self.fixed(8)?,
            0x09 => self.sleb()? as u64,
            0x0A => self.fixed(2)? as u16 as i16 as i64 as u64,
            0x0B => self.fixed(4)? as u32 as i32 as i64 as u64,
            _ => return None,
        };
        let v = match enc & 0x70 {
            0x00 => raw,
            0x10 => field.wrapping_add(raw),
            0x40 => func.wrapping_add(raw),
            _ => return None,
        };
        if enc & 0x80 != 0 { rd32(self.m, v).map(|x| x as u64) } else { Some(v & 0xFFFF_FFFF) }
    }
}

fn parse_lsda(m: &[u8], lsda: u64, func: u64, out: &mut BTreeSet<u64>) -> Option<()> {
    let mut c = Cur { m, p: lsda };
    let lp_enc = c.u8()?;
    let lp_start = if lp_enc == 0xFF { func } else { c.encoded(lp_enc, func)? };
    if c.u8()? != 0xFF {
        c.uleb()?; // type table offset
    }
    let cs_enc = c.u8()?;
    let cs_len = c.uleb()?;
    let cs_end = c.p.checked_add(cs_len)?;
    if cs_end as usize > m.len() {
        return None;
    }
    while c.p < cs_end {
        c.encoded(cs_enc, func)?; // start
        c.encoded(cs_enc, func)?; // length
        let lp = c.encoded(cs_enc, func)?;
        c.uleb()?; // action
        if lp != 0 && c.p <= cs_end {
            out.insert(lp_start.wrapping_add(lp) & 0xFFFF_FFFF);
        }
    }
    Some(())
}

/// What the exception index of one module holds.
#[derive(Debug, Default)]
pub struct ExidxInfo {
    pub entries: usize,
    /// Entries using the generic model (a personality routine and an LSDA).
    pub generic: usize,
    /// Landing pads, as module offsets.
    pub landing_pads: Vec<u64>,
}

/// Scans `.ARM.exidx` at module offsets [start, end) of module bytes `m`.
pub fn scan(m: &[u8], start: u64, end: u64) -> ExidxInfo {
    let mut info = ExidxInfo::default();
    let mut pads = BTreeSet::new();
    let mut e = start;
    while e + 8 <= end {
        let (Some(func), Some(data)) = (prel31(m, e), rd32(m, e + 4)) else { break };
        info.entries += 1;
        // 1 = EXIDX_CANTUNWIND; bit 31 = compact model inline.
        if data != 1 && data >> 31 == 0
            && let Some(t) = prel31(m, e + 4)
            && let Some(w0) = rd32(m, t)
            && w0 >> 31 == 0
            && let Some(w1) = rd32(m, t + 4)
        {
            // Generic model: personality, then unwind opcodes (3 bytes in
            // the next word plus its top byte's count of more words), then
            // the personality's data, here the LSDA.
            info.generic += 1;
            let lsda = t + 8 + 4 * (w1 >> 24) as u64;
            let _ = parse_lsda(m, lsda, func, &mut pads);
        }
        e += 8;
    }
    info.landing_pads = pads.into_iter().collect();
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_entry_landing_pad() {
        // exidx at 0x100: function at 0x40, extab entry at 0x200.
        let mut m = vec![0u8; 0x300];
        let put = |m: &mut Vec<u8>, o: usize, v: u32| m[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut m, 0x100, (0x40u32.wrapping_sub(0x100)) & 0x7FFF_FFFF);
        put(&mut m, 0x104, 0x200 - 0x104);
        // second entry: compact inline, ignored
        put(&mut m, 0x108, (0x80u32.wrapping_sub(0x108)) & 0x7FFF_FFFF);
        put(&mut m, 0x10C, 0x80B0_B0B0);
        // extab: personality (prel31 to 0x10), opcodes word with 0 more words, LSDA
        put(&mut m, 0x200, (0x10u32.wrapping_sub(0x200)) & 0x7FFF_FFFF);
        put(&mut m, 0x204, 0x00B0_B0B0);
        // LSDA: lpstart omit, ttype omit, call sites uleb128, length 4:
        // start 0, len 8, landing pad 0x20, action 0
        m[0x208..0x20F].copy_from_slice(&[0xFF, 0xFF, 0x01, 4, 0, 8, 0x20]);
        m[0x20F] = 0;
        let info = scan(&m, 0x100, 0x110);
        assert_eq!((info.entries, info.generic), (2, 1));
        assert_eq!(info.landing_pads, vec![0x60]);
    }
}
