//! Exception-handling tables: finds the C++ landing pads listed in a
//! module's .eh_frame (reached through .eh_frame_hdr) and the LSDAs
//! (.gcc_except_table) its FDEs point at.
//!
//! The unwinder resumes execution at a landing pad, usually in the middle of
//! a function at code its normal control flow never reaches, so every landing
//! pad has to be a recompiled entry point.
//!
//! Everything here reads untrusted bytes: every read is bounds-checked and a
//! malformed record is skipped rather than reported.

use std::collections::{BTreeMap, BTreeSet};

/// DW_EH_PE_omit.
const OMIT: u8 = 0xff;
/// DW_EH_PE_indirect.
const INDIRECT: u8 = 0x80;

/// Module bytes addressed by guest address.
struct Mem<'a> {
    bytes: &'a [u8],
    base: u64,
}

impl Mem<'_> {
    fn slice(&self, addr: u64, len: usize) -> Option<&[u8]> {
        let o = usize::try_from(addr.checked_sub(self.base)?).ok()?;
        self.bytes.get(o..o.checked_add(len)?)
    }
    fn uint(&self, addr: u64, len: usize) -> Option<u64> {
        let s = self.slice(addr, len)?;
        Some(s.iter().rev().fold(0u64, |v, &b| (v << 8) | b as u64))
    }
    fn end(&self) -> u64 {
        self.base.saturating_add(self.bytes.len() as u64)
    }
}

/// Bases for the DW_EH_PE_datarel / DW_EH_PE_funcrel applications.
#[derive(Clone, Copy, Default)]
struct Bases {
    data: Option<u64>,
    func: Option<u64>,
}

#[derive(Clone)]
struct Cur<'a> {
    m: &'a Mem<'a>,
    p: u64,
}

impl Cur<'_> {
    fn fixed(&mut self, n: usize) -> Option<u64> {
        let v = self.m.uint(self.p, n)?;
        self.p = self.p.checked_add(n as u64)?;
        Some(v)
    }
    fn u8(&mut self) -> Option<u8> {
        self.fixed(1).map(|v| v as u8)
    }
    fn uleb(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            v |= ((b & 0x7f) as u64).checked_shl(7 * i).unwrap_or(0);
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    fn sleb(&mut self) -> Option<i64> {
        let mut v = 0i64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.u8()?;
            v |= ((b & 0x7f) as i64).checked_shl(shift).unwrap_or(0);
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
    /// A NUL-terminated string (at most 64 bytes, which covers every
    /// augmentation string in use).
    fn cstr(&mut self) -> Option<Vec<u8>> {
        let mut s = Vec::new();
        loop {
            match self.u8()? {
                0 => return Some(s),
                c if s.len() < 64 => s.push(c),
                _ => return None,
            }
        }
    }
    /// The stored value of a DW_EH_PE-encoded field: only the format (low
    /// nibble) of `enc` is used.
    fn raw(&mut self, enc: u8) -> Option<u64> {
        Some(match enc & 0x0f {
            0x00 | 0x04 | 0x0c => self.fixed(8)?,
            0x01 => self.uleb()?,
            0x02 => self.fixed(2)?,
            0x03 => self.fixed(4)?,
            0x09 => self.sleb()? as u64,
            0x0a => self.fixed(2)? as u16 as i16 as i64 as u64,
            0x0b => self.fixed(4)? as u32 as i32 as i64 as u64,
            _ => return None,
        })
    }
    /// A DW_EH_PE-encoded pointer, with its application and indirection.
    fn encoded(&mut self, enc: u8, bases: Bases) -> Option<u64> {
        if enc == OMIT {
            return None;
        }
        let field = self.p;
        let raw = self.raw(enc)?;
        let v = match enc & 0x70 {
            0x00 => raw,
            0x10 => field.wrapping_add(raw),
            0x30 => bases.data?.wrapping_add(raw),
            0x40 => bases.func?.wrapping_add(raw),
            // textrel and aligned are not used by any AArch64 toolchain.
            _ => return None,
        };
        if enc & INDIRECT != 0 { self.m.uint(v, 8) } else { Some(v) }
    }
    /// A record's length field: (length, uses the 64-bit format).
    /// `Some((0, _))` is the .eh_frame terminator.
    fn record_len(&mut self) -> Option<(u64, bool)> {
        match self.fixed(4)? {
            0xffff_ffff => Some((self.fixed(8)?, true)),
            n => Some((n, false)),
        }
    }
}

/// The parts of a CIE needed to read its FDEs.
#[derive(Clone, Copy)]
struct Cie {
    fde_enc: u8,
    lsda_enc: u8,
    /// Augmentation string starts with 'z' (FDEs carry augmentation data).
    z: bool,
}

fn parse_cie(m: &Mem, addr: u64) -> Option<Cie> {
    let mut c = Cur { m, p: addr };
    let (len, wide) = c.record_len()?;
    if len == 0 {
        return None;
    }
    let end = c.p.checked_add(len)?;
    if c.fixed(if wide { 8 } else { 4 })? != 0 {
        return None;
    }
    let version = c.u8()?;
    if version != 1 && version != 3 {
        return None;
    }
    let aug = c.cstr()?;
    if aug.windows(2).any(|w| w == b"eh") {
        c.fixed(8)?;
    }
    c.uleb()?; // code alignment
    c.sleb()?; // data alignment
    if version == 1 {
        c.u8()?;
    } else {
        c.uleb()?;
    } // return address register
    let mut cie = Cie {
        fde_enc: 0,
        lsda_enc: OMIT,
        z: false,
    };
    match aug.first() {
        None => return Some(cie),
        Some(b'z') => cie.z = true,
        // Without 'z' the size of unknown augmentation data is not known.
        Some(_) => return None,
    }
    let data_len = c.uleb()?;
    let data_end = c.p.checked_add(data_len)?;
    for ch in &aug[1..] {
        match ch {
            b'L' => cie.lsda_enc = c.u8()?,
            b'R' => cie.fde_enc = c.u8()?,
            b'P' => {
                let enc = c.u8()?;
                c.raw(enc)?;
            }
            b'S' | b'B' | b'G' => {}
            // The remaining augmentation data is skipped by its length.
            _ => break,
        }
    }
    (c.p <= data_end && data_end <= end).then_some(cie)
}

/// One FDE: (pc_begin, LSDA address if any).
fn parse_fde(m: &Mem, addr: u64, cies: &mut BTreeMap<u64, Option<Cie>>) -> Option<(u64, Option<u64>)> {
    let mut c = Cur { m, p: addr };
    let (len, wide) = c.record_len()?;
    if len == 0 {
        return None;
    }
    let end = c.p.checked_add(len)?;
    let id_pos = c.p;
    let id = c.fixed(if wide { 8 } else { 4 })?;
    if id == 0 {
        return None; // a CIE
    }
    let cie_addr = id_pos.checked_sub(id)?;
    let cie = (*cies.entry(cie_addr).or_insert_with(|| parse_cie(m, cie_addr)))?;
    let pc_begin = c.encoded(cie.fde_enc, Bases::default())?;
    c.raw(cie.fde_enc)?; // pc_range
    if !cie.z || cie.lsda_enc == OMIT {
        return Some((pc_begin, None));
    }
    let data_len = c.uleb()?;
    if c.p.checked_add(data_len)? > end {
        return None;
    }
    // A stored zero means "no LSDA" whatever the application (as in libunwind).
    if c.clone().raw(cie.lsda_enc)? == 0 {
        return Some((pc_begin, None));
    }
    let lsda = c.encoded(
        cie.lsda_enc,
        Bases {
            data: None,
            func: Some(pc_begin),
        },
    )?;
    Some((pc_begin, Some(lsda)))
}

/// Landing pads of one LSDA (Itanium C++ ABI .gcc_except_table) for the
/// function starting at `func`, appended to `out`.
fn parse_lsda(m: &Mem, lsda: u64, func: u64, out: &mut BTreeSet<u64>) -> Option<()> {
    let bases = Bases { data: None, func: Some(func) };
    let mut c = Cur { m, p: lsda };
    let lp_enc = c.u8()?;
    let lp_start = if lp_enc == OMIT { func } else { c.encoded(lp_enc, bases)? };
    if c.u8()? != OMIT {
        c.uleb()?; // type table offset
    }
    let cs_enc = c.u8()?;
    let cs_len = c.uleb()?;
    let cs_end = c.p.checked_add(cs_len)?;
    if cs_end > m.end() {
        return None;
    }
    while c.p < cs_end {
        let _start = c.encoded(cs_enc, bases)?;
        let _len = c.encoded(cs_enc, bases)?;
        let lp = c.encoded(cs_enc, bases)?;
        c.uleb()?; // action
        if c.p > cs_end {
            break;
        }
        if lp != 0 {
            out.insert(lp_start.wrapping_add(lp));
        }
    }
    Some(())
}

/// Addresses of the FDEs in the .eh_frame_hdr search table and of the
/// .eh_frame section it points at.
fn read_hdr(m: &Mem, hdr: u64, hdr_end: u64) -> Option<(Option<u64>, Vec<u64>)> {
    let data = Bases { data: Some(hdr), func: None };
    let mut c = Cur { m, p: hdr };
    if c.u8()? != 1 {
        return None;
    }
    let (ptr_enc, count_enc, table_enc) = (c.u8()?, c.u8()?, c.u8()?);
    let eh_frame = c.encoded(ptr_enc, data);
    let mut fdes = Vec::new();
    if let Some(count) = c.encoded(count_enc, data)
        && table_enc != OMIT
    {
        for _ in 0..count {
            if c.p >= hdr_end {
                break;
            }
            let Some(_loc) = c.encoded(table_enc, data) else { break };
            let Some(fde) = c.encoded(table_enc, data) else { break };
            fdes.push(fde);
        }
    }
    Some((eh_frame, fdes))
}

/// Start addresses of the records in .eh_frame from `start` up to the zero
/// terminator (or the end of the module).
fn walk_eh_frame(m: &Mem, start: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut p = start;
    loop {
        let mut c = Cur { m, p };
        let Some((len, _)) = c.record_len() else { break };
        if len == 0 {
            break;
        }
        let Some(next) = c.p.checked_add(len).filter(|n| *n <= m.end()) else { break };
        out.push(p);
        p = next;
    }
    out
}

/// What the exception tables of one module hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EhInfo {
    /// FDEs read.
    pub fdes: usize,
    /// FDEs with an LSDA.
    pub lsdas: usize,
    /// Landing-pad addresses, sorted and unique.
    pub landing_pads: Vec<u64>,
}

/// Reads the exception tables of the module whose bytes `bytes` are loaded at
/// `base`, given the guest address range of its .eh_frame_hdr. FDEs are taken
/// both from the header's search table and from walking .eh_frame.
pub fn scan(bytes: &[u8], base: u64, hdr: u64, hdr_end: u64) -> EhInfo {
    let m = Mem { bytes, base };
    let mut info = EhInfo::default();
    let Some((eh_frame, table)) = read_hdr(&m, hdr, hdr_end) else { return info };
    let mut records: BTreeSet<u64> = table.into_iter().collect();
    if let Some(f) = eh_frame {
        records.extend(walk_eh_frame(&m, f));
    }
    let mut cies = BTreeMap::new();
    let mut pads = BTreeSet::new();
    for r in records {
        let Some((func, lsda)) = parse_fde(&m, r, &mut cies) else { continue };
        info.fdes += 1;
        if let Some(lsda) = lsda {
            info.lsdas += 1;
            parse_lsda(&m, lsda, func, &mut pads);
        }
    }
    info.landing_pads = pads.into_iter().collect();
    info
}

/// Builders for synthetic exception tables, shared with other modules' tests.
#[cfg(test)]
pub(crate) mod testdata {
    fn uleb(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }
    fn s32(out: &mut Vec<u8>, v: i64) {
        out.extend_from_slice(&(v as i32).to_le_bytes());
    }
    fn patch32(out: &mut [u8], at: usize, v: u32) {
        out[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn pad4(out: &mut Vec<u8>) {
        while !out.len().is_multiple_of(4) {
            out.push(0); // DW_CFA_nop
        }
    }

    /// .eh_frame_hdr (at `at`, 0x18 bytes) followed by .eh_frame (one "zPLR"
    /// CIE, one FDE for `func`..`func+len`) and the FDE's LSDA. `cs_enc` is
    /// the call-site encoding (uleb128 or udata4); `lp_start` an explicit
    /// LPStart (udata8) instead of the function start. Call sites get the
    /// landing pads `pads` (0 = no landing pad). Returns (bytes, hdr length).
    pub fn build(at: u64, func: u64, len: u32, cs_enc: u8, lp_start: Option<u64>, pads: &[u64]) -> (Vec<u8>, usize) {
        let mut b = Vec::new();
        let addr = |b: &Vec<u8>| at as i64 + b.len() as i64;
        // .eh_frame_hdr: version, eh_frame_ptr (pcrel sdata4), fde_count
        // (udata4), table (datarel sdata4).
        b.extend_from_slice(&[1, 0x1b, 0x03, 0x3b]);
        let eh_frame_ptr = b.len();
        s32(&mut b, 0);
        b.extend_from_slice(&1u32.to_le_bytes());
        s32(&mut b, func as i64 - at as i64);
        let table_fde = b.len();
        s32(&mut b, 0);
        let hdr_len = b.len();
        assert_eq!(hdr_len, 0x14);
        b.extend_from_slice(&[0; 4]);
        // CIE
        let cie = b.len();
        patch32(&mut b, eh_frame_ptr, (cie - eh_frame_ptr) as u32);
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&0u32.to_le_bytes());
        b.push(1);
        b.extend_from_slice(b"zPLR\0");
        b.extend_from_slice(&[1, 0x78, 30]);
        b.push(7); // augmentation data length
        b.push(0x9b); // personality: indirect pcrel sdata4
        s32(&mut b, 0x40);
        b.push(0x1b); // LSDA: pcrel sdata4
        b.push(0x1b); // FDE pointers: pcrel sdata4
        b.extend_from_slice(&[0x0c, 31, 0]); // DW_CFA_def_cfa sp, 0
        pad4(&mut b);
        let cie_len = b.len() - cie - 4;
        patch32(&mut b, cie, cie_len as u32);
        // FDE
        let fde = b.len();
        patch32(&mut b, table_fde, fde as u32);
        b.extend_from_slice(&[0; 4]);
        let id_pos = b.len();
        b.extend_from_slice(&((id_pos - cie) as u32).to_le_bytes());
        let pc = addr(&b);
        s32(&mut b, func as i64 - pc);
        b.extend_from_slice(&len.to_le_bytes());
        b.push(4);
        let lsda_field = b.len();
        s32(&mut b, 0);
        pad4(&mut b);
        let fde_len = b.len() - fde - 4;
        patch32(&mut b, fde, fde_len as u32);
        b.extend_from_slice(&[0; 4]); // terminator
        // LSDA
        let lsda = b.len();
        let rel = lsda as i64 - lsda_field as i64;
        patch32(&mut b, lsda_field, rel as u32);
        match lp_start {
            Some(s) => {
                b.push(0x04);
                b.extend_from_slice(&s.to_le_bytes());
            }
            None => b.push(0xff),
        }
        b.push(0x9b); // type table: indirect pcrel sdata4
        uleb(&mut b, 0x30);
        b.push(cs_enc);
        let mut cs = Vec::new();
        for (i, &lp) in pads.iter().enumerate() {
            for v in [i as u64 * 8, 4, lp] {
                match cs_enc {
                    0x01 => uleb(&mut cs, v),
                    0x03 => cs.extend_from_slice(&(v as u32).to_le_bytes()),
                    _ => panic!("unsupported call-site encoding"),
                }
            }
            uleb(&mut cs, i as u64);
        }
        uleb(&mut b, cs.len() as u64);
        b.extend_from_slice(&cs);
        b.extend_from_slice(&[0; 0x40]); // action and type tables
        (b, hdr_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: u64 = 0x9000;
    const FUNC: u64 = 0x8000;

    fn scan_built(cs_enc: u8, lp_start: Option<u64>, pads: &[u64]) -> EhInfo {
        let (b, hdr_len) = testdata::build(AT, FUNC, 0x100, cs_enc, lp_start, pads);
        // Put the tables after some bytes standing for .text.
        let mut mem = vec![0u8; (AT - FUNC) as usize];
        mem.extend_from_slice(&b);
        scan(&mem, FUNC, AT, AT + hdr_len as u64)
    }

    #[test]
    fn finds_landing_pads_uleb128() {
        let info = scan_built(0x01, None, &[0x40, 0, 0x80, 0x40]);
        assert_eq!((info.fdes, info.lsdas), (1, 1));
        assert_eq!(info.landing_pads, vec![FUNC + 0x40, FUNC + 0x80]);
    }

    #[test]
    fn finds_landing_pads_udata4_with_lpstart() {
        let info = scan_built(0x03, Some(FUNC + 0x1000), &[0x24, 0x300]);
        assert_eq!(info.landing_pads, vec![FUNC + 0x1024, FUNC + 0x1300]);
    }

    #[test]
    fn hdr_table_alone_finds_the_fde() {
        let (mut b, hdr_len) = testdata::build(AT, FUNC, 0x100, 0x01, None, &[0x10]);
        // Point eh_frame_ptr at the terminator after the header: the search
        // table still leads to the FDE.
        b[4..8].copy_from_slice(&0x10u32.to_le_bytes());
        let mut mem = vec![0u8; (AT - FUNC) as usize];
        mem.extend_from_slice(&b);
        let info = scan(&mem, FUNC, AT, AT + hdr_len as u64);
        assert_eq!(info.landing_pads, vec![FUNC + 0x10]);
    }

    #[test]
    fn malformed_tables_do_not_panic() {
        let (b, hdr_len) = testdata::build(AT, FUNC, 0x100, 0x01, None, &[0x40, 0x80]);
        let mut mem = vec![0u8; (AT - FUNC) as usize];
        mem.extend_from_slice(&b);
        for cut in 0..mem.len() {
            scan(&mem[..cut], FUNC, AT, AT + hdr_len as u64);
        }
        for i in (AT - FUNC) as usize..mem.len() {
            for v in [0x00, 0x7f, 0x80, 0xff] {
                let mut m = mem.clone();
                m[i] = v;
                scan(&m, FUNC, AT, AT + hdr_len as u64);
            }
        }
        assert_eq!(scan(&[], FUNC, AT, AT + 4), EhInfo::default());
        assert_eq!(scan(&mem, FUNC, u64::MAX - 2, u64::MAX), EhInfo::default());
    }
}
