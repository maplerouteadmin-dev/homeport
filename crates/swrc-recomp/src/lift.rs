//! Translates one AArch64 instruction into a fragment of C that operates on a
//! `SwrcCpu *c` and guest memory base `uint8_t *m`, plus its control-flow effect.
//!
//! Encodings follow the Arm Architecture Reference Manual (A64 base, FP and a
//! subset of Advanced SIMD). Anything not handled lifts to `Flow::Stop` with an
//! `unimpl` class so the analysis can report coverage.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    Next,
    Branch(u64),
    CondBranch { cond: String, target: u64 },
    Call(u64),
    IndirectCall(String),
    IndirectJump(String),
    Return,
    Stop,
}

#[derive(Clone, Debug)]
pub struct Lifted {
    pub word: u32,
    pub code: String,
    pub flow: Flow,
    /// Set when the instruction is not supported; names its encoding class.
    pub unimpl: Option<&'static str>,
}

fn f(w: u32, lo: u32, len: u32) -> u32 {
    (w >> lo) & ((1u32 << len) - 1)
}
fn bit(w: u32, b: u32) -> bool {
    (w >> b) & 1 == 1
}
fn sext(v: u64, bits: u32) -> i64 {
    ((v << (64 - bits)) as i64) >> (64 - bits)
}
fn rel(pc: u64, field: u32, bits: u32) -> u64 {
    pc.wrapping_add(sext((field as u64) << 2, bits + 2) as u64)
}

/// 64-bit read of a general register where 31 is XZR.
fn x(n: u32) -> String {
    if n == 31 { "(uint64_t)0".into() } else { format!("c->x[{n}]") }
}
/// 64-bit read where 31 is SP.
fn xs(n: u32) -> String {
    format!("c->x[{n}]")
}
fn wreg(n: u32) -> String {
    if n == 31 { "(uint32_t)0".into() } else { format!("((uint32_t)c->x[{n}])") }
}
fn ws(n: u32) -> String {
    format!("((uint32_t)c->x[{n}])")
}
fn r(sf: bool, n: u32) -> String {
    if sf { x(n) } else { wreg(n) }
}
fn rs(sf: bool, n: u32) -> String {
    if sf { xs(n) } else { ws(n) }
}
fn k(sf: bool, v: u64) -> String {
    if sf { format!("0x{v:x}ull") } else { format!("0x{:x}u", v as u32) }
}
fn width(sf: bool) -> u32 {
    if sf { 64 } else { 32 }
}
/// Assigns `e` to register `d`; for 32-bit results the upper half is zeroed.
fn set(sf: bool, d: u32, sp: bool, e: &str) -> String {
    if d == 31 && !sp {
        format!("(void)({e});")
    } else if sf {
        format!("c->x[{d}] = {e};")
    } else {
        format!("c->x[{d}] = (uint32_t)({e});")
    }
}
fn not(sf: bool, e: &str) -> String {
    if sf { format!("(~({e}))") } else { format!("((uint32_t)~({e}))") }
}

/// DecodeBitMasks from the Arm ARM. Returns (wmask, tmask) for datasize `m`.
pub fn decode_bit_masks(n: u32, imms: u32, immr: u32, immediate: bool, m: u32) -> Option<(u64, u64)> {
    let combined = (n << 6) | (!imms & 0x3f);
    if combined == 0 {
        return None;
    }
    let len = 31 - combined.leading_zeros();
    if len < 1 {
        return None;
    }
    let esize = 1u32 << len;
    if esize > m {
        return None;
    }
    let levels = esize - 1;
    if immediate && (imms & levels) == levels {
        return None;
    }
    let s = imms & levels;
    let rr = immr & levels;
    let d = s.wrapping_sub(rr) & levels;
    let ones = |k: u32| if k >= 64 { u64::MAX } else { (1u64 << k) - 1 };
    let ror = |v: u64, r: u32, size: u32| {
        let v = v & ones(size);
        if r == 0 { v } else { ((v >> r) | (v << (size - r))) & ones(size) }
    };
    let rep = |e: u64| {
        let mut out = 0u64;
        let mut i = 0;
        while i < m {
            out |= e << i;
            i += esize;
        }
        out & ones(m)
    };
    Some((rep(ror(ones(s + 1), rr, esize)), rep(ones(d + 1))))
}

fn shifted(sf: bool, m: u32, ty: u32, amt: u32) -> String {
    let v = r(sf, m);
    match (sf, ty) {
        (_, _) if amt == 0 && ty != 3 => v,
        (true, 0) => format!("({v} << {amt})"),
        (true, 1) => format!("({v} >> {amt})"),
        (true, 2) => format!("((uint64_t)((int64_t){v} >> {amt}))"),
        (true, _) => format!("swrc_ror64({v}, {amt})"),
        (false, 0) => format!("((uint32_t)({v} << {amt}))"),
        (false, 1) => format!("({v} >> {amt})"),
        (false, 2) => format!("((uint32_t)((int32_t){v} >> {amt}))"),
        (false, _) => format!("swrc_ror32({v}, {amt})"),
    }
}

fn arith(sf: bool, sub: bool, s: bool, a: &str, b: &str) -> String {
    let n = width(sf);
    match (s, sub) {
        (false, false) => format!("{a} + {b}"),
        (false, true) => format!("{a} - {b}"),
        (true, false) => format!("swrc_adds{n}(c, {a}, {b}, 0)"),
        (true, true) => format!("swrc_adds{n}(c, {a}, {}, 1)", not(sf, b)),
    }
}

/// Register extended per `option` (UXTB..SXTX), as a uint64 expression.
fn extend(m: u32, option: u32) -> String {
    let raw = if m == 31 { "(uint64_t)0".to_string() } else { format!("c->x[{m}]") };
    match option {
        0 => format!("((uint64_t)(uint8_t){raw})"),
        1 => format!("((uint64_t)(uint16_t){raw})"),
        2 => format!("((uint64_t)(uint32_t){raw})"),
        4 => format!("((uint64_t)(int64_t)(int8_t){raw})"),
        5 => format!("((uint64_t)(int64_t)(int16_t){raw})"),
        6 => format!("((uint64_t)(int64_t)(int32_t){raw})"),
        _ => raw,
    }
}

fn next(code: String) -> Option<Lifted> {
    Some(Lifted {
        word: 0,
        code,
        flow: Flow::Next,
        unimpl: None,
    })
}
fn flow(code: String, flow: Flow) -> Option<Lifted> {
    Some(Lifted {
        word: 0,
        code,
        flow,
        unimpl: None,
    })
}

pub fn lift(word: u32, pc: u64) -> Lifted {
    // UDF #imm: permanently undefined; compilers place it after noreturn calls.
    if word >> 16 == 0 {
        return Lifted {
            word,
            code: format!("swrc_unimpl(c, 0x{pc:x}ull, 0x{word:08x}u);"),
            flow: Flow::Stop,
            unimpl: None,
        };
    }
    let lifted = dp_imm(word, pc)
        .or_else(|| branch_sys(word, pc))
        .or_else(|| ldst(word, pc))
        .or_else(|| dp_reg(word))
        .or_else(|| fp(word))
        .or_else(|| simd(word));
    match lifted {
        Some(mut l) => {
            l.word = word;
            l
        }
        None => Lifted {
            word,
            code: format!("swrc_unimpl(c, 0x{pc:x}ull, 0x{word:08x}u);"),
            flow: Flow::Stop,
            unimpl: Some(classify(word)),
        },
    }
}

/// Coarse encoding-class name for coverage reports.
pub fn classify(w: u32) -> &'static str {
    let op0 = f(w, 25, 4);
    match op0 {
        0b1000 | 0b1001 => "data-processing (immediate)",
        0b1010 | 0b1011 => "branch/exception/system",
        0b0101 | 0b1101 => "data-processing (register)",
        0b0100 | 0b0110 | 0b1100 | 0b1110 => {
            if bit(w, 26) {
                if f(w, 28, 2) == 0 {
                    "SIMD load/store structure"
                } else {
                    "FP/SIMD load/store"
                }
            } else if f(w, 28, 2) == 0b00 && f(w, 21, 3) != 0 && !bit(w, 29) {
                "load/store exclusive/atomic"
            } else {
                "load/store"
            }
        }
        0b0111 | 0b1111 => {
            if f(w, 28, 1) == 1 && !bit(w, 30) {
                "FP scalar"
            } else if bit(w, 28) {
                "SIMD scalar"
            } else {
                "SIMD vector"
            }
        }
        _ => "unallocated/reserved",
    }
}

fn dp_imm(w: u32, pc: u64) -> Option<Lifted> {
    let rd = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let sf = bit(w, 31);
    let m = width(sf);
    if w & 0x1F00_0000 == 0x1000_0000 {
        let imm = sext(((f(w, 5, 19) << 2) | f(w, 29, 2)) as u64, 21);
        let v = if sf {
            (pc & !0xfff).wrapping_add((imm << 12) as u64)
        } else {
            pc.wrapping_add(imm as u64)
        };
        return next(set(true, rd, false, &k(true, v)));
    }
    if w & 0x1F80_0000 == 0x1100_0000 {
        let sub = bit(w, 30);
        let s = bit(w, 29);
        let imm = (f(w, 10, 12) as u64) << (12 * f(w, 22, 1));
        let e = arith(sf, sub, s, &rs(sf, rn), &k(sf, imm));
        return next(set(sf, rd, !s, &e));
    }
    if w & 0x1F80_0000 == 0x1200_0000 {
        let n = f(w, 22, 1);
        if !sf && n == 1 {
            return None;
        }
        let (mask, _) = decode_bit_masks(n, f(w, 10, 6), f(w, 16, 6), true, m)?;
        let a = r(sf, rn);
        let b = k(sf, mask);
        let opc = f(w, 29, 2);
        let e = match opc {
            0 => format!("{a} & {b}"),
            1 => format!("{a} | {b}"),
            2 => format!("{a} ^ {b}"),
            _ => format!("swrc_logic{m}(c, {a} & {b})"),
        };
        return next(set(sf, rd, opc != 3, &e));
    }
    if w & 0x1F80_0000 == 0x1280_0000 {
        let opc = f(w, 29, 2);
        let hw = f(w, 21, 2);
        if opc == 1 || (!sf && hw >= 2) {
            return None;
        }
        let sh = hw * 16;
        let imm = (f(w, 5, 16) as u64) << sh;
        let e = match opc {
            0 => k(sf, !imm),
            2 => k(sf, imm),
            _ => format!("({} & {}) | {}", r(sf, rd), k(sf, !(0xffffu64 << sh)), k(sf, imm)),
        };
        return next(set(sf, rd, false, &e));
    }
    if w & 0x1F80_0000 == 0x1300_0000 {
        let opc = f(w, 29, 2);
        let n = f(w, 22, 1);
        let immr = f(w, 16, 6);
        let imms = f(w, 10, 6);
        if opc == 3 || n != sf as u32 {
            return None;
        }
        let (wmask, tmask) = decode_bit_masks(n, imms, immr, false, m)?;
        let src = r(sf, rn);
        let rot = format!("swrc_ror{m}({src}, {immr})");
        let dst = if opc == 1 { r(sf, rd) } else { k(sf, 0) };
        let bot = format!("(({dst} & {}) | ({rot} & {}))", k(sf, !wmask), k(sf, wmask));
        let top = match opc {
            0 => format!("((({src} >> {imms}) & 1) ? {} : {})", k(sf, u64::MAX), k(sf, 0)),
            _ => dst,
        };
        let e = format!("({top} & {}) | ({bot} & {})", k(sf, !tmask), k(sf, tmask));
        return next(set(sf, rd, false, &e));
    }
    if w & 0x7FA0_0000 == 0x1380_0000 {
        let rm = f(w, 16, 5);
        let lsb = f(w, 10, 6);
        if f(w, 22, 1) != sf as u32 || (!sf && lsb >= 32) {
            return None;
        }
        let e = if lsb == 0 {
            r(sf, rm)
        } else {
            format!("({} >> {lsb}) | ({} << {})", r(sf, rm), r(sf, rn), m - lsb)
        };
        return next(set(sf, rd, false, &e));
    }
    None
}

fn branch_sys(w: u32, pc: u64) -> Option<Lifted> {
    let rt = f(w, 0, 5);
    if w & 0x7C00_0000 == 0x1400_0000 {
        let t = rel(pc, f(w, 0, 26), 26);
        return flow(String::new(), if bit(w, 31) { Flow::Call(t) } else { Flow::Branch(t) });
    }
    if w & 0x7E00_0000 == 0x3400_0000 {
        let t = rel(pc, f(w, 5, 19), 19);
        let op = if bit(w, 24) { "!=" } else { "==" };
        let cond = format!("{} {op} 0", r(bit(w, 31), rt));
        return flow(String::new(), Flow::CondBranch { cond, target: t });
    }
    if w & 0x7E00_0000 == 0x3600_0000 {
        let b = (f(w, 31, 1) << 5) | f(w, 19, 5);
        let t = rel(pc, f(w, 5, 14), 14);
        let op = if bit(w, 24) { "!=" } else { "==" };
        let cond = format!("(({} >> {b}) & 1) {op} 0", x(rt));
        return flow(String::new(), Flow::CondBranch { cond, target: t });
    }
    if w & 0xFF00_0010 == 0x5400_0000 {
        let t = rel(pc, f(w, 5, 19), 19);
        let cond = f(w, 0, 4);
        if cond >= 14 {
            return flow(String::new(), Flow::Branch(t));
        }
        return flow(
            String::new(),
            Flow::CondBranch {
                cond: format!("swrc_cond(c, {cond})"),
                target: t,
            },
        );
    }
    let rn = f(w, 5, 5);
    match w & 0xFFFF_FC1F {
        0xD61F_0000 => return flow(String::new(), Flow::IndirectJump(x(rn))),
        0xD63F_0000 => return flow(String::new(), Flow::IndirectCall(x(rn))),
        0xD65F_0000 if rn == 30 => return flow(String::new(), Flow::Return),
        0xD65F_0000 => return flow(String::new(), Flow::IndirectJump(x(rn))),
        _ => {}
    }
    if w & 0xFFE0_001F == 0xD400_0001 {
        return next(format!("swrc_svc(c, m, {}u, 0x{pc:x}ull);", f(w, 5, 16)));
    }
    if w & 0xFFE0_001F == 0xD420_0000 {
        return flow(format!("swrc_brk(c, {}u, 0x{pc:x}ull);", f(w, 5, 16)), Flow::Stop);
    }
    if w & 0xFFFF_F01F == 0xD503_201F {
        // YIELD, WFE, WFI: in a wait loop; the barrier makes the loop read
        // guest memory again (see SWRC_RESTRICT in swrc_runtime.h).
        return next(if matches!(w, 0xD503_203F | 0xD503_205F | 0xD503_207F) { "SWRC_CBARRIER();".into() } else { String::new() });
    }
    if w & 0xFFFF_F01F == 0xD503_301F {
        return next(if f(w, 5, 3) == 2 {
            "c->excl_valid = 0;".into()
        } else {
            "SWRC_FENCE();".into()
        });
    }
    if w & 0xFFF8_F01F == 0xD500_401F {
        return next(String::new());
    }
    if w & 0xFFFF_FFE0 == 0xD50B_7420 {
        return next(format!("swrc_dc_zva(m, {});", x(rt)));
    }
    if w & 0xFFF8_0000 == 0xD508_0000 {
        return next(String::new());
    }
    if w & 0xFFF0_0000 == 0xD530_0000 {
        let key = f(w, 5, 15);
        let e = match key {
            0x5E82 => "c->tpidr_el0".to_string(),
            0x5E83 => "c->tpidrro_el0".into(),
            0x5A10 => "swrc_get_nzcv(c)".into(),
            0x5A20 => "(uint64_t)c->fpcr".into(),
            0x5A21 => "(uint64_t)c->fpsr".into(),
            0x5F01 | 0x5F02 => "swrc_cntvct()".into(),
            0x5F00 => "(uint64_t)19200000".into(),
            0x5801 => "(uint64_t)0x8444c004".into(),
            0x5807 => "(uint64_t)4".into(),
            _ => format!("swrc_mrs(c, 0x{key:x}u)"),
        };
        return next(set(true, rt, false, &e));
    }
    if w & 0xFFF0_0000 == 0xD510_0000 {
        let key = f(w, 5, 15);
        let v = x(rt);
        return next(match key {
            0x5E82 => format!("c->tpidr_el0 = {v};"),
            0x5A10 => format!("swrc_set_nzcv(c, {v});"),
            0x5A20 => format!("swrc_set_fpcr(c, (uint32_t){v});"),
            0x5A21 => format!("c->fpsr = (uint32_t){v};"),
            _ => format!("swrc_msr(c, 0x{key:x}u, {v});"),
        });
    }
    None
}

#[derive(Clone, Copy)]
enum Acc {
    Gp { bytes: u32, signed: bool, to64: bool },
    Vec { bytes: u32 },
    Prefetch,
}

impl Acc {
    fn bytes(self) -> u32 {
        match self {
            Acc::Gp { bytes, .. } | Acc::Vec { bytes } => bytes,
            Acc::Prefetch => 1,
        }
    }
}

fn ldst_kind(size: u32, v: bool, opc: u32) -> Option<(Acc, bool)> {
    if v {
        if opc >> 1 == 1 {
            return (size == 0).then_some((Acc::Vec { bytes: 16 }, opc & 1 == 0));
        }
        return Some((Acc::Vec { bytes: 1 << size }, opc & 1 == 0));
    }
    let bytes = 1 << size;
    match opc {
        0 => Some((
            Acc::Gp {
                bytes,
                signed: false,
                to64: size == 3,
            },
            true,
        )),
        1 => Some((
            Acc::Gp {
                bytes,
                signed: false,
                to64: size == 3,
            },
            false,
        )),
        2 if size == 3 => Some((Acc::Prefetch, false)),
        2 => Some((
            Acc::Gp {
                bytes,
                signed: true,
                to64: true,
            },
            false,
        )),
        3 if size <= 1 => Some((
            Acc::Gp {
                bytes,
                signed: true,
                to64: false,
            },
            false,
        )),
        _ => None,
    }
}

fn access(acc: Acc, store: bool, rt: u32, addr: &str) -> String {
    match acc {
        Acc::Prefetch => String::new(),
        Acc::Vec { bytes } => {
            let op = if store { "stv" } else { "ldv" };
            format!("swrc_{op}(m, {addr}, &c->q[{rt}], {bytes});")
        }
        Acc::Gp { bytes, signed, to64 } => {
            let bits = bytes * 8;
            if store {
                return format!("swrc_st{bits}(m, {addr}, {});", x(rt));
            }
            let ld = format!("swrc_ld{bits}(m, {addr})");
            let e = match (signed, to64) {
                (false, _) => ld,
                (true, true) => format!("(uint64_t)(int64_t)(int{bits}_t){ld}"),
                (true, false) => format!("(uint32_t)(int32_t)(int{bits}_t){ld}"),
            };
            set(to64 || bits == 64, rt, false, &e)
        }
    }
}

/// Emits an access at base+off with optional pre/post writeback.
fn ldst_indexed(acc: Acc, store: bool, rt: u32, rn: u32, off: i64, mode: u32) -> String {
    let base = xs(rn);
    // mode: 0 = offset, 1 = post-index, 3 = pre-index
    let (a, wb) = match mode {
        1 => (base.clone(), Some(format!("{base} + 0x{:x}ull", off as u64))),
        3 => (format!("{base} + 0x{:x}ull", off as u64), Some("a".to_string())),
        _ => (format!("{base} + 0x{:x}ull", off as u64), None),
    };
    let mut s = format!("{{ uint64_t a = {a}; {}", access(acc, store, rt, "a"));
    if let Some(wb) = wb {
        s += &format!(" c->x[{rn}] = {wb};");
    }
    s + " }"
}

fn ldst(w: u32, pc: u64) -> Option<Lifted> {
    let rt = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let v = bit(w, 26);
    if w & 0x3F00_0000 == 0x0800_0000 {
        return exclusive(w);
    }
    // LD1-LD4/ST1-ST4 (single structure: one lane of 1-4 consecutive registers)
    // and LD1R-LD4R, plain or post-indexed.
    if (w & 0xBF80_0000 == 0x0D00_0000 && f(w, 16, 5) == 0) || w & 0xBF80_0000 == 0x0D80_0000 {
        let q = bit(w, 30);
        let load = bit(w, 22);
        let opcode = f(w, 13, 3);
        let s_bit = f(w, 12, 1);
        let size = f(w, 10, 2);
        let qn = q as u32;
        let selem = (((opcode & 1) << 1) | f(w, 21, 1)) + 1;
        let (esize, idx, replicate) = match opcode >> 1 {
            0 => (0, (qn << 3) | (s_bit << 2) | size, false),
            1 if size & 1 == 0 => (1, (qn << 2) | (s_bit << 1) | (size >> 1), false),
            2 if size == 0 => (2, (qn << 1) | s_bit, false),
            2 if size == 1 && s_bit == 0 => (3, qn, false),
            3 if load && s_bit == 0 => (size, 0, true),
            _ => return None,
        };
        let bytes = 1u32 << esize;
        let bits = bytes * 8;
        let mut s = format!("{{ uint64_t a = {};", xs(rn));
        for r in 0..selem {
            let (reg, off) = ((rt + r) % 32, r * bytes);
            s += &if replicate {
                let mul = match esize {
                    0 => 0x0101_0101_0101_0101u64,
                    1 => 0x0001_0001_0001_0001,
                    2 => 0x0000_0001_0000_0001,
                    _ => 1,
                };
                format!(
                    " {{ uint64_t e = (uint64_t)swrc_ld{bits}(m, a + {off}) * 0x{mul:x}ull; swrc_vset2(c, {reg}, e, {}); }}",
                    if q { "e" } else { "0" }
                )
            } else if load {
                format!(" swrc_vins(c, {reg}, {esize}, {idx}, swrc_ld{bits}(m, a + {off}));")
            } else {
                format!(" swrc_st{bits}(m, a + {off}, swrc_vget(c, {reg}, {esize}, {idx}));")
            };
        }
        if bit(w, 23) {
            let rm = f(w, 16, 5);
            let inc = if rm == 31 { (selem * bytes).to_string() } else { x(rm) };
            s += &format!(" c->x[{rn}] = a + {inc};");
        }
        return next(s + " }");
    }
    // LD1/ST1 (multiple structures, 1-4 consecutive registers), plain or post-indexed.
    if w & 0xBFBF_0000 == 0x0C00_0000 || w & 0xBFA0_0000 == 0x0C80_0000 {
        let bytes = if bit(w, 30) { 16 } else { 8 };
        let store = !bit(w, 22);
        // LD2-4/ST2-4: elements interleaved across 2-4 registers.
        let selem = match f(w, 12, 4) {
            0b0000 => 4,
            0b0100 => 3,
            0b1000 => 2,
            _ => 0,
        };
        if selem > 0 {
            let esize = f(w, 10, 2);
            if esize == 3 && !bit(w, 30) {
                return None;
            }
            let ebytes = 1u32 << esize;
            let bits = ebytes * 8;
            let mut s = format!("{{ uint64_t a = {};", xs(rn));
            if !store {
                for r in 0..selem {
                    s += &format!(" swrc_vset2(c, {}, 0, 0);", (rt + r) % 32);
                }
            }
            for e in 0..bytes / ebytes {
                for r in 0..selem {
                    let (reg, off) = ((rt + r) % 32, (e * selem + r) * ebytes);
                    s += &if store {
                        format!(" swrc_st{bits}(m, a + {off}, swrc_vget(c, {reg}, {esize}, {e}));")
                    } else {
                        format!(" swrc_vins(c, {reg}, {esize}, {e}, swrc_ld{bits}(m, a + {off}));")
                    };
                }
            }
            if bit(w, 23) {
                let rm = f(w, 16, 5);
                let inc = if rm == 31 { format!("{}", selem * bytes) } else { x(rm) };
                s += &format!(" c->x[{rn}] = a + {inc};");
            }
            return next(s + " }");
        }
        let nregs = match f(w, 12, 4) {
            0b0111 => 1,
            0b1010 => 2,
            0b0110 => 3,
            0b0010 => 4,
            _ => return None,
        };
        let mut s = format!("{{ uint64_t a = {};", xs(rn));
        for i in 0..nregs {
            s += " ";
            s += &access(Acc::Vec { bytes }, store, (rt + i) % 32, &format!("a + {}", i * bytes));
        }
        if bit(w, 23) {
            let rm = f(w, 16, 5);
            let inc = if rm == 31 { format!("{}", nregs * bytes) } else { x(rm) };
            s += &format!(" c->x[{rn}] = a + {inc};");
        }
        return next(s + " }");
    }
    if w & 0x3B00_0000 == 0x1800_0000 {
        let opc = f(w, 30, 2);
        let addr = rel(pc, f(w, 5, 19), 19);
        let acc = if v {
            match opc {
                0 => Acc::Vec { bytes: 4 },
                1 => Acc::Vec { bytes: 8 },
                2 => Acc::Vec { bytes: 16 },
                _ => return None,
            }
        } else {
            match opc {
                0 => Acc::Gp {
                    bytes: 4,
                    signed: false,
                    to64: false,
                },
                1 => Acc::Gp {
                    bytes: 8,
                    signed: false,
                    to64: true,
                },
                2 => Acc::Gp {
                    bytes: 4,
                    signed: true,
                    to64: true,
                },
                _ => Acc::Prefetch,
            }
        };
        return next(access(acc, false, rt, &format!("0x{addr:x}ull")));
    }
    if w & 0x3A00_0000 == 0x2800_0000 {
        let opc = f(w, 30, 2);
        let l = bit(w, 22);
        let idx = f(w, 23, 2);
        let rt2 = f(w, 10, 5);
        let acc = if v {
            match opc {
                0 => Acc::Vec { bytes: 4 },
                1 => Acc::Vec { bytes: 8 },
                2 => Acc::Vec { bytes: 16 },
                _ => return None,
            }
        } else {
            match (opc, l) {
                (0, _) => Acc::Gp {
                    bytes: 4,
                    signed: false,
                    to64: false,
                },
                (1, true) => Acc::Gp {
                    bytes: 4,
                    signed: true,
                    to64: true,
                },
                (2, _) => Acc::Gp {
                    bytes: 8,
                    signed: false,
                    to64: true,
                },
                _ => return None,
            }
        };
        let sz = acc.bytes() as i64;
        let off = sext(f(w, 15, 7) as u64, 7) * sz;
        let base = xs(rn);
        let (a, wb) = match idx {
            1 => (base.clone(), Some(format!("{base} + 0x{:x}ull", off as u64))),
            3 => (format!("{base} + 0x{:x}ull", off as u64), Some("a".to_string())),
            _ => (format!("{base} + 0x{:x}ull", off as u64), None),
        };
        let mut s = format!(
            "{{ uint64_t a = {a}; {} {}",
            access(acc, !l, rt, "a"),
            access(acc, !l, rt2, &format!("a + {sz}"))
        );
        if let Some(wb) = wb {
            s += &format!(" c->x[{rn}] = {wb};");
        }
        return next(s + " }");
    }
    if w & 0x3B20_0000 == 0x3800_0000 {
        let (acc, store) = ldst_kind(f(w, 30, 2), v, f(w, 22, 2))?;
        let imm9 = sext(f(w, 12, 9) as u64, 9);
        let mode = match f(w, 10, 2) {
            1 => 1,
            3 => 3,
            _ => 0,
        };
        return next(ldst_indexed(acc, store, rt, rn, imm9, mode));
    }
    if w & 0x3B20_0C00 == 0x3820_0800 {
        let (acc, store) = ldst_kind(f(w, 30, 2), v, f(w, 22, 2))?;
        let option = f(w, 13, 3);
        if option & 2 == 0 {
            return None;
        }
        let scale = acc.bytes().trailing_zeros();
        let sh = if bit(w, 12) { scale } else { 0 };
        let off = extend(f(w, 16, 5), option);
        let a = format!("{} + ({off} << {sh})", xs(rn));
        return next(format!("{{ uint64_t a = {a}; {} }}", access(acc, store, rt, "a")));
    }
    if w & 0x3B00_0000 == 0x3900_0000 {
        let (acc, store) = ldst_kind(f(w, 30, 2), v, f(w, 22, 2))?;
        let off = (f(w, 10, 12) as i64) * acc.bytes() as i64;
        return next(ldst_indexed(acc, store, rt, rn, off, 0));
    }
    None
}

fn exclusive(w: u32) -> Option<Lifted> {
    let size = f(w, 30, 2);
    let o2 = bit(w, 23);
    let l = bit(w, 22);
    let o1 = bit(w, 21);
    let rs = f(w, 16, 5);
    let rt2 = f(w, 10, 5);
    let rn = f(w, 5, 5);
    let rt = f(w, 0, 5);
    let bits = 8u32 << size;
    let to64 = size == 3;
    let a = xs(rn);
    match (o2, o1) {
        (false, false) => next(if l {
            format!(
                "{{ uint64_t a = {a}; uint64_t v = swrc_ld{bits}(m, a); c->excl_addr = a; c->excl_val = v; c->excl_valid = 1; {}{} }}",
                set(to64, rt, false, "v"),
                if bit(w, 15) { " SWRC_CBARRIER();" } else { "" }
            )
        } else {
            format!("{{ uint32_t st = swrc_stx{bits}(c, m, {a}, {}); {} }}", x(rt), set(false, rs, false, "st"))
        }),
        (false, true) => {
            if size < 2 {
                return None;
            }
            let half = bits;
            next(if l {
                if size == 3 {
                    format!(
                        "{{ uint64_t a = {a}; uint64_t v0 = swrc_ld64(m, a), v1 = swrc_ld64(m, a + 8); c->excl_addr = a; c->excl_val = v0; c->excl_val2 = v1; c->excl_valid = 1; {} {} }}",
                        set(true, rt, false, "v0"),
                        set(true, rt2, false, "v1")
                    )
                } else {
                    format!(
                        "{{ uint64_t a = {a}; uint64_t v = swrc_ld64(m, a); c->excl_addr = a; c->excl_val = v; c->excl_valid = 1; {} {} }}",
                        set(false, rt, false, "v"),
                        set(false, rt2, false, &format!("v >> {half}"))
                    )
                }
            } else if size == 3 {
                format!(
                    "{{ uint32_t st = swrc_stxp64(c, m, {a}, {}, {}); {} }}",
                    x(rt),
                    x(rt2),
                    set(false, rs, false, "st")
                )
            } else {
                format!(
                    "{{ uint32_t st = swrc_stx64(c, m, {a}, (uint64_t){} | ((uint64_t){} << 32)); {} }}",
                    wreg(rt),
                    wreg(rt2),
                    set(false, rs, false, "st")
                )
            })
        }
        (true, false) => {
            let acc = Acc::Gp {
                bytes: bits / 8,
                signed: false,
                to64,
            };
            // LDAR: x86 loads are acquire already; the compiler must not
            // move later accesses above it. STLR: x86 stores are release,
            // but ARMv8's STLR then LDAR may not be reordered (C++ seq_cst
            // atomics are exactly that pair): a fence after the store, as
            // x86 seq_cst stores have. Without it a work-stealing job queue
            // could take a job twice or early, rarely (Smash, under load).
            next(if l {
                format!("{{ {} SWRC_CBARRIER(); }}", access(acc, false, rt, &a))
            } else {
                format!("{{ SWRC_CBARRIER(); {} SWRC_FENCE(); }}", access(acc, true, rt, &a))
            })
        }
        (true, true) => None,
    }
}

fn dp_reg(w: u32) -> Option<Lifted> {
    let sf = bit(w, 31);
    let m = width(sf);
    let rd = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let rm = f(w, 16, 5);
    if w & 0x1F00_0000 == 0x0A00_0000 {
        let imm6 = f(w, 10, 6);
        if !sf && imm6 >= 32 {
            return None;
        }
        let mut b = shifted(sf, rm, f(w, 22, 2), imm6);
        if bit(w, 21) {
            b = not(sf, &b);
        }
        let a = r(sf, rn);
        let opc = f(w, 29, 2);
        let e = match opc {
            0 => format!("{a} & {b}"),
            1 => format!("{a} | {b}"),
            2 => format!("{a} ^ {b}"),
            _ => format!("swrc_logic{m}(c, {a} & {b})"),
        };
        return next(set(sf, rd, false, &e));
    }
    if w & 0x1F20_0000 == 0x0B00_0000 {
        let ty = f(w, 22, 2);
        let imm6 = f(w, 10, 6);
        if ty == 3 || (!sf && imm6 >= 32) {
            return None;
        }
        let e = arith(sf, bit(w, 30), bit(w, 29), &r(sf, rn), &shifted(sf, rm, ty, imm6));
        return next(set(sf, rd, false, &e));
    }
    if w & 0x1FE0_0000 == 0x0B20_0000 {
        let sh = f(w, 10, 3);
        if sh > 4 {
            return None;
        }
        let mut b = format!("({} << {sh})", extend(rm, f(w, 13, 3)));
        if !sf {
            b = format!("((uint32_t){b})");
        }
        let s = bit(w, 29);
        let e = arith(sf, bit(w, 30), s, &rs(sf, rn), &b);
        return next(set(sf, rd, !s, &e));
    }
    if w & 0x1FE0_FC00 == 0x1A00_0000 {
        let a = r(sf, rn);
        let b = if bit(w, 30) { not(sf, &r(sf, rm)) } else { r(sf, rm) };
        let e = if bit(w, 29) {
            format!("swrc_adds{m}(c, {a}, {b}, c->c)")
        } else {
            format!("{a} + {b} + c->c")
        };
        return next(set(sf, rd, false, &e));
    }
    if w & 0x3FE0_0410 == 0x3A40_0000 {
        let cond = f(w, 12, 4);
        let nzcv = f(w, 0, 4);
        let a = r(sf, rn);
        let b = if bit(w, 11) { k(sf, rm as u64) } else { r(sf, rm) };
        let cmp = arith(sf, bit(w, 30), true, &a, &b);
        return next(format!("if (swrc_cond(c, {cond})) {{ (void)({cmp}); }} else {{ swrc_set_flags4(c, {nzcv}); }}"));
    }
    if w & 0x3FE0_0800 == 0x1A80_0000 {
        let cond = f(w, 12, 4);
        let a = r(sf, rn);
        let b = r(sf, rm);
        let b2 = match (bit(w, 30), bit(w, 10)) {
            (false, false) => b,
            (false, true) => format!("({b} + 1)"),
            (true, false) => not(sf, &b),
            (true, true) => format!("({} - {b})", k(sf, 0)),
        };
        return next(set(sf, rd, false, &format!("swrc_cond(c, {cond}) ? {a} : {b2}")));
    }
    if w & 0x1F00_0000 == 0x1B00_0000 {
        if f(w, 29, 2) != 0 {
            return None;
        }
        let ra = f(w, 10, 5);
        let sub = bit(w, 15);
        let op = if sub { "-" } else { "+" };
        let e = match f(w, 21, 3) {
            0 => format!("{} {op} {} * {}", r(sf, ra), r(sf, rn), r(sf, rm)),
            1 if sf => format!("{} {op} (uint64_t)((int64_t)(int32_t){} * (int64_t)(int32_t){})", x(ra), wreg(rn), wreg(rm)),
            5 if sf => format!("{} {op} (uint64_t){} * (uint64_t){}", x(ra), wreg(rn), wreg(rm)),
            2 if sf && !sub => format!("(uint64_t)swrc_smulh((int64_t){}, (int64_t){})", x(rn), x(rm)),
            6 if sf && !sub => format!("swrc_umulh({}, {})", x(rn), x(rm)),
            _ => return None,
        };
        return next(set(sf, rd, false, &e));
    }
    if w & 0x5FE0_0000 == 0x1AC0_0000 {
        if bit(w, 29) {
            return None;
        }
        let a = r(sf, rn);
        let b = r(sf, rm);
        let mask = m - 1;
        // CRC32B/H/W/X and CRC32CB/CH/CW/CX: 32-bit accumulator, data from Rm.
        if let op @ 0x10..=0x17 = f(w, 10, 6) {
            let sz = op & 3;
            if (sz == 3) != sf {
                return None;
            }
            let poly = if op & 4 != 0 { "0x82F63B78u" } else { "0xEDB88320u" };
            let e = format!("swrc_crc32({}, {}, {}, {poly})", wreg(rn), x(rm), 1 << sz);
            return next(set(false, rd, false, &e));
        }
        let e = match f(w, 10, 6) {
            2 => format!("swrc_udiv{m}({a}, {b})"),
            3 => format!("swrc_sdiv{m}({a}, {b})"),
            8 => format!("{a} << ({b} & {mask})"),
            9 => format!("{a} >> ({b} & {mask})"),
            10 if sf => format!("(uint64_t)((int64_t){a} >> ({b} & 63))"),
            10 => format!("(uint32_t)((int32_t){a} >> ({b} & 31))"),
            11 => format!("swrc_ror{m}({a}, (unsigned)({b} & {mask}))"),
            _ => return None,
        };
        return next(set(sf, rd, false, &e));
    }
    if w & 0x5FE0_0000 == 0x5AC0_0000 {
        if bit(w, 29) || f(w, 16, 5) != 0 {
            return None;
        }
        let a = r(sf, rn);
        let e = match (f(w, 10, 6), sf) {
            (0, _) => format!("swrc_rbit{m}({a})"),
            (1, _) => format!("swrc_rev16_{m}({a})"),
            (2, false) => format!("swrc_bswap32({a})"),
            (2, true) => format!("swrc_rev32_64({a})"),
            (3, true) => format!("swrc_bswap64({a})"),
            (4, _) => format!("swrc_clz{m}({a})"),
            (5, _) => format!("swrc_cls{m}({a})"),
            _ => return None,
        };
        return next(set(sf, rd, false, &e));
    }
    None
}

/// Scalar FP register accessor for ftype 0 (single) or 1 (double).
fn fr(ft: u32, n: u32) -> String {
    if ft == 0 { format!("c->q[{n}].f[0]") } else { format!("c->q[{n}].df[0]") }
}
fn fset(ft: u32, d: u32, e: &str) -> String {
    if ft == 0 {
        format!("swrc_set_s(c, {d}, {e});")
    } else {
        format!("swrc_set_d(c, {d}, {e});")
    }
}

/// VFPExpandImm as raw bits for single (ft 0) or double (ft 1).
fn vfp_imm(ft: u32, imm8: u32) -> u64 {
    let s = (imm8 >> 7) as u64;
    let b6 = (imm8 >> 6) & 1;
    let mid = ((imm8 >> 4) & 3) as u64;
    let frac = (imm8 & 0xf) as u64;
    if ft == 0 {
        (s << 31) | (((b6 ^ 1) as u64) << 30) | (if b6 == 1 { 0x1f } else { 0 } << 25) | (mid << 23) | (frac << 19)
    } else {
        (s << 63) | (((b6 ^ 1) as u64) << 62) | (if b6 == 1 { 0xff } else { 0 } << 54) | (mid << 52) | (frac << 48)
    }
}

fn fp(w: u32) -> Option<Lifted> {
    let rd = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let rm = f(w, 16, 5);
    let ft = f(w, 22, 2);
    let fl = |e: &str| if ft == 0 { format!("{e}f") } else { e.to_string() };
    if w & 0x7F20_FC00 == 0x1E20_0000 {
        return fp_int(w);
    }
    // Conversions between floating point and fixed point (fbits = 64 - scale).
    if w & 0x7F20_0000 == 0x1E00_0000 {
        let sf = bit(w, 31);
        if ft > 1 || (!sf && f(w, 10, 6) < 32) {
            return None;
        }
        let fbits = 64 - f(w, 10, 6);
        let m = width(sf);
        return match (f(w, 19, 2), f(w, 16, 3)) {
            (3, op @ (0 | 1)) => {
                let t = if op == 0 { "i" } else { "u" };
                let e = format!("swrc_fcvt_{t}{m}(ldexp((double){}, {fbits}), 3)", fr(ft, rn));
                next(set(sf, rd, false, &e))
            }
            (0, op @ (2 | 3)) => {
                let src = match (op == 2, sf) {
                    (true, true) => format!("(int64_t){}", x(rn)),
                    (true, false) => format!("(int32_t){}", wreg(rn)),
                    (false, _) => r(sf, rn),
                };
                let cast = if ft == 0 { "(float)" } else { "(double)" };
                next(fset(ft, rd, &format!("{cast}ldexp((double){src}, -{fbits})")))
            }
            _ => None,
        };
    }
    if w & 0xFF00_0000 == 0x1F00_0000 {
        if ft > 1 {
            return None;
        }
        let ra = f(w, 10, 5);
        let (a, b, acc) = (fr(ft, rn), fr(ft, rm), fr(ft, ra));
        let s = if ft == 0 { "s" } else { "d" };
        // (negate op1, negate addend); ARM negates before the NaN checks.
        let (na, nt) = match (bit(w, 21), bit(w, 15)) {
            (false, false) => ("", ""),
            (false, true) => ("-", ""),
            (true, false) => ("-", "-"),
            (true, true) => ("", "-"),
        };
        // Single precision: swrc_fmaf (exact, no C library call).
        let fma = if ft == 0 { "swrc_fmaf".to_string() } else { fl("fma") };
        let e = format!("swrc_dn3_{s}({fma}({na}{a}, {b}, {nt}{acc}), {nt}{acc}, {na}{a}, {b})");
        return next(fset(ft, rd, &e));
    }
    // FCVT to and from half precision (FPCR.AHP = 0): Hd from Sn or Dn,
    // Sd or Dd from Hn. Smash converts single to half in 3 places.
    if w & 0xFF20_7C00 == 0x1E20_4000 {
        let to_h = |src: String| format!("{{ SwrcVReg r; memset(&r, 0, sizeof r); r.h[0] = swrc_f32_to_f16({src}); c->q[{rd}] = r; }}");
        match (ft, f(w, 15, 6)) {
            (0, 7) => return next(to_h(fr(0, rn))),
            (1, 7) => return next(to_h(format!("(float){}", fr(1, rn)))),
            (3, 4) => return next(fset(0, rd, &format!("swrc_f16_to_f32(c->q[{rn}].h[0])"))),
            (3, 5) => return next(fset(1, rd, &format!("(double)swrc_f16_to_f32(c->q[{rn}].h[0])"))),
            _ => {}
        }
    }
    if w & 0xFF20_0000 != 0x1E20_0000 || ft > 1 {
        return None;
    }
    if w & 0xFF20_7C00 == 0x1E20_4000 {
        let a = fr(ft, rn);
        let opcode = f(w, 15, 6);
        let s = if ft == 0 { "s" } else { "d" };
        let e = match opcode {
            0 => a,
            1 => format!("{}({a})", fl("fabs")),
            2 => format!("-{a}"),
            3 => format!("swrc_dn1_{}({}({a}), {a})", if ft == 0 { "s" } else { "d" }, fl("sqrt")),
            4 if ft == 1 => return next(fset(0, rd, &format!("(float){a}"))),
            5 if ft == 0 => return next(fset(1, rd, &format!("(double){a}"))),
            8 => format!("swrc_frint_{s}({a}, 0)"),
            9 => format!("swrc_frint_{s}({a}, 2)"),
            10 => format!("swrc_frint_{s}({a}, 1)"),
            11 => format!("swrc_frint_{s}({a}, 3)"),
            12 => format!("swrc_frint_{s}({a}, 4)"),
            14 => format!("swrc_frint_{s}({a}, 5)"),
            15 => format!("swrc_frint_{s}({a}, 6)"),
            _ => return None,
        };
        return next(fset(ft, rd, &e));
    }
    if w & 0xFF20_FC07 == 0x1E20_2000 {
        let b = if f(w, 3, 1) == 1 { "0.0".to_string() } else { fr(ft, rm) };
        let s = if ft == 0 { "s" } else { "d" };
        return next(format!("swrc_fcmp_{s}(c, {}, {b});", fr(ft, rn)));
    }
    if w & 0xFF20_1FE0 == 0x1E20_1000 {
        let bits = vfp_imm(ft, f(w, 13, 8));
        let s = if ft == 0 { "s" } else { "d" };
        return next(format!("swrc_set_{s}_bits(c, {rd}, 0x{bits:x}ull);"));
    }
    if w & 0xFF20_0C00 == 0x1E20_0400 {
        let s = if ft == 0 { "s" } else { "d" };
        return next(format!(
            "if (swrc_cond(c, {})) {{ swrc_fcmp_{s}(c, {}, {}); }} else {{ swrc_set_flags4(c, {}); }}",
            f(w, 12, 4),
            fr(ft, rn),
            fr(ft, rm),
            f(w, 0, 4)
        ));
    }
    if w & 0xFF20_0C00 == 0x1E20_0800 {
        let (a, b) = (fr(ft, rn), fr(ft, rm));
        let s = if ft == 0 { "s" } else { "d" };
        let e = match f(w, 12, 4) {
            0 => format!("swrc_dn2_{s}({a} * {b}, {a}, {b})"),
            1 => format!("swrc_dn2_{s}({a} / {b}, {a}, {b})"),
            2 => format!("swrc_dn2_{s}({a} + {b}, {a}, {b})"),
            3 => format!("swrc_dn2_{s}({a} - {b}, {a}, {b})"),
            4 => format!("swrc_fmax_{s}({a}, {b})"),
            5 => format!("swrc_fmin_{s}({a}, {b})"),
            6 => format!("swrc_fmaxnm_{s}({a}, {b})"),
            7 => format!("swrc_fminnm_{s}({a}, {b})"),
            8 => format!("-swrc_dn2_{s}({a} * {b}, {a}, {b})"),
            _ => return None,
        };
        return next(fset(ft, rd, &e));
    }
    if w & 0xFF20_0C00 == 0x1E20_0C00 {
        let e = format!("swrc_cond(c, {}) ? {} : {}", f(w, 12, 4), fr(ft, rn), fr(ft, rm));
        return next(fset(ft, rd, &e));
    }
    None
}

fn fp_int(w: u32) -> Option<Lifted> {
    let sf = bit(w, 31);
    let ft = f(w, 22, 2);
    let rmode = f(w, 19, 2);
    let opcode = f(w, 16, 3);
    let rd = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let m = width(sf);
    match (rmode, opcode) {
        (0, 6) if (!sf && ft == 0) || (sf && ft == 1) => {
            let e = if sf { format!("c->q[{rn}].d[0]") } else { format!("c->q[{rn}].s[0]") };
            next(set(sf, rd, false, &e))
        }
        (0, 7) if (!sf && ft == 0) || (sf && ft == 1) => {
            let s = if sf { "d" } else { "s" };
            next(format!("swrc_set_{s}_bits(c, {rd}, {});", r(sf, rn)))
        }
        (1, 6) if sf && ft == 2 => next(set(true, rd, false, &format!("c->q[{rn}].d[1]"))),
        (1, 7) if sf && ft == 2 => next(format!("c->q[{rd}].d[1] = {};", x(rn))),
        _ if ft > 1 => None,
        (0, 2) | (0, 3) => {
            let src = match (opcode == 2, sf) {
                (true, true) => format!("(int64_t){}", x(rn)),
                (true, false) => format!("(int32_t){}", wreg(rn)),
                (false, _) => r(sf, rn),
            };
            let cast = if ft == 0 { "(float)" } else { "(double)" };
            next(fset(ft, rd, &format!("{cast}{src}")))
        }
        (_, 0) | (_, 1) | (0, 4) | (0, 5) => {
            let mode = if opcode >= 4 { 4 } else { rmode };
            let signed = opcode & 1 == 0;
            let t = if signed { "i" } else { "u" };
            let e = format!("swrc_fcvt_{t}{m}((double){}, {mode})", fr(ft, rn));
            next(set(sf, rd, false, &e))
        }
        _ => None,
    }
}

/// AdvSIMDExpandImm; returns None for reserved encodings.
fn simd_expand_imm(op: u32, cmode: u32, imm8: u32) -> Option<u64> {
    let i = imm8 as u64;
    let rep2 = |v: u64| v | (v << 32);
    let rep4 = |v: u64| v | (v << 16) | (v << 32) | (v << 48);
    Some(match cmode >> 1 {
        0 => rep2(i),
        1 => rep2(i << 8),
        2 => rep2(i << 16),
        3 => rep2(i << 24),
        4 => rep4(i),
        5 => rep4(i << 8),
        6 if cmode & 1 == 0 => rep2((i << 8) | 0xff),
        6 => rep2((i << 16) | 0xffff),
        _ => match (cmode & 1, op) {
            (0, 0) => i * 0x0101_0101_0101_0101,
            (0, _) => (0..8).fold(0u64, |acc, b| acc | if (imm8 >> b) & 1 == 1 { 0xffu64 << (b * 8) } else { 0 }),
            (_, 0) => rep2(vfp_imm(0, imm8)),
            _ => vfp_imm(1, imm8),
        },
    })
}

/// Floating-point two-register misc operations shared by the vector and scalar
/// forms (see swrc_vfmisc): (opcode bits 16:12, U, bit 23) -> op.
fn fp_misc_id(opcode: u32, u: u32, a: u32) -> Option<u32> {
    Some(match (opcode, u, a) {
        (0x1D, 0, 0) => 0,  // SCVTF
        (0x1D, 1, 0) => 1,  // UCVTF
        (0x1B, 0, 1) => 2,  // FCVTZS
        (0x1B, 1, 1) => 3,  // FCVTZU
        (0x1D, 0, 1) => 4,  // FRECPE
        (0x1D, 1, 1) => 5,  // FRSQRTE
        (0x1F, 1, 1) => 6,  // FSQRT
        (0x0C, 0, 1) => 7,  // FCMGT #0
        (0x0C, 1, 1) => 8,  // FCMGE #0
        (0x0D, 0, 1) => 9,  // FCMEQ #0
        (0x0D, 1, 1) => 10, // FCMLE #0
        (0x0E, 0, 1) => 11, // FCMLT #0
        (0x18, 0, 0) => 12, // FRINTN
        (0x19, 0, 0) => 13, // FRINTM
        (0x18, 0, 1) => 14, // FRINTP
        (0x19, 0, 1) => 15, // FRINTZ
        (0x18, 1, 0) => 16, // FRINTA
        (0x19, 1, 0) => 17, // FRINTX
        (0x19, 1, 1) => 18, // FRINTI
        (0x1A, 0, 0) => 19, // FCVTNS
        (0x1A, 1, 0) => 20, // FCVTNU
        (0x1B, 0, 0) => 21, // FCVTMS
        (0x1B, 1, 0) => 22, // FCVTMU
        (0x1A, 0, 1) => 23, // FCVTPS
        (0x1A, 1, 1) => 24, // FCVTPU
        (0x1C, 0, 0) => 25, // FCVTAS
        (0x1C, 1, 0) => 26, // FCVTAU
        _ => return None,
    })
}

/// swrc_vsqdml's operation from the encodings' order (SQDMLAL, SQDMLSL,
/// SQDMULL): 1 accumulate, 2 subtract, 0 neither.
fn sqdml_op(n: u32, ours: bool) -> Option<u32> {
    (ours && n < 3).then(|| [1, 2, 0][n as usize])
}

fn simd(w: u32) -> Option<Lifted> {
    let q = bit(w, 30);
    let rd = f(w, 0, 5);
    let rn = f(w, 5, 5);
    let rm = f(w, 16, 5);
    // Crypto AES: AESE, AESD, AESMC, AESIMC.
    if w & 0xFFFE_0C00 == 0x4E28_0800 {
        return match f(w, 12, 5) {
            op @ 4..=7 => next(format!("swrc_aes(c, {rd}, {rn}, {});", op - 4)),
            _ => None,
        };
    }
    // Crypto three-register SHA: SHA1C/P/M, SHA1SU0, SHA256H/H2, SHA256SU1.
    if w & 0xFFE0_8C00 == 0x5E00_0000 {
        return match f(w, 12, 3) {
            op @ 0..=6 => next(format!("swrc_sha3r(c, {rd}, {rn}, {rm}, {op});")),
            _ => None,
        };
    }
    // Crypto two-register SHA: SHA1H, SHA1SU1, SHA256SU0.
    if w & 0xFFFE_0C00 == 0x5E28_0800 {
        return match f(w, 12, 5) {
            op @ 0..=2 => next(format!("swrc_sha2r(c, {rd}, {rn}, {op});")),
            _ => None,
        };
    }
    // Advanced SIMD modified immediate (MOVI/MVNI/ORR/BIC/FMOV vector).
    if w & 0x9FF8_0C00 == 0x0F00_0400 {
        let op = f(w, 29, 1);
        let cmode = f(w, 12, 4);
        let imm8 = (f(w, 16, 3) << 5) | f(w, 5, 5);
        if op == 1 && cmode == 0xf && !q {
            return None;
        }
        let imm = simd_expand_imm(op, cmode, imm8)?;
        let is_orr_bic = cmode & 1 == 1 && cmode < 0xc;
        let (lo, hi) = match (op, is_orr_bic) {
            (0, true) => (format!("c->q[{rd}].d[0] | 0x{imm:x}ull"), format!("c->q[{rd}].d[1] | 0x{imm:x}ull")),
            (1, true) => (format!("c->q[{rd}].d[0] & ~0x{imm:x}ull"), format!("c->q[{rd}].d[1] & ~0x{imm:x}ull")),
            (1, false) if cmode < 0xe => (format!("0x{:x}ull", !imm), format!("0x{:x}ull", !imm)),
            _ => (format!("0x{imm:x}ull"), format!("0x{imm:x}ull")),
        };
        let hi = if q { hi } else { "0".into() };
        return next(format!("swrc_vset2(c, {rd}, {lo}, {hi});"));
    }
    // Multiply (and accumulate) by element, vector and scalar forms.
    if w & 0x9F00_0400 == 0x0F00_0000 || w & 0xDF00_0400 == 0x5F00_0000 {
        let scalar = bit(w, 28);
        let (u, size, opc) = (f(w, 29, 1), f(w, 22, 2), f(w, 12, 4));
        let (l, m, h) = (f(w, 21, 1), f(w, 20, 1), f(w, 11, 1));
        let fp_op = match (opc, u) {
            (0x9, 0) => Some(0),
            (0x1, 0) => Some(1),
            (0x5, 0) => Some(2),
            (0x9, 1) => Some(3),
            _ => None,
        };
        if let Some(op) = fp_op {
            if size < 2 {
                return None;
            }
            let sz = size & 1;
            if sz == 1 && (l == 1 || (!q && !scalar)) {
                return None;
            }
            let idx = if sz == 1 { h } else { (h << 1) | l };
            let rmf = (m << 4) | f(w, 16, 4);
            return next(format!(
                "swrc_velem(c, {rd}, {rn}, {rmf}, {idx}, {op}, {}, {}, {});",
                2 + sz,
                q as u32,
                scalar as u32
            ));
        }
        let (idx, rmi) = match size {
            1 => ((h << 2) | (l << 1) | m, f(w, 16, 4)),
            2 => ((h << 1) | l, (m << 4) | f(w, 16, 4)),
            _ => return None,
        };
        // Saturating doubling multiply-high by element (vector and scalar).
        if u == 0 && (opc == 0xC || opc == 0xD) {
            return next(format!(
                "swrc_velem(c, {rd}, {rn}, {rmi}, {idx}, {}, {size}, {}, {});",
                7 + (opc - 0xC),
                q as u32,
                scalar as u32
            ));
        }
        // Saturating doubling long by element: SQDMLAL, SQDMLSL, SQDMULL.
        if u == 0 && let Some(op) = sqdml_op(opc >> 2, opc & 3 == 3) {
            return next(format!("swrc_vsqdml(c, {rd}, {rn}, {rmi}, {op}, {size}, {}, {idx}, {});", q as u32, scalar as u32));
        }
        if scalar {
            return None;
        }
        // Widening by element: SMULL/UMULL, SMLAL/UMLAL, SMLSL/UMLSL (and "2").
        let long = match opc {
            0xA => Some(0),
            0x2 => Some(1),
            0x6 => Some(2),
            _ => None,
        };
        if let Some(op) = long {
            let sign = (u == 0) as u32;
            return next(format!("swrc_vlong(c, {rd}, {rn}, {rmi}, {op}, {size}, {}, {sign}, {idx});", q as u32));
        }
        let op = match (opc, u) {
            (0x8, 0) => 4,
            (0x0, 1) => 5,
            (0x4, 1) => 6,
            _ => return None,
        };
        return next(format!("swrc_velem(c, {rd}, {rn}, {rmi}, {idx}, {op}, {size}, {}, 0);", q as u32));
    }
    // DUP (element) to a scalar register: mov s0, v1.s[2].
    if w & 0xFFE0_FC00 == 0x5E00_0400 {
        let imm5 = f(w, 16, 5);
        if imm5 & 0xf == 0 {
            return None;
        }
        let size = imm5.trailing_zeros();
        let idx = imm5 >> (size + 1);
        return next(format!("swrc_vset2(c, {rd}, swrc_vget(c, {rn}, {size}, {idx}), 0);"));
    }
    // FADDP (scalar): add the two lanes of a pair.
    if w & 0xFFBF_FC00 == 0x7E30_D800 {
        return next(if bit(w, 22) {
            format!(
                "{{ double v = swrc_dn2_d(c->q[{rn}].df[0] + c->q[{rn}].df[1], c->q[{rn}].df[0], c->q[{rn}].df[1]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].df[0] = v; }}"
            )
        } else {
            format!(
                "{{ float v = swrc_dn2_s(c->q[{rn}].f[0] + c->q[{rn}].f[1], c->q[{rn}].f[0], c->q[{rn}].f[1]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].f[0] = v; }}"
            )
        });
    }
    // FMAXP/FMINP/FMAXNMP/FMINNMP (scalar): the larger (smaller) lane of a pair.
    if matches!(w & 0xFF3F_FC00, 0x7E30_F800 | 0x7E30_C800) {
        let op = match (bit(w, 23), f(w, 12, 5) == 0xF) {
            (false, true) => "fmax",
            (true, true) => "fmin",
            (false, false) => "fmaxnm",
            (true, false) => "fminnm",
        };
        return next(if bit(w, 22) {
            format!("{{ double v = swrc_{op}_d(c->q[{rn}].df[0], c->q[{rn}].df[1]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].df[0] = v; }}")
        } else {
            format!("{{ float v = swrc_{op}_s(c->q[{rn}].f[0], c->q[{rn}].f[1]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].f[0] = v; }}")
        });
    }
    // SRSHR/URSHR (scalar): d0 = d1 >> #n, rounded.
    if w & 0xDFC0_FC00 == 0x5F40_2400 {
        let n = 128 - f(w, 16, 7);
        let x = format!("c->q[{rn}].d[0]");
        let shifted = match (bit(w, 29), n) {
            (false, _) => format!("(uint64_t)((int64_t){x} >> {})", n.min(63)),
            (true, 64) => "0".to_string(),
            (true, _) => format!("({x} >> {n})"),
        };
        return next(format!("swrc_vset2(c, {rd}, {shifted} + (({x} >> {}) & 1), 0);", n - 1));
    }
    // ADDP (scalar): d0 = v1.d[0] + v1.d[1].
    if w & 0xFFFF_FC00 == 0x5EF1_B800 {
        return next(format!("swrc_vset2(c, {rd}, c->q[{rn}].d[0] + c->q[{rn}].d[1], 0);"));
    }
    // FABD (scalar).
    if w & 0xFFA0_FC00 == 0x7EA0_D400 {
        return next(if bit(w, 22) {
            format!("{{ double v = fabs(c->q[{rn}].df[0] - c->q[{rm}].df[0]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].df[0] = v; }}")
        } else {
            format!("{{ float v = fabsf(c->q[{rn}].f[0] - c->q[{rm}].f[0]); swrc_vset2(c, {rd}, 0, 0); c->q[{rd}].f[0] = v; }}")
        });
    }
    // FCMEQ / FCMGE / FCMGT / FACGE / FACGT (scalar, register): all ones
    // when true (NaN compares false).
    if w & 0xDF20_F400 == 0x5E20_E400 {
        let (u, hi, ac) = (bit(w, 29), bit(w, 23), bit(w, 11));
        let op = match (u, hi, ac) {
            (false, false, false) => "==",
            (true, false, _) => ">=",
            (true, true, _) => ">",
            _ => return None,
        };
        let (x, y, ones) = if bit(w, 22) {
            (format!("c->q[{rn}].df[0]"), format!("c->q[{rm}].df[0]"), "~0ull")
        } else {
            (format!("c->q[{rn}].f[0]"), format!("c->q[{rm}].f[0]"), "0xffffffffull")
        };
        let (x, y) = if ac {
            let abs = if bit(w, 22) { "fabs" } else { "fabsf" };
            (format!("{abs}({x})"), format!("{abs}({y})"))
        } else {
            (x, y)
        };
        return next(format!("{{ uint64_t v = ({x} {op} {y}) ? {ones} : 0; swrc_vset2(c, {rd}, v, 0); }}"));
    }
    // Scalar integer three-same on lane 0: saturating add/sub/shift/doubling
    // multiply-high, and the 64-bit-only add/sub, shifts and compares.
    if w & 0xDF20_0400 == 0x5E20_0400 {
        let (u, size) = (f(w, 29, 1), f(w, 22, 2));
        if f(w, 11, 5) == 0x1F && u == 0 {
            let sz = size & 1;
            let op = if size >> 1 == 0 { "frecps" } else { "frsqrts" };
            let suffix = if sz == 0 { "s" } else { "d" };
            let e = format!("swrc_{op}_{suffix}({}, {})", fr(sz, rn), fr(sz, rm));
            return next(fset(sz, rd, &e));
        }
        let d = size == 3;
        let id = match (f(w, 11, 5), u) {
            (0x01, u) => 26 + u,                           // SQADD / UQADD
            (0x05, u) => 28 + u,                           // SQSUB / UQSUB
            (0x09, u) => 20 + u,                           // SQSHL / UQSHL
            (0x0B, u) => 24 + u,                           // SQRSHL / UQRSHL
            (0x08, u) if d => 18 + u,                      // SSHL / USHL
            (0x0A, u) if d => 22 + u,                      // SRSHL / URSHL
            (0x10, u) if d => u,                           // ADD / SUB
            (0x06, u) if d => 5 + u,                       // CMGT / CMHI
            (0x07, u) if d => 7 + u,                       // CMGE / CMHS
            (0x11, 0) if d => 4,                           // CMTST
            (0x11, 1) if d => 3,                           // CMEQ
            (0x16, u) if size == 1 || size == 2 => 38 + u, // SQDMULH / SQRDMULH
            _ => return None,
        };
        return next(format!("swrc_vint3(c, {rd}, {rn}, {rm}, {}, {size}, 0);", id + 64));
    }
    // Scalar floating-point two-register misc (conversions, estimates, compares with zero).
    if w & 0xDF3E_0C00 == 0x5E20_0800 {
        let (opcode, u, size) = (f(w, 12, 5), f(w, 29, 1), f(w, 22, 2));
        // Integer forms on lane 0: saturating narrows, SQABS/SQNEG, and the
        // 64-bit-only ABS/NEG and compares against zero.
        let narrow = match (opcode, u) {
            (0x14, 0) => Some(9),  // SQXTN
            (0x14, 1) => Some(10), // UQXTN
            (0x12, 1) => Some(13), // SQXTUN
            _ => None,
        };
        if let Some(id) = narrow {
            if size == 3 {
                return None;
            }
            return next(format!("swrc_vshift(c, {rd}, {rn}, {}, {size}, 0, 0);", id + 32));
        }
        let misc = match (opcode, u) {
            (0x07, 0) => Some(9),              // SQABS
            (0x07, 1) => Some(10),             // SQNEG
            (0x09, 0) if size == 3 => Some(0), // CMEQ #0
            (0x08, 1) if size == 3 => Some(1), // CMGE #0
            (0x08, 0) if size == 3 => Some(2), // CMGT #0
            (0x09, 1) if size == 3 => Some(3), // CMLE #0
            (0x0A, 0) if size == 3 => Some(4), // CMLT #0
            (0x0B, 1) if size == 3 => Some(6), // NEG
            (0x0B, 0) if size == 3 => Some(7), // ABS
            _ => None,
        };
        if let Some(id) = misc {
            return next(format!("swrc_vmisc(c, {rd}, {rn}, {}, {size}, 0);", id + 32));
        }
        let id = fp_misc_id(opcode, u, f(w, 23, 1))?;
        return next(format!("swrc_vfmisc(c, {rd}, {rn}, {id}, {}, 1);", f(w, 22, 1)));
    }
    // Three-different: widening multiplies SMULL/UMULL, SMLAL/UMLAL, SMLSL/UMLSL,
    // widening add/sub (long and wide), absolute difference (and the "2" forms), PMULL.
    if w & 0x9F20_0C00 == 0x0E20_0000 {
        let size = f(w, 22, 2);
        let u = f(w, 29, 1);
        if f(w, 12, 4) == 0xE && u == 0 {
            if size != 0 && size != 3 {
                return None;
            }
            return next(format!("swrc_pmull(c, {rd}, {rn}, {rm}, {size}, {});", q as u32));
        }
        // ADDHN, SUBHN and the rounding RADDHN, RSUBHN: the high half.
        if let opc @ (0x4 | 0x6) = f(w, 12, 4)
            && size != 3
        {
            return next(format!("swrc_vaddhn(c, {rd}, {rn}, {rm}, {size}, {}, {}, {u});", q as u32, (opc == 0x6) as u32));
        }
        if let opc @ (0x9 | 0xB | 0xD) = f(w, 12, 4)
            && u == 0
            && matches!(size, 1 | 2)
        {
            let op = sqdml_op((opc - 9) >> 1, true)?;
            return next(format!("swrc_vsqdml(c, {rd}, {rn}, {rm}, {op}, {size}, {}, -1, 0);", q as u32));
        }
        let op = match f(w, 12, 4) {
            0xC => 0,
            0x8 => 1,
            0xA => 2,
            0x0 => 3,
            0x2 => 4,
            0x1 => 5,
            0x3 => 6,
            0x7 => 7,
            0x5 => 8,
            _ => return None,
        };
        if size == 3 {
            return None;
        }
        let sign = (u == 0) as u32;
        return next(format!("swrc_vlong(c, {rd}, {rn}, {rm}, {op}, {size}, {}, {sign}, -1);", q as u32));
    }
    // SQDMLAL, SQDMLSL, SQDMULL, scalar.
    if w & 0xFF20_0C00 == 0x5E20_0000
        && let opc @ (0x9 | 0xB | 0xD) = f(w, 12, 4)
        && let size @ (1 | 2) = f(w, 22, 2)
    {
        let op = sqdml_op((opc - 9) >> 1, true)?;
        return next(format!("swrc_vsqdml(c, {rd}, {rn}, {rm}, {op}, {size}, 0, -1, 1);"));
    }
    // Copy group (DUP/INS/UMOV/SMOV).
    if w & 0x9FE0_8400 == 0x0E00_0400 {
        let imm5 = f(w, 16, 5);
        if imm5 & 0xf == 0 {
            return None;
        }
        let size = imm5.trailing_zeros();
        let idx = imm5 >> (size + 1);
        let imm4 = f(w, 11, 4);
        let op = bit(w, 29);
        let ebits = 8u32 << size;
        let mul = match size {
            0 => 0x0101_0101_0101_0101u64,
            1 => 0x0001_0001_0001_0001,
            2 => 0x0000_0001_0000_0001,
            _ => 1,
        };
        if op {
            if !q {
                return None;
            }
            let si = imm4 >> size;
            return next(format!("swrc_vins(c, {rd}, {size}, {idx}, swrc_vget(c, {rn}, {size}, {si}));"));
        }
        return match imm4 {
            0 => next(format!(
                "{{ uint64_t e = swrc_vget(c, {rn}, {size}, {idx}) * 0x{mul:x}ull; swrc_vset2(c, {rd}, e, {}); }}",
                if q { "e" } else { "0" }
            )),
            1 => next(format!(
                "{{ uint64_t e = (uint64_t)(uint{ebits}_t){} * 0x{mul:x}ull; swrc_vset2(c, {rd}, e, {}); }}",
                x(rn),
                if q { "e" } else { "0" }
            )),
            3 if q => next(format!("swrc_vins(c, {rd}, {size}, {idx}, {});", x(rn))),
            5 if size < 3 && (q || size < 2) => {
                let e = format!("(uint64_t)(int64_t)(int{ebits}_t)swrc_vget(c, {rn}, {size}, {idx})");
                next(set(q, rd, false, &e))
            }
            7 if (q && size == 3) || (!q && size < 3) => next(set(q, rd, false, &format!("swrc_vget(c, {rn}, {size}, {idx})"))),
            _ => None,
        };
    }
    // Fixed-point conversions (SCVTF/UCVTF/FCVTZS/FCVTZU #fbits), vector and scalar,
    // single and double precision.
    if (w & 0x9F80_0400 == 0x0F00_0400 || w & 0xDF80_0400 == 0x5F00_0400) && f(w, 19, 4) != 0 && matches!(f(w, 11, 5), 0x1C | 0x1F) {
        let scalar = bit(w, 28);
        let immh = f(w, 19, 4);
        let immhb = f(w, 16, 7);
        let size = 31 - immh.leading_zeros();
        if size < 2 || (size == 3 && !q && !scalar) {
            return None;
        }
        let sz = size - 2;
        let fbits = 2 * (8 << size) - immhb;
        let op = if f(w, 11, 5) == 0x1C { 0 } else { 2 } + f(w, 29, 1);
        let lanes = if scalar {
            1
        } else if sz == 1 || !q {
            2
        } else {
            4
        };
        return next(format!("swrc_vfixcvt(c, {rd}, {rn}, {op}, {sz}, {lanes}, {fbits});"));
    }
    // Scalar shift by immediate on a 64-bit lane: SSHR/USHR, SHL, SLI/SRI,
    // SSRA/USRA (d registers).
    if w & 0xDF80_0400 == 0x5F00_0400 && f(w, 22, 1) == 1 {
        let u = f(w, 29, 1);
        let immhb = f(w, 16, 7);
        let (id, shift) = match (f(w, 11, 5), u) {
            (0x00, 0) => (0, 128 - immhb),
            (0x00, 1) => (1, 128 - immhb),
            (0x0A, 0) => (2, immhb - 64),
            (0x08, 1) => (22, 128 - immhb),
            (0x0A, 1) => (23, immhb - 64),
            (0x02, 0) => (6, 128 - immhb),
            (0x02, 1) => (7, 128 - immhb),
            _ => return None,
        };
        return next(format!("swrc_vshift(c, {rd}, {rn}, {id}, 3, {shift}, 0);"));
    }
    // Shift by immediate (immh != 0): SSHR/USHR, SHL, SHRN, SSHLL/USHLL, SSRA/USRA.
    if w & 0x9F80_0400 == 0x0F00_0400 && f(w, 19, 4) != 0 {
        let u = f(w, 29, 1);
        let immh = f(w, 19, 4);
        let immhb = f(w, 16, 7);
        let size = 31 - immh.leading_zeros(); // 0:8 1:16 2:32 3:64-bit elements
        let esize = 8u32 << size;
        if size == 3 && !q {
            return None;
        }
        let (id, shift) = match (f(w, 11, 5), u) {
            (0x00, 0) => (0, 2 * esize - immhb),
            (0x00, 1) => (1, 2 * esize - immhb),
            (0x0A, 0) => (2, immhb - esize),
            (0x08, 1) => (22, 2 * esize - immhb),
            (0x0A, 1) => (23, immhb - esize),
            (0x10, 0) if size < 3 => (3, 2 * esize - immhb),
            (0x11, 0) if size < 3 => (8, 2 * esize - immhb),
            (0x12, 0) if size < 3 => (9, 2 * esize - immhb),
            (0x12, 1) if size < 3 => (10, 2 * esize - immhb),
            (0x13, 0) if size < 3 => (11, 2 * esize - immhb),
            (0x13, 1) if size < 3 => (12, 2 * esize - immhb),
            (0x10, 1) if size < 3 => (13, 2 * esize - immhb),
            (0x11, 1) if size < 3 => (14, 2 * esize - immhb),
            (0x04, 0) => (15, 2 * esize - immhb),
            (0x04, 1) => (16, 2 * esize - immhb),
            (0x06, 0) => (17, 2 * esize - immhb),
            (0x06, 1) => (18, 2 * esize - immhb),
            (0x0E, 0) => (19, immhb - esize),
            (0x0E, 1) => (20, immhb - esize),
            (0x0C, 1) => (21, immhb - esize),
            (0x14, 0) if size < 3 => (4, immhb - esize),
            (0x14, 1) if size < 3 => (5, immhb - esize),
            (0x02, 0) => (6, 2 * esize - immhb),
            (0x02, 1) => (7, 2 * esize - immhb),
            _ => return None,
        };
        return next(format!("swrc_vshift(c, {rd}, {rn}, {id}, {size}, {shift}, {});", q as u32));
    }
    // Scalar shift by immediate: the narrowing saturating forms and the
    // rounding / saturating shifts, on lane 0.
    if w & 0xDF80_0400 == 0x5F00_0400 && f(w, 19, 4) != 0 {
        let u = f(w, 29, 1);
        let immh = f(w, 19, 4);
        let immhb = f(w, 16, 7);
        let size = 31 - immh.leading_zeros();
        let esize = 8u32 << size;
        let narrow = |id: u32| if size < 3 { Some((id, 2 * esize - immhb)) } else { None };
        let found = match (f(w, 11, 5), u) {
            (0x12, 0) => narrow(9),
            (0x12, 1) => narrow(10),
            (0x13, 0) => narrow(11),
            (0x13, 1) => narrow(12),
            (0x10, 1) => narrow(13),
            (0x11, 1) => narrow(14),
            (0x04, 0) if size == 3 => Some((15, 2 * esize - immhb)),
            (0x04, 1) if size == 3 => Some((16, 2 * esize - immhb)),
            (0x0E, 0) => Some((19, immhb - esize)),
            (0x0E, 1) => Some((20, immhb - esize)),
            _ => None,
        };
        if let Some((id, shift)) = found {
            return next(format!("swrc_vshift(c, {rd}, {rn}, {}, {size}, {shift}, 0);", id + 32));
        }
    }
    // TBL/TBX: byte lookup in a table of 1-4 consecutive registers.
    if w & 0xBFE0_8C00 == 0x0E00_0000 {
        let regs = f(w, 13, 2) + 1;
        let tbx = bit(w, 12);
        let bytes = if q { 16 } else { 8 };
        let miss = if tbx { "d.b[i]" } else { "0" };
        let mut s = String::from("{ uint8_t t[64]; SwrcVReg idx, d; int i;");
        for r in 0..regs {
            s += &format!(" for (i = 0; i < 16; i++) t[{} + i] = c->q[{}].b[i];", 16 * r, (rn + r) % 32);
        }
        s += &format!(
            " idx = c->q[{rm}]; d = c->q[{rd}]; for (i = 0; i < {bytes}; i++) d.b[i] = idx.b[i] < {} ? t[idx.b[i]] : {miss};",
            16 * regs
        );
        if !q {
            s += " d.d[1] = 0;";
        }
        return next(s + &format!(" c->q[{rd}] = d; }}"));
    }
    // XTN/XTN2: narrow each element to half width (into the low or high half).
    if w & 0xBF3F_FC00 == 0x0E21_2800 {
        let size = f(w, 22, 2);
        if size == 3 {
            return None;
        }
        let ebits = 8u32 << size;
        let mask = (1u64 << ebits) - 1;
        let narrow = format!(
            "uint64_t r = 0; for (int i = 0; i < {}; i++) r |= (swrc_vget(c, {rn}, {}, i) & 0x{mask:x}ull) << (i * {ebits});",
            64 / ebits,
            size + 1
        );
        let set = if q {
            format!("c->q[{rd}].d[1] = r;")
        } else {
            format!("swrc_vset2(c, {rd}, r, 0);")
        };
        return next(format!("{{ {narrow} {set} }}"));
    }
    // Permute: UZP1/TRN1/ZIP1/UZP2/TRN2/ZIP2.
    if w & 0xBF20_8C00 == 0x0E00_0800 {
        let size = f(w, 22, 2);
        let op = f(w, 12, 3);
        if op == 0 || op == 4 || (size == 3 && !q) {
            return None;
        }
        return next(format!("swrc_vperm(c, {rd}, {rn}, {rm}, {op}, {size}, {});", q as u32));
    }
    // EXT: bytes imm4.. of the concatenation Vn:Vm (Vn in the low bytes).
    if w & 0xBFE0_8400 == 0x2E00_0000 {
        let imm4 = f(w, 11, 4);
        if !q && imm4 >= 8 {
            return None;
        }
        return next(format!("swrc_vext(c, {rd}, {rn}, {rm}, {imm4}, {});", q as u32));
    }
    // Across lanes: integer reductions and floating-point min/max reductions.
    if w & 0x9F3E_0C00 == 0x0E30_0800 {
        let u = f(w, 29, 1);
        let size = f(w, 22, 2);
        if size == 3 || (size == 2 && !q) {
            return None;
        }
        let id = match (f(w, 12, 5), u) {
            (0x1B, 0) => 0,
            (0x0A, 0) => 1,
            (0x0A, 1) => 2,
            (0x1A, 0) => 3,
            (0x1A, 1) => 4,
            (0x03, 0) => 5,
            (0x03, 1) => 6,
            (0x0C, 1) if q && size == 0 => 7,  // FMAXNMV
            (0x0C, 1) if q && size == 2 => 8,  // FMINNMV
            (0x0F, 1) if q && size == 0 => 9,  // FMAXV
            (0x0F, 1) if q && size == 2 => 10, // FMINV
            _ => return None,
        };
        return next(format!("swrc_vacross(c, {rd}, {rn}, {id}, {size}, {});", q as u32));
    }
    // Two-register misc: compares against zero, NOT, NEG, ABS, CNT.
    if w & 0x9F3E_0C00 == 0x0E20_0800 {
        let u = f(w, 29, 1);
        let size = f(w, 22, 2);
        // FABS / FNEG (vector): clear / flip each lane's sign bit.
        if f(w, 12, 5) == 0x0F && size >> 1 == 1 {
            if size & 1 == 1 && !q {
                return None;
            }
            let sign: u64 = if size & 1 == 1 { 0x8000_0000_0000_0000 } else { 0x8000_0000_8000_0000 };
            let op = |half: u32| {
                if u == 1 {
                    format!("c->q[{rn}].d[{half}] ^ 0x{sign:x}ull")
                } else {
                    format!("c->q[{rn}].d[{half}] & ~0x{sign:x}ull")
                }
            };
            let hi = if q { op(1) } else { "0".into() };
            return next(format!("swrc_vset2(c, {rd}, {}, {hi});", op(0)));
        }
        let qn = q as u32;
        match (f(w, 12, 5), u) {
            // FCVTL/FCVTL2 (half->single, single->double), FCVTN/FCVTN2 (the reverse).
            (0x17, 0) if size < 2 => return next(format!("swrc_vfcvtl(c, {rd}, {rn}, {size}, {qn});")),
            (0x16, 0) if size < 2 => return next(format!("swrc_vfcvtn(c, {rd}, {rn}, {size}, {qn});")),
            // SHLL/SHLL2: widen and shift left by the element size.
            (0x13, 1) if size < 3 => {
                return next(format!("swrc_vshift(c, {rd}, {rn}, 5, {size}, {}, {qn});", 8 << size));
            }
            // SQXTN/UQXTN/SQXTUN{2}: saturating narrows (narrowing shifts by 0).
            (0x14, 0) if size < 3 => return next(format!("swrc_vshift(c, {rd}, {rn}, 9, {size}, 0, {qn});")),
            (0x14, 1) if size < 3 => return next(format!("swrc_vshift(c, {rd}, {rn}, 10, {size}, 0, {qn});")),
            (0x12, 1) if size < 3 => return next(format!("swrc_vshift(c, {rd}, {rn}, 13, {size}, 0, {qn});")),
            // Pairwise add-long, optionally accumulating into the destination.
            (0x02, u) if size < 3 => return next(format!("swrc_vmisc(c, {rd}, {rn}, {}, {size}, {qn});", 11 + u)),
            (0x06, u) if size < 3 => return next(format!("swrc_vmisc(c, {rd}, {rn}, {}, {size}, {qn});", 13 + u)),
            _ => {}
        }
        if let Some(id) = fp_misc_id(f(w, 12, 5), u, f(w, 23, 1)) {
            let sz = f(w, 22, 1);
            if sz == 1 && !q {
                return None;
            }
            let lanes = if sz == 1 {
                2
            } else if q {
                4
            } else {
                2
            };
            return next(format!("swrc_vfmisc(c, {rd}, {rn}, {id}, {sz}, {lanes});"));
        }
        // REV64 / REV32 / REV16
        let cont = match (f(w, 12, 5), u) {
            (0x00, 0) => Some(3),
            (0x00, 1) => Some(2),
            (0x01, 0) => Some(1),
            _ => None,
        };
        if let Some(cont) = cont {
            if size >= cont {
                return None;
            }
            return next(format!("swrc_vrev(c, {rd}, {rn}, {size}, {cont}, {});", q as u32));
        }
        // RBIT (vector): each byte's bits reversed.
        if (f(w, 12, 5), u, size) == (0x05, 1, 1) {
            let n = if q { 16 } else { 8 };
            return next(format!(
                "{{ SwrcVReg r; memset(&r, 0, sizeof r); for (int i = 0; i < {n}; i++) {{ uint8_t a = c->q[{rn}].b[i], v = 0; for (int k = 0; k < 8; k++) v |= ((a >> k) & 1) << (7 - k); r.b[i] = v; }} c->q[{rd}] = r; }}"
            ));
        }
        let id = match (f(w, 12, 5), u) {
            (0x09, 0) => 0,              // CMEQ #0
            (0x08, 1) => 1,              // CMGE #0
            (0x08, 0) => 2,              // CMGT #0
            (0x09, 1) => 3,              // CMLE #0
            (0x0A, 0) => 4,              // CMLT #0
            (0x05, 1) if size == 0 => 5, // NOT
            (0x0B, 1) => 6,              // NEG
            (0x0B, 0) => 7,              // ABS
            (0x05, 0) if size == 0 => 8, // CNT
            (0x07, 0) => 9,              // SQABS
            (0x07, 1) => 10,             // SQNEG
            (0x04, 0) if size < 3 => 15, // CLS
            (0x04, 1) if size < 3 => 16, // CLZ
            _ => return None,
        };
        if size == 3 && !q {
            return None;
        }
        return next(format!("swrc_vmisc(c, {rd}, {rn}, {id}, {size}, {});", q as u32));
    }
    // Three-same: logical ops and a common integer/float subset.
    if w & 0x9F20_0400 == 0x0E20_0400 {
        let u = f(w, 29, 1);
        let size = f(w, 22, 2);
        let opcode = f(w, 11, 5);
        if opcode == 0b00011 {
            return next(format!("swrc_vlogic(c, {rd}, {rn}, {rm}, {}, {});", (u << 2) | size, q as u32));
        }
        let qn = q as u32;
        let int_op = |id: u32| {
            if size == 3 && !q {
                return None;
            }
            next(format!("swrc_vint3(c, {rd}, {rn}, {rm}, {id}, {size}, {qn});"))
        };
        match (opcode, u) {
            (0x10, 0) => return int_op(0),
            (0x10, 1) => return int_op(1),
            (0x13, 0) if size < 3 => return int_op(2),
            (0x11, 1) => return int_op(3),
            (0x11, 0) => return int_op(4),
            (0x06, 0) => return int_op(5),
            (0x06, 1) => return int_op(6),
            (0x07, 0) => return int_op(7),
            (0x07, 1) => return int_op(8),
            (0x0C, 0) if size < 3 => return int_op(14),
            (0x0C, 1) if size < 3 => return int_op(15),
            (0x0D, 0) if size < 3 => return int_op(16),
            (0x0D, 1) if size < 3 => return int_op(17),
            (0x14, 0) if size < 3 => return int_op(9),
            (0x14, 1) if size < 3 => return int_op(10),
            (0x15, 0) if size < 3 => return int_op(11),
            (0x15, 1) if size < 3 => return int_op(12),
            (0x17, 0) => return int_op(13),
            (0x08, 0) => return int_op(18),
            (0x08, 1) => return int_op(19),
            (0x09, u) => return int_op(20 + u),
            (0x0A, u) => return int_op(22 + u),
            (0x0B, u) => return int_op(24 + u),
            (0x01, u) => return int_op(26 + u),
            (0x05, u) => return int_op(28 + u),
            (0x00, u) if size < 3 => return int_op(30 + u),
            (0x02, u) if size < 3 => return int_op(32 + u),
            (0x04, u) if size < 3 => return int_op(34 + u),
            (0x0E, u) if size < 3 => return int_op(36 + u),
            (0x0F, u) if size < 3 => return int_op(42 + u),
            (0x12, u) if size < 3 => return int_op(40 + u),
            (0x16, u) if size == 1 || size == 2 => return int_op(38 + u),
            _ => {}
        }
        if opcode >= 0x18 {
            let sz = size & 1;
            let a = size >> 1;
            if sz == 1 && !q {
                return None;
            }
            let id = match (opcode, u, a) {
                (0x1A, 0, 0) => 0,
                (0x1A, 0, 1) => 1,
                (0x1B, 1, 0) => 2,
                // FMULX, as FMUL (it differs only for 0 x infinity: 2, not
                // NaN), as by element. Metroid Prime Remastered's
                // CVectorField::ComputeFieldVector (0x82ab4fc).
                (0x1B, 0, 0) => 2,
                (0x1F, 1, 0) => 3,
                (0x19, 0, 0) => 4,
                (0x19, 0, 1) => 5,
                (0x1E, 0, 0) => 6,
                (0x1E, 0, 1) => 7,
                (0x1C, 0, 0) => 8,
                (0x1C, 1, 0) => 9,
                (0x1C, 1, 1) => 10,
                (0x1A, 1, 0) => 11,
                (0x1F, 0, 0) => 12,
                (0x1F, 0, 1) => 13,
                (0x1A, 1, 1) => 14,
                (0x1E, 1, 1) => 15,
                (0x1E, 1, 0) => 16,
                (0x1D, 1, 0) => 17,
                (0x1D, 1, 1) => 18,
                (0x18, 0, 0) => 19,
                (0x18, 0, 1) => 20,
                _ => return None,
            };
            return next(format!("swrc_vfp3(c, {rd}, {rn}, {rm}, {id}, {sz}, {qn});"));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_masks() {
        // and w0, w0, #0xff
        assert_eq!(decode_bit_masks(0, 7, 0, true, 32).unwrap().0, 0xff);
        // lsl x0, x0, #3 == ubfm x0, x0, #61, #60
        let (wm, tm) = decode_bit_masks(1, 60, 61, false, 64).unwrap();
        assert_eq!(wm, !7u64);
        assert_eq!(tm, u64::MAX);
        // 0x5555555555555555
        assert_eq!(decode_bit_masks(0, 0b111100, 0, true, 64).unwrap().0, 0x5555_5555_5555_5555);
        assert!(decode_bit_masks(0, 0b111111, 0, true, 64).is_none());
    }

    #[test]
    fn vfp_imm_values() {
        assert_eq!(f32::from_bits(vfp_imm(0, 0x70) as u32), 1.0);
        assert_eq!(f64::from_bits(vfp_imm(1, 0x00)), 2.0);
        assert_eq!(f64::from_bits(vfp_imm(1, 0xf0)), -1.0);
        assert_eq!(f32::from_bits(vfp_imm(0, 0x60) as u32), 0.5);
    }

    #[test]
    fn control_flow() {
        assert_eq!(lift(0xD65F03C0, 0x1000).flow, Flow::Return);
        assert_eq!(lift(0x94000002, 0x1000).flow, Flow::Call(0x1008));
        assert_eq!(lift(0x17FFFFFF, 0x1000).flow, Flow::Branch(0xffc));
        assert!(matches!(lift(0x54000041, 0x1000).flow, Flow::CondBranch { target: 0x1008, .. }));
        assert!(matches!(lift(0xD63F0100, 0).flow, Flow::IndirectCall(_)));
        assert!(lift(0xD503201F, 0).unimpl.is_none());
        // udf #0 is a deliberate trap, not a coverage gap.
        let udf = lift(0x0000_0000, 0);
        assert!(udf.unimpl.is_none() && udf.flow == Flow::Stop);
        assert!(lift(0x0200_0000, 0).unimpl.is_some());
        // ret x16 is an indirect jump, not a return.
        assert!(matches!(lift(0xD65F_0200, 0).flow, Flow::IndirectJump(_)));
    }

    #[test]
    fn simple_ops() {
        assert_eq!(lift(0x910003FD, 0).code, "c->x[29] = c->x[31] + 0x0ull;");
        assert_eq!(lift(0xAA0103E0, 0).code, "c->x[0] = (uint64_t)0 | c->x[1];");
        assert_eq!(lift(0xD2800540, 0).code, "c->x[0] = 0x2aull;");
        assert_eq!(lift(0x90000000, 0x12345).code, "c->x[0] = 0x12000ull;");
    }

    #[test]
    fn rbit_and_scalar_fp_compares() {
        // Groove Coaster Future Performers: rbit v25.16b, v25.16b; fcmgt d1, d2, d1.
        assert!(lift(0x6e60_5b39, 0).code.contains("i < 16; i++) { uint8_t a = c->q[25].b[i]"));
        assert_eq!(
            lift(0x7ee1_e441, 0).code,
            "{ uint64_t v = (c->q[2].df[0] > c->q[1].df[0]) ? ~0ull : 0; swrc_vset2(c, 1, v, 0); }"
        );
        // fcmeq s0, s1, s2; facge d0, d1, d2
        assert!(lift(0x5e22_e420, 0).code.contains("c->q[1].f[0] == c->q[2].f[0]"));
        assert!(lift(0x7e62_ec20, 0).code.contains("fabs(c->q[1].df[0]) >= fabs(c->q[2].df[0])"));
    }

    #[test]
    fn vector_fmulx_is_fmul() {
        // Metroid Prime Remastered 0x82ab4fc: fmulx v6.4s, v6.4s, v5.4s.
        assert_eq!(lift(0x4e25_dcc6, 0).code, "swrc_vfp3(c, 6, 6, 5, 2, 0, 1);");
    }

    #[test]
    fn reciprocal_step_forms() {
        let forms = [
            (0x5E22_FC20, "swrc_set_s(c, 0, swrc_frecps_s(c->q[1].f[0], c->q[2].f[0]));"),
            (0x5E62_FC20, "swrc_set_d(c, 0, swrc_frecps_d(c->q[1].df[0], c->q[2].df[0]));"),
            (0x5EA2_FC20, "swrc_set_s(c, 0, swrc_frsqrts_s(c->q[1].f[0], c->q[2].f[0]));"),
            (0x5EE4_FE10, "swrc_set_d(c, 16, swrc_frsqrts_d(c->q[16].df[0], c->q[4].df[0]));"),
            (0x0E22_FC20, "swrc_vfp3(c, 0, 1, 2, 12, 0, 0);"),
            (0x4E22_FC20, "swrc_vfp3(c, 0, 1, 2, 12, 0, 1);"),
            (0x4E62_FC20, "swrc_vfp3(c, 0, 1, 2, 12, 1, 1);"),
            (0x0EA2_FC20, "swrc_vfp3(c, 0, 1, 2, 13, 0, 0);"),
            (0x4EA2_FC20, "swrc_vfp3(c, 0, 1, 2, 13, 0, 1);"),
            (0x4EE2_FC20, "swrc_vfp3(c, 0, 1, 2, 13, 1, 1);"),
        ];
        for (word, code) in forms {
            let lifted = lift(word, 0);
            assert_eq!(lifted.code, code, "word {word:#010x}");
            assert!(lifted.unimpl.is_none(), "word {word:#010x}");
        }

        // FP16 scalar (H) and vector (4H/8H) encodings remain unsupported.
        for word in [0x5E42_3C20, 0x0E42_3C20, 0x4E42_3C20, 0x5EC2_3C20, 0x0EC2_3C20, 0x4EC2_3C20] {
            assert!(lift(word, 0).unimpl.is_some(), "word {word:#010x}");
        }
    }

    #[test]
    fn extension_forms_are_lifted() {
        // CRC32, single-structure LDn/STn, crypto and the misc SIMD forms
        // (encodings from the devkitA64 assembler).
        let words: &[(u32, &str)] = &[
            (0x1AC9_4108, "crc32b w8, w8, w9"),
            (0x1AC9_4508, "crc32h w8, w8, w9"),
            (0x1AC9_4908, "crc32w w8, w8, w9"),
            (0x9AC9_4D08, "crc32x w8, w8, x9"),
            (0x1AC9_5108, "crc32cb w8, w8, w9"),
            (0x1AC9_5508, "crc32ch w8, w8, w9"),
            (0x1AC9_5908, "crc32cw w8, w8, w9"),
            (0x9ACC_5D08, "crc32cx w8, w8, x12"),
            (0x0DFF_403E, "ld2 {v30.h-v31.h}[0], [x1], #4"),
            (0x4DFF_9156, "ld2 {v22.s-v23.s}[3], [x10], #8"),
            (0x0DFF_603C, "ld4 {v28.h-v31.h}[0], [x1], #8"),
            (0x0DEE_A020, "ld4 {v0.s-v3.s}[0], [x1], x14"),
            (0x0DBF_405C, "st2 {v28.h-v29.h}[0], [x2], #4"),
            (0x0DBF_605C, "st4 {v28.h-v31.h}[0], [x2], #8"),
            (0x0D40_3420, "ld3 {v0.b-v2.b}[5], [x1]"),
            (0x4D9F_A420, "st3 {v0.d-v2.d}[1], [x1], #24"),
            (0x0D40_9020, "ld1 {v0.s}[1], [x1]"),
            (0x4DFF_C820, "ld2r {v0.4s-v1.4s}, [x1], #8"),
            (0x0D40_E020, "ld3r {v0.8b-v2.8b}, [x1]"),
            (0x4DE3_EC20, "ld4r {v0.2d-v3.2d}, [x1], x3"),
            (0x4E28_4820, "aese v0.16b, v1.16b"),
            (0x4E28_5820, "aesd v0.16b, v1.16b"),
            (0x4E28_6820, "aesmc v0.16b, v1.16b"),
            (0x4E28_7820, "aesimc v0.16b, v1.16b"),
            (0x5E02_0020, "sha1c q0, s1, v2.4s"),
            (0x5E02_1020, "sha1p q0, s1, v2.4s"),
            (0x5E02_2020, "sha1m q0, s1, v2.4s"),
            (0x5E28_0820, "sha1h s0, s1"),
            (0x5E02_3020, "sha1su0 v0.4s, v1.4s, v2.4s"),
            (0x5E28_1820, "sha1su1 v0.4s, v1.4s"),
            (0x5E02_4020, "sha256h q0, q1, v2.4s"),
            (0x5E02_5020, "sha256h2 q0, q1, v2.4s"),
            (0x5E28_2820, "sha256su0 v0.4s, v1.4s"),
            (0x5E02_6020, "sha256su1 v0.4s, v1.4s, v2.4s"),
            (0x0EE2_E020, "pmull v0.1q, v1.1d, v2.1d"),
            (0x4EE2_E020, "pmull2 v0.1q, v1.2d, v2.2d"),
            (0x0E22_E020, "pmull v0.8h, v1.8b, v2.8b"),
            (0x4E22_E020, "pmull2 v0.8h, v1.16b, v2.16b"),
            (0x0E21_7820, "fcvtl v0.4s, v1.4h"),
            (0x4E21_7820, "fcvtl2 v0.4s, v1.8h"),
            (0x0E61_7820, "fcvtl v0.2d, v1.2s"),
            (0x4E61_7820, "fcvtl2 v0.2d, v1.4s"),
            (0x0E21_6820, "fcvtn v0.4h, v1.4s"),
            (0x4E21_6820, "fcvtn2 v0.8h, v1.4s"),
            (0x0E61_6820, "fcvtn v0.2s, v1.2d"),
            (0x4E61_6820, "fcvtn2 v0.4s, v1.2d"),
            (0x4F31_FC00, "fcvtzs v0.4s, v0.4s, #15"),
            (0x6F7D_FC00, "fcvtzu v0.2d, v0.2d, #3"),
            (0x4F31_E400, "scvtf v0.4s, v0.4s, #15"),
            (0x2F3F_E400, "ucvtf v0.2s, v0.2s, #1"),
            (0x5F3C_FC20, "fcvtzs s0, s1, #4"),
            (0x4E21_CBFD, "fcvtas v29.4s, v31.4s"),
            (0x2EA0_4800, "clz v0.2s, v0.2s"),
            (0x6E20_4820, "clz v0.16b, v1.16b"),
            (0x4E60_4820, "cls v0.8h, v1.8h"),
            (0x4E21_A820, "fcvtns v0.4s, v1.4s"),
            (0x4E21_B820, "fcvtms v0.4s, v1.4s"),
            (0x4EA1_A820, "fcvtps v0.4s, v1.4s"),
            (0x6E61_C820, "fcvtau v0.2d, v1.2d"),
            (0x5E21_A820, "fcvtns s0, s1"),
            (0x5F78_E420, "scvtf d0, d1, #8"),
            (0x2E62_1020, "uaddw v0.4s, v1.4s, v2.4h"),
            (0x6E62_1020, "uaddw2 v0.4s, v1.4s, v2.8h"),
            (0x0EA2_1020, "saddw v0.2d, v1.2d, v2.2s"),
            (0x2E22_3020, "usubw v0.8h, v1.8h, v2.8b"),
            (0x4EA2_3020, "ssubw2 v0.2d, v1.2d, v2.4s"),
            (0x2E62_0020, "uaddl v0.4s, v1.4h, v2.4h"),
            (0x4E62_2020, "ssubl2 v0.4s, v1.8h, v2.8h"),
            (0x2E22_7020, "uabdl v0.8h, v1.8b, v2.8b"),
            (0x0E62_5020, "sabal v0.4s, v1.4h, v2.4h"),
            (0x4EA0_7820, "sqabs v0.4s, v1.4s"),
            (0x6E60_7820, "sqneg v0.8h, v1.8h"),
            (0x5EA0_7820, "sqabs s0, s1"),
            (0x7EE0_7820, "sqneg d0, d1"),
            (0x5EE0_B820, "abs d0, d1"),
            (0x7EE0_B820, "neg d0, d1"),
            (0x5EE0_A820, "cmlt d0, d1, #0"),
            (0x2E21_3820, "shll v0.8h, v1.8b, #8"),
            (0x6E61_3820, "shll2 v0.4s, v1.8h, #16"),
            (0x2EA1_3820, "shll v0.2d, v1.2s, #32"),
            (0x0F86_2080, "smlal v0.2d, v4.2s, v6.s[0]"),
            (0x6F76_2880, "umlal2 v0.4s, v4.8h, v6.h[7]"),
            (0x0F7F_6080, "smlsl v0.4s, v4.4h, v15.h[3]"),
            (0x2FBF_6880, "umlsl v0.2d, v4.2s, v31.s[3]"),
            (0x0F56_A080, "smull v0.4s, v4.4h, v6.h[1]"),
            (0x6F86_A880, "umull2 v0.2d, v4.4s, v6.s[2]"),
            (0x5EB1_4E10, "sqshl s16, s16, s17"),
            (0x7EF1_4E10, "uqshl d16, d16, d17"),
            (0x5E63_5C41, "sqrshl h1, h2, h3"),
            (0x5EA1_4A16, "sqxtn s22, d16"),
            (0x7E61_4841, "uqxtn h1, s2"),
            (0x7E21_2841, "sqxtun b1, h2"),
            (0x0E61_4820, "sqxtn v0.4h, v1.4s"),
            (0x4E61_4820, "sqxtn2 v0.8h, v1.4s"),
            (0x2E21_4820, "uqxtn v0.8b, v1.8h"),
            (0x6EA1_2820, "sqxtun2 v0.4s, v1.2d"),
            (0x5EBB_B77C, "sqdmulh s28, s27, s27"),
            (0x7E63_B441, "sqrdmulh h1, h2, h3"),
            (0x5EBE_0FFE, "sqadd s30, s31, s30"),
            (0x7E22_0C20, "uqadd b0, b1, b2"),
            (0x5EE2_2C20, "sqsub d0, d1, d2"),
            (0x7E62_2C20, "uqsub h0, h1, h2"),
            (0x5EE2_8420, "add d0, d1, d2"),
            (0x7EE2_8C20, "cmeq d0, d1, d2"),
            (0x7EE2_4420, "ushl d0, d1, d2"),
            (0x2F0B_5423, "sli v3.8b, v1.8b, #3"),
            (0x6F18_4635, "sri v21.8h, v17.8h, #8"),
            (0x7F43_5420, "sli d0, d1, #3"),
            (0x7F78_4420, "sri d0, d1, #8"),
            (0x4F96_D299, "sqrdmulh v25.4s, v20.4s, v22.s[0]"),
            (0x4FA5_D0C7, "sqrdmulh v7.4s, v6.4s, v5.s[1]"),
            (0x4F80_C042, "sqdmulh v2.4s, v2.4s, v0.s[0]"),
            (0x0F83_C0C3, "sqdmulh v3.2s, v6.2s, v3.s[0]"),
            (0x4E21_88A5, "frintn v5.4s, v5.4s"),
            (0x4E21_8821, "frintn v1.4s, v1.4s"),
            (0x0E21_88C6, "frintn v6.2s, v6.2s"),
            (0x4E61_9800, "frintm v0.2d, v0.2d"),
            (0x4EA1_8820, "frintp v0.4s, v1.4s"),
            (0x4EA1_9820, "frintz v0.4s, v1.4s"),
            (0x6E21_8820, "frinta v0.4s, v1.4s"),
            (0x6E21_9820, "frintx v0.4s, v1.4s"),
            (0x6EA1_9820, "frinti v0.4s, v1.4s"),
            (0x6E30_C821, "fmaxnmv s1, v1.4s"),
            (0x7E30_F800, "fmaxp s0, v0.2s"),
            (0x7EB0_F801, "fminp s1, v0.2s"),
            (0x7E70_C820, "fmaxnmp d0, v1.2d"),
            (0x5F71_2421, "srshr d1, d1, #15"),
            (0x7F40_2420, "urshr d0, d1, #64"),
            (0x6EB0_C820, "fminnmv s0, v1.4s"),
            (0x6E30_F820, "fmaxv s0, v1.4s"),
            (0x6EB0_F820, "fminv s0, v1.4s"),
            (0x4EA0_2800, "saddlp v0.2d, v0.4s"),
            (0x6EA0_2800, "uaddlp v0.2d, v0.4s"),
            (0x4EA0_6800, "sadalp v0.2d, v0.4s"),
            (0x2E20_6A06, "uadalp v6.4h, v16.8b"),
            (0x6E31_EC0B, "facge v11.4s, v0.4s, v17.4s"),
            (0x6EB1_EC0B, "facgt v11.4s, v0.4s, v17.4s"),
            (0x4EA0_C485, "fminnm v5.4s, v4.4s, v0.4s"),
            (0x4E20_C485, "fmaxnm v5.4s, v4.4s, v0.4s"),
        ];
        for (w, asm) in words {
            let l = lift(*w, 0x1000);
            assert!(l.unimpl.is_none(), "{asm} ({w:#010x}) not lifted");
            assert!(!l.code.is_empty(), "{asm}");
        }
    }
}
