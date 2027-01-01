//! A32 instruction decoder: one 32-bit ARM-mode word to a structured
//! instruction. It decodes only; semantics live in the lifter.
//!
//! Section numbers refer to the Arm Architecture Reference Manual ARMv7-A/R
//! (DDI 0406C): A5 for the ARM instruction set encoding, A7 for VFP and
//! Advanced SIMD. Encodings that are UNPREDICTABLE are still decoded when
//! their meaning is clear; unallocated ones give `None`.

/// The condition field of a conditional instruction. `AL` (14) means always;
/// instructions from the unconditional space (cond = 0b1111) carry `AL` too.
pub const AL: u8 = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Lsl,
    Lsr,
    Asr,
    Ror,
    /// Rotate right by one through carry (ROR with amount 0).
    Rrx,
}

/// An immediate shift as encoded: (type, imm5) with the manual's
/// DecodeImmShift: LSR/ASR #0 mean 32, ROR #0 is RRX.
fn imm_shift(ty: u32, imm5: u32) -> (Shift, u8) {
    match ty {
        0 => (Shift::Lsl, imm5 as u8),
        1 => (Shift::Lsr, if imm5 == 0 { 32 } else { imm5 as u8 }),
        2 => (Shift::Asr, if imm5 == 0 { 32 } else { imm5 as u8 }),
        _ if imm5 == 0 => (Shift::Rrx, 1),
        _ => (Shift::Ror, imm5 as u8),
    }
}

fn reg_shift(ty: u32) -> Shift {
    [Shift::Lsl, Shift::Lsr, Shift::Asr, Shift::Ror][ty as usize & 3]
}

/// The second operand of a data-processing instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operand {
    /// A rotated 8-bit immediate. `rotated` is true when the rotation is
    /// nonzero: then flag-setting logical instructions take C from bit 31.
    Imm { value: u32, rotated: bool },
    Reg { rm: u8, shift: Shift, amount: u8 },
    /// Register shifted by the bottom byte of another register.
    RegShiftReg { rm: u8, shift: Shift, rs: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DpOp {
    And,
    Eor,
    Sub,
    Rsb,
    Add,
    Adc,
    Sbc,
    Rsc,
    Tst,
    Teq,
    Cmp,
    Cmn,
    Orr,
    Mov,
    Bic,
    Mvn,
}

const DP_OPS: [DpOp; 16] = [
    DpOp::And,
    DpOp::Eor,
    DpOp::Sub,
    DpOp::Rsb,
    DpOp::Add,
    DpOp::Adc,
    DpOp::Sbc,
    DpOp::Rsc,
    DpOp::Tst,
    DpOp::Teq,
    DpOp::Cmp,
    DpOp::Cmn,
    DpOp::Orr,
    DpOp::Mov,
    DpOp::Bic,
    DpOp::Mvn,
];

impl DpOp {
    /// TST, TEQ, CMP, CMN: flags only, no destination.
    pub fn is_test(self) -> bool {
        matches!(self, DpOp::Tst | DpOp::Teq | DpOp::Cmp | DpOp::Cmn)
    }
    /// MOV and MVN ignore Rn.
    pub fn is_move(self) -> bool {
        matches!(self, DpOp::Mov | DpOp::Mvn)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MulOp {
    /// rd = rn * rm
    Mul,
    /// rd = rn * rm + ra
    Mla,
    /// rd = ra - rn * rm
    Mls,
    /// rdhi:rdlo = rn * rm (unsigned / signed)
    Umull,
    Smull,
    /// rdhi:rdlo += rn * rm
    Umlal,
    Smlal,
    /// rdhi:rdlo = rn * rm + rdlo + rdhi
    Umaal,
}

/// Signed multiplies of halves and dual multiplies (A5.2.7, A5.4.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HalfMulOp {
    /// SMLA<x><y>: rd = rn.x * rm.y + ra
    Smla,
    /// SMLAW<y>: rd = (rn * rm.y) >> 16 + ra
    Smlaw,
    /// SMULW<y>
    Smulw,
    /// SMLAL<x><y>: rdhi:rdlo += rn.x * rm.y (rd = hi, ra = lo)
    Smlal,
    /// SMUL<x><y>
    Smul,
    /// SMLAD/SMUAD (ra = 15), x = swap halves of rm
    Smlad,
    /// SMLSD/SMUSD (ra = 15)
    Smlsd,
    /// SMLALD (rd = hi, ra = lo)
    Smlald,
    /// SMLSLD
    Smlsld,
    /// SMMLA/SMMUL (ra = 15), x = round
    Smmla,
    /// SMMLS
    Smmls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Byte,
    Half,
    Word,
    /// LDRD/STRD: rt and rt + 1.
    Double,
}

/// The address of a single load/store: `[rn, offset]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offset {
    Imm(i32),
    /// +/- (rm shifted by an immediate)
    Reg { rm: u8, shift: Shift, amount: u8, sub: bool },
}

/// Addressing mode bits shared by loads and stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Addr {
    pub rn: u8,
    pub offset: Offset,
    /// Offset applied before the access (P); post-indexed when false.
    pub pre: bool,
    /// The base register is written back (W, or always when post-indexed).
    pub writeback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtendOp {
    /// SXTB/UXTB (+ SXTAB/UXTAB with rn != 15)
    B,
    /// SXTH/UXTH
    H,
    /// SXTB16/UXTB16
    B16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevOp {
    Rev,
    Rev16,
    Revsh,
    Rbit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barrier {
    Dmb,
    Dsb,
    Isb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Nop,
    Yield,
    Wfe,
    Wfi,
    Sev,
    Csdb,
    /// PLD/PLDW/PLI: prefetches, no effect.
    Prefetch,
    /// DBG #option
    Dbg,
}

/// VFP data-processing operations (A7.5) and the ARMv8 additions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfpOp {
    Vmla,
    Vmls,
    Vnmla,
    Vnmls,
    Vmul,
    Vnmul,
    Vadd,
    Vsub,
    Vdiv,
    Vfma,
    Vfms,
    Vfnma,
    Vfnms,
    Vmov,
    Vabs,
    Vneg,
    Vsqrt,
    Vmaxnm,
    Vminnm,
}

/// VFP conversions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VcvtOp {
    /// Between single and double precision (`double` = source is double).
    F32F64,
    /// Integer (signed when `signed`) to floating point.
    IntToFp { signed: bool },
    /// Floating point to integer; `round_zero` is VCVT (truncate) as opposed
    /// to VCVTR (FPSCR rounding).
    FpToInt { signed: bool, round_zero: bool },
    /// Fixed point (`bits` 16 or 32, `frac` fraction bits) to floating point.
    FixedToFp { signed: bool, bits: u8, frac: u8 },
    FpToFixed { signed: bool, bits: u8, frac: u8 },
    /// VCVTB/VCVTT: half precision in the bottom/top half of a single.
    Half { to_half: bool, top: bool },
    /// ARMv8 VCVTA/N/P/M: to integer with an explicit rounding mode
    /// (0 A = nearest away, 1 N = nearest even, 2 P = +inf, 3 M = -inf).
    FpToIntRound { signed: bool, mode: u8 },
}

/// The register file of VFP operands: S registers (single) or D registers.
/// Register numbers are already combined with their D/N/M bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VReg {
    pub double: bool,
    pub n: u8,
}

/// Advanced SIMD data-processing operations (A7.4), by mnemonic. The
/// variant (signed/unsigned, float, polynomial, size, Q) is in `NeonInsn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeonOp {
    // three registers of the same length
    Vhadd,
    Vqadd,
    Vrhadd,
    Vand,
    Vbic,
    Vorr,
    Vorn,
    Veor,
    Vbsl,
    Vbit,
    Vbif,
    Vhsub,
    Vqsub,
    Vcgt,
    Vcge,
    Vshl,
    Vqshl,
    Vrshl,
    Vqrshl,
    Vmax,
    Vmin,
    Vabd,
    Vaba,
    Vadd,
    Vsub,
    Vtst,
    Vceq,
    Vmla,
    Vmls,
    Vmul,
    Vpmax,
    Vpmin,
    Vqdmulh,
    Vqrdmulh,
    Vpadd,
    Vfma,
    Vfms,
    Vacge,
    Vacgt,
    Vrecps,
    Vrsqrts,
    Vmaxnm,
    Vminnm,
    // three registers of different lengths
    Vaddl,
    Vaddw,
    Vsubl,
    Vsubw,
    Vaddhn,
    Vraddhn,
    Vabal,
    Vsubhn,
    Vrsubhn,
    Vabdl,
    Vmlal,
    Vqdmlal,
    Vmlsl,
    Vqdmlsl,
    Vmull,
    Vqdmull,
    // shifts by an immediate
    Vshr,
    Vsra,
    Vrshr,
    Vrsra,
    Vsri,
    Vsli,
    VshlImm,
    VqshlImm,
    Vqshlu,
    Vshrn,
    Vrshrn,
    Vqshrn,
    Vqrshrn,
    Vqshrun,
    Vqrshrun,
    /// VSHLL by an immediate; VMOVL when the shift is 0.
    Vshll,
    /// Fixed-point conversion (imm = fraction bits); `u` = unsigned,
    /// `op_bit` = to fixed.
    VcvtFixed,
    // one register and a modified immediate
    VmovImm,
    VmvnImm,
    VorrImm,
    VbicImm,
    // two registers, miscellaneous
    Vrev64,
    Vrev32,
    Vrev16,
    Vpaddl,
    Vcls,
    Vclz,
    Vcnt,
    Vmvn,
    Vpadal,
    Vqabs,
    Vqneg,
    /// Compares against zero: VCGT, VCGE, VCEQ, VCLE, VCLT #0 (`imm` 0-4).
    VcmpZero,
    Vabs,
    Vneg,
    Vswp,
    Vtrn,
    Vuzp,
    Vzip,
    Vmovn,
    Vqmovun,
    Vqmovn,
    /// VSHLL by the element size (two-register misc form).
    VshllMax,
    /// VCVT between half and single (`imm` 1 = to single).
    VcvtHalf,
    Vrecpe,
    Vrsqrte,
    /// VCVT between float and integer (`imm`: 0 s->f, 1 u->f, 2 f->s, 3 f->u).
    VcvtInt,
    /// ARMv8 VRINT{N,X,A,Z,M,P} (`imm` = op field).
    Vrint,
    /// ARMv8 VCVT{A,N,P,M} (`imm` = rm:op).
    VcvtRound,
    /// AES/SHA (ARMv8 crypto), kept by name only.
    Crypto,
    // others
    Vext,
    Vtbl,
    Vtbx,
    VdupScalar,
}

/// One Advanced SIMD data-processing instruction. Register numbers are
/// D-register numbers (0-31) with their D/N/M bit; with `q` they name Q
/// registers by their first D register (so they are even).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeonInsn {
    pub op: NeonOp,
    /// 128-bit operation (Q registers).
    pub q: bool,
    /// The U bit (unsigned / polynomial / variant select, by op).
    pub u: bool,
    /// Element size: 0 = 8, 1 = 16, 2 = 32, 3 = 64 bits.
    pub size: u8,
    /// Floating-point form (F32) of an op that has both.
    pub float: bool,
    pub d: u8,
    pub n: u8,
    pub m: u8,
    /// Immediate (shift amount, scalar index, VEXT byte index, expanded
    /// 64-bit modified immediate's low/high parts in `imm`/`imm_hi`, ...).
    pub imm: u32,
    pub imm_hi: u32,
}

/// VLDn/VSTn (A7.10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeonMem {
    pub load: bool,
    /// 1-4 (VLD1..VLD4).
    pub elems: u8,
    pub kind: NeonMemKind,
    /// First D register.
    pub d: u8,
    /// Register spacing (1, or 2 for the "double-spaced" forms).
    pub inc: u8,
    /// Element size: 0 = 8 ... 3 = 64 bits.
    pub size: u8,
    pub rn: u8,
    /// 15: no writeback; 13: writeback by the transfer size; else + rm.
    pub rm: u8,
    /// Alignment in bytes the address must have (0 = any).
    pub align: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeonMemKind {
    /// Whole registers (`regs` D registers per element structure).
    Multiple { regs: u8 },
    /// One lane of each register.
    Lane { index: u8 },
    /// One element to all lanes (load only); `regs` registers per structure.
    AllLanes { regs: u8 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Dp { op: DpOp, s: bool, rd: u8, rn: u8, operand: Operand },
    /// MOVW: rd = imm16
    Movw { rd: u8, imm: u16 },
    /// MOVT: rd[31:16] = imm16
    Movt { rd: u8, imm: u16 },
    /// Multiplies; for the long forms rd = RdHi and ra = RdLo.
    Mul { op: MulOp, s: bool, rd: u8, rn: u8, rm: u8, ra: u8 },
    /// x/y select the top halves of rn/rm (or swap/round for the dual and
    /// most-significant forms, in `x`). For SMLAL<x><y>, SMLALD and SMLSLD
    /// rd = RdHi and ra = RdLo; ra = 15 means no accumulate.
    HalfMul { op: HalfMulOp, x: bool, y: bool, rd: u8, rn: u8, rm: u8, ra: u8 },
    Div { signed: bool, rd: u8, rn: u8, rm: u8 },
    Clz { rd: u8, rm: u8 },
    /// CRC32{C}{B,H,W} (ARMv8): `bytes` of rm into the accumulator rn;
    /// `c`: the Castagnoli polynomial.
    Crc32 { rd: u8, rn: u8, rm: u8, bytes: u8, c: bool },
    /// Sign/zero extend rm rotated right by `rot` bits; rn != 15 adds rn.
    Extend { signed: bool, op: ExtendOp, rd: u8, rn: u8, rm: u8, rot: u8 },
    Rev { op: RevOp, rd: u8, rm: u8 },
    /// SBFX/UBFX
    Bfx { signed: bool, rd: u8, rn: u8, lsb: u8, width: u8 },
    /// BFI (rn = 15: BFC), bits lsb..=msb
    Bfi { rd: u8, rn: u8, lsb: u8, msb: u8 },
    /// SSAT/USAT (sat = bit position), with an immediate shift of rn;
    /// `half` = SSAT16/USAT16.
    Sat { signed: bool, half: bool, rd: u8, sat: u8, rn: u8, shift: Shift, amount: u8 },
    /// QADD, QSUB, QDADD, QDSUB (op = bits 22:21).
    SatArith { op: u8, rd: u8, rn: u8, rm: u8 },
    /// PKHBT (tb = false) / PKHTB
    Pkh { tb: bool, rd: u8, rn: u8, rm: u8, amount: u8 },
    Sel { rd: u8, rn: u8, rm: u8 },
    /// Parallel add/subtract (SADD16, UQSUB8, ...): op1 = bits 21:20 and
    /// the U bit 22, op2 = bits 7:5.
    Parallel { u: bool, op1: u8, op2: u8, rd: u8, rn: u8, rm: u8 },
    /// USAD8 (ra = 15) / USADA8
    Usad8 { rd: u8, rn: u8, rm: u8, ra: u8 },
    /// LDR/STR, LDRB/STRB, LDRH/STRH, LDRSB/LDRSH, LDRD/STRD.
    /// `user` marks the unprivileged (..T) forms.
    Mem { load: bool, size: Size, signed: bool, rt: u8, addr: Addr, user: bool },
    /// LDM/STM. `before`: address decremented/incremented before each
    /// access (DB, IB); `up`: increment (IA, IB). `user`: the S bit.
    Block { load: bool, rn: u8, regs: u16, up: bool, before: bool, writeback: bool, user: bool },
    /// B/BL with the absolute target (pc + 8 + offset).
    B { link: bool, target: u32 },
    /// BLX #imm: call to Thumb code at `target`.
    BlxImm { target: u32 },
    Bx { rm: u8 },
    BlxReg { rm: u8 },
    Svc { imm: u32 },
    Bkpt { imm: u16 },
    Udf { imm: u16 },
    /// LDREX/LDREXB/H/D, LDAEX.. (`acquire`), LDA.. (not exclusive).
    LoadEx { size: Size, rt: u8, rn: u8, exclusive: bool, acquire: bool },
    /// STREX../STLEX.. (rd = status), STL.. (rd = 15, not exclusive).
    StoreEx { size: Size, rd: u8, rt: u8, rn: u8, exclusive: bool, release: bool },
    /// SWP/SWPB
    Swp { byte: bool, rt: u8, rt2: u8, rn: u8 },
    Clrex,
    Barrier { op: Barrier, option: u8 },
    Hint(Hint),
    /// MRS rd, APSR (`spsr` for SPSR, which user code never reads).
    Mrs { rd: u8, spsr: bool },
    /// MSR APSR_<mask>, rn / #imm (mask bit 3 = nzcvq, bit 2 = g).
    MsrReg { mask: u8, rn: u8, spsr: bool },
    MsrImm { mask: u8, imm: u32, spsr: bool },
    /// CPS/SETEND/SRS/RFE and other system instructions user code can't use.
    System,
    /// MRC (load = to core) / MCR.
    Coproc { load: bool, cp: u8, opc1: u8, rt: u8, crn: u8, crm: u8, opc2: u8 },
    /// MRRC/MCRR
    Coproc64 { load: bool, cp: u8, opc1: u8, rt: u8, rt2: u8, crm: u8 },
    /// LDC/STC/CDP to coprocessors other than VFP/NEON.
    CoprocOther,
    /// VLDR/VSTR: [rn, #imm] (rn = 15 reads pc + 8, aligned down to 4).
    VMem { load: bool, vd: VReg, rn: u8, imm: i32 },
    /// VLDM/VSTM/VPUSH/VPOP: `count` registers from vd.
    VBlock { load: bool, vd: VReg, count: u8, rn: u8, up: bool, writeback: bool },
    /// VFP arithmetic: vd = op(vn, vm) (vn unused by one-operand ops).
    Vfp { op: VfpOp, vd: VReg, vn: VReg, vm: VReg },
    /// VMOV.F32/F64 #imm (already expanded to the register's bits).
    VmovImm { vd: VReg, bits: u64 },
    /// VCMP/VCMPE (with_zero: against +0.0).
    Vcmp { e: bool, vd: VReg, vm: VReg, with_zero: bool },
    Vcvt { op: VcvtOp, vd: VReg, vm: VReg },
    /// ARMv8 VRINT{R,Z,X} (conditional) and VRINT{A,N,P,M} (`mode`
    /// 0 R(FPSCR) 1 Z 2 X(FPSCR, inexact) 4 A 5 N 6 P 7 M).
    Vrint { mode: u8, vd: VReg, vm: VReg },
    /// ARMv8 VSEL<cc>: vd = cc ? vn : vm (cc = bits 21:20: EQ, VS, GE, GT).
    Vsel { cc: u8, vd: VReg, vn: VReg, vm: VReg },
    /// VMOV between a core register and a single register.
    VmovCoreS { to_core: bool, rt: u8, sn: u8 },
    /// VMOV between two core registers and a D register (or two
    /// consecutive S registers when `pair_s`).
    VmovCore2 { to_core: bool, rt: u8, rt2: u8, vm: u8, pair_s: bool },
    /// VMOV between a core register and a scalar Dn[index]
    /// (size 0 = 8 ... 2 = 32 bits; `unsigned` for zero-extension).
    VmovScalar { to_core: bool, rt: u8, dn: u8, size: u8, index: u8, unsigned: bool },
    /// VDUP.<size> qd/dd, rt
    VdupCore { q: bool, d: u8, rt: u8, size: u8 },
    /// VMRS rt, <reg> (rt = 15: APSR_nzcv from FPSCR) / VMSR. reg 1 = FPSCR.
    Vmrs { rt: u8, reg: u8 },
    Vmsr { rt: u8, reg: u8 },
    Neon(NeonInsn),
    NeonMem(NeonMem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Insn {
    /// Condition code (0 EQ ... 13 LE, 14 AL).
    pub cond: u8,
    pub op: Op,
}

fn f(w: u32, lo: u32, len: u32) -> u32 {
    (w >> lo) & ((1u32 << len) - 1)
}
fn bit(w: u32, b: u32) -> bool {
    (w >> b) & 1 == 1
}
fn r(w: u32, lo: u32) -> u8 {
    f(w, lo, 4) as u8
}

/// Decodes the word at `pc`. `None`: unallocated or undecodable.
pub fn decode(w: u32, pc: u32) -> Option<Insn> {
    let cond = (w >> 28) as u8;
    if cond == 0xF {
        return unconditional(w, pc).map(|op| Insn { cond: AL, op });
    }
    let op = match f(w, 25, 3) {
        0 | 1 => dp_misc(w)?,
        2 => ldst_word(w)?,
        3 if !bit(w, 4) => ldst_word(w)?,
        3 => media(w)?,
        4 => block(w),
        5 => Op::B {
            link: bit(w, 24),
            target: pc.wrapping_add(8).wrapping_add(((w << 8) as i32 >> 6) as u32),
        },
        _ => coproc(w)?,
    };
    Some(Insn { cond, op })
}

/// A5.2: data-processing and miscellaneous instructions.
fn dp_misc(w: u32) -> Option<Op> {
    let imm = bit(w, 25);
    let op1 = f(w, 20, 5);
    let op2 = f(w, 4, 4);
    if !imm && op2 == 0b1001 {
        return if op1 & 0x10 == 0 { multiply(w) } else { sync(w) };
    }
    if !imm && (op2 == 0b1011 || op2 & 0b1101 == 0b1101) {
        return extra_ldst(w);
    }
    if op1 & 0b11001 == 0b10000 {
        // Opcodes TST/TEQ/CMP/CMN with S = 0: misc space.
        if imm {
            return match op1 {
                0b10000 => Some(Op::Movw { rd: r(w, 12), imm: (f(w, 16, 4) << 12 | f(w, 0, 12)) as u16 }),
                0b10100 => Some(Op::Movt { rd: r(w, 12), imm: (f(w, 16, 4) << 12 | f(w, 0, 12)) as u16 }),
                _ => msr_imm_hint(w),
            };
        }
        return if op2 & 0b1000 == 0 { misc(w) } else { half_multiply(w) };
    }
    let opc = DP_OPS[f(w, 21, 4) as usize];
    let s = bit(w, 20);
    let operand = if imm {
        let rot = f(w, 8, 4) * 2;
        Operand::Imm { value: f(w, 0, 8).rotate_right(rot), rotated: rot != 0 }
    } else if bit(w, 4) {
        Operand::RegShiftReg { rm: r(w, 0), shift: reg_shift(f(w, 5, 2)), rs: r(w, 8) }
    } else {
        let (shift, amount) = imm_shift(f(w, 5, 2), f(w, 7, 5));
        Operand::Reg { rm: r(w, 0), shift, amount }
    };
    Some(Op::Dp { op: opc, s, rd: r(w, 12), rn: r(w, 16), operand })
}

fn msr_imm_hint(w: u32) -> Option<Op> {
    let mask = f(w, 16, 4) as u8;
    if !bit(w, 22) && mask == 0 {
        return Some(Op::Hint(match f(w, 0, 8) {
            0 => Hint::Nop,
            1 => Hint::Yield,
            2 => Hint::Wfe,
            3 => Hint::Wfi,
            4 => Hint::Sev,
            0x14 => Hint::Csdb,
            x if x & 0xF0 == 0xF0 => Hint::Dbg,
            _ => Hint::Nop,
        }));
    }
    let rot = f(w, 8, 4) * 2;
    Some(Op::MsrImm { mask, imm: f(w, 0, 8).rotate_right(rot), spsr: bit(w, 22) })
}

/// A5.2.12
fn misc(w: u32) -> Option<Op> {
    let op = f(w, 21, 2);
    match f(w, 4, 3) {
        0b000 => {
            if bit(w, 9) {
                return Some(Op::System); // banked register MRS/MSR
            }
            if op & 1 == 0 {
                Some(Op::Mrs { rd: r(w, 12), spsr: bit(w, 22) })
            } else {
                Some(Op::MsrReg { mask: f(w, 16, 4) as u8, rn: r(w, 0), spsr: bit(w, 22) })
            }
        }
        0b001 if op == 0b01 => Some(Op::Bx { rm: r(w, 0) }),
        0b001 if op == 0b11 => Some(Op::Clz { rd: r(w, 12), rm: r(w, 0) }),
        0b010 if op == 0b01 => Some(Op::Bx { rm: r(w, 0) }), // BXJ behaves as BX
        0b011 if op == 0b01 => Some(Op::BlxReg { rm: r(w, 0) }),
        0b100 if op != 0b11 && f(w, 8, 4) == 0 || op != 0b11 && f(w, 8, 4) == 2 => {
            Some(Op::Crc32 { rd: r(w, 12), rn: r(w, 16), rm: r(w, 0), bytes: 1 << op, c: bit(w, 9) })
        }
        0b101 => Some(Op::SatArith { op: op as u8, rd: r(w, 12), rn: r(w, 16), rm: r(w, 0) }),
        0b110 if op == 0b11 => Some(Op::System), // ERET
        0b111 if op == 0b01 => Some(Op::Bkpt { imm: (f(w, 8, 12) << 4 | f(w, 0, 4)) as u16 }),
        0b111 => Some(Op::System), // HVC, SMC
        _ => None,
    }
}

/// A5.2.7
fn half_multiply(w: u32) -> Option<Op> {
    let (x, y) = (bit(w, 5), bit(w, 6));
    let (rd, ra, rm, rn) = (r(w, 16), r(w, 12), r(w, 8), r(w, 0));
    let op = match f(w, 21, 2) {
        0 => HalfMulOp::Smla,
        1 if !x => HalfMulOp::Smlaw,
        1 => HalfMulOp::Smulw,
        2 => HalfMulOp::Smlal,
        _ => HalfMulOp::Smul,
    };
    // SMLAW/SMULW: bit 5 selects the op, bit 6 is y.
    let x = if matches!(op, HalfMulOp::Smlaw | HalfMulOp::Smulw) { false } else { x };
    Some(Op::HalfMul { op, x, y, rd, rn, rm, ra })
}

/// A5.2.5
fn multiply(w: u32) -> Option<Op> {
    let s = bit(w, 20);
    let (rd, ra, rm, rn) = (r(w, 16), r(w, 12), r(w, 8), r(w, 0));
    let op = match f(w, 21, 3) {
        0 => MulOp::Mul,
        1 => MulOp::Mla,
        2 if !s => MulOp::Umaal,
        3 if !s => MulOp::Mls,
        4 => MulOp::Umull,
        5 => MulOp::Umlal,
        6 => MulOp::Smull,
        7 => MulOp::Smlal,
        _ => return None,
    };
    let s = s && !matches!(op, MulOp::Umaal | MulOp::Mls);
    Some(Op::Mul { op, s, rd, rn, rm, ra })
}

/// A5.2.10 and the ARMv8 load-acquire/store-release forms.
fn sync(w: u32) -> Option<Op> {
    let (rn, rt) = (r(w, 16), r(w, 12));
    if f(w, 23, 1) == 0 {
        // SWP / SWPB (cond 0001 0B00 Rn Rt 0000 1001 Rt2): not in ARMv8
        // AArch32 (the Switch's CPU), where they are UNDEFINED; a word of
        // this shape is data.
        return None;
    }
    let size = match f(w, 21, 2) {
        0 => Size::Word,
        1 => Size::Double,
        2 => Size::Byte,
        _ => Size::Half,
    };
    let (exclusive, ordered) = match f(w, 8, 2) {
        0b11 => (true, false),
        0b10 => (true, true),
        0b00 => (false, true),
        _ => return None,
    };
    if !exclusive && size == Size::Double {
        return None;
    }
    if bit(w, 20) {
        Some(Op::LoadEx { size, rt, rn, exclusive, acquire: ordered })
    } else if exclusive {
        Some(Op::StoreEx { size, rd: rt, rt: r(w, 0), rn, exclusive, release: ordered })
    } else {
        Some(Op::StoreEx { size, rd: 15, rt: r(w, 0), rn, exclusive, release: ordered })
    }
}

/// A5.2.8 and A5.2.9: halfword, signed byte and doubleword loads/stores.
fn extra_ldst(w: u32) -> Option<Op> {
    let load = bit(w, 20);
    let (size, signed, load) = match (f(w, 5, 2), load) {
        (1, l) => (Size::Half, false, l),
        (2, false) => (Size::Double, false, true),
        (2, true) => (Size::Byte, true, true),
        (3, false) => (Size::Double, false, false),
        (3, true) => (Size::Half, true, true),
        _ => return None,
    };
    let (pre, up, wb) = (bit(w, 24), bit(w, 23), bit(w, 21));
    let offset = if bit(w, 22) {
        let v = (f(w, 8, 4) << 4 | f(w, 0, 4)) as i32;
        Offset::Imm(if up { v } else { -v })
    } else {
        Offset::Reg { rm: r(w, 0), shift: Shift::Lsl, amount: 0, sub: !up }
    };
    let user = !pre && wb;
    if user && size == Size::Double {
        return None;
    }
    Some(Op::Mem {
        load,
        size,
        signed,
        rt: r(w, 12),
        addr: Addr { rn: r(w, 16), offset, pre, writeback: wb || !pre },
        user,
    })
}

/// A5.3: LDR/STR/LDRB/STRB (immediate or register offset).
fn ldst_word(w: u32) -> Option<Op> {
    let (pre, up, wb) = (bit(w, 24), bit(w, 23), bit(w, 21));
    let offset = if bit(w, 25) {
        let (shift, amount) = imm_shift(f(w, 5, 2), f(w, 7, 5));
        Offset::Reg { rm: r(w, 0), shift, amount, sub: !up }
    } else {
        let v = f(w, 0, 12) as i32;
        Offset::Imm(if up { v } else { -v })
    };
    Some(Op::Mem {
        load: bit(w, 20),
        size: if bit(w, 22) { Size::Byte } else { Size::Word },
        signed: false,
        rt: r(w, 12),
        addr: Addr { rn: r(w, 16), offset, pre, writeback: wb || !pre },
        user: !pre && wb,
    })
}

/// A5.4: media instructions.
fn media(w: u32) -> Option<Op> {
    let op1 = f(w, 20, 5);
    let op2 = f(w, 5, 3);
    let (rd, rm) = (r(w, 12), r(w, 0));
    match op1 >> 3 {
        0b00 => {
            // A5.4.1/A5.4.2: parallel add/subtract (op1 = 0 U op1<1:0>)
            if f(op1, 0, 2) == 0 || op2 == 0b101 || op2 == 0b110 {
                return None;
            }
            Some(Op::Parallel { u: bit(w, 22), op1: f(w, 20, 2) as u8, op2: op2 as u8, rd, rn: r(w, 16), rm })
        }
        0b01 => packing(w),
        0b10 => signed_multiply(w),
        _ => {
            let (lsb, top) = (f(w, 7, 5) as u8, f(w, 16, 5) as u8);
            match (op1, op2) {
                (0b11000, 0) => Some(Op::Usad8 { rd: r(w, 16), rn: r(w, 0), rm: r(w, 8), ra: r(w, 12) }),
                (0b11010 | 0b11011, 2 | 6) => Some(Op::Bfx { signed: true, rd, rn: r(w, 0), lsb, width: top + 1 }),
                (0b11110 | 0b11111, 2 | 6) => Some(Op::Bfx { signed: false, rd, rn: r(w, 0), lsb, width: top + 1 }),
                (0b11100 | 0b11101, 0 | 4) => Some(Op::Bfi { rd, rn: r(w, 0), lsb, msb: top }),
                (0b11111, 7) => Some(Op::Udf { imm: (f(w, 8, 12) << 4 | f(w, 0, 4)) as u16 }),
                _ => None,
            }
        }
    }
}

/// A5.4.3: packing, unpacking, saturation and reversal.
fn packing(w: u32) -> Option<Op> {
    let op1 = f(w, 20, 3);
    let op2 = f(w, 5, 3);
    let (rd, ra, rm) = (r(w, 12), r(w, 16), r(w, 0));
    let rot = (f(w, 10, 2) * 8) as u8;
    let ext = |signed, op| Some(Op::Extend { signed, op, rd, rn: ra, rm, rot });
    let sat = |signed: bool| {
        let (shift, amount) = imm_shift(f(w, 5, 2) & 2, f(w, 7, 5));
        let s = f(w, 16, 5) as u8;
        Some(Op::Sat { signed, half: false, rd, sat: if signed { s + 1 } else { s }, rn: rm, shift, amount })
    };
    match (op1, op2) {
        (0b000, o) if o & 1 == 0 => Some(Op::Pkh { tb: bit(w, 6), rd, rn: ra, rm, amount: f(w, 7, 5) as u8 }),
        (0b000, 0b011) => ext(true, ExtendOp::B16),
        (0b000, 0b101) => Some(Op::Sel { rd, rn: ra, rm }),
        (0b010 | 0b011, o) if o & 1 == 0 => sat(true),
        (0b010, 0b001) => Some(Op::Sat { signed: true, half: true, rd, sat: f(w, 16, 4) as u8 + 1, rn: rm, shift: Shift::Lsl, amount: 0 }),
        (0b010, 0b011) => ext(true, ExtendOp::B),
        (0b011, 0b001) => Some(Op::Rev { op: RevOp::Rev, rd, rm }),
        (0b011, 0b011) => ext(true, ExtendOp::H),
        (0b011, 0b101) => Some(Op::Rev { op: RevOp::Rev16, rd, rm }),
        (0b100, 0b011) => ext(false, ExtendOp::B16),
        (0b110 | 0b111, o) if o & 1 == 0 => sat(false),
        (0b110, 0b001) => Some(Op::Sat { signed: false, half: true, rd, sat: f(w, 16, 4) as u8, rn: rm, shift: Shift::Lsl, amount: 0 }),
        (0b110, 0b011) => ext(false, ExtendOp::B),
        (0b111, 0b001) => Some(Op::Rev { op: RevOp::Rbit, rd, rm }),
        (0b111, 0b011) => ext(false, ExtendOp::H),
        (0b111, 0b101) => Some(Op::Rev { op: RevOp::Revsh, rd, rm }),
        _ => None,
    }
}

/// A5.4.4: signed multiplies and divides.
fn signed_multiply(w: u32) -> Option<Op> {
    let op1 = f(w, 20, 3);
    let op2 = f(w, 5, 3);
    let (rd, ra, rm, rn) = (r(w, 16), r(w, 12), r(w, 8), r(w, 0));
    let x = bit(w, 5);
    let hm = |op| Some(Op::HalfMul { op, x, y: false, rd, rn, rm, ra });
    match (op1, op2) {
        (0b000, 0 | 1) => hm(HalfMulOp::Smlad),
        (0b000, 2 | 3) => hm(HalfMulOp::Smlsd),
        (0b001, 0) => Some(Op::Div { signed: true, rd, rn, rm }),
        (0b011, 0) => Some(Op::Div { signed: false, rd, rn, rm }),
        (0b100, 0 | 1) => hm(HalfMulOp::Smlald),
        (0b100, 2 | 3) => hm(HalfMulOp::Smlsld),
        (0b101, 0 | 1) => hm(HalfMulOp::Smmla),
        (0b101, 6 | 7) => hm(HalfMulOp::Smmls),
        _ => None,
    }
}

/// A5.5: LDM/STM (B/BL are decoded by the caller).
fn block(w: u32) -> Op {
    Op::Block {
        load: bit(w, 20),
        rn: r(w, 16),
        regs: f(w, 0, 16) as u16,
        up: bit(w, 23),
        before: bit(w, 24),
        writeback: bit(w, 21),
        user: bit(w, 22),
    }
}

fn sreg(v: u32, extra: bool) -> u8 {
    (v << 1 | extra as u32) as u8
}
fn dreg(v: u32, extra: bool) -> u8 {
    (v | (extra as u32) << 4) as u8
}
/// A VFP register from a 4-bit field and its extra bit: Vx:X for single,
/// X:Vx for double.
fn vreg(double: bool, v: u32, extra: bool) -> VReg {
    VReg { double, n: if double { dreg(v, extra) } else { sreg(v, extra) } }
}

/// A5.6: coprocessor instructions and SVC.
fn coproc(w: u32) -> Option<Op> {
    let op1 = f(w, 20, 6);
    let cp = f(w, 8, 4);
    if op1 >> 4 == 0b11 {
        return Some(Op::Svc { imm: f(w, 0, 24) });
    }
    if op1 & 0b111110 == 0 {
        return None;
    }
    if cp & 0b1110 == 0b1010 {
        if op1 & 0b100000 == 0 {
            if op1 & 0b111110 == 0b000100 {
                return vfp_64bit_transfer(w);
            }
            if op1 & 0b111010 == 0b000000 {
                return None;
            }
            return ext_reg_ldst(w);
        }
        if op1 & 0b110000 == 0b100000 {
            return if bit(w, 4) { vfp_transfer(w) } else { vfp_dp(w) };
        }
        return None;
    }
    match op1 {
        0b000100 | 0b000101 => Some(Op::Coproc64 {
            load: op1 & 1 == 1,
            cp: cp as u8,
            opc1: f(w, 4, 4) as u8,
            rt: r(w, 12),
            rt2: r(w, 16),
            crm: r(w, 0),
        }),
        _ if op1 & 0b110000 == 0b100000 && bit(w, 4) => Some(Op::Coproc {
            load: bit(w, 20),
            cp: cp as u8,
            opc1: f(w, 21, 3) as u8,
            rt: r(w, 12),
            crn: r(w, 16),
            crm: r(w, 0),
            opc2: f(w, 5, 3) as u8,
        }),
        _ => Some(Op::CoprocOther),
    }
}

/// A7.6: VLDR/VSTR/VLDM/VSTM/VPUSH/VPOP.
fn ext_reg_ldst(w: u32) -> Option<Op> {
    let double = bit(w, 8);
    let vd = vreg(double, f(w, 12, 4), bit(w, 22));
    let rn = r(w, 16);
    let (p, u, wb, load) = (bit(w, 24), bit(w, 23), bit(w, 21), bit(w, 20));
    let imm8 = f(w, 0, 8);
    if p && !wb {
        let off = (imm8 * 4) as i32;
        return Some(Op::VMem { load, vd, rn, imm: if u { off } else { -off } });
    }
    if p == u {
        return None; // P = U = 1 with W: unallocated; P = U = 0: 64-bit transfers
    }
    // FLDMX/FSTMX (odd imm8 with doubles) transfer imm8 / 2 registers.
    let count = if double { imm8 / 2 } else { imm8 };
    if count == 0 {
        return None;
    }
    Some(Op::VBlock { load, vd, count: count as u8, rn, up: u, writeback: wb })
}

/// A7.8: VMOV between two core registers and D / two S registers.
fn vfp_64bit_transfer(w: u32) -> Option<Op> {
    if f(w, 6, 2) != 0 || !bit(w, 4) {
        return None;
    }
    let pair_s = !bit(w, 8);
    let vm = if pair_s { sreg(f(w, 0, 4), bit(w, 5)) } else { dreg(f(w, 0, 4), bit(w, 5)) };
    Some(Op::VmovCore2 { to_core: bit(w, 20), rt: r(w, 12), rt2: r(w, 16), vm, pair_s })
}

/// A7.7: 8-, 16- and 32-bit transfers between core and extension registers.
fn vfp_transfer(w: u32) -> Option<Op> {
    let l = bit(w, 20);
    let c = bit(w, 8);
    let a = f(w, 21, 3);
    let rt = r(w, 12);
    match (l, c, a) {
        (_, false, 0b000) => Some(Op::VmovCoreS { to_core: l, rt, sn: sreg(f(w, 16, 4), bit(w, 7)) }),
        (false, false, 0b111) => Some(Op::Vmsr { rt, reg: f(w, 16, 4) as u8 }),
        (true, false, 0b111) => Some(Op::Vmrs { rt, reg: f(w, 16, 4) as u8 }),
        (false, true, a) if a & 0b100 == 0b100 => {
            if bit(w, 6) {
                return None;
            }
            let size = match (bit(w, 22), bit(w, 5)) {
                (true, false) => 0,
                (false, true) => 1,
                (false, false) => 2,
                _ => return None,
            };
            Some(Op::VdupCore { q: bit(w, 21), d: dreg(f(w, 16, 4), bit(w, 7)), rt, size })
        }
        (_, true, _) => {
            let opc1 = f(w, 21, 2);
            let opc2 = f(w, 5, 2);
            let (size, index) = if opc1 & 2 != 0 {
                (0, (opc1 & 1) << 2 | opc2)
            } else if opc2 & 1 != 0 {
                (1, (opc1 & 1) << 1 | opc2 >> 1)
            } else if opc2 == 0 {
                (2, opc1 & 1)
            } else {
                return None;
            };
            let unsigned = l && bit(w, 23);
            if !l && bit(w, 23) {
                return None;
            }
            if l && size == 2 && bit(w, 23) {
                return None;
            }
            Some(Op::VmovScalar { to_core: l, rt, dn: dreg(f(w, 16, 4), bit(w, 7)), size, index: index as u8, unsigned })
        }
        _ => None,
    }
}

/// VFPExpandImm
fn vfp_expand_imm(double: bool, imm8: u32) -> u64 {
    let sign = (imm8 >> 7) as u64;
    let b6 = ((imm8 >> 6) & 1) as u64;
    let low = (imm8 & 0x3F) as u64;
    if double {
        let exp = ((b6 ^ 1) << 10) | (if b6 == 1 { 0xFF } else { 0 } << 2) | (low >> 4);
        sign << 63 | exp << 52 | (low & 0xF) << 48
    } else {
        let exp = ((b6 ^ 1) << 7) | (if b6 == 1 { 0x1F } else { 0 } << 2) | (low >> 4);
        sign << 31 | exp << 23 | (low & 0xF) << 19
    }
}

/// A7.5: VFP data-processing.
fn vfp_dp(w: u32) -> Option<Op> {
    let double = bit(w, 8);
    let opc1 = f(w, 23, 1) << 2 | f(w, 20, 2);
    let opc2 = f(w, 16, 4);
    let opc3 = f(w, 6, 2);
    let vd = vreg(double, f(w, 12, 4), bit(w, 22));
    let vn = vreg(double, f(w, 16, 4), bit(w, 7));
    let vm = vreg(double, f(w, 0, 4), bit(w, 5));
    let op6 = bit(w, 6);
    let three = |op| Some(Op::Vfp { op, vd, vn, vm });
    match opc1 {
        0b000 => three(if op6 { VfpOp::Vmls } else { VfpOp::Vmla }),
        0b001 => three(if op6 { VfpOp::Vnmla } else { VfpOp::Vnmls }),
        0b010 => three(if op6 { VfpOp::Vnmul } else { VfpOp::Vmul }),
        0b011 => three(if op6 { VfpOp::Vsub } else { VfpOp::Vadd }),
        0b100 if !op6 => three(VfpOp::Vdiv),
        0b101 => three(if op6 { VfpOp::Vfnma } else { VfpOp::Vfnms }),
        0b110 => three(if op6 { VfpOp::Vfms } else { VfpOp::Vfma }),
        0b111 => {
            if opc3 & 1 == 0 {
                let imm8 = f(w, 16, 4) << 4 | f(w, 0, 4);
                return Some(Op::VmovImm { vd, bits: vfp_expand_imm(double, imm8) });
            }
            let one = |op| Some(Op::Vfp { op, vd, vn: vm, vm });
            let s_m = vreg(false, f(w, 0, 4), bit(w, 5));
            let s_d = vreg(false, f(w, 12, 4), bit(w, 22));
            match (opc2, opc3) {
                (0b0000, 0b01) => one(VfpOp::Vmov),
                (0b0000, 0b11) => one(VfpOp::Vabs),
                (0b0001, 0b01) => one(VfpOp::Vneg),
                (0b0001, 0b11) => one(VfpOp::Vsqrt),
                (0b0010 | 0b0011, _) => {
                    // VCVTB/VCVTT (half <-> single; double forms are ARMv8)
                    let to_half = opc2 & 1 == 1;
                    let (d, m) = if double {
                        if to_half { (s_d, vm) } else { (vd, s_m) }
                    } else {
                        (s_d, s_m)
                    };
                    Some(Op::Vcvt { op: VcvtOp::Half { to_half, top: bit(w, 7) }, vd: d, vm: m })
                }
                (0b0100, _) => Some(Op::Vcmp { e: bit(w, 7), vd, vm, with_zero: false }),
                (0b0101, _) if f(w, 0, 4) == 0 && !bit(w, 5) => Some(Op::Vcmp { e: bit(w, 7), vd, vm, with_zero: true }),
                (0b0110, _) => Some(Op::Vrint { mode: if bit(w, 7) { 1 } else { 0 }, vd, vm }),
                (0b0111, 0b01) => Some(Op::Vrint { mode: 2, vd, vm }),
                (0b0111, 0b11) => {
                    // VCVT between single and double: destination is the other size.
                    Some(Op::Vcvt { op: VcvtOp::F32F64, vd: vreg(!double, f(w, 12, 4), bit(w, 22)), vm })
                }
                (0b1000, _) => Some(Op::Vcvt { op: VcvtOp::IntToFp { signed: bit(w, 7) }, vd, vm: s_m }),
                (0b1010 | 0b1011 | 0b1110 | 0b1111, _) => {
                    // Fixed point: the operand is the destination register itself.
                    let to_fixed = opc2 & 0b0100 != 0;
                    let signed = opc2 & 1 == 0;
                    let bits: u8 = if bit(w, 7) { 32 } else { 16 };
                    let imm = (f(w, 0, 4) << 1 | bit(w, 5) as u32) as u8;
                    let frac = bits - imm;
                    let op = if to_fixed { VcvtOp::FpToFixed { signed, bits, frac } } else { VcvtOp::FixedToFp { signed, bits, frac } };
                    Some(Op::Vcvt { op, vd, vm: vd })
                }
                (0b1100 | 0b1101, _) => Some(Op::Vcvt {
                    op: VcvtOp::FpToInt { signed: opc2 & 1 == 1, round_zero: bit(w, 7) },
                    vd: s_d,
                    vm,
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A5.7 and the ARMv8 additions: the unconditional space (cond = 0b1111).
fn unconditional(w: u32, pc: u32) -> Option<Op> {
    let op1 = f(w, 20, 8);
    if op1 >> 5 == 0b001 {
        return neon_dp(w).map(Op::Neon);
    }
    if op1 >> 4 == 0b0100 && !bit(w, 20) {
        return neon_ldst(w).map(Op::NeonMem);
    }
    if op1 >> 5 == 0b101 {
        let off = ((w << 8) as i32 >> 6) as u32 | (f(w, 24, 1) << 1);
        return Some(Op::BlxImm { target: pc.wrapping_add(8).wrapping_add(off) });
    }
    // Memory hints, barriers, CLREX.
    if w == 0xF57F_F01F {
        return Some(Op::Clrex);
    }
    if w & 0xFFFF_FFF0 == 0xF57F_F040 {
        return Some(Op::Barrier { op: Barrier::Dsb, option: f(w, 0, 4) as u8 });
    }
    if w & 0xFFFF_FFF0 == 0xF57F_F050 {
        return Some(Op::Barrier { op: Barrier::Dmb, option: f(w, 0, 4) as u8 });
    }
    if w & 0xFFFF_FFF0 == 0xF57F_F060 {
        return Some(Op::Barrier { op: Barrier::Isb, option: f(w, 0, 4) as u8 });
    }
    // PLI (imm/reg), PLD/PLDW (imm/reg): 1111 01x1 x101 / x001 ...
    if op1 & 0b1101_0111 == 0b0101_0101 || op1 & 0b1111_0111 == 0b0100_0101 || op1 & 0b1101_0011 == 0b0101_0001 {
        if op1 & 0b0010_0000 == 0 || !bit(w, 4) {
            return Some(Op::Hint(Hint::Prefetch));
        }
    }
    // ARMv8 VFP: VSEL, VMAXNM/VMINNM, VRINT{A,N,P,M}, VCVT{A,N,P,M}.
    if f(w, 24, 4) == 0b1110 && f(w, 9, 3) == 0b101 && !bit(w, 4) {
        let double = bit(w, 8);
        let vd = vreg(double, f(w, 12, 4), bit(w, 22));
        let vn = vreg(double, f(w, 16, 4), bit(w, 7));
        let vm = vreg(double, f(w, 0, 4), bit(w, 5));
        if !bit(w, 23) {
            return Some(Op::Vsel { cc: f(w, 20, 2) as u8, vd, vn, vm });
        }
        if f(w, 20, 2) == 0 && !bit(w, 6) {
            return Some(Op::Vfp { op: VfpOp::Vmaxnm, vd, vn, vm });
        }
        if f(w, 20, 2) == 0 {
            return Some(Op::Vfp { op: VfpOp::Vminnm, vd, vn, vm });
        }
        if f(w, 20, 2) == 3 && bit(w, 6) {
            let rm = f(w, 16, 2) as u8;
            if f(w, 18, 2) == 0b10 {
                return Some(Op::Vrint { mode: 4 + rm, vd, vm });
            }
            if f(w, 18, 2) == 0b11 {
                let sd = vreg(false, f(w, 12, 4), bit(w, 22));
                return Some(Op::Vcvt { op: VcvtOp::FpToIntRound { signed: bit(w, 7), mode: rm }, vd: sd, vm });
            }
        }
        return None;
    }
    // CPS, SETEND, SRS, RFE, MCR2/MRC2/LDC2/STC2/CDP2: not for user code.
    if op1 & 0b1110_0000 == 0b1000_0000 || op1 & 0b1110_0000 == 0b1100_0000 || op1 & 0b1111_0000 == 0b1110_0000 || op1 == 0b0001_0000 {
        return Some(Op::System);
    }
    None
}

/// AdvSIMDExpandImm: the 64-bit value of a one-register modified immediate.
pub fn neon_expand_imm(op: bool, cmode: u32, imm8: u32) -> Option<u64> {
    let i = imm8 as u64;
    let rep32 = |v: u64| v | v << 32;
    let rep16 = |v: u64| rep32(v | v << 16);
    Some(match cmode >> 1 {
        0 => rep32(i),
        1 => rep32(i << 8),
        2 => rep32(i << 16),
        3 => rep32(i << 24),
        4 => rep16(i),
        5 => rep16(i << 8),
        6 => rep32(if cmode & 1 == 0 { i << 8 | 0xFF } else { i << 16 | 0xFFFF }),
        _ if cmode == 14 && !op => {
            let b = i * 0x0101_0101_0101_0101;
            b
        }
        _ if cmode == 14 => {
            let mut v = 0u64;
            for k in 0..8 {
                if (imm8 >> k) & 1 == 1 {
                    v |= 0xFF << (8 * k);
                }
            }
            v
        }
        _ if cmode == 15 && !op => {
            let a = (i >> 7) & 1;
            let b = (i >> 6) & 1;
            let e = (a << 31) | ((b ^ 1) << 30) | (if b == 1 { 0x1F } else { 0 } << 25) | ((i & 0x3F) << 19);
            rep32(e)
        }
        _ => return None,
    })
}

/// A7.4: Advanced SIMD data-processing.
fn neon_dp(w: u32) -> Option<NeonInsn> {
    let u = bit(w, 24);
    let a = f(w, 19, 5);
    let b = f(w, 8, 4);
    let c = f(w, 4, 4);
    let d = dreg(f(w, 12, 4), bit(w, 22));
    let n = dreg(f(w, 16, 4), bit(w, 7));
    let m = dreg(f(w, 0, 4), bit(w, 5));
    let q = bit(w, 6);
    let size = f(w, 20, 2) as u8;
    let mk = |op, q: bool, size: u8, float: bool, imm: u32| NeonInsn { op, q, u, size, float, d, n, m, imm, imm_hi: 0 };
    if a & 0b10000 == 0 {
        return neon_three_same(w, mk(NeonOp::Vadd, q, size, false, 0));
    }
    if c & 1 == 1 {
        // one register + modified immediate, or two registers and a shift
        if a & 0b10111 == 0b10000 && c & 0b1001 == 0b0001 {
            let cmode = f(w, 8, 4);
            let op = bit(w, 5);
            let imm8 = f(w, 24, 1) << 7 | f(w, 16, 3) << 4 | f(w, 0, 4);
            let v = neon_expand_imm(op, cmode, imm8)?;
            let nop = match (op, cmode) {
                (false, c) if c & 0b1001 == 0b0001 || c & 0b1101 == 0b1001 => NeonOp::VorrImm,
                (false, _) => NeonOp::VmovImm,
                (true, c) if c & 0b1001 == 0b0001 || c & 0b1101 == 0b1001 => NeonOp::VbicImm,
                (true, 0b1110) => NeonOp::VmovImm,
                (true, _) => NeonOp::VmvnImm,
            };
            let mut x = mk(nop, q, 0, cmode == 15, v as u32);
            x.imm_hi = (v >> 32) as u32;
            x.size = cmode as u8; // keeps cmode for the lifter
            return Some(x);
        }
        return neon_shift(w, mk(NeonOp::Vshr, q, 0, false, 0));
    }
    if a & 0b10100 != 0b10100 || a & 0b10110 == 0b10100 {
        // three registers of different lengths (C = x0x0) or two and a scalar (C = x1x0)
        if a & 0b10110 != 0b10110 {
            return if !bit(w, 6) { neon_three_diff(w, mk(NeonOp::Vaddl, false, size, false, 0)) } else { neon_scalar(w, mk(NeonOp::Vmul, u, size, false, 0)) };
        }
    }
    if !u {
        // VEXT
        if a & 0b10110 == 0b10110 && c & 1 == 0 {
            return Some(mk(NeonOp::Vext, q, 0, false, f(w, 8, 4)));
        }
        return None;
    }
    if a & 0b10110 == 0b10110 {
        if b & 0b1000 == 0 && c & 1 == 0 {
            return neon_two_misc(w, mk(NeonOp::Vmvn, q, f(w, 18, 2) as u8, false, 0));
        }
        if b & 0b1100 == 0b1000 && c & 1 == 0 {
            let op = if bit(w, 6) { NeonOp::Vtbx } else { NeonOp::Vtbl };
            return Some(mk(op, false, 0, false, f(w, 8, 2) + 1));
        }
        if b == 0b1100 && c & 0b1001 == 0 {
            let imm4 = f(w, 16, 4);
            let (size, index) = if imm4 & 1 == 1 {
                (0, imm4 >> 1)
            } else if imm4 & 2 == 2 {
                (1, imm4 >> 2)
            } else if imm4 & 4 == 4 {
                (2, imm4 >> 3)
            } else {
                return None;
            };
            return Some(mk(NeonOp::VdupScalar, q, size, false, index));
        }
    }
    None
}

/// A7.4.1
fn neon_three_same(w: u32, mut x: NeonInsn) -> Option<NeonInsn> {
    let a = f(w, 8, 4);
    let b = bit(w, 4);
    let u = x.u;
    let c = f(w, 20, 2);
    let hi = c & 2 != 0; // C<1> selects sub/min/... in the float forms
    use NeonOp::*;
    let (op, float) = match (a, b) {
        (0b0000, false) => (Vhadd, false),
        (0b0000, true) => (Vqadd, false),
        (0b0001, false) => (Vrhadd, false),
        (0b0001, true) => {
            x.size = 0;
            (
                match (u, c) {
                    (false, 0) => Vand,
                    (false, 1) => Vbic,
                    (false, 2) => Vorr,
                    (false, _) => Vorn,
                    (true, 0) => Veor,
                    (true, 1) => Vbsl,
                    (true, 2) => Vbit,
                    (true, _) => Vbif,
                },
                false,
            )
        }
        (0b0010, false) => (Vhsub, false),
        (0b0010, true) => (Vqsub, false),
        (0b0011, false) => (Vcgt, false),
        (0b0011, true) => (Vcge, false),
        (0b0100, false) => (Vshl, false),
        (0b0100, true) => (Vqshl, false),
        (0b0101, false) => (Vrshl, false),
        (0b0101, true) => (Vqrshl, false),
        (0b0110, false) => (Vmax, false),
        (0b0110, true) => (Vmin, false),
        (0b0111, false) => (Vabd, false),
        (0b0111, true) => (Vaba, false),
        (0b1000, false) => (if u { Vsub } else { Vadd }, false),
        (0b1000, true) => (if u { Vceq } else { Vtst }, false),
        (0b1001, false) => (if u { Vmls } else { Vmla }, false),
        (0b1001, true) => (Vmul, false), // U = 1: polynomial
        (0b1010, false) => (Vpmax, false),
        (0b1010, true) => (Vpmin, false),
        (0b1011, false) => (if u { Vqrdmulh } else { Vqdmulh }, false),
        (0b1011, true) if !u => (Vpadd, false),
        (0b1100, true) if !u => (if hi { Vfms } else { Vfma }, true),
        (0b1100, false) => (Crypto, false), // SHA1/SHA256 three-register
        (0b1101, false) => match (u, hi) {
            (false, false) => (Vadd, true),
            (false, true) => (Vsub, true),
            (true, false) => (Vpadd, true),
            (true, true) => (Vabd, true),
        },
        (0b1101, true) => match (u, hi) {
            (false, false) => (Vmla, true),
            (false, true) => (Vmls, true),
            (true, false) => (Vmul, true),
            _ => return None,
        },
        (0b1110, false) => match (u, hi) {
            (false, false) => (Vceq, true),
            (true, false) => (Vcge, true),
            (true, true) => (Vcgt, true),
            _ => return None,
        },
        (0b1110, true) if u => (if hi { Vacgt } else { Vacge }, true),
        (0b1111, false) => (if hi { Vmin } else { Vmax }, true),
        (0b1111, true) if !u => (if hi { Vrsqrts } else { Vrecps }, true),
        (0b1111, true) => (if hi { Vminnm } else { Vmaxnm }, true),
        _ => return None,
    };
    x.op = op;
    x.float = float;
    if float {
        x.size = 2;
    }
    Some(x)
}

/// A7.4.2
fn neon_three_diff(w: u32, mut x: NeonInsn) -> Option<NeonInsn> {
    use NeonOp::*;
    let u = x.u;
    x.op = match f(w, 8, 4) {
        0b0000 => Vaddl,
        0b0001 => Vaddw,
        0b0010 => Vsubl,
        0b0011 => Vsubw,
        0b0100 => if u { Vraddhn } else { Vaddhn },
        0b0101 => Vabal,
        0b0110 => if u { Vrsubhn } else { Vsubhn },
        0b0111 => Vabdl,
        0b1000 => Vmlal,
        0b1001 if !u => Vqdmlal,
        0b1010 => Vmlsl,
        0b1011 if !u => Vqdmlsl,
        0b1100 => Vmull,
        0b1101 if !u => Vqdmull,
        0b1110 => {
            x.float = false;
            x.u = true; // polynomial
            Vmull
        }
        _ => return None,
    };
    Some(x)
}

/// A7.4.3: two registers and a scalar (m holds the scalar's register and index).
fn neon_scalar(w: u32, mut x: NeonInsn) -> Option<NeonInsn> {
    use NeonOp::*;
    let a = f(w, 8, 4);
    x.q = bit(w, 24); // Q is the U bit in this group
    x.u = bit(w, 24);
    let (op, float) = match a {
        0b0000 | 0b0001 => (Vmla, a & 1 == 1),
        0b0100 | 0b0101 => (Vmls, a & 1 == 1),
        0b0010 => (Vmlal, false),
        0b0110 => (Vmlsl, false),
        0b0011 => (Vqdmlal, false),
        0b0111 => (Vqdmlsl, false),
        0b1000 | 0b1001 => (Vmul, a & 1 == 1),
        0b1010 => (Vmull, false),
        0b1011 => (Vqdmull, false),
        0b1100 => (Vqdmulh, false),
        0b1101 => (Vqrdmulh, false),
        _ => return None,
    };
    x.op = op;
    x.float = float;
    // Scalar: size 16 -> Dm[2:0] and index M:Vm<3>; size 32 -> Dm[3:0], index M.
    let vm = f(w, 0, 4);
    let mbit = bit(w, 5) as u32;
    if x.size == 1 {
        x.m = (vm & 7) as u8;
        x.imm = mbit << 1 | (vm >> 3);
    } else {
        x.m = vm as u8;
        x.imm = mbit;
    }
    Some(x)
}

/// A7.4.4: two registers and a shift amount.
fn neon_shift(w: u32, mut x: NeonInsn) -> Option<NeonInsn> {
    use NeonOp::*;
    let a = f(w, 8, 4);
    let l = bit(w, 7);
    let b = bit(w, 6);
    let u = x.u;
    let imm6 = f(w, 16, 6);
    // Element size from L:imm6 (highest set bit), shift amount by op kind.
    let (size, esize) = if l {
        (3u8, 64u32)
    } else if imm6 & 0b100000 != 0 {
        (2, 32)
    } else if imm6 & 0b010000 != 0 {
        (1, 16)
    } else if imm6 & 0b001000 != 0 {
        (0, 8)
    } else {
        return None;
    };
    let imm = if l { imm6 } else { imm6 & (esize - 1) };
    let right = esize - imm; // for right shifts: esize - imm (imm6 - esize for the encodings)
    x.size = size;
    x.q = b;
    let (op, amt) = match a {
        0b0000 => (Vshr, right),
        0b0001 => (Vsra, right),
        0b0010 => (Vrshr, right),
        0b0011 => (Vrsra, right),
        0b0100 if u => (Vsri, right),
        0b0101 => (if u { Vsli } else { VshlImm }, imm),
        0b0110 | 0b0111 => (if a == 0b0110 && u { Vqshlu } else { VqshlImm }, imm),
        0b1000 | 0b1001 => {
            if l {
                return None;
            }
            // Narrowing: size is of the result's source (2*esize); halve.
            x.q = false;
            let op = match (a, u, b) {
                (0b1000, false, false) => Vshrn,
                (0b1000, false, true) => Vrshrn,
                (0b1000, true, false) => Vqshrun,
                (0b1000, true, true) => Vqrshrun,
                (_, _, false) => Vqshrn,
                (_, _, true) => Vqrshrn,
            };
            (op, right)
        }
        0b1010 if !b && !l => {
            x.q = false;
            (Vshll, imm)
        }
        0b1110 | 0b1111 if !l => {
            // VCVT fixed: imm6 = 64 - fbits
            x.size = 2;
            x.float = true;
            x.imm_hi = (a & 1) as u32; // 1 = to fixed
            (VcvtFixed, 64 - imm6)
        }
        _ => return None,
    };
    x.op = op;
    x.imm = amt;
    Some(x)
}

/// A7.4.5: two registers, miscellaneous.
fn neon_two_misc(w: u32, mut x: NeonInsn) -> Option<NeonInsn> {
    use NeonOp::*;
    let a = f(w, 16, 2);
    let b = f(w, 6, 5);
    let fbit = b & 0b10000 != 0; // F is bit 10 (B<4>)
    x.q = bit(w, 6);
    let (op, imm, float) = match a {
        0b00 => match b >> 1 {
            0b0000 => (Vrev64, 0, false),
            0b0001 => (Vrev32, 0, false),
            0b0010 => (Vrev16, 0, false),
            0b0100 | 0b0101 => (Vpaddl, 0, false),
            0b0110 | 0b0111 => (Crypto, 0, false),
            0b1000 => (Vcls, 0, false),
            0b1001 => (Vclz, 0, false),
            0b1010 => (Vcnt, 0, false),
            0b1011 => (Vmvn, 0, false),
            0b1100 | 0b1101 => (Vpadal, 0, false),
            0b1110 => (Vqabs, 0, false),
            0b1111 => (Vqneg, 0, false),
            _ => return None,
        },
        0b01 => match (b >> 1) & 0b0111 {
            0 => (VcmpZero, 0, fbit),
            1 => (VcmpZero, 1, fbit),
            2 => (VcmpZero, 2, fbit),
            3 => (VcmpZero, 3, fbit),
            4 => (VcmpZero, 4, fbit),
            5 if !fbit => (Crypto, 0, false), // SHA1H
            6 => (Vabs, 0, fbit),
            7 => (Vneg, 0, fbit),
            _ => return None,
        },
        0b10 => match b {
            0b00000 | 0b00001 => (Vswp, 0, false),
            0b00010 | 0b00011 => (Vtrn, 0, false),
            0b00100 | 0b00101 => (Vuzp, 0, false),
            0b00110 | 0b00111 => (Vzip, 0, false),
            0b01000 => (Vmovn, 0, false),
            0b01001 => (Vqmovun, 0, false),
            0b01010 | 0b01011 => (Vqmovn, (b & 1) as u32, false),
            0b01100 => (VshllMax, 0, false),
            0b01110 | 0b01111 => (Crypto, 0, false), // SHA1SU1, SHA256SU0
            0b11000 => (VcvtHalf, 0, false),
            0b11100 => (VcvtHalf, 1, false),
            b if b & 0b11000 == 0b01000 || b & 0b10000 == 0b10000 => {
                // ARMv8 VRINT{N,X,A,Z,M,P}: B = 01xxx (op in bits 9:7)
                if b & 0b11000 == 0b01000 {
                    return None;
                }
                (Vrint, (b >> 1) & 7, true)
            }
            _ => return None,
        },
        // B = 10F0x VRECPE, 10F1x VRSQRTE, 11opx VCVT, 00xxx ARMv8 VCVT{A,N,P,M}
        _ => match b >> 3 {
            0b00 => (VcvtRound, (b >> 1) & 7, true),
            0b10 if b & 2 == 0 => (Vrecpe, 0, b & 4 != 0),
            0b10 => (Vrsqrte, 0, b & 4 != 0),
            0b11 => (VcvtInt, (b >> 1) & 3, true),
            _ => return None,
        },
    };
    // Element sizes each op allows (A7.4.5); the rest are UNDEFINED.
    let size = f(w, 18, 2);
    let ok = match op {
        Vrev64 => size < 3,
        Vrev32 => size < 2,
        Vrev16 => size == 0,
        Vcnt | Vmvn | Vswp => size == 0,
        Vpaddl | Vpadal | Vcls | Vclz | Vqabs | Vqneg | Vtrn | VcmpZero | Vabs | Vneg | Vmovn | Vqmovun | Vqmovn | VshllMax => {
            size < 3 && (!float || size == 2)
        }
        Vuzp | Vzip => size < 2 || (size == 2 && x.q),
        VcvtHalf => size == 1,
        Vrint | VcvtRound | Vrecpe | Vrsqrte | VcvtInt => size == 2,
        _ => true,
    };
    if !ok {
        return None;
    }
    x.op = op;
    x.imm = imm;
    x.float = float;
    Some(x)
}

/// A7.10: element and structure loads/stores.
fn neon_ldst(w: u32) -> Option<NeonMem> {
    let load = bit(w, 21);
    let rn = r(w, 16);
    let rm = r(w, 0);
    let d = dreg(f(w, 12, 4), bit(w, 22));
    if !bit(w, 23) {
        // multiple elements
        let ty = f(w, 8, 4);
        let (elems, regs, inc) = match ty {
            0b0111 => (1, 1, 1),
            0b1010 => (1, 2, 1),
            0b0110 => (1, 3, 1),
            0b0010 => (1, 4, 1),
            0b1000 => (2, 1, 1),
            0b1001 => (2, 1, 2),
            0b0011 => (2, 2, 2),
            0b0100 => (3, 1, 1),
            0b0101 => (3, 1, 2),
            0b0000 => (4, 1, 1),
            0b0001 => (4, 1, 2),
            _ => return None,
        };
        let align = match f(w, 4, 2) {
            0 => 0,
            a => 4u16 << a,
        };
        return Some(NeonMem {
            load,
            elems,
            kind: NeonMemKind::Multiple { regs },
            d,
            inc,
            size: f(w, 6, 2) as u8,
            rn,
            rm,
            align,
        });
    }
    let size = f(w, 10, 2);
    let elems = (f(w, 8, 2) + 1) as u8;
    if size == 3 {
        // to all lanes (loads only)
        if !load {
            return None;
        }
        let sz = f(w, 6, 2) as u8;
        let t = bit(w, 5);
        let (regs, inc) = if elems == 1 { (if t { 2 } else { 1 }, 1) } else { (1, if t { 2 } else { 1 }) };
        let align = if bit(w, 4) { (1u16 << sz) * elems as u16 } else { 0 };
        return Some(NeonMem { load, elems, kind: NeonMemKind::AllLanes { regs }, d, inc, size: sz, rn, rm, align });
    }
    let ia = f(w, 4, 4);
    let index = (ia >> (size + 1)) as u8;
    let inc = if size > 0 && (ia >> size) & 1 == 1 && elems > 1 { 2 } else { 1 };
    Some(NeonMem { load, elems, kind: NeonMemKind::Lane { index }, d, inc, size: size as u8, rn, rm, align: 0 })
}

/// A control-flow summary of a decoded instruction, for analysis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Next,
    /// B (conditional when the instruction is).
    Branch(u32),
    Call(u32),
    /// BLX #imm into Thumb code.
    CallThumb(u32),
    IndirectCall,
    /// Writes PC from a register or memory other than a return.
    IndirectJump,
    /// BX LR, POP {..., pc}, LDR pc, [sp], #4, MOV pc, lr.
    Return,
    /// SVC/BKPT/UDF and the like keep going; this is for undefined words.
    Stop,
}

impl Insn {
    /// Whether the instruction executes only under a condition.
    pub fn conditional(&self) -> bool {
        self.cond != AL
    }

    /// The instruction's effect on control flow. Conditional instructions
    /// report what they do when they execute.
    pub fn flow(&self) -> Flow {
        match self.op {
            Op::B { link: false, target } => Flow::Branch(target),
            Op::B { link: true, target } => Flow::Call(target),
            Op::BlxImm { target } => Flow::CallThumb(target),
            Op::Bx { rm: 14 } => Flow::Return,
            Op::Bx { .. } => Flow::IndirectJump,
            Op::BlxReg { .. } => Flow::IndirectCall,
            Op::Udf { .. } => Flow::Stop,
            Op::Block { load: true, regs, rn, .. } if regs & 0x8000 != 0 => {
                if rn == 13 { Flow::Return } else { Flow::IndirectJump }
            }
            Op::Mem { load: true, rt: 15, addr, .. } => {
                if addr.rn == 13 && !addr.pre && addr.offset == Offset::Imm(4) { Flow::Return } else { Flow::IndirectJump }
            }
            Op::Dp { op, rd: 15, operand, .. } if !op.is_test() => {
                if op == DpOp::Mov && operand == (Operand::Reg { rm: 14, shift: Shift::Lsl, amount: 0 }) {
                    Flow::Return
                } else {
                    Flow::IndirectJump
                }
            }
            _ => Flow::Next,
        }
    }

    /// The address a PC-relative load reads (LDR/LDRB/LDRH/LDRD/VLDR with
    /// rn = pc and an immediate offset): literal-pool words.
    pub fn literal(&self, pc: u32) -> Option<(u32, u32)> {
        let base = pc.wrapping_add(8);
        match self.op {
            Op::Mem { load: true, size, addr: Addr { rn: 15, offset: Offset::Imm(off), pre: true, writeback: false }, .. } => {
                let bytes = match size {
                    Size::Byte => 1,
                    Size::Half => 2,
                    Size::Word => 4,
                    Size::Double => 8,
                };
                Some((base.wrapping_add(off as u32), bytes))
            }
            Op::VMem { load: true, vd, rn: 15, imm } => Some(((base & !3).wrapping_add(imm as u32), if vd.double { 8 } else { 4 })),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(w: u32) -> Op {
        decode(w, 0x1000).unwrap_or_else(|| panic!("{w:08x} did not decode")).op
    }

    #[test]
    fn swp_is_undefined() {
        // swp r0, r1, [r2] / swpb
        assert!(decode(0xE102_0091, 0x1000).is_none());
        assert!(decode(0xE142_0091, 0x1000).is_none());
    }

    #[test]
    fn neon_two_misc_sizes() {
        // vqabs.s64 (size 3) is UNDEFINED; vqabs.s32 and vrev64.32 decode.
        assert!(decode(0xF3BC_0701, 0x1000).is_none());
        assert!(decode(0xF3B8_0701, 0x1000).is_some());
        assert!(decode(0xF3B8_0000, 0x1000).is_some());
        // vcnt.16 is UNDEFINED, vcnt.8 decodes.
        assert!(decode(0xF3B4_0500, 0x1000).is_none());
        assert!(decode(0xF3B0_0500, 0x1000).is_some());
    }

    #[test]
    fn data_processing() {
        // add r0, r1, r2
        assert_eq!(d(0xE081_0002), Op::Dp { op: DpOp::Add, s: false, rd: 0, rn: 1, operand: Operand::Reg { rm: 2, shift: Shift::Lsl, amount: 0 } });
        // subs r3, r3, #1
        assert_eq!(d(0xE253_3001), Op::Dp { op: DpOp::Sub, s: true, rd: 3, rn: 3, operand: Operand::Imm { value: 1, rotated: false } });
        // cmp r0, #0
        assert!(matches!(d(0xE350_0000), Op::Dp { op: DpOp::Cmp, s: true, rn: 0, .. }));
        // mov r0, #0xff000000 (0xff ror 8)
        assert_eq!(d(0xE3A0_04FF), Op::Dp { op: DpOp::Mov, s: false, rd: 0, rn: 0, operand: Operand::Imm { value: 0xFF00_0000, rotated: true } });
        // mov r0, r1, lsr #32 (imm5 = 0)
        assert_eq!(d(0xE1A0_0021), Op::Dp { op: DpOp::Mov, s: false, rd: 0, rn: 0, operand: Operand::Reg { rm: 1, shift: Shift::Lsr, amount: 32 } });
        // mov r0, r1, rrx
        assert_eq!(d(0xE1A0_0061), Op::Dp { op: DpOp::Mov, s: false, rd: 0, rn: 0, operand: Operand::Reg { rm: 1, shift: Shift::Rrx, amount: 1 } });
        // orr r0, r1, r2, lsl r3
        assert_eq!(d(0xE181_0312), Op::Dp { op: DpOp::Orr, s: false, rd: 0, rn: 1, operand: Operand::RegShiftReg { rm: 2, shift: Shift::Lsl, rs: 3 } });
        // movw r0, #0x1234 / movt r0, #0x5678
        assert_eq!(d(0xE301_0234), Op::Movw { rd: 0, imm: 0x1234 });
        assert_eq!(d(0xE345_0678), Op::Movt { rd: 0, imm: 0x5678 });
        // conditional: addne r0, r0, #1
        let i = decode(0x1280_0001, 0).unwrap();
        assert_eq!(i.cond, 1);
        assert!(i.conditional());
    }

    #[test]
    fn multiplies_and_media() {
        // mul r0, r1, r2: cond 0000 000S Rd 0000 Rm 1001 Rn
        assert_eq!(d(0xE000_0291), Op::Mul { op: MulOp::Mul, s: false, rd: 0, rn: 1, rm: 2, ra: 0 });
        // mla r0, r1, r2, r3
        assert_eq!(d(0xE020_3291), Op::Mul { op: MulOp::Mla, s: false, rd: 0, rn: 1, rm: 2, ra: 3 });
        // umull r0, r1, r2, r3 (RdLo r0, RdHi r1)
        assert_eq!(d(0xE081_0392), Op::Mul { op: MulOp::Umull, s: false, rd: 1, rn: 2, rm: 3, ra: 0 });
        // smull r0, r1, r2, r3
        assert!(matches!(d(0xE0C1_0392), Op::Mul { op: MulOp::Smull, rd: 1, ra: 0, .. }));
        // sdiv r0, r1, r2: cond 0111 0001 Rd 1111 Rm 0001 Rn
        assert_eq!(d(0xE710_F211), Op::Div { signed: true, rd: 0, rn: 1, rm: 2 });
        assert_eq!(d(0xE730_F211), Op::Div { signed: false, rd: 0, rn: 1, rm: 2 });
        // clz r0, r1
        assert_eq!(d(0xE16F_0F11), Op::Clz { rd: 0, rm: 1 });
        // crc32b r1, r1, r2 (Monster Hunter Generations Ultimate); crc32cw r2, r3, r4
        assert_eq!(d(0xE101_1042), Op::Crc32 { rd: 1, rn: 1, rm: 2, bytes: 1, c: false });
        assert_eq!(d(0xE143_2244), Op::Crc32 { rd: 2, rn: 3, rm: 4, bytes: 4, c: true });
        // uxtb r0, r1 / sxth r2, r3, ror #8 / uxtah r0, r1, r2
        assert_eq!(d(0xE6EF_0071), Op::Extend { signed: false, op: ExtendOp::B, rd: 0, rn: 15, rm: 1, rot: 0 });
        assert_eq!(d(0xE6BF_2473), Op::Extend { signed: true, op: ExtendOp::H, rd: 2, rn: 15, rm: 3, rot: 8 });
        assert_eq!(d(0xE6F1_0072), Op::Extend { signed: false, op: ExtendOp::H, rd: 0, rn: 1, rm: 2, rot: 0 });
        // rev r0, r1 / rev16 / rbit
        assert_eq!(d(0xE6BF_0F31), Op::Rev { op: RevOp::Rev, rd: 0, rm: 1 });
        assert_eq!(d(0xE6BF_0FB1), Op::Rev { op: RevOp::Rev16, rd: 0, rm: 1 });
        assert_eq!(d(0xE6FF_0F31), Op::Rev { op: RevOp::Rbit, rd: 0, rm: 1 });
        // ubfx r0, r1, #4, #8: cond 0111 111 widthm1 Rd lsb 101 Rn
        assert_eq!(d(0xE7E7_0251), Op::Bfx { signed: false, rd: 0, rn: 1, lsb: 4, width: 8 });
        // bfi r0, r1, #8, #4 (msb 11) / bfc r0, #0, #16
        assert_eq!(d(0xE7CB_0411), Op::Bfi { rd: 0, rn: 1, lsb: 8, msb: 11 });
        assert_eq!(d(0xE7CF_001F), Op::Bfi { rd: 0, rn: 15, lsb: 0, msb: 15 });
        // usat r0, #8, r1
        assert!(matches!(d(0xE6E8_0011), Op::Sat { signed: false, sat: 8, rd: 0, rn: 1, .. }));
        // smulbb r0, r1, r2
        assert_eq!(d(0xE160_0281), Op::HalfMul { op: HalfMulOp::Smul, x: false, y: false, rd: 0, rn: 1, rm: 2, ra: 0 });
        // smmul r0, r1, r2 (ra = 15)
        assert_eq!(d(0xE750_F211), Op::HalfMul { op: HalfMulOp::Smmla, x: false, y: false, rd: 0, rn: 1, rm: 2, ra: 15 });
    }

    #[test]
    fn loads_and_stores() {
        // ldr r0, [r1, #4]
        assert_eq!(
            d(0xE591_0004),
            Op::Mem { load: true, size: Size::Word, signed: false, rt: 0, addr: Addr { rn: 1, offset: Offset::Imm(4), pre: true, writeback: false }, user: false }
        );
        // str r0, [sp, #-4]!  (push {r0})
        assert_eq!(
            d(0xE52D_0004),
            Op::Mem { load: false, size: Size::Word, signed: false, rt: 0, addr: Addr { rn: 13, offset: Offset::Imm(-4), pre: true, writeback: true }, user: false }
        );
        // ldr r0, [r1], #4 (post-indexed)
        assert!(matches!(d(0xE491_0004), Op::Mem { addr: Addr { pre: false, writeback: true, .. }, user: false, .. }));
        // ldrb r0, [r1, r2, lsl #2]
        assert_eq!(
            d(0xE7D1_0102),
            Op::Mem { load: true, size: Size::Byte, signed: false, rt: 0, addr: Addr { rn: 1, offset: Offset::Reg { rm: 2, shift: Shift::Lsl, amount: 2, sub: false }, pre: true, writeback: false }, user: false }
        );
        // ldrh r0, [r1, #2] / ldrsh / ldrsb / ldrd r2, [r3, #8] / strd
        assert!(matches!(d(0xE1D1_00B2), Op::Mem { load: true, size: Size::Half, signed: false, addr: Addr { offset: Offset::Imm(2), .. }, .. }));
        assert!(matches!(d(0xE1D1_00F2), Op::Mem { load: true, size: Size::Half, signed: true, .. }));
        assert!(matches!(d(0xE1D1_00D2), Op::Mem { load: true, size: Size::Byte, signed: true, .. }));
        assert!(matches!(d(0xE1C3_20D8), Op::Mem { load: true, size: Size::Double, rt: 2, addr: Addr { rn: 3, offset: Offset::Imm(8), .. }, .. }));
        assert!(matches!(d(0xE1C3_20F8), Op::Mem { load: false, size: Size::Double, rt: 2, .. }));
        // ldr r0, [pc, #8] -> literal at pc + 16
        let i = decode(0xE59F_0008, 0x1000).unwrap();
        assert_eq!(i.literal(0x1000), Some((0x1010, 4)));
        // push {r4, lr} = stmdb sp!, {r4, lr}; pop {r4, pc}
        assert_eq!(d(0xE92D_4010), Op::Block { load: false, rn: 13, regs: 0x4010, up: false, before: true, writeback: true, user: false });
        let pop = decode(0xE8BD_8010, 0).unwrap();
        assert_eq!(pop.flow(), Flow::Return);
        // ldrex r0, [r1] / strex r2, r0, [r1] / ldrexd r0, r1, [r2]
        assert_eq!(d(0xE191_0F9F), Op::LoadEx { size: Size::Word, rt: 0, rn: 1, exclusive: true, acquire: false });
        assert_eq!(d(0xE181_2F90), Op::StoreEx { size: Size::Word, rd: 2, rt: 0, rn: 1, exclusive: true, release: false });
        assert_eq!(d(0xE1B2_0F9F), Op::LoadEx { size: Size::Double, rt: 0, rn: 2, exclusive: true, acquire: false });
        // lda r0, [r1] (ARMv8)
        assert_eq!(d(0xE191_0C9F), Op::LoadEx { size: Size::Word, rt: 0, rn: 1, exclusive: false, acquire: true });
    }

    #[test]
    fn branches_and_system() {
        // b . (offset -2 words -> pc + 8 - 8)
        assert_eq!(decode(0xEAFF_FFFE, 0x1000).unwrap().op, Op::B { link: false, target: 0x1000 });
        // bl +0x100
        assert_eq!(decode(0xEB00_003E, 0x1000).unwrap().op, Op::B { link: true, target: 0x1100 });
        // blx #imm with H
        assert_eq!(decode(0xFB00_0000, 0x1000).unwrap().op, Op::BlxImm { target: 0x100A });
        assert_eq!(decode(0xE12F_FF1E, 0).unwrap().flow(), Flow::Return);
        assert_eq!(d(0xE12F_FF33), Op::BlxReg { rm: 3 });
        assert_eq!(decode(0xE1A0_F00E, 0).unwrap().flow(), Flow::Return); // mov pc, lr
        assert_eq!(decode(0xE49D_F004, 0).unwrap().flow(), Flow::Return); // ldr pc, [sp], #4
        assert_eq!(decode(0x979F_F100, 0).unwrap().flow(), Flow::IndirectJump); // ldrls pc, [pc, r0, lsl #2]
        assert_eq!(decode(0x908F_F100, 0).unwrap().flow(), Flow::IndirectJump); // addls pc, pc, r0, lsl #2
        assert_eq!(d(0xEF00_0026), Op::Svc { imm: 0x26 });
        assert_eq!(d(0xE120_0070), Op::Bkpt { imm: 0 });
        assert_eq!(d(0xE7F0_00F0), Op::Udf { imm: 0 });
        assert_eq!(d(0xF57F_F05B), Op::Barrier { op: Barrier::Dmb, option: 0xB });
        assert_eq!(d(0xF57F_F01F), Op::Clrex);
        assert_eq!(d(0xE320_F000), Op::Hint(Hint::Nop));
        assert_eq!(d(0xF5D1_F000), Op::Hint(Hint::Prefetch)); // pld [r1]
        // mrc p15, 0, r0, c13, c0, 3 (TPIDRURO)
        assert_eq!(d(0xEE1D_0F70), Op::Coproc { load: true, cp: 15, opc1: 0, rt: 0, crn: 13, crm: 0, opc2: 3 });
        // mrs r0, apsr / msr apsr_nzcvq, r0
        assert_eq!(d(0xE10F_0000), Op::Mrs { rd: 0, spsr: false });
        assert_eq!(d(0xE128_F000), Op::MsrReg { mask: 8, rn: 0, spsr: false });
    }

    #[test]
    fn vfp() {
        let s = |n| VReg { double: false, n };
        let dd = |n| VReg { double: true, n };
        // vadd.f32 s0, s1, s2: 1110 1110 0D11 Vn Vd 1010 N0M0 Vm
        assert_eq!(d(0xEE30_0A81), Op::Vfp { op: VfpOp::Vadd, vd: s(0), vn: s(1), vm: s(2) });
        // vmul.f64 d0, d1, d2
        assert_eq!(d(0xEE21_0B02), Op::Vfp { op: VfpOp::Vmul, vd: dd(0), vn: dd(1), vm: dd(2) });
        // vsub.f32 s0, s0, s1
        assert_eq!(d(0xEE30_0A60), Op::Vfp { op: VfpOp::Vsub, vd: s(0), vn: s(0), vm: s(1) });
        // vdiv.f32 s0, s1, s2
        assert_eq!(d(0xEE80_0A81), Op::Vfp { op: VfpOp::Vdiv, vd: s(0), vn: s(1), vm: s(2) });
        // vsqrt.f64 d0, d1
        assert!(matches!(d(0xEEB1_0BC1), Op::Vfp { op: VfpOp::Vsqrt, .. }));
        // vmov.f32 s0, #1.0 (imm8 0x70)
        assert_eq!(d(0xEEB7_0A00), Op::VmovImm { vd: s(0), bits: 0x3F80_0000 });
        assert_eq!(d(0xEEB7_0B00), Op::VmovImm { vd: dd(0), bits: 0x3FF0_0000_0000_0000 });
        // vcmpe.f32 s0, #0 / vmrs APSR_nzcv, fpscr
        assert_eq!(d(0xEEB5_0AC0), Op::Vcmp { e: true, vd: s(0), vm: s(0), with_zero: true });
        assert_eq!(d(0xEEF1_FA10), Op::Vmrs { rt: 15, reg: 1 });
        // vcvt.f64.f32 d0, s0 / vcvt.s32.f32 s0, s0 / vcvt.f32.s32 s0, s0
        assert_eq!(d(0xEEB7_0AC0), Op::Vcvt { op: VcvtOp::F32F64, vd: dd(0), vm: s(0) });
        assert_eq!(d(0xEEBD_0AC0), Op::Vcvt { op: VcvtOp::FpToInt { signed: true, round_zero: true }, vd: s(0), vm: s(0) });
        assert_eq!(d(0xEEB8_0AC0), Op::Vcvt { op: VcvtOp::IntToFp { signed: true }, vd: s(0), vm: s(0) });
        // vldr s0, [r0, #4] / vstr d8, [sp, #-8] / vpush {d8-d9}
        assert_eq!(d(0xED90_0A01), Op::VMem { load: true, vd: s(0), rn: 0, imm: 4 });
        assert_eq!(d(0xED0D_8B02), Op::VMem { load: false, vd: dd(8), rn: 13, imm: -8 });
        assert_eq!(d(0xED2D_8B04), Op::VBlock { load: false, vd: dd(8), count: 2, rn: 13, up: false, writeback: true });
        // vmov s0, r0 / vmov r0, s1 / vmov d0, r0, r1 / vmov.32 r0, d0[1]
        assert_eq!(d(0xEE00_0A10), Op::VmovCoreS { to_core: false, rt: 0, sn: 0 });
        assert_eq!(d(0xEE10_0A90), Op::VmovCoreS { to_core: true, rt: 0, sn: 1 });
        assert_eq!(d(0xEC41_0B10), Op::VmovCore2 { to_core: false, rt: 0, rt2: 1, vm: 0, pair_s: false });
        assert_eq!(d(0xEE30_0B10), Op::VmovScalar { to_core: true, rt: 0, dn: 0, size: 2, index: 1, unsigned: false });
        // vdup.32 q0, r0
        assert_eq!(d(0xEEA0_0B10), Op::VdupCore { q: true, d: 0, rt: 0, size: 2 });
        // vfma.f32 s0, s1, s2
        assert_eq!(d(0xEEA0_0A81), Op::Vfp { op: VfpOp::Vfma, vd: s(0), vn: s(1), vm: s(2) });
        // ARMv8: vrintm.f32 s0, s1 / vselgt.f32 s0, s1, s2 / vmaxnm.f32
        assert_eq!(d(0xFEBB_0A60), Op::Vrint { mode: 7, vd: s(0), vm: s(1) });
        assert_eq!(d(0xFE30_0A81), Op::Vsel { cc: 3, vd: s(0), vn: s(1), vm: s(2) });
        assert_eq!(d(0xFE80_0A81), Op::Vfp { op: VfpOp::Vmaxnm, vd: s(0), vn: s(1), vm: s(2) });
    }

    #[test]
    fn neon() {
        let n = |w| match d(w) {
            Op::Neon(x) => x,
            o => panic!("{w:08x}: {o:?}"),
        };
        // vadd.i32 q0, q1, q2: 1111 0010 0D10 Vn Vd 1000 NQM0 Vm
        let x = n(0xF222_0844);
        assert_eq!((x.op, x.q, x.size, x.d, x.n, x.m, x.float), (NeonOp::Vadd, true, 2, 0, 2, 4, false));
        // vadd.f32 q0, q1, q2
        let x = n(0xF202_0D44);
        assert_eq!((x.op, x.float), (NeonOp::Vadd, true));
        // vmul.f32 d0, d1, d2
        assert_eq!(n(0xF301_0D12).op, NeonOp::Vmul);
        // veor q0, q0, q0 / vorr d0, d1, d1 (vmov)
        assert_eq!(n(0xF300_0150).op, NeonOp::Veor);
        assert_eq!(n(0xF221_0111).op, NeonOp::Vorr);
        // vmov.i32 q0, #0 / vmov.i8 d0, #0xff
        let x = n(0xF280_0050);
        assert_eq!((x.op, x.imm, x.imm_hi), (NeonOp::VmovImm, 0, 0));
        let x = n(0xF387_0E1F);
        assert_eq!((x.op, x.imm, x.imm_hi), (NeonOp::VmovImm, 0xFFFF_FFFF, 0xFFFF_FFFF));
        // vshr.u32 q0, q1, #8: imm6 = 64 - 8 for 32-bit = 0b111000 (56 -> 32 + 24)
        let x = n(0xF3B8_0052);
        assert_eq!((x.op, x.size, x.imm, x.u), (NeonOp::Vshr, 2, 8, true));
        // vshl.i32 q0, q1, #3
        let x = n(0xF2A3_0552);
        assert_eq!((x.op, x.size, x.imm), (NeonOp::VshlImm, 2, 3));
        // vmovl.u16 q0, d1 (vshll #0)
        let x = n(0xF390_0A11);
        assert_eq!((x.op, x.size, x.imm), (NeonOp::Vshll, 1, 0));
        // vmull.s16 q0, d1, d2
        assert_eq!(n(0xF291_0C02).op, NeonOp::Vmull);
        // vmul.f32 q0, q1, d2[1]: 1111 0011 1D10 Vn Vd 100F N1M0 Vm
        let x = n(0xF3A2_0962);
        assert_eq!((x.op, x.float, x.m, x.imm, x.q), (NeonOp::Vmul, true, 2, 1, true));
        // vext.8 q0, q1, q2, #4
        let x = n(0xF2B2_0444);
        assert_eq!((x.op, x.imm), (NeonOp::Vext, 4));
        // vrev64.32 q0, q1 / vmvn q0, q1 / vneg.f32 q0, q1 / vcvt.f32.s32 q0, q1
        assert_eq!(n(0xF3B8_0042).op, NeonOp::Vrev64);
        assert_eq!(n(0xF3B0_05C2).op, NeonOp::Vmvn);
        assert_eq!((n(0xF3B9_07C2).op, n(0xF3B9_07C2).float), (NeonOp::Vneg, true));
        assert_eq!((n(0xF3B9_03C2).op, n(0xF3B9_03C2).float), (NeonOp::Vneg, false));
        let x = n(0xF3BB_0642);
        assert_eq!((x.op, x.imm), (NeonOp::VcvtInt, 0));
        // vrecpe.f32 q8, q2 / vrsqrte.f32 q8, q2
        let x = n(0xF3FB_0544);
        assert_eq!((x.op, x.float), (NeonOp::Vrecpe, true));
        assert_eq!(n(0xF3FB_05C4).op, NeonOp::Vrsqrte);
        // vzip.32 q0, q1 / vmovn.i32 d0, q1
        assert_eq!(n(0xF3BA_01C2).op, NeonOp::Vzip);
        assert_eq!(n(0xF3B6_0202).op, NeonOp::Vmovn);
        // vdup.32 q0, d1[1]
        let x = n(0xF3BC_0C41);
        assert_eq!((x.op, x.size, x.imm), (NeonOp::VdupScalar, 2, 1));
        // vtbl.8 d0, {d1, d2}, d3
        let x = n(0xF3B1_0903);
        assert_eq!((x.op, x.imm), (NeonOp::Vtbl, 2));
    }

    #[test]
    fn neon_memory() {
        let n = |w| match d(w) {
            Op::NeonMem(x) => x,
            o => panic!("{w:08x}: {o:?}"),
        };
        // vld1.32 {d0, d1}, [r0]! : 1111 0100 0D10 Rn Vd 1010 size align Rm(13)
        let x = n(0xF420_0A8D);
        assert_eq!((x.load, x.elems, x.kind, x.size, x.rn, x.rm), (true, 1, NeonMemKind::Multiple { regs: 2 }, 2, 0, 13));
        // vst1.8 {d0}, [r1]
        let x = n(0xF401_070F);
        assert_eq!((x.load, x.kind, x.size), (false, NeonMemKind::Multiple { regs: 1 }, 0));
        // vld1.32 {d0[1]}, [r0]
        let x = n(0xF4A0_088F);
        assert_eq!((x.kind, x.size), (NeonMemKind::Lane { index: 1 }, 2));
        // vld1.32 {d0[]}, [r0]
        let x = n(0xF4A0_0C8F);
        assert_eq!((x.kind, x.size), (NeonMemKind::AllLanes { regs: 1 }, 2));
        // vld4.8 {d0-d3}, [r0]
        let x = n(0xF420_000F);
        assert_eq!((x.elems, x.inc), (4, 1));
    }

    #[test]
    fn unallocated() {
        // UDF in the unconditional space and undefined coprocessor ops
        assert!(decode(0xF7F0_00F0, 0).is_none());
        // 0x00000000 is andeq r0, r0, r0: a valid instruction
        assert!(decode(0, 0).is_some());
    }
}
