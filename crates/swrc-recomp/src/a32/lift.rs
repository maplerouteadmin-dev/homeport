//! Translates one A32 instruction into C operating on `SwrcCpu *c` and guest
//! memory `uint8_t *m`, like `crate::lift` does for AArch64. The register
//! mapping and the helpers are in `runtime/swrc_a32.h`.
//!
//! A conditional instruction is described by `cond`: the code and then the
//! flow happen only when the condition holds; otherwise execution falls
//! through to the next instruction. Computed targets (BX, BLX reg, POP pc,
//! LDR pc, MOV pc, ...) are left in `c->x[15]` by `code`.

use super::decode::{AL, Addr, VReg, VcvtOp, VfpOp, DpOp, ExtendOp, HalfMulOp, MulOp, Offset, Op, Operand, RevOp, Shift, Size, decode, NeonInsn, NeonMem, NeonMemKind, NeonOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Next,
    Branch(u32),
    /// BL: `code` has set LR.
    Call(u32),
    /// BLX reg: target in x[15], LR set.
    IndirectCall,
    /// A computed jump (target in x[15]) that is not a return.
    IndirectJump,
    /// A return to the address in x[15].
    Return,
    Stop,
}

#[derive(Clone, Debug)]
pub struct Lifted {
    pub word: u32,
    pub code: String,
    pub flow: Flow,
    /// Condition code when not always (0-13): code and flow only run when
    /// `swrc_cond(c, cond)` holds.
    pub cond: Option<u8>,
    /// Set when the instruction is not supported; names its class.
    pub unimpl: Option<&'static str>,
}

impl Lifted {
    /// The C condition, if any.
    pub fn cond_expr(&self) -> Option<String> {
        self.cond.map(|k| format!("swrc_cond(c, {k})"))
    }
}

/// Reads a register: r15 is the address of the instruction plus 8.
fn rd(n: u8, pc: u32) -> String {
    if n == 15 { format!("0x{:x}u", pc.wrapping_add(8)) } else { format!("((uint32_t)c->x[{n}])") }
}
fn wr(n: u8, e: &str) -> String {
    format!("c->x[{n}] = (uint32_t)({e});")
}

fn shift_ty(s: Shift) -> u32 {
    match s {
        Shift::Lsl => 0,
        Shift::Lsr => 1,
        Shift::Asr => 2,
        Shift::Ror | Shift::Rrx => 3,
    }
}

/// C for the shifted operand. With `carry`, it also updates the local `cy`
/// (declared by the caller and initialised from c->c).
fn operand(op: &Operand, pc: u32, carry: bool) -> String {
    match *op {
        Operand::Imm { value, rotated } => {
            if carry && rotated {
                format!("(cy = {}, 0x{value:x}u)", value >> 31)
            } else {
                format!("0x{value:x}u")
            }
        }
        Operand::Reg { rm, shift: Shift::Rrx, .. } => {
            if carry {
                format!("swrc_a32_rrx({}, &cy)", rd(rm, pc))
            } else {
                format!("(((uint32_t)c->c << 31) | ({} >> 1))", rd(rm, pc))
            }
        }
        Operand::Reg { rm, shift, amount } => {
            let v = rd(rm, pc);
            if amount == 0 {
                return v;
            }
            if carry {
                format!("swrc_a32_shc({v}, {}, {amount}u, &cy)", shift_ty(shift))
            } else {
                match shift {
                    Shift::Lsl => format!("({v} << {amount})"),
                    Shift::Lsr if amount == 32 => "0u".into(),
                    Shift::Lsr => format!("({v} >> {amount})"),
                    Shift::Asr => format!("(uint32_t)((int32_t){v} >> {})", amount.min(31)),
                    _ => format!("swrc_ror32({v}, {amount})"),
                }
            }
        }
        Operand::RegShiftReg { rm, shift, rs } => {
            // With a register shift, r15 reads pc + 12 (unpredictable; as pc + 8).
            let (v, s) = (rd(rm, pc), rd(rs, pc));
            if carry {
                format!("swrc_a32_shc({v}, {}, {s} & 0xFFu, &cy)", shift_ty(shift))
            } else {
                format!("swrc_a32_sh({v}, {}, {s} & 0xFFu)", shift_ty(shift))
            }
        }
    }
}

fn unimpl(word: u32, pc: u32, class: &'static str) -> Lifted {
    Lifted {
        word,
        code: format!("swrc_unimpl(c, 0x{pc:x}ull, 0x{word:08x}u);"),
        flow: Flow::Stop,
        cond: None,
        unimpl: Some(class),
    }
}

/// Lifts the word at `pc`.
pub fn lift(word: u32, pc: u32) -> Lifted {
    let Some(ins) = decode(word, pc) else {
        return unimpl(word, pc, "undefined");
    };
    let cond = (ins.cond != AL).then_some(ins.cond);
    match lift_op(&ins.op, pc, word) {
        Ok((code, flow)) => Lifted { word, code, flow, cond, unimpl: None },
        // An unsupported conditional instruction stops the program only
        // when its condition holds (and the code after it is still lifted).
        Err(class) => Lifted { cond, ..unimpl(word, pc, class) },
    }
}

/// `lift`, with PC-relative loads of constants (literal pools) turned into
/// the constant itself: `value(address, bytes)` gives the little-endian
/// bytes at a read-only, unrelocated address, or None to keep the load.
/// Loads into pc stay loads (they are computed jumps).
pub fn lift_folding(word: u32, pc: u32, value: &dyn Fn(u32, u32) -> Option<u64>) -> Lifted {
    let l = lift(word, pc);
    if l.unimpl.is_some() {
        return l;
    }
    let Some(i) = decode(word, pc) else { return l };
    let Some((addr, n)) = i.literal(pc) else { return l };
    let Some(v) = value(addr, n) else { return l };
    let k = |v: u32| format!("0x{v:x}u");
    let code = match i.op {
        Op::Mem { load: true, size, signed, rt, .. } if rt < 15 => match (size, signed) {
            (Size::Byte, false) => wr(rt, &k(v as u8 as u32)),
            (Size::Byte, true) => wr(rt, &k(v as u8 as i8 as i32 as u32)),
            (Size::Half, false) => wr(rt, &k(v as u16 as u32)),
            (Size::Half, true) => wr(rt, &k(v as u16 as i16 as i32 as u32)),
            (Size::Word, _) => wr(rt, &k(v as u32)),
            (Size::Double, _) if rt < 14 => format!("{} {}", wr(rt, &k(v as u32)), wr(rt + 1, &k((v >> 32) as u32))),
            _ => return l,
        },
        Op::VMem { load: true, vd, .. } if vd.double => format!("{} = 0x{v:x}ull;", bv(vd)),
        Op::VMem { load: true, vd, .. } => format!("{} = 0x{:x}u;", bv(vd), v as u32),
        _ => return l,
    };
    Lifted { code, ..l }
}

type R = Result<(String, Flow), &'static str>;

fn next(code: String) -> R {
    Ok((code, Flow::Next))
}

/// Flow after writing x[15] from a data-processing result or a load.
fn pc_write(code: String, ret: bool) -> R {
    Ok((code, if ret { Flow::Return } else { Flow::IndirectJump }))
}

fn lift_op(op: &Op, pc: u32, word: u32) -> R {
    match *op {
        Op::Dp { op, s, rd: d, rn, operand: ref o } => dp(op, s, d, rn, o, pc),
        Op::Movw { rd: d, imm } => {
            if d == 15 {
                return Err("movw pc");
            }
            next(wr(d, &format!("0x{imm:x}u")))
        }
        Op::Movt { rd: d, imm } => {
            if d == 15 {
                return Err("movt pc");
            }
            next(wr(d, &format!("({} & 0xFFFFu) | 0x{:x}u", rd(d, pc), (imm as u32) << 16)))
        }
        Op::Mul { op, s, rd: d, rn, rm, ra } => mul(op, s, d, rn, rm, ra, pc),
        Op::HalfMul { op, x, y, rd: d, rn, rm, ra } => half_mul(op, x, y, d, rn, rm, ra, pc),
        Op::Div { signed, rd: d, rn, rm } => {
            let f = if signed { "swrc_sdiv32" } else { "swrc_udiv32" };
            next(wr(d, &format!("{f}({}, {})", rd(rn, pc), rd(rm, pc))))
        }
        Op::Clz { rd: d, rm } => next(wr(d, &format!("swrc_clz32({})", rd(rm, pc)))),
        Op::Crc32 { rd: d, rn, rm, bytes, c } => {
            let poly = if c { "0x82F63B78u" } else { "0xEDB88320u" };
            next(wr(d, &format!("swrc_crc32({}, {}, {bytes}, {poly})", rd(rn, pc), rd(rm, pc))))
        }
        Op::Extend { signed, op, rd: d, rn, rm, rot } => {
            let v = if rot == 0 { rd(rm, pc) } else { format!("swrc_ror32({}, {rot})", rd(rm, pc)) };
            let add = if rn == 15 { None } else { Some(rd(rn, pc)) };
            let e = match op {
                ExtendOp::B => if signed { format!("(uint32_t)(int32_t)(int8_t){v}") } else { format!("({v} & 0xFFu)") },
                ExtendOp::H => if signed { format!("(uint32_t)(int32_t)(int16_t){v}") } else { format!("({v} & 0xFFFFu)") },
                ExtendOp::B16 => return next(wr(d, &format!("swrc_a32_xtb16({v}, {}, {})", signed as u8, add.unwrap_or("0u".into())))),
            };
            next(wr(d, &match add {
                Some(a) => format!("{a} + {e}"),
                None => e,
            }))
        }
        Op::Rev { op, rd: d, rm } => {
            let v = rd(rm, pc);
            next(wr(d, &match op {
                RevOp::Rev => format!("swrc_bswap32({v})"),
                RevOp::Rev16 => format!("swrc_rev16_32({v})"),
                RevOp::Revsh => format!("(uint32_t)(int32_t)(int16_t)(((({v}) & 0xFFu) << 8) | ((({v}) >> 8) & 0xFFu))"),
                RevOp::Rbit => format!("swrc_rbit32({v})"),
            }))
        }
        Op::Bfx { signed, rd: d, rn, lsb, width } => {
            if lsb as u32 + width as u32 > 32 {
                return Err("bfx out of range");
            }
            let v = rd(rn, pc);
            let e = if signed {
                format!("(uint32_t)((int32_t)({v} << {}) >> {})", 32 - lsb as u32 - width as u32, 32 - width as u32)
            } else if width == 32 {
                v
            } else {
                format!("(({v} >> {lsb}) & 0x{:x}u)", (1u64 << width) - 1)
            };
            next(wr(d, &e))
        }
        Op::Bfi { rd: d, rn, lsb, msb } => {
            if msb < lsb {
                return Err("bfi msb < lsb");
            }
            let mask = (((1u64 << (msb - lsb + 1)) - 1) << lsb) as u32;
            let src = if rn == 15 { "0u".to_string() } else { format!("({} << {lsb})", rd(rn, pc)) };
            next(wr(d, &format!("({} & 0x{:x}u) | ({src} & 0x{mask:x}u)", rd(d, pc), !mask)))
        }
        Op::Sat { signed, half, rd: d, sat, rn, shift, amount } => {
            let v = rd(rn, pc);
            if half {
                let f = if signed { "swrc_a32_ssat16" } else { "swrc_a32_usat16" };
                return next(wr(d, &format!("{f}(c, {v}, {sat})")));
            }
            let sh = match (shift, amount) {
                (_, 0) => format!("(int32_t){v}"),
                (Shift::Lsl, a) => format!("(int32_t)({v} << {a})"),
                (_, a) => format!("((int32_t){v} >> {})", a.min(31)),
            };
            let f = if signed { "swrc_a32_ssat" } else { "swrc_a32_usat" };
            next(wr(d, &format!("{f}(c, (int64_t){sh}, {sat})")))
        }
        Op::SatArith { op, rd: d, rn, rm } => next(wr(d, &format!("swrc_a32_qarith(c, {op}, {}, {})", rd(rm, pc), rd(rn, pc)))),
        Op::Pkh { tb, rd: d, rn, rm, amount } => {
            let (n, mm) = (rd(rn, pc), rd(rm, pc));
            let e = if tb {
                format!("({n} & 0xFFFF0000u) | ((uint32_t)((int32_t){mm} >> {}) & 0xFFFFu)", if amount == 0 { 31 } else { amount })
            } else {
                format!("({n} & 0xFFFFu) | (({mm} << {amount}) & 0xFFFF0000u)")
            };
            next(wr(d, &e))
        }
        Op::Sel { rd: d, rn, rm } => next(wr(d, &format!("swrc_a32_sel(c, {}, {})", rd(rn, pc), rd(rm, pc)))),
        Op::Parallel { u, op1, op2, rd: d, rn, rm } => {
            next(wr(d, &format!("swrc_a32_parallel(c, {}, {op1}, {op2}, {}, {})", u as u8, rd(rn, pc), rd(rm, pc))))
        }
        Op::Usad8 { rd: d, rn, rm, ra } => {
            let s = format!("swrc_a32_usad8({}, {})", rd(rn, pc), rd(rm, pc));
            next(wr(d, &if ra == 15 { s } else { format!("{} + {s}", rd(ra, pc)) }))
        }
        Op::Mem { load, size, signed, rt, addr, .. } => mem(load, size, signed, rt, &addr, pc),
        Op::Block { load, rn, regs, up, before, writeback, user } => block(load, rn, regs, up, before, writeback, user, pc),
        Op::B { link: false, target } => Ok((String::new(), Flow::Branch(target))),
        Op::B { link: true, target } => Ok((wr(14, &format!("0x{:x}u", pc.wrapping_add(4))), Flow::Call(target))),
        Op::BlxImm { .. } => Err("blx to thumb"),
        Op::Bx { rm } => pc_write(wr(15, &rd(rm, pc)), rm == 14),
        Op::BlxReg { rm } => Ok((
            format!("{{ uint32_t t = {}; c->x[14] = 0x{:x}u; c->x[15] = t; }}", rd(rm, pc), pc.wrapping_add(4)),
            Flow::IndirectCall,
        )),
        Op::Svc { imm } => next(format!("swrc_svc(c, m, 0x{imm:x}u, 0x{pc:x}ull);")),
        Op::Bkpt { imm } => Ok((format!("swrc_brk(c, 0x{imm:x}u, 0x{pc:x}ull);"), Flow::Stop)),
        Op::Udf { .. } => Ok((format!("swrc_unimpl(c, 0x{pc:x}ull, 0x{word:08x}u);"), Flow::Stop)),
        Op::LoadEx { size, rt, rn, exclusive, acquire } => {
            let a = rd(rn, pc);
            let bits = bits(size);
            if rt == 15 || (size == Size::Double && rt >= 14) {
                return Err("ldrex pc");
            }
            let mut s = if size == Size::Double {
                format!("{{ uint32_t a = {a}; uint64_t v = swrc_ld64(m, a); {} {}", wr(rt, "v"), wr(rt + 1, "v >> 32"))
            } else {
                format!("{{ uint32_t a = {a}; uint64_t v = swrc_ld{bits}(m, a); {}", wr(rt, "v"))
            };
            if exclusive {
                s += " c->excl_addr = a; c->excl_val = v; c->excl_valid = 1;";
            }
            if acquire {
                s += " SWRC_CBARRIER();";
            }
            next(s + " }")
        }
        Op::StoreEx { size, rd: d, rt, rn, exclusive, release } => {
            let a = rd(rn, pc);
            let bits = bits(size);
            let v = if size == Size::Double { format!("((uint64_t){} | ((uint64_t){} << 32))", rd(rt, pc), rd(rt + 1, pc)) } else { rd(rt, pc) };
            let pre = if release { "SWRC_CBARRIER(); " } else { "" };
            if exclusive {
                if d == 15 {
                    return Err("strex pc");
                }
                next(format!("{{ {pre}uint32_t st = swrc_stx{bits}(c, m, {a}, {v}); {} }}", wr(d, "st")))
            } else {
                next(format!("{{ {pre}swrc_st{bits}(m, {a}, {v}); SWRC_FENCE(); }}"))
            }
        }
        Op::Swp { byte, rt, rt2, rn } => {
            let bits = if byte { 8 } else { 32 };
            next(format!(
                "{{ uint32_t a = {}; uint32_t old = swrc_ld{bits}(m, a); swrc_st{bits}(m, a, {}); {} }}",
                rd(rn, pc),
                rd(rt2, pc),
                wr(rt, "old")
            ))
        }
        Op::Clrex => next("c->excl_valid = 0;".into()),
        Op::Barrier { op, .. } => next(match op {
            super::decode::Barrier::Isb => String::new(),
            _ => "SWRC_FENCE();".into(),
        }),
        Op::Hint(_) => next(String::new()),
        Op::Mrs { rd: d, spsr } => {
            if spsr {
                return Err("mrs spsr");
            }
            next(wr(d, "swrc_a32_cpsr(c)"))
        }
        Op::MsrReg { mask, rn, spsr } => {
            if spsr || mask & 3 != 0 {
                return Err("msr system");
            }
            next(format!("swrc_a32_msr(c, {}, {mask});", rd(rn, pc)))
        }
        Op::MsrImm { mask, imm, spsr } => {
            if spsr || mask & 3 != 0 {
                return Err("msr system");
            }
            next(format!("swrc_a32_msr(c, 0x{imm:x}u, {mask});"))
        }
        Op::Coproc { load, cp: 15, opc1: 0, rt, crn, crm, opc2 } => match (load, crn, crm, opc2) {
            (true, 13, 0, 3) => next(wr(rt, "c->tpidrro_el0")),
            (true, 13, 0, 2) => next(wr(rt, "c->tpidr_el0")),
            (false, 13, 0, 2) => next(format!("c->tpidr_el0 = {};", rd(rt, pc))),
            // CP15 barriers (ARMv6 style): DSB, DMB; ISB.
            (false, 7, 10, 4 | 5) => next("SWRC_FENCE();".into()),
            (false, 7, 5, 4) => next(String::new()),
            // CNTFRQ (the Switch's counter runs at 19.2 MHz)
            (true, 14, 0, 0) => next(wr(rt, "19200000u")),
            _ => Err("cp15"),
        },
        // MRRC p15, 0/1, rt, rt2, c14: CNTPCT / CNTVCT (the generic timer).
        Op::Coproc64 { load: true, cp: 15, opc1: 0 | 1, rt, rt2, crm: 14 } if rt < 15 && rt2 < 15 && rt != rt2 => {
            next(format!("{{ uint64_t t = swrc_cntvct(); {} {} }}", wr(rt, "t"), wr(rt2, "t >> 32")))
        }
        Op::Coproc { .. } | Op::Coproc64 { .. } | Op::CoprocOther | Op::System => Err("system/coprocessor"),
        Op::VMem { .. }
        | Op::VBlock { .. }
        | Op::Vfp { .. }
        | Op::VmovImm { .. }
        | Op::Vcmp { .. }
        | Op::Vcvt { .. }
        | Op::Vrint { .. }
        | Op::Vsel { .. }
        | Op::VmovCoreS { .. }
        | Op::VmovCore2 { .. }
        | Op::VmovScalar { .. }
        | Op::VdupCore { .. }
        | Op::Vmrs { .. }
        | Op::Vmsr { .. } => vfp(op, pc),
        Op::Neon(ref x) => neon(x, word),
        Op::NeonMem(ref x) => neon_mem(x, pc),
    }
}

fn bits(size: Size) -> u32 {
    match size {
        Size::Byte => 8,
        Size::Half => 16,
        Size::Word => 32,
        Size::Double => 64,
    }
}

fn dp(op: DpOp, s: bool, d: u8, rn: u8, o: &Operand, pc: u32) -> R {
    use DpOp::*;
    let logical = matches!(op, And | Eor | Tst | Teq | Orr | Mov | Bic | Mvn);
    // Flag-setting logical ops need the shifter's carry out.
    let carry = s && logical;
    let b = operand(o, pc, carry);
    let a = rd(rn, pc);
    if s && d == 15 && !op.is_test() {
        return Err("exception return (S with pc)");
    }
    let mut code = String::from("{ ");
    if carry {
        code += "uint8_t cy = c->c; ";
    }
    code += &format!("uint32_t b = {b}; ");
    let e = match op {
        And | Tst => format!("{a} & b"),
        Eor | Teq => format!("{a} ^ b"),
        Orr => format!("{a} | b"),
        Bic => format!("{a} & ~b"),
        Mov => "b".into(),
        Mvn => "~b".into(),
        Add | Cmn => if s { format!("swrc_adds32(c, {a}, b, 0)") } else { format!("{a} + b") },
        Adc => if s { format!("swrc_adds32(c, {a}, b, c->c)") } else { format!("{a} + b + c->c") },
        Sub | Cmp => if s { format!("swrc_adds32(c, {a}, ~b, 1)") } else { format!("{a} - b") },
        Sbc => if s { format!("swrc_adds32(c, {a}, ~b, c->c)") } else { format!("{a} - b - 1u + c->c") },
        Rsb => if s { format!("swrc_adds32(c, b, ~{a}, 1)") } else { format!("b - {a}") },
        Rsc => if s { format!("swrc_adds32(c, b, ~{a}, c->c)") } else { format!("b - {a} - 1u + c->c") },
    };
    let e = if carry { format!("swrc_a32_logic(c, {e}, cy)") } else { e };
    if op.is_test() {
        code += &format!("(void)({e}); }}");
        return next(code);
    }
    code += &format!("{} }}", wr(d, &e));
    if d == 15 {
        let ret = op == Mov && *o == (Operand::Reg { rm: 14, shift: Shift::Lsl, amount: 0 });
        return pc_write(code, ret);
    }
    next(code)
}

#[allow(clippy::too_many_arguments)]
fn mul(op: MulOp, s: bool, d: u8, rn: u8, rm: u8, ra: u8, pc: u32) -> R {
    let (n, mm, a) = (rd(rn, pc), rd(rm, pc), rd(ra, pc));
    let nz32 = |e: &str| {
        let flags = if s { " c->n = (uint8_t)(r >> 31); c->z = (uint8_t)(r == 0);" } else { "" };
        format!("{{ uint32_t r = {e}; {}{flags} }}", wr(d, "r"))
    };
    // Long forms: rd = RdHi, ra = RdLo.
    let long = |e: &str| {
        let mut s2 = format!("{{ uint64_t r = {e}; {} {}", wr(ra, "r"), wr(d, "r >> 32"));
        if s {
            s2 += " c->n = (uint8_t)(r >> 63); c->z = (uint8_t)(r == 0);";
        }
        s2 + " }"
    };
    let acc = format!("(((uint64_t){} << 32) | {a})", rd(d, pc));
    next(match op {
        MulOp::Mul => nz32(&format!("{n} * {mm}")),
        MulOp::Mla => nz32(&format!("{n} * {mm} + {a}")),
        MulOp::Mls => wr(d, &format!("{a} - {n} * {mm}")),
        MulOp::Umull => long(&format!("(uint64_t){n} * {mm}")),
        MulOp::Smull => long(&format!("(uint64_t)((int64_t)(int32_t){n} * (int32_t){mm})")),
        MulOp::Umlal => long(&format!("(uint64_t){n} * {mm} + {acc}")),
        MulOp::Smlal => long(&format!("(uint64_t)((int64_t)(int32_t){n} * (int32_t){mm}) + {acc}")),
        MulOp::Umaal => long(&format!("(uint64_t){n} * {mm} + {a} + {}", rd(d, pc))),
    })
}

#[allow(clippy::too_many_arguments)]
fn half_mul(op: HalfMulOp, x: bool, y: bool, d: u8, rn: u8, rm: u8, ra: u8, pc: u32) -> R {
    let (n, mm, a) = (rd(rn, pc), rd(rm, pc), rd(ra, pc));
    let half = |v: &str, top: bool| if top { format!("(int32_t)(int16_t)({v} >> 16)") } else { format!("(int32_t)(int16_t){v}") };
    let (nx, my) = (half(&n, x), half(&mm, y));
    // Dual forms: x = swap the halves of rm.
    let m2 = if x { format!("swrc_ror32({mm}, 16)") } else { mm.clone() };
    let (lo, hi) = (format!("((int32_t)(int16_t){n} * (int32_t)(int16_t){m2})"), format!("((int32_t)(int16_t)({n} >> 16) * (int32_t)(int16_t)({m2} >> 16))"));
    let long_acc = format!("(int64_t)(((uint64_t){} << 32) | {a})", rd(d, pc));
    let long_store = |e: String| format!("{{ uint64_t r = (uint64_t)({e}); {} {} }}", wr(ra, "r"), wr(d, "r >> 32"));
    next(match op {
        HalfMulOp::Smul => wr(d, &format!("{nx} * {my}")),
        HalfMulOp::Smla => wr(d, &format!("swrc_a32_addq(c, (uint32_t)({nx} * {my}), {a})")),
        HalfMulOp::Smulw => wr(d, &format!("(uint32_t)(((int64_t)(int32_t){n} * {my}) >> 16)")),
        HalfMulOp::Smlaw => wr(d, &format!("swrc_a32_addq(c, (uint32_t)(((int64_t)(int32_t){n} * {my}) >> 16), {a})")),
        HalfMulOp::Smlal => long_store(format!("{long_acc} + (int64_t)({nx} * {my})")),
        HalfMulOp::Smlad | HalfMulOp::Smlsd => {
            let sub = op == HalfMulOp::Smlsd;
            // The sum of the two products can overflow 32 bits only for
            // SMUAD with two 0x8000 * 0x8000 products: Q is set then.
            let p = if sub { format!("(int64_t){lo} - {hi}") } else { format!("(int64_t){lo} + {hi}") };
            if ra == 15 {
                wr(d, &format!("swrc_a32_addq(c, (uint32_t){lo}, (uint32_t){}{hi})", if sub { "-" } else { "" }))
            } else {
                format!(
                    "{{ int64_t p = {p}; int64_t r = p + (int32_t){a}; if (r != (int32_t)r) SWRC_A32_Q(c) = 1; {} }}",
                    wr(d, "r")
                )
            }
        }
        HalfMulOp::Smlald => long_store(format!("{long_acc} + (int64_t){lo} + (int64_t){hi}")),
        HalfMulOp::Smlsld => long_store(format!("{long_acc} + (int64_t){lo} - (int64_t){hi}")),
        HalfMulOp::Smmla | HalfMulOp::Smmls => {
            let p = format!("(int64_t)(int32_t){n} * (int32_t){mm}");
            let accv = if ra == 15 { "0".to_string() } else { format!("((int64_t)(int32_t){a} * 4294967296LL)") };
            let r = if op == HalfMulOp::Smmls { format!("(uint64_t){accv} - (uint64_t)({p})") } else { format!("(uint64_t){accv} + (uint64_t)({p})") };
            let round = if x { " + 0x80000000ull" } else { "" };
            wr(d, &format!("({r}{round}) >> 32"))
        }
    })
}

/// The address and writeback of a single load/store: (address expr,
/// writeback expr or None). Offsets from r15 use pc + 8.
fn address(addr: &Addr, pc: u32) -> (String, Option<String>) {
    let base = rd(addr.rn, pc);
    let off = match addr.offset {
        Offset::Imm(0) => None,
        Offset::Imm(i) => Some(if i < 0 { format!(" - {}u", -i) } else { format!(" + {i}u") }),
        Offset::Reg { rm, shift, amount, sub } => {
            let v = match (shift, amount) {
                (Shift::Rrx, _) => format!("(((uint32_t)c->c << 31) | ({} >> 1))", rd(rm, pc)),
                (_, 0) => rd(rm, pc),
                _ => format!("swrc_a32_sh({}, {}, {amount}u)", rd(rm, pc), shift_ty(shift)),
            };
            Some(format!(" {} {v}", if sub { "-" } else { "+" }))
        }
    };
    let moved = format!("(uint32_t)({base}{})", off.clone().unwrap_or_default());
    let a = if addr.pre { moved.clone() } else { base };
    let wb = addr.writeback.then_some(moved);
    (a, wb)
}

fn mem(load: bool, size: Size, signed: bool, rt: u8, addr: &Addr, pc: u32) -> R {
    let (a, wb) = address(addr, pc);
    if wb.is_some() && addr.rn == 15 {
        return Err("writeback to pc");
    }
    let bits = bits(size);
    let mut s = format!("{{ uint32_t a = {a}; ");
    if let Some(w) = &wb {
        s += &format!("uint32_t wb = {w}; ");
    }
    let rt_is_base = addr.rn == rt;
    if load {
        if size == Size::Double {
            if rt >= 14 {
                return Err("ldrd r14/pc");
            }
            s += "uint32_t v0 = swrc_ld32(m, a), v1 = swrc_ld32(m, a + 4u); ";
            if wb.is_some() {
                s += &wr(addr.rn, "wb");
                s += " ";
            }
            s += &format!("{} {} }}", wr(rt, "v0"), wr(rt + 1, "v1"));
            return next(s);
        }
        let ld = format!("swrc_ld{bits}(m, a)");
        let v = match (signed, size) {
            (true, Size::Byte) => format!("(uint32_t)(int32_t)(int8_t){ld}"),
            (true, Size::Half) => format!("(uint32_t)(int32_t)(int16_t){ld}"),
            _ => format!("(uint32_t){ld}"),
        };
        s += &format!("uint32_t v = {v}; ");
        // Writeback first: a load into the base register keeps the loaded value.
        if wb.is_some() {
            s += &wr(addr.rn, "wb");
            s += " ";
        }
        if rt == 15 {
            s += "c->x[15] = v; }";
            let ret = addr.rn == 13 && !addr.pre && addr.offset == Offset::Imm(4);
            return pc_write(s, ret);
        }
        s += &format!("{} }}", wr(rt, "v"));
        let _ = rt_is_base;
        return next(s);
    }
    if size == Size::Double {
        if rt >= 14 {
            return Err("strd r14/pc");
        }
        s += &format!("swrc_st32(m, a, {}); swrc_st32(m, a + 4u, {}); ", rd(rt, pc), rd(rt + 1, pc));
    } else {
        s += &format!("swrc_st{bits}(m, a, {}); ", rd(rt, pc));
    }
    if wb.is_some() {
        s += &wr(addr.rn, "wb");
        s += " ";
    }
    next(s + "}")
}

#[allow(clippy::too_many_arguments)]
fn block(load: bool, rn: u8, regs: u16, up: bool, before: bool, writeback: bool, user: bool, pc: u32) -> R {
    if regs == 0 {
        return Err("ldm/stm with no registers");
    }
    if rn == 15 {
        return Err("ldm/stm pc base");
    }
    if user && (load && regs & 0x8000 != 0) {
        return Err("exception return (ldm ^)");
    }
    let count = regs.count_ones();
    let start = match (up, before) {
        (true, false) => "0".to_string(),
        (true, true) => "4".to_string(),
        (false, false) => format!("-{}", 4 * count - 4),
        (false, true) => format!("-{}", 4 * count),
    };
    let base = rd(rn, pc);
    let mut s = format!("{{ uint32_t b = {base}; uint32_t a = (uint32_t)(b + (uint32_t)({start})); ");
    let wbv = if up { format!("(uint32_t)(b + {}u)", 4 * count) } else { format!("(uint32_t)(b - {}u)", 4 * count) };
    let mut k = 0;
    if load {
        // Load all, then write back, then set the registers (a loaded base wins).
        for i in 0..16 {
            if regs >> i & 1 == 1 {
                s += &format!("uint32_t v{i} = swrc_ld32(m, a + {}u); ", 4 * k);
                k += 1;
            }
        }
        if writeback && regs >> rn & 1 == 0 {
            s += &wr(rn, &wbv);
            s += " ";
        }
        for i in 0..15 {
            if regs >> i & 1 == 1 {
                s += &wr(i, &format!("v{i}"));
                s += " ";
            }
        }
        if regs & 0x8000 != 0 {
            s += "c->x[15] = v15; }";
            return pc_write(s, rn == 13);
        }
        return next(s + "}");
    }
    for i in 0..16 {
        if regs >> i & 1 == 1 {
            s += &format!("swrc_st32(m, a + {}u, {}); ", 4 * k, rd(i, pc));
            k += 1;
        }
    }
    if writeback {
        s += &wr(rn, &wbv);
        s += " ";
    }
    next(s + "}")
}

/// Float view of an S or D register.
fn fv(r: VReg) -> String {
    if r.double { format!("c->q[{}].df[{}]", r.n >> 1, r.n & 1) } else { format!("c->q[{}].f[{}]", r.n >> 2, r.n & 3) }
}
/// Bit view of an S (uint32_t) or D (uint64_t) register.
fn bv(r: VReg) -> String {
    if r.double { format!("c->q[{}].d[{}]", r.n >> 1, r.n & 1) } else { format!("c->q[{}].s[{}]", r.n >> 2, r.n & 3) }
}
fn sreg(n: u8) -> VReg {
    VReg { double: false, n }
}

fn vfp(op: &Op, pc: u32) -> R {
    match *op {
        Op::Vfp { op, vd, vn, vm } => {
            let t = if vd.double { "double" } else { "float" };
            let sx = if vd.double { "d" } else { "s" };
            let fl = |f: &str| if vd.double { f.to_string() } else { format!("{f}f") };
            let (d, n, mm) = (fv(vd), fv(vn), fv(vm));
            let sign = if vd.double { "0x8000000000000000ull" } else { "0x80000000u" };
            let dn2 = |e: &str, a: &str, b: &str| format!("swrc_dn2_{sx}({e}, {a}, {b})");
            let prod = dn2(&format!("{n} * {mm}"), &n, &mm);
            // Non-fused multiply-accumulate: product rounded, then the add
            // (as FPAdd(op1, op2) with op1 = (negated) d, op2 = (negated) product).
            let acc = |neg_d: bool, neg_p: bool| {
                format!(
                    "{{ {t} p = {}{prod}; {t} a = {}{d}; {d} = {}; }}",
                    if neg_p { "-" } else { "" },
                    if neg_d { "-" } else { "" },
                    dn2("a + p", "a", "p")
                )
            };
            let fused = |neg_n: bool, neg_d: bool| {
                let (nn, dd) = (format!("{}{n}", if neg_n { "-" } else { "" }), format!("{}{d}", if neg_d { "-" } else { "" }));
                format!("{{ {t} a = {nn}, b = {mm}, s = {dd}; {d} = swrc_dn3_{sx}({}(a, b, s), s, a, b); }}", fl("fma"))
            };
            next(match op {
                VfpOp::Vadd => format!("{d} = {};", dn2(&format!("{n} + {mm}"), &n, &mm)),
                VfpOp::Vsub => format!("{d} = {};", dn2(&format!("{n} - {mm}"), &n, &mm)),
                VfpOp::Vmul => format!("{d} = {prod};"),
                VfpOp::Vnmul => format!("{d} = -{prod};"),
                VfpOp::Vdiv => format!("{d} = {};", dn2(&format!("{n} / {mm}"), &n, &mm)),
                VfpOp::Vmla => acc(false, false),
                VfpOp::Vmls => acc(false, true),
                VfpOp::Vnmla => acc(true, true),
                VfpOp::Vnmls => acc(true, false),
                VfpOp::Vfma => fused(false, false),
                VfpOp::Vfms => fused(true, false),
                VfpOp::Vfnma => fused(true, true),
                VfpOp::Vfnms => fused(false, true),
                VfpOp::Vmov => format!("{} = {};", bv(vd), bv(vm)),
                VfpOp::Vabs => format!("{} = {} & ~{sign};", bv(vd), bv(vm)),
                VfpOp::Vneg => format!("{} = {} ^ {sign};", bv(vd), bv(vm)),
                VfpOp::Vsqrt => format!("{d} = swrc_dn1_{sx}({}({mm}), {mm});", fl("sqrt")),
                VfpOp::Vmaxnm => format!("{d} = swrc_fmaxnm_{sx}({n}, {mm});"),
                VfpOp::Vminnm => format!("{d} = swrc_fminnm_{sx}({n}, {mm});"),
            })
        }
        Op::VmovImm { vd, bits } => next(format!("{} = 0x{bits:x}u{};", bv(vd), if vd.double { "ll" } else { "" })),
        Op::Vcmp { vd, vm, with_zero, .. } => {
            let b = if with_zero { "0.0".to_string() } else { format!("(double){}", fv(vm)) };
            next(format!("swrc_a32_vcmp(c, (double){}, {b});", fv(vd)))
        }
        Op::Vmrs { rt, reg } => match (rt, reg) {
            (15, 1) => next("swrc_a32_vmrs_flags(c);".into()),
            (15, _) => Err("vmrs apsr from other"),
            (_, 1) => next(wr(rt, "swrc_a32_fpscr(c)")),
            _ => Err("vmrs system register"),
        },
        Op::Vmsr { rt, reg: 1 } => next(format!("swrc_a32_set_fpscr(c, {});", rd(rt, pc))),
        Op::Vmsr { .. } => Err("vmsr system register"),
        Op::Vcvt { op, vd, vm } => {
            let (d, mm) = (fv(vd), fv(vm));
            let sx = |r: VReg| if r.double { "d" } else { "s" };
            next(match op {
                VcvtOp::F32F64 => {
                    let cast = if vd.double { "(double)" } else { "(float)" };
                    format!("{d} = swrc_dn1_{}({cast}{mm}, {cast}{mm});", sx(vd))
                }
                VcvtOp::IntToFp { signed } => {
                    let cast = if vd.double { "(double)" } else { "(float)" };
                    let src = if signed { format!("(int32_t){}", bv(vm)) } else { bv(vm) };
                    format!("{d} = {cast}{src};")
                }
                VcvtOp::FpToInt { signed, round_zero } => {
                    // VCVTR rounds as FPSCR says (nearest even here: FPSCR.RMode is 0 in games).
                    let f = if signed { "swrc_fcvt_i32" } else { "swrc_fcvt_u32" };
                    format!("{} = {f}((double){mm}, {});", bv(vd), if round_zero { 3 } else { 0 })
                }
                VcvtOp::FpToIntRound { signed, mode } => {
                    let f = if signed { "swrc_fcvt_i32" } else { "swrc_fcvt_u32" };
                    // A, N, P, M -> swrc_round_mode's away, even, +inf, -inf.
                    let m = [4, 0, 1, 2][mode as usize & 3];
                    format!("{} = {f}((double){mm}, {m});", bv(vd))
                }
                VcvtOp::FixedToFp { signed, bits, frac } => {
                    let cast = if vd.double { "(double)" } else { "(float)" };
                    format!("{d} = {cast}swrc_a32_from_fixed({}, {}, {bits}, {frac});", bv(vd), signed as u8)
                }
                VcvtOp::FpToFixed { signed, bits, frac } => {
                    let cast = if vd.double { "" } else { "(uint32_t)" };
                    format!("{} = {cast}swrc_a32_to_fixed((double){d}, {}, {bits}, {frac});", bv(vd), signed as u8)
                }
                VcvtOp::Half { to_half, top } => {
                    let (half_reg, other) = if to_half { (vd, vm) } else { (vm, vd) };
                    let h = format!("c->q[{}].h[{}]", half_reg.n >> 2, (half_reg.n & 3) * 2 + top as u8);
                    if to_half {
                        let src = if other.double { format!("(float){}", fv(other)) } else { fv(other) };
                        format!("{h} = swrc_f32_to_f16({src});")
                    } else {
                        let cast = if other.double { "(double)" } else { "" };
                        format!("{} = {cast}swrc_f16_to_f32({h});", fv(other))
                    }
                }
            })
        }
        Op::Vrint { mode, vd, vm } => {
            // R and X use FPSCR rounding (nearest even); Z zero; A away; N even; P +inf; M -inf.
            let m = match mode {
                0 => 6,
                1 => 3,
                2 => 5,
                4 => 4,
                5 => 0,
                6 => 2,
                _ => 1,
            };
            let sx = if vd.double { "d" } else { "s" };
            next(format!("{} = swrc_frint_{sx}({}, {m});", fv(vd), fv(vm)))
        }
        Op::Vsel { cc, vd, vn, vm } => {
            let k = [0, 6, 10, 12][cc as usize & 3];
            next(format!("{} = swrc_cond(c, {k}) ? {} : {};", bv(vd), bv(vn), bv(vm)))
        }
        Op::VmovCoreS { to_core, rt, sn } => {
            if rt == 15 {
                return Err("vmov pc");
            }
            if to_core { next(wr(rt, &bv(sreg(sn)))) } else { next(format!("{} = {};", bv(sreg(sn)), rd(rt, pc))) }
        }
        Op::VmovCore2 { to_core, rt, rt2, vm, pair_s } => {
            if rt == 15 || rt2 == 15 {
                return Err("vmov pc");
            }
            let (lo, hi) = if pair_s {
                (bv(sreg(vm)), bv(sreg(vm + 1)))
            } else {
                let q = format!("c->q[{}].s", vm >> 1);
                (format!("{q}[{}]", (vm & 1) * 2), format!("{q}[{}]", (vm & 1) * 2 + 1))
            };
            if to_core {
                next(format!("{{ uint32_t a = {lo}, b = {hi}; {} {} }}", wr(rt, "a"), wr(rt2, "b")))
            } else {
                next(format!("{{ uint32_t a = {}, b = {}; {lo} = a; {hi} = b; }}", rd(rt, pc), rd(rt2, pc)))
            }
        }
        Op::VmovScalar { to_core, rt, dn, size, index, unsigned } => {
            if rt == 15 {
                return Err("vmov pc");
            }
            let (field, per_d, ty) = match size {
                0 => ("b", 8, if unsigned { "uint8_t" } else { "int8_t" }),
                1 => ("h", 4, if unsigned { "uint16_t" } else { "int16_t" }),
                _ => ("s", 2, "uint32_t"),
            };
            let lane = format!("c->q[{}].{field}[{}]", dn >> 1, (dn & 1) * per_d + index);
            if to_core {
                next(wr(rt, &format!("(uint32_t)(int32_t)({ty}){lane}")))
            } else {
                next(format!("{lane} = ({}){};", if size == 2 { "uint32_t" } else if size == 1 { "uint16_t" } else { "uint8_t" }, rd(rt, pc)))
            }
        }
        Op::VdupCore { q, d, rt, size } => {
            let v = rd(rt, pc);
            let pat = match size {
                0 => format!("(uint64_t)({v} & 0xFFu) * 0x0101010101010101ull"),
                1 => format!("(uint64_t)({v} & 0xFFFFu) * 0x0001000100010001ull"),
                _ => format!("(uint64_t){v} * 0x0000000100000001ull"),
            };
            if q {
                next(format!("{{ uint64_t p = {pat}; c->q[{}].d[0] = p; c->q[{}].d[1] = p; }}", d >> 1, d >> 1))
            } else {
                next(format!("c->q[{}].d[{}] = {pat};", d >> 1, d & 1))
            }
        }
        Op::VMem { load, vd, rn, imm } => {
            let base = if rn == 15 { format!("0x{:x}u", pc.wrapping_add(8) & !3) } else { rd(rn, pc) };
            let a = match imm {
                0 => base,
                i if i < 0 => format!("(uint32_t)({base} - {}u)", -i),
                i => format!("(uint32_t)({base} + {i}u)"),
            };
            let bits = if vd.double { 64 } else { 32 };
            if load {
                next(format!("{} = swrc_ld{bits}(m, {a});", bv(vd)))
            } else {
                next(format!("swrc_st{bits}(m, {a}, {});", bv(vd)))
            }
        }
        Op::VBlock { load, vd, count, rn, up, writeback } => {
            if rn == 15 {
                return Err("vldm pc");
            }
            let size = if vd.double { 8 } else { 4 };
            let total = size * count as u32;
            if vd.n as u32 + count as u32 > if vd.double { 32 } else { 32 } {
                return Err("vldm register range");
            }
            let mut s = format!("{{ uint32_t b = {}; uint32_t a = {}; ", rd(rn, pc), if up { "b".to_string() } else { format!("(uint32_t)(b - {total}u)") });
            for i in 0..count {
                let r = VReg { double: vd.double, n: vd.n + i };
                let off = size * i as u32;
                if load {
                    s += &format!("{} = swrc_ld{}(m, a + {off}u); ", bv(r), size * 8);
                } else {
                    s += &format!("swrc_st{}(m, a + {off}u, {}); ", size * 8, bv(r));
                }
            }
            if writeback {
                s += &wr(rn, &if up { format!("b + {total}u") } else { format!("b - {total}u") });
                s += " ";
            }
            next(s + "}")
        }
        _ => Err("vfp"),
    }
}

/// The C enum name (swrc_a32_neon.h) of an Advanced SIMD op.
fn neon_name(op: NeonOp) -> Option<&'static str> {
    use NeonOp::*;
    Some(match op {
        Vhadd => "VHADD", Vqadd => "VQADD", Vrhadd => "VRHADD", Vand => "VAND", Vbic => "VBIC", Vorr => "VORR",
        Vorn => "VORN", Veor => "VEOR", Vbsl => "VBSL", Vbit => "VBIT", Vbif => "VBIF", Vhsub => "VHSUB",
        Vqsub => "VQSUB", Vcgt => "VCGT", Vcge => "VCGE", Vshl => "VSHL", Vqshl => "VQSHL", Vrshl => "VRSHL",
        Vqrshl => "VQRSHL", Vmax => "VMAX", Vmin => "VMIN", Vabd => "VABD", Vaba => "VABA", Vadd => "VADD",
        Vsub => "VSUB", Vtst => "VTST", Vceq => "VCEQ", Vmla => "VMLA", Vmls => "VMLS", Vmul => "VMUL",
        Vpmax => "VPMAX", Vpmin => "VPMIN", Vqdmulh => "VQDMULH", Vqrdmulh => "VQRDMULH", Vpadd => "VPADD",
        Vfma => "VFMA", Vfms => "VFMS", Vacge => "VACGE", Vacgt => "VACGT", Vrecps => "VRECPS",
        Vrsqrts => "VRSQRTS", Vmaxnm => "VMAXNM", Vminnm => "VMINNM",
        Vaddl => "VADDL", Vaddw => "VADDW", Vsubl => "VSUBL", Vsubw => "VSUBW", Vaddhn => "VADDHN",
        Vraddhn => "VRADDHN", Vabal => "VABAL", Vsubhn => "VSUBHN", Vrsubhn => "VRSUBHN", Vabdl => "VABDL",
        Vmlal => "VMLAL", Vqdmlal => "VQDMLAL", Vmlsl => "VMLSL", Vqdmlsl => "VQDMLSL", Vmull => "VMULL",
        Vqdmull => "VQDMULL",
        Vshr => "VSHR", Vsra => "VSRA", Vrshr => "VRSHR", Vrsra => "VRSRA", Vsri => "VSRI", Vsli => "VSLI",
        VshlImm => "VSHLIMM", VqshlImm => "VQSHLIMM", Vqshlu => "VQSHLU", Vshrn => "VSHRN", Vrshrn => "VRSHRN",
        Vqshrn => "VQSHRN", Vqrshrn => "VQRSHRN", Vqshrun => "VQSHRUN", Vqrshrun => "VQRSHRUN", Vshll => "VSHLL",
        Vrev64 => "VREV64", Vrev32 => "VREV32", Vrev16 => "VREV16", Vpaddl => "VPADDL", Vcls => "VCLS",
        Vclz => "VCLZ", Vcnt => "VCNT", Vmvn => "VMVN", Vpadal => "VPADAL", Vqabs => "VQABS", Vqneg => "VQNEG",
        VcmpZero => "VCMPZERO", Vabs => "VABS", Vneg => "VNEG", Vswp => "VSWP", Vtrn => "VTRN", Vuzp => "VUZP",
        Vzip => "VZIP", Vmovn => "VMOVN", Vqmovun => "VQMOVUN", Vqmovn => "VQMOVN", VshllMax => "VSHLLMAX",
        VcvtHalf => "VCVTHALF", Vrecpe => "VRECPE", Vrsqrte => "VRSQRTE", VcvtInt => "VCVTINT",
        _ => return None,
    })
}

/// Which A7.4 group a data-processing word belongs to (mirrors `neon_dp`).
#[derive(PartialEq)]
enum NeonGroup {
    Same,
    Diff,
    Scalar,
    Other,
}
fn neon_group(w: u32) -> NeonGroup {
    let a = (w >> 19) & 0x1F;
    let c4 = (w >> 4) & 1;
    if a & 0b10000 == 0 {
        return NeonGroup::Same;
    }
    if c4 == 0 && (a & 0b10100 != 0b10100 || a & 0b10110 == 0b10100) && a & 0b10110 != 0b10110 {
        return if (w >> 6) & 1 == 0 { NeonGroup::Diff } else { NeonGroup::Scalar };
    }
    NeonGroup::Other
}

/// ARMv8 AES and SHA (Q registers; A32 Q n is V n in the CPU struct, so the
/// AArch64 helpers in swrc_runtime.h apply as they are).
fn crypto(w: u32) -> R {
    let qd = (((w >> 22) & 1) << 4 | (w >> 12) & 0xF) >> 1;
    let qn = (((w >> 7) & 1) << 4 | (w >> 16) & 0xF) >> 1;
    let qm = (((w >> 5) & 1) << 4 | w & 0xF) >> 1;
    let misc = (w >> 6) & 0x1F;
    // Q forms: odd D register numbers are UNDEFINED.
    if (w >> 12) & 1 == 1 || w & 1 == 1 || ((w >> 16) & 1 == 1 && (w >> 8) & 0xF == 0xC) {
        return Err("undefined");
    }
    if w & 0xFE80_0F10 == 0xF200_0C00 && (w >> 6) & 1 == 1 {
        // SHA1C/P/M/SU0 (U=0, sz 0-3), SHA256H/H2/SU1 (U=1, sz 0-2).
        let op = ((w >> 24) & 1) * 4 + ((w >> 20) & 3);
        if op > 6 {
            return Err("neon crypto");
        }
        return next(format!("swrc_sha3r(c, {qd}, {qn}, {qm}, {op});"));
    }
    if w & 0xFFB3_0010 == 0xF3B0_0000 && (w >> 18) & 3 == 0 && misc >> 2 == 0b011 {
        // AESE/AESD (op 0/1), AESMC/AESIMC (2/3): the one-operand ones read Vm.
        let op = misc & 3;
        return next(format!("swrc_aes(c, {qd}, {qm}, {op});"));
    }
    if w & 0xFFB3_0010 == 0xF3B1_0000 && (w >> 18) & 3 == 2 && misc == 0b01011 {
        return next(format!("swrc_sha2r(c, {qd}, {qm}, 0);"));
    }
    if w & 0xFFB3_0010 == 0xF3B2_0000 && (w >> 18) & 3 == 2 && (misc == 0b01110 || misc == 0b01111) {
        return next(format!("swrc_sha2r(c, {qd}, {qm}, {});", misc - 0b01101));
    }
    Err("neon crypto")
}

fn neon(x: &NeonInsn, w: u32) -> R {
    use NeonOp::*;
    let (q, fl, size, d, n, mm) = (x.q as u8, x.float as u8, x.size, x.d, x.n, x.m);
    let u = x.u as u8;
    let name = |op| neon_name(op).map(|s| format!("SWRC_N_{s}"));
    match x.op {
        Crypto => return crypto(w),
        Vrint | VcvtRound => return Err("neon armv8 rounding"),
        Vrecpe | Vrsqrte if !x.float => return Err("neon integer estimate"),
        VmovImm | VmvnImm | VorrImm | VbicImm => {
            let k = match x.op {
                VmovImm => 0,
                VmvnImm => 1,
                VorrImm => 2,
                _ => 3,
            };
            let v = (x.imm_hi as u64) << 32 | x.imm as u64;
            return next(format!("swrc_a32_nimm(c, {k}, {q}, {d}, 0x{v:x}ull);"));
        }
        Vext => return next(format!("swrc_a32_vext(c, {q}, {d}, {n}, {mm}, {});", x.imm)),
        Vtbl | Vtbx => return next(format!("swrc_a32_vtbl(c, {d}, {n}, {mm}, {}, {});", x.imm, (x.op == Vtbx) as u8)),
        VdupScalar => return next(format!("swrc_a32_vdup_scalar(c, {q}, {d}, {mm}, {size}, {});", x.imm)),
        VcvtFixed => return next(format!("swrc_a32_ncvt_fixed(c, {q}, {d}, {mm}, {}, {u}, {});", x.imm_hi, x.imm)),
        _ => {}
    }
    let op = name(x.op).ok_or("neon op")?;
    match x.op {
        Vshr | Vsra | Vrshr | Vrsra | Vsri | Vsli | VshlImm | VqshlImm | Vqshlu | Vshrn | Vrshrn | Vqshrn | Vqrshrn
        | Vqshrun | Vqrshrun | Vshll => return next(format!("swrc_a32_nsh(c, {op}, {size}, {u}, {q}, {d}, {mm}, {});", x.imm)),
        Vrev64 | Vrev32 | Vrev16 | Vpaddl | Vcls | Vclz | Vcnt | Vmvn | Vpadal | Vqabs | Vqneg | VcmpZero | Vabs
        | Vneg | Vswp | Vtrn | Vuzp | Vzip | Vmovn | Vqmovun | Vqmovn | VshllMax | VcvtHalf | Vrecpe | Vrsqrte
        | VcvtInt => {
            // In this group the U bit is always set; VPADDL/VPADAL take
            // their signedness from bit 7.
            let u = (w >> 7) & 1;
            return next(format!("swrc_a32_n2(c, {op}, {size}, {u}, {fl}, {q}, {d}, {mm}, {});", x.imm));
        }
        _ => {}
    }
    match neon_group(w) {
        NeonGroup::Same => next(format!("swrc_a32_n3(c, {op}, {size}, {u}, {fl}, {q}, {d}, {n}, {mm});")),
        NeonGroup::Diff => {
            let u = if x.op == Vmull && (w >> 8) & 0xF == 0b1110 { 2 } else { u };
            next(format!("swrc_a32_n3l(c, {op}, {size}, {u}, {d}, {n}, {mm});"))
        }
        NeonGroup::Scalar => {
            // The scalar is broadcast into D32/D33 (q[16]), then the
            // ordinary form runs with it as the m operand.
            let pre = format!("swrc_a32_scalar(c, {mm}, {size}, {});", x.imm);
            match x.op {
                Vmlal | Vmlsl | Vqdmlal | Vqdmlsl | Vmull | Vqdmull => {
                    next(format!("{pre} swrc_a32_n3l(c, {op}, {size}, {u}, {d}, {n}, 32);"))
                }
                // q = U here; the integer VMUL must not become polynomial
                _ => next(format!("{pre} swrc_a32_n3(c, {op}, {size}, 0, {fl}, {q}, {d}, {n}, 32);")),
            }
        }
        NeonGroup::Other => Err("neon group"),
    }
}

fn neon_mem(x: &NeonMem, pc: u32) -> R {
    if x.rn == 15 {
        return Err("vld pc");
    }
    let (kind, regs, index) = match x.kind {
        NeonMemKind::Multiple { regs } => (0, regs, 0),
        NeonMemKind::Lane { index } => (1, 1, index),
        NeonMemKind::AllLanes { regs } => (2, regs, 0),
    };
    let mut s = format!(
        "{{ uint32_t a = {}; uint32_t t = swrc_a32_vldst(c, m, {}, {}, {kind}, {regs}, {}, {}, {}, {index}, a); (void)t; ",
        rd(x.rn, pc),
        x.load as u8,
        x.elems,
        x.d,
        x.inc,
        x.size
    );
    match x.rm {
        15 => {}
        13 => s += &wr(x.rn, "a + t"),
        r => s += &wr(x.rn, &format!("a + {}", rd(r, pc))),
    }
    s += " }";
    next(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crypto_forms() {
        for (w, want) in [
            (0xF3F0_03E0u32, "swrc_aes(c, 8, 8, 3);"),
            (0xF3F0_0322, "swrc_aes(c, 8, 9, 0);"),
            (0xF3F0_0362, "swrc_aes(c, 8, 9, 1);"),
            (0xF3B9_02C0, "swrc_sha2r(c, 0, 0, 0);"),
            (0xF3BA_0380, "swrc_sha2r(c, 0, 0, 1);"),
            (0xF3BA_03C0, "swrc_sha2r(c, 0, 0, 2);"),
            (0xF200_0C40, "swrc_sha3r(c, 0, 0, 0, 0);"),
            (0xF320_0C40, "swrc_sha3r(c, 0, 0, 0, 6);"),
        ] {
            let l = lift(w, 0x1000);
            assert_eq!(l.unimpl, None, "{w:08x} {}", l.code);
            assert!(l.code.contains(want), "{w:08x}: {}", l.code);
        }
    }

    #[test]
    fn shapes() {
        // add r0, r1, r2
        let l = lift(0xE081_0002, 0x1000);
        assert_eq!(l.flow, Flow::Next);
        assert!(l.code.contains("c->x[0] = (uint32_t)(((uint32_t)c->x[1]) + b)"), "{}", l.code);
        // addne r0, r0, #1: conditional
        assert_eq!(lift(0x1280_0001, 0).cond, Some(1));
        // bx lr / pop {r4, pc} / bxeq lr
        assert_eq!(lift(0xE12F_FF1E, 0).flow, Flow::Return);
        assert_eq!(lift(0xE8BD_8010, 0).flow, Flow::Return);
        let l = lift(0x012F_FF1E, 0);
        assert_eq!((l.flow, l.cond), (Flow::Return, Some(0)));
        // bl: sets lr = pc + 4
        let l = lift(0xEB00_003E, 0x1000);
        assert_eq!(l.flow, Flow::Call(0x1100));
        assert!(l.code.contains("0x1004u"));
        // ldr r0, [pc, #8]: reads at pc + 16
        assert!(lift(0xE59F_0008, 0x1000).code.contains("0x1008u + 8u"));
        // addls pc, pc, r0, lsl #2: computed jump
        assert_eq!(lift(0x908F_F100, 0).flow, Flow::IndirectJump);
        // mrc p15, 0, r0, c13, c0, 3
        assert!(lift(0xEE1D_0F70, 0).code.contains("tpidrro_el0"));
        // mrrc p15, 0, r6, r7, c14 (CNTPCT)
        assert!(lift(0xEC57_6F0E, 0).code.contains("swrc_cntvct()"), "{}", lift(0xEC57_6F0E, 0).code);
        // vadd.f32 s0, s1, s2
        let l = lift(0xEE30_0A81, 0);
        assert!(l.code.contains("c->q[0].f[0] = swrc_dn2_s(c->q[0].f[1] + c->q[0].f[2]"), "{}", l.code);
        // vadd.i32 q0, q1, q2
        let l = lift(0xF222_0844, 0);
        assert!(l.code.contains("swrc_a32_n3(c, SWRC_N_VADD, 2, 0, 0, 1, 0, 2, 4)"), "{}", l.code);
    }
}
