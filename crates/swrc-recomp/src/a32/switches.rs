//! Switch bounds that the straight-line scan in `analyze::switch_bound`
//! can't see: found after a function is walked, by following the paths
//! into the switch backwards through its predecessor blocks.
//!
//! Forms handled (all from TMS):
//! - the bound check is in a predecessor: `cmp rI, #n; bls switch`, or the
//!   `bhi default` is before a branch that joins the switch's block;
//! - the compare is on a shifted copy: `lsr rT, rI, #k; cmp rT, #n; bhi`
//!   (bound (n + 1) << k);
//! - the compare is against a register holding a constant:
//!   `movw rK, #n; cmp rI, rK; bhi`;
//! - the index is masked: `and rI, rX, #2^k-1`, `ubfx rI, rX, #l, #k`,
//!   `uxtb rI, rX`;
//! - a 64-bit bound: `rsbs rT, rI, #n; rscs rU, rH, #0; blo default`;
//! - and, for tables of offsets placed right after their jump, when no
//!   bound is found: the table's own shape (entries up to the first case
//!   the table jumps to, each a word-aligned address in the module's text).

use super::analyze::{Function, dec, writes};
use super::decode::{AL, Addr, DpOp, ExtendOp, Insn, Offset, Op, Operand, Shift, Size};
use super::lift::Flow;
use crate::image::Image;
use std::collections::{BTreeMap, BTreeSet};

const CS: u8 = 2;
const CC: u8 = 3;
const LS: u8 = 9;

/// Largest table taken from a bound.
const MAX_CASES: u32 = 4096;
/// Largest table taken by its shape alone (no bound found).
pub const MAX_SHAPE_CASES: usize = 256;

/// Branch sources by target, inside one walked function.
pub struct Preds {
    into: BTreeMap<u64, Vec<u64>>,
}

impl Preds {
    pub fn of(f: &Function) -> Preds {
        let mut into: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (&a, l) in &f.insns {
            if let Flow::Branch(t) = l.flow
                && f.insns.contains_key(&(t as u64))
            {
                into.entry(t as u64).or_default().push(a);
            }
        }
        for (&a, ts) in &f.jump_tables {
            for t in ts {
                into.entry(*t).or_default().push(a);
            }
        }
        Preds { into }
    }
}

/// Whether control reaches `a + 4` by falling through from `a`.
fn falls_through(f: &Function, a: u64) -> bool {
    match f.insns.get(&a) {
        Some(l) => l.cond.is_some() || matches!(l.flow, Flow::Next | Flow::Call(_) | Flow::IndirectCall),
        None => false,
    }
}

/// The comparison waiting for its register to turn out to be the index
/// (or for its right-hand register's constant).
#[derive(Clone, Copy, Debug)]
struct Pending {
    reg: u8,
    /// The compared register is the index shifted right by this much.
    shift: u8,
    rhs: Rhs,
    /// The condition known to hold after the compare.
    cond: u8,
}

#[derive(Clone, Copy, Debug)]
enum Rhs {
    Imm(u32),
    Reg(u8),
}

#[derive(Clone, Debug)]
struct State {
    /// Registers holding the index.
    regs: u16,
    /// Stack slots holding the index (unoptimised code).
    slots: Vec<i32>,
    /// A condition known to hold on the flags at this point.
    known: Option<u8>,
    pending: Option<Pending>,
}

enum Step {
    Go,
    Done(u32),
    Fail,
}

fn bit(r: u8) -> u16 {
    if r < 16 { 1 << r } else { 0 }
}

/// The bound a compare gives when `cond` is known to hold after it:
/// `x <= n` (LS) gives n + 1 cases, `x < n` (CC) n.
fn bound_of(cond: u8, n: u32, shift: u8) -> Option<u32> {
    let cases = match cond {
        LS => n.checked_add(1)?,
        CC => n,
        _ => return None,
    };
    let cases = (cases as u64) << shift;
    (cases > 0 && cases <= MAX_CASES as u64).then_some(cases as u32)
}

impl State {
    fn index(&self, r: u8) -> bool {
        self.regs & bit(r) != 0
    }

    /// A pending compare that is now complete.
    fn settle(&mut self) -> Option<u32> {
        let p = self.pending?;
        if let Rhs::Imm(n) = p.rhs
            && self.index(p.reg)
        {
            return bound_of(p.cond, n, p.shift);
        }
        None
    }

    /// One instruction at `a`, seen going backwards.
    fn step(&mut self, img: &Image, a: u64, i: &Insn) -> Step {
        let al = i.cond == AL;
        // Flag setters: compares consume a known condition.
        let sets_flags = match i.op {
            Op::Dp { s, rd, .. } => s && rd != 15,
            Op::Mul { s, .. } => s,
            Op::Vmrs { rt: 15, .. } | Op::MsrReg { .. } | Op::MsrImm { .. } => true,
            _ => false,
        };
        if sets_flags && al {
            if let Some(k) = self.known.take() {
                let mut new = None;
                match i.op {
                    Op::Dp { op: DpOp::Cmp, rn, operand: Operand::Imm { value, .. }, .. } => {
                        new = Some(Pending { reg: rn, shift: 0, rhs: Rhs::Imm(value), cond: k });
                    }
                    Op::Dp { op: DpOp::Cmp, rn, operand: Operand::Reg { rm, shift: Shift::Lsl, amount: 0 }, .. } if rm < 15 => {
                        new = Some(Pending { reg: rn, shift: 0, rhs: Rhs::Reg(rm), cond: k });
                    }
                    // rsbs rT, rI, #n: C = (n >= rI), so CS gives n + 1 cases.
                    Op::Dp { op: DpOp::Rsb, rn, operand: Operand::Imm { value, .. }, .. } if k == CS => {
                        new = Some(Pending { reg: rn, shift: 0, rhs: Rhs::Imm(value), cond: LS });
                    }
                    // The high half of a 64-bit `n - x`: the low half is the
                    // instruction before (rsbs rT, rI, #n).
                    Op::Dp { op: DpOp::Rsc, operand: Operand::Imm { value: 0, .. }, .. } if k == CS => {
                        if let Some(p) = a.checked_sub(4).and_then(|p| dec(img, p))
                            && p.cond == AL
                            && let Op::Dp { op: DpOp::Rsb, s: true, rn, operand: Operand::Imm { value, .. }, .. } = p.op
                        {
                            new = Some(Pending { reg: rn, shift: 0, rhs: Rhs::Imm(value), cond: LS });
                        }
                    }
                    _ => {}
                }
                if let Some(p) = new
                    && self.pending.is_none()
                    && matches!(p.cond, LS | CC)
                {
                    self.pending = Some(p);
                    if let Some(n) = self.settle() {
                        return Step::Done(n);
                    }
                }
            }
        }
        // Calls clobber r0-r3, r12, lr and the flags.
        if let Op::B { link: true, .. } | Op::BlxReg { .. } = i.op {
            let clobbered: u16 = 0b0101_0000_0000_1111;
            if self.regs & clobbered != 0 || self.pending.is_some_and(|p| bit(p.reg) & clobbered != 0) {
                return Step::Fail;
            }
            self.known = None;
            return Step::Go;
        }
        // A conditional branch passed on its fall-through path: its
        // condition is false here.
        if let Op::B { link: false, .. } | Op::Bx { .. } = i.op {
            if !al {
                let k = i.cond ^ 1;
                if self.known.is_none() || matches!(k, LS | CC | CS) {
                    self.known = Some(k);
                }
            }
            return Step::Go;
        }
        // Stack slots holding the index.
        if let Op::Mem { load: false, size: Size::Word, rt, addr: Addr { rn: 13, offset: Offset::Imm(k), pre: true, writeback: false }, .. } = i.op
            && rt < 15
            && self.slots.contains(&k)
        {
            self.regs |= bit(rt);
            return Step::Go;
        }
        let Some(w) = writes(&i.op) else {
            // Other writers the table doesn't list: a write we can't see
            // to an index register ends the search.
            return match i.op {
                Op::Block { load: true, regs, .. } if regs & self.regs != 0 => Step::Fail,
                _ => Step::Go,
            };
        };
        if w >= 15 {
            return Step::Go;
        }
        // The pending compare's registers.
        if let Some(mut p) = self.pending {
            if let Rhs::Reg(k) = p.rhs
                && k == w
            {
                let c = match i.op {
                    Op::Dp { op: DpOp::Mov, operand: Operand::Imm { value, .. }, .. } => Some(value),
                    Op::Movw { imm, .. } => Some(imm as u32),
                    _ => None,
                };
                match c {
                    Some(v) if al => p.rhs = Rhs::Imm(v),
                    _ => return Step::Fail,
                }
                self.pending = Some(p);
                return match self.settle() {
                    Some(n) => Step::Done(n),
                    None => Step::Go,
                };
            }
            if p.reg == w && !self.index(w) {
                if !al {
                    return Step::Fail;
                }
                match i.op {
                    Op::Dp { op: DpOp::Mov, s: false, operand: Operand::Reg { rm, shift: Shift::Lsl, amount: 0 }, .. } if rm < 15 => {
                        p.reg = rm;
                    }
                    Op::Dp { op: DpOp::Mov, s: false, operand: Operand::Reg { rm, shift: Shift::Lsr, amount }, .. } if rm < 15 && amount < 32 => {
                        p.reg = rm;
                        p.shift += amount;
                    }
                    _ => return Step::Fail,
                }
                self.pending = Some(p);
                return match self.settle() {
                    Some(n) => Step::Done(n),
                    None => Step::Go,
                };
            }
        }
        if !self.index(w) {
            return Step::Go;
        }
        if !al {
            return Step::Fail;
        }
        // A write of the index: a mask bounds it; a copy moves it.
        let masked = |n: u64| (n > 0 && n <= MAX_CASES as u64).then_some(n as u32);
        let others = self.regs & !bit(w);
        let only = |n: Option<u32>| match n {
            Some(n) => Step::Done(n),
            None => Step::Fail,
        };
        match i.op {
            Op::Dp { op: DpOp::And, s: false, operand: Operand::Imm { value, .. }, .. } => {
                if value.wrapping_add(1) & value == 0 {
                    return only(masked(value as u64 + 1));
                }
                Step::Fail
            }
            Op::Bfx { width, .. } => only(masked(1u64 << width)),
            Op::Extend { op: ExtendOp::B, signed: false, rn: 15, rot: 0, .. } => only(masked(256)),
            Op::Dp { op: DpOp::Mov, s: false, operand: Operand::Reg { rm, shift: Shift::Lsr, amount }, .. }
                if rm < 15 && amount >= 20 && amount < 32 =>
            {
                only(masked(1u64 << (32 - amount)))
            }
            Op::Dp { op: DpOp::Mov, s: false, operand: Operand::Reg { rm, shift: Shift::Lsl, amount: 0 }, .. } if rm < 15 => {
                self.regs = others | bit(rm);
                match self.settle() {
                    Some(n) => Step::Done(n),
                    None => Step::Go,
                }
            }
            Op::Mem { load: true, size: Size::Word, addr: Addr { rn: 13, offset: Offset::Imm(k), pre: true, writeback: false }, .. } => {
                self.regs = others;
                self.slots.push(k);
                Step::Go
            }
            _ => {
                // Another write of an index copy: the other copies may still
                // carry it further back.
                self.regs = others;
                if others == 0 { Step::Fail } else { Step::Go }
            }
        }
    }
}

struct Search<'a> {
    img: &'a Image,
    f: &'a Function,
    preds: &'a Preds,
    budget: usize,
    seen: BTreeSet<u64>,
}

impl Search<'_> {
    /// The bound along every path that reaches the instruction at `q`
    /// (scanning from `q - 4` backwards) in state `st`: the largest over
    /// the paths, or None when any path gives none.
    fn before(&mut self, q: u64, st: State, depth: u32) -> Option<u32> {
        let mut q = q;
        let mut st = st;
        loop {
            if self.budget == 0 {
                return None;
            }
            self.budget -= 1;
            let joined = self.preds.into.get(&q).filter(|v| !v.is_empty());
            let fall = q >= 4 && falls_through(self.f, q - 4);
            if joined.is_some() || !fall {
                if depth >= 6 || !self.seen.insert(q) {
                    return None;
                }
                let srcs: Vec<u64> = joined.cloned().unwrap_or_default();
                if srcs.is_empty() && !fall {
                    return None;
                }
                let mut best = 0u32;
                for s in srcs {
                    let i = dec(self.img, s)?;
                    let mut s2 = st.clone();
                    if let Op::B { link: false, .. } = i.op
                        && i.cond != AL
                        && (s2.known.is_none() || matches!(i.cond, LS | CC | CS))
                    {
                        s2.known = Some(i.cond);
                    }
                    if !matches!(i.op, Op::B { link: false, .. }) {
                        // Entered from a switch: no compare to find.
                        return None;
                    }
                    best = best.max(self.before(s, s2, depth + 1)?);
                }
                if fall {
                    best = best.max(self.from(q - 4, st, depth + 1)?);
                }
                return Some(best);
            }
            q -= 4;
            let i = dec(self.img, q)?;
            match st.step(self.img, q, &i) {
                Step::Done(n) => return Some(n),
                Step::Fail => return None,
                Step::Go => {}
            }
        }
    }

    /// As `before`, starting with the instruction at `a` itself.
    fn from(&mut self, a: u64, mut st: State, depth: u32) -> Option<u32> {
        let i = dec(self.img, a)?;
        match st.step(self.img, a, &i) {
            Step::Done(n) => Some(n),
            Step::Fail => None,
            Step::Go => self.before(a, st, depth),
        }
    }
}

/// The number of cases of a switch on `rm` whose table read is at `a`,
/// following the paths into it through the function `f`.
pub fn bound_through_preds(img: &Image, f: &Function, preds: &Preds, a: u64, rm: u8) -> Option<u32> {
    if rm >= 15 {
        return None;
    }
    let mut s = Search { img, f, preds, budget: 400, seen: BTreeSet::new() };
    s.before(a, State { regs: bit(rm), slots: Vec::new(), known: None, pending: None }, 0)
}

/// The module text range holding `a`.
fn module_text(img: &Image, a: u64) -> Option<(u64, u64)> {
    img.modules.iter().map(|m| m.text).find(|t| t.0 <= a && a < t.1)
}

/// A table of offsets from `base` with no known bound, taken by its shape:
/// entries up to the first case it jumps to past the table, each a
/// word-aligned address in the same module's text that does not point
/// into the table and holds an instruction that lifts.
pub fn offsets_by_shape(img: &Image, base: u64) -> Option<Vec<u64>> {
    let (lo, hi) = module_text(img, base)?;
    let mut limit = hi;
    let mut out = Vec::new();
    for k in 0..MAX_CASES as u64 {
        let p = base + 4 * k;
        if p >= limit {
            break;
        }
        let Some(off) = img.read_u32(p) else { break };
        let t = (base as u32).wrapping_add(off) as u64;
        if t & 3 != 0 || t < lo || t >= hi || (t >= base && t <= p) {
            break;
        }
        match img.read_u32(t) {
            Some(w) if super::lift::lift(w, t as u32).unimpl.is_none() => {}
            _ => break,
        }
        if t > p {
            limit = limit.min(t);
        }
        out.push(t);
    }
    (out.len() >= 2).then_some(out)
}

/// Tables for the function's unresolved switch jumps, found through its
/// predecessor blocks (or by shape), by jump address.
pub fn late_tables(img: &Image, f: &Function) -> BTreeMap<u64, Vec<u64>> {
    let mut out = BTreeMap::new();
    let mut preds: Option<Preds> = None;
    for (&a, l) in &f.insns {
        if l.flow != Flow::IndirectJump || f.jump_tables.contains_key(&a) {
            continue;
        }
        let Some(i) = dec(img, a) else { continue };
        if let Op::Bx { rm } = i.op
            && i.cond == AL
            && let Some(ts) = unrolled_entry(img, a, rm)
        {
            out.insert(a, ts);
            continue;
        }
        let switch_like = matches!(
            i.op,
            Op::Mem { load: true, rt: 15, addr: Addr { offset: Offset::Reg { shift: Shift::Lsl, amount: 2, sub: false, .. }, pre: true, writeback: false, .. }, .. }
                | Op::Dp { op: DpOp::Add, rd: 15, operand: Operand::Reg { shift: Shift::Lsl, .. }, .. }
        );
        if !switch_like {
            continue;
        }
        let p = preds.get_or_insert_with(|| Preds::of(f));
        let bound = |at: u64, rm: u8| bound_through_preds(img, f, p, at, rm);
        if let Some(ts) = super::analyze::jump_table_with(img, a, &bound, true) {
            if std::env::var_os("SWRC_A32_LATE_LOG").is_some() {
                eprintln!("late switch {a:x} in {:x}: {} cases", f.start, ts.len());
            }
            out.insert(a, ts);
        }
    }
    out
}

/// A computed entry into straight-line code after the branch, as
/// compiler-rt's A32 division does (`__udivmodsi4`, `__udivsi3`, ...):
/// `add ip, pc, #K; sub ip, ip, r3, lsl #2; sub ip, ip, r3, lsl #3; ...; bx ip`
/// enters an unrolled loop of 12-byte steps ending at the adr target. The
/// cases: every step from there back to the instruction after the branch.
fn unrolled_entry(img: &Image, a: u64, rm: u8) -> Option<Vec<u64>> {
    if rm >= 13 {
        return None;
    }
    let mut stride = 0u64;
    let mut index: Option<u8> = None;
    let mut base = None;
    for k in 1..=8u64 {
        let p = a.checked_sub(4 * k)?;
        let i = dec(img, p)?;
        if i.cond != AL {
            return None;
        }
        match i.op {
            Op::Dp { op: DpOp::Sub, s: false, rd, rn, operand: Operand::Reg { rm: ry, shift: Shift::Lsl, amount } } if rd == rm && rn == rm => {
                if index.is_some_and(|x| x != ry) || ry == rm || ry >= 13 || amount > 4 {
                    return None;
                }
                index = Some(ry);
                stride += 1 << amount;
            }
            Op::Dp { op: DpOp::Add, rd, rn: 15, operand: Operand::Imm { value, .. }, .. } if rd == rm => {
                base = Some((p as u32).wrapping_add(8).wrapping_add(value) as u64);
                break;
            }
            ref op if writes(op) == Some(rm) => return None,
            _ => {}
        }
    }
    let base = base?;
    index?;
    if stride < 4 || !stride.is_multiple_of(4) || base <= a || base - a > 64 * stride {
        return None;
    }
    let mut out = Vec::new();
    let mut t = base;
    while t > a {
        dec(img, t)?;
        out.push(t);
        t -= stride;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::analyze::{analyze, tests::image_at};
    use crate::config::Config;

    fn tables(words: &[u32]) -> std::collections::BTreeMap<u64, Vec<u64>> {
        let img = image_at(0x1000, words);
        let prog = analyze(&img, &Config::default());
        prog.functions[&0x1000].jump_tables.clone()
    }

    #[test]
    fn unrolled_division_entry() {
        // 1000 add ip, pc, #0x24 (-> 0x102c); sub ip, ip, r3, lsl #2; sub ip, ip, r3, lsl #3; mov r3, #0; bx ip
        // 1014 three 12-byte steps (cmp/addhs/subhs) at 1014, 1020, 102c; 1038 cmp r0, r1; bx lr
        let step = [0xE150_0081u32, 0x2283_3002, 0x2040_0081];
        let mut w = vec![0xE28F_C024, 0xE04C_C103, 0xE04C_C183, 0xE3A0_3000, 0xE12F_FF1C];
        for _ in 0..3 {
            w.extend_from_slice(&step);
        }
        w.extend_from_slice(&[0xE150_0001, 0xE12F_FF1E]);
        assert_eq!(tables(&w).get(&0x1010), Some(&vec![0x102c, 0x1020, 0x1014]));
    }

    #[test]
    fn bound_in_a_predecessor() {
        // 1000 cmp r0, #2; 1004 bls 1010; 1008 mov r0, #0; 100c bx lr
        // 1010 adr r1, 101c (add r1, pc, #4); 1014 ldr r0, [r1, r0, lsl #2]; 1018 add pc, r1, r0
        // 101c .word 0xc, 0x10, 0x14   -> 1028 102c 1030
        // 1028 bx lr; 102c bx lr; 1030 bx lr
        let w = [
            0xE350_0002, 0x9A00_0001, 0xE3A0_0000, 0xE12F_FF1E, 0xE28F_1004, 0xE791_0100, 0xE081_F000, 0xC, 0x10, 0x14,
            0xE12F_FF1E, 0xE12F_FF1E, 0xE12F_FF1E,
        ];
        assert_eq!(tables(&w).get(&0x1018), Some(&vec![0x1028, 0x102c, 0x1030]));
    }

    #[test]
    fn shifted_compare_and_register_constant() {
        // lsr r3, r0, #1; cmp r3, #0; bhi 102c (default); adr r1, 1018;
        // ldr r2, [r1, r0, lsl #2]; add pc, r1, r2; .word 0xc, 0x10, 0x14 -> 1024 1028 (2 cases;
        // the table's shape alone would give 3)
        let w = [0xE1A0_30A0, 0xE353_0000, 0x8A00_0007, 0xE28F_1004, 0xE791_2100, 0xE081_F002, 0xC, 0x10, 0x14, 0xE12F_FF1E, 0xE12F_FF1E, 0xE12F_FF1E];
        // The straight-line scan doesn't know lsr; the late pass does.
        assert_eq!(tables(&w).get(&0x1014), Some(&vec![0x1024, 0x1028]));
        // movw r7, #1; cmp r0, r7; bhi; ... (2 cases)
        let w = [0xE300_7001, 0xE150_0007, 0x8A00_0007, 0xE28F_1004, 0xE791_2100, 0xE081_F002, 0xC, 0x10, 0x14, 0xE12F_FF1E, 0xE12F_FF1E, 0xE12F_FF1E];
        assert_eq!(tables(&w).get(&0x1014), Some(&vec![0x1024, 0x1028]));
    }

    #[test]
    fn masked_index_and_64_bit_bound() {
        // and r0, r0, #1; adr r1, 1010; ldr r2, [r1, r0, lsl #2]; add pc, r1, r2; .word 0x8, 0xc
        let w = [0xE200_0001, 0xE28F_1004, 0xE791_2100, 0xE081_F002, 0x8, 0xC, 0xE12F_FF1E, 0xE12F_FF1E];
        assert_eq!(tables(&w).get(&0x100c), Some(&vec![0x1018, 0x101c]));
        // rsbs r2, r0, #1; rscs r1, r1, #0; blo 1028; adr r1, 1018; ldr r0, [r1, r0, lsl #2]; add pc, r1, r0
        // .word 0x8, 0xc -> 1020 1024
        let w = [0xE270_2001, 0xE2F1_1000, 0x3A00_0006, 0xE28F_1004, 0xE791_0100, 0xE081_F000, 0x8, 0xC, 0xE12F_FF1E, 0xE12F_FF1E, 0xE12F_FF1E];
        assert_eq!(tables(&w).get(&0x1014), Some(&vec![0x1020, 0x1024]));
    }

    #[test]
    fn table_by_shape() {
        // An index with no bound in sight (from a load): the table runs up
        // to its first case.  ldr r0, [r4]; adr r1, 1010; ldr r0, [r1, r0, lsl #2]; add pc, r1, r0
        // 1010 .word 0xc, 0x10, 0xc -> 101c 1020 101c; 101c bx lr; 1020 bx lr
        let w = [0xE594_0000, 0xE28F_1004, 0xE791_0100, 0xE081_F000, 0xC, 0x10, 0xC, 0xE12F_FF1E, 0xE12F_FF1E];
        assert_eq!(tables(&w).get(&0x100c), Some(&vec![0x101c, 0x1020, 0x101c]));
    }
}
