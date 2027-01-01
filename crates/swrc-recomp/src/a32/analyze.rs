//! Function discovery and per-function control flow for 32-bit ARM
//! programs: a separate copy of `crate::analyze`'s approach (so the 64-bit
//! path stays exactly as it is), with ARM's own patterns: BL scanning,
//! literal pools, conditional returns and calls, `ldr pc, [pc, rX, lsl #2]`
//! and `add pc, pc, rX, lsl #2` switch tables.

use super::decode::{Addr, DpOp, Insn, Offset, Op, Operand, Shift, Size, decode};
use super::lift::{Flow, Lifted, lift};
use crate::config::Config;
use crate::image::Image;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct Function {
    pub start: u64,
    pub name: Option<String>,
    /// Instructions by address (their C is made again by the emitter).
    pub insns: BTreeMap<u64, Lifted>,
    /// Targets of in-function branches.
    pub labels: BTreeSet<u64>,
    /// Switch targets of computed jumps, by the jump's address.
    pub jump_tables: BTreeMap<u64, Vec<u64>>,
    pub skipped: bool,
    /// A start-up or shut-down function of an unused module: returns at once.
    pub empty: bool,
    pub hle_try: bool,
    /// Return addresses of this function's calls to setjmp: a longjmp comes
    /// back there down another of its calls (see `setjmp_resumes`).
    pub resume: BTreeSet<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub functions: BTreeMap<u64, Function>,
    /// Computed jumps with no known targets (left to the runtime's lookup).
    pub unresolved_indirect_jumps: Vec<u64>,
}

impl Program {
    /// Unsupported instructions in the lifted functions, by class.
    pub fn unimpl_counts(&self) -> BTreeMap<&'static str, usize> {
        let mut out = BTreeMap::new();
        for f in self.functions.values() {
            for l in f.insns.values() {
                if let Some(k) = l.unimpl {
                    *out.entry(k).or_default() += 1;
                }
            }
        }
        out
    }
    pub fn instruction_count(&self) -> usize {
        self.functions.values().map(|f| f.insns.len()).sum()
    }
}

/// Whether the word at `a` was written by a relocation (it holds an
/// address): the loader's relocated copy differs from the raw one there.
/// In a 32-bit program plain integers often fall in the text's range, so
/// only these words are taken as code pointers.
fn relocated(img: &Image, a: u64) -> bool {
    let o = a.wrapping_sub(img.base) as usize;
    match (img.mem.get(o..o + 4), img.raw.get(o..o + 4)) {
        (Some(x), Some(y)) => x != y,
        _ => false,
    }
}

fn bl_target(w: u32, a: u64) -> Option<u64> {
    // BL<c> imm24 (not the unconditional-space BLX, which enters Thumb).
    if w >> 28 == 0xF || (w >> 24) & 0xF != 0xB {
        return None;
    }
    Some((a as u32).wrapping_add(8).wrapping_add(((w << 8) as i32 >> 6) as u32) as u64)
}

pub fn analyze(img: &Image, cfg: &Config) -> Program {
    let hle: Vec<(u64, String)> = crate::analyze::hle_addresses(img, cfg);
    let hle_try: Vec<(u64, String)> = crate::analyze::hle_try_addresses(img, cfg);
    let mut strong: BTreeSet<u64> = BTreeSet::new();
    strong.insert(img.entry);
    strong.extend(img.symbols.keys().copied().filter(|a| img.in_text(*a)));
    strong.extend(img.entry_points.iter().copied().filter(|a| img.in_text(*a)));
    strong.extend(cfg.functions.iter().copied());
    strong.extend(cfg.skip.iter().copied());
    strong.extend(hle.iter().map(|(a, _)| *a));
    strong.extend(hle_try.iter().map(|(a, _)| *a));
    // BL targets: text also holds literal pools, so a target must look
    // like code before it bounds functions.
    let mut bl: BTreeSet<u64> = BTreeSet::new();
    for m in &img.modules {
        let mut a = m.text.0;
        while a + 4 <= m.text.1 {
            if let Some(t) = img.read_u32(a).and_then(|w| bl_target(w, a))
                && img.in_text(t)
            {
                bl.insert(t);
            }
            a += 4;
        }
    }
    for t in bl {
        if strong.contains(&t) || plausible_function(img, t, 24) {
            strong.insert(t);
        }
    }
    // Weak seeds: code pointers in data (vtables, callbacks, init arrays).
    let mut seeds = strong.clone();
    // Code addresses formed with `bl .+8; .word off; ldr rX, [lr]; add rX, rX, lr`
    // (rtld passes its callbacks to nn::init::Start like this).
    for t in bl_literal_pointers(img) {
        if !seeds.contains(&t) && plausible_function(img, t, 24) {
            seeds.insert(t);
        }
    }
    if cfg.pointer_scan.unwrap_or(true) {
        for (lo, hi) in img.modules.iter().flat_map(|m| [m.rodata, m.data]) {
            let mut p = (lo + 3) & !3;
            while p + 4 <= hi {
                if relocated(img, p)
                    && let Some(v) = img.read_u32(p).map(|v| v as u64)
                    && v & 3 == 0
                    && img.in_text(v)
                    && !seeds.contains(&v)
                    && plausible_function(img, v, 24)
                {
                    seeds.insert(v);
                }
                p += 4;
            }
        }
    }
    // Landing pads are entered by the unwinder: functions of their own,
    // left weak so the function holding them is still lifted whole.
    seeds.extend(img.landing_pads.iter().copied().filter(|a| img.in_text(*a)));
    let mut skip: BTreeSet<u64> = cfg.skip.iter().copied().chain(hle.iter().map(|(a, _)| *a)).collect();
    let tables: BTreeMap<u64, Vec<u64>> = cfg.jump_tables.iter().map(|t| (t.branch, t.targets.clone())).collect();
    // Modules the program doesn't use (config `unused_modules`), as for a
    // 64-bit program (crate::analyze): only their replaced functions, and the
    // ones the loader calls as functions that return at once.
    let unused: Vec<(u64, u64)> = img.modules.iter().filter(|m| cfg.unused_modules.contains(&m.name)).map(|m| (m.base, m.base + m.size)).collect();
    let in_unused = |a: u64| unused.iter().any(|&(lo, hi)| a >= lo && a < hi);
    let mut empty: BTreeSet<u64> = BTreeSet::new();
    if !unused.is_empty() {
        let before = seeds.len();
        seeds.retain(|a| !in_unused(*a) || skip.contains(a));
        let kept = seeds.len();
        empty = img.init_entries.iter().copied().filter(|a| in_unused(*a) && img.in_text(*a) && !skip.contains(a)).collect();
        seeds.extend(empty.iter().copied());
        skip.extend(empty.iter().copied());
        strong.retain(|a| !in_unused(*a) || skip.contains(a));
        eprintln!("unused_modules: {} function starts left out, {} start-up and shut-down functions return at once", before - kept, empty.len());
    }

    let mut prog = Program::default();
    let mut queue: Vec<u64> = seeds.into_iter().rev().collect();
    let mut queued: BTreeSet<u64> = queue.iter().copied().collect();
    while let Some(start) = queue.pop() {
        if prog.functions.contains_key(&start) || !img.in_text(start) {
            continue;
        }
        let mut data = BTreeSet::new();
        let (mut func, mut new_funcs) = walk(img, &strong, &tables, start, skip.contains(&start), &data);
        // Literal pools right after a call that does not return: walked as
        // code the first time; walked again with them as data.
        let pool = literals(&func);
        if func.insns.keys().any(|a| pool.contains(a)) {
            data = pool;
            (func, new_funcs) = walk(img, &strong, &tables, start, skip.contains(&start), &data);
        }
        // Switches whose bound is in a predecessor block: found once the
        // function's blocks are known, then walked again with their cases
        // (which can bring more such switches).
        let mut local: Option<BTreeMap<u64, Vec<u64>>> = None;
        for _ in 0..4 {
            let late = super::switches::late_tables(img, &func);
            let t = local.get_or_insert_with(|| tables.clone());
            let before = t.len();
            t.extend(late);
            if t.len() == before {
                break;
            }
            (func, new_funcs) = walk(img, &strong, t, start, skip.contains(&start), &data);
        }
        for t in new_funcs {
            if img.in_text(t) && !in_unused(t) && queued.insert(t) {
                queue.push(t);
            }
        }
        func.empty = empty.contains(&start);
        prog.functions.insert(start, func);
    }
    setjmp_resumes(img, &mut prog);
    let try_set: BTreeSet<u64> = hle_try.iter().map(|(a, _)| *a).collect();
    for f in prog.functions.values_mut() {
        f.hle_try = try_set.contains(&f.start);
    }
    prog.unresolved_indirect_jumps = prog
        .functions
        .values()
        .flat_map(|f| {
            f.insns
                .iter()
                .filter(|(a, l)| l.flow == Flow::IndirectJump && !f.jump_tables.contains_key(a))
                .map(|(a, _)| *a)
        })
        .collect();
    prog.unresolved_indirect_jumps.sort_unstable();
    prog.unresolved_indirect_jumps.dedup();
    prog
}

/// setjmp's names (C library and SDK spellings).
const SETJMP: &[&str] = &["setjmp", "_setjmp", "__setjmp", "sigsetjmp", "__sigsetjmp"];

/// The address an A32 PLT stub at `a` jumps to: `add ip, pc, #A; add ip, ip,
/// #B; ldr pc, [ip, #C]!` reads its slot (bound between the modules here).
fn plt_target(img: &Image, a: u64) -> Option<u64> {
    let (w0, w1, w2) = (img.read_u32(a)?, img.read_u32(a + 4)?, img.read_u32(a + 8)?);
    if w0 & 0xFFFF_F000 != 0xE28F_C000 || w1 & 0xFFFF_F000 != 0xE28C_C000 || w2 & 0xFFFF_F000 != 0xE5BC_F000 {
        return None;
    }
    let imm = |w: u32| (w & 0xFF).rotate_right(2 * ((w >> 8) & 0xF)) as u64;
    let slot = (a + 8).wrapping_add(imm(w0)).wrapping_add(imm(w1)).wrapping_add((w2 & 0xFFF) as u64);
    img.read_u32(slot).map(u64::from)
}

/// Marks the return address of every call to setjmp (directly or through a
/// PLT stub) as a place its function can be resumed: a later longjmp
/// restores the registers setjmp saved and returns there, from under a
/// different call of the same function (Lua's protected calls).
fn setjmp_resumes(img: &Image, prog: &mut Program) {
    let setjmp: BTreeSet<u64> = img.symbols.iter().filter(|(_, n)| SETJMP.contains(&n.as_str())).map(|(a, _)| *a).collect();
    if setjmp.is_empty() {
        return;
    }
    let is_setjmp = |t: u64| setjmp.contains(&t) || plt_target(img, t).is_some_and(|p| setjmp.contains(&p));
    for f in prog.functions.values_mut() {
        let sites: Vec<u64> = f
            .insns
            .iter()
            .filter(|(_, l)| matches!(l.flow, Flow::Call(t) if is_setjmp(t as u64)))
            .map(|(a, _)| a + 4)
            .filter(|r| f.insns.contains_key(r))
            .collect();
        for r in sites {
            f.labels.insert(r);
            f.resume.insert(r);
        }
    }
}

fn is_tail_call(img: &Image, strong: &BTreeSet<u64>, start: u64, t: u64) -> bool {
    t != start && (t < start || !img.in_text(t) || strong.contains(&t))
}

/// The addresses a function's PC-relative loads read (its literal pools).
fn literals(f: &Function) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    for (&a, l) in &f.insns {
        if let Some((p, n)) = decode(l.word, a as u32).and_then(|i| i.literal(a as u32)) {
            let p = (p & !3) as u64;
            out.insert(p);
            if n == 8 {
                out.insert(p + 4);
            }
        }
    }
    out
}

/// `data`: addresses that are not code (literal pools); the code before
/// one ends there.
fn walk(
    img: &Image,
    strong: &BTreeSet<u64>,
    tables: &BTreeMap<u64, Vec<u64>>,
    start: u64,
    skipped: bool,
    data: &BTreeSet<u64>,
) -> (Function, Vec<u64>) {
    let mut func = Function {
        start,
        name: img.symbols.get(&start).cloned(),
        insns: BTreeMap::new(),
        labels: BTreeSet::new(),
        jump_tables: BTreeMap::new(),
        skipped,
        empty: false,
        hle_try: false,
        resume: BTreeSet::new(),
    };
    let mut new_funcs = Vec::new();
    if skipped {
        return (func, new_funcs);
    }
    let mut todo = vec![start];
    while let Some(a) = todo.pop() {
        if func.insns.contains_key(&a) || !img.in_text(a) || (a != start && data.contains(&a)) {
            continue;
        }
        let Some(word) = img.read_u32(a) else { continue };
        let mut l = lift(word, a as u32);
        let conditional = l.cond.is_some();
        match l.flow {
            Flow::Next | Flow::IndirectCall => todo.push(a + 4),
            Flow::Call(t) => {
                new_funcs.push(t as u64);
                todo.push(a + 4);
            }
            Flow::Branch(t) => {
                let t = t as u64;
                if is_tail_call(img, strong, start, t) {
                    new_funcs.push(t);
                } else {
                    func.labels.insert(t);
                    todo.push(t);
                }
                if conditional {
                    todo.push(a + 4);
                }
            }
            Flow::IndirectJump => {
                let found = tables.get(&a).cloned().or_else(|| jump_table(img, a));
                if let Some(ts) = found {
                    for t in &ts {
                        func.labels.insert(*t);
                        todo.push(*t);
                    }
                    func.jump_tables.insert(a, ts);
                }
                if conditional {
                    todo.push(a + 4);
                }
            }
            Flow::Return | Flow::Stop => {
                if conditional {
                    todo.push(a + 4);
                }
            }
        }
        l.code = String::new();
        func.insns.insert(a, l);
    }
    new_funcs.extend(code_pointers(img, &func));
    (func, new_funcs)
}

pub(super) fn dec(img: &Image, a: u64) -> Option<Insn> {
    decode(img.read_u32(a)?, a as u32)
}

/// The number of cases of a switch on `rm` whose jump is at `a`: from the
/// `cmp rm, #n` before it (n + 1 cases).
fn switch_bound(img: &Image, a: u64, rm: u8) -> Option<u32> {
    // Back to the first unconditional branch or other write of the index;
    // `mov rI, rX` copies make rX the index too (also before its cmp).
    let mut regs = 1u16 << rm;
    let mut slots: Vec<i32> = Vec::new();
    let mut window = Vec::new();
    for k in 1..=32u64 {
        let Some(i) = a.checked_sub(4 * k).and_then(|p| dec(img, p)) else { break };
        match i.op {
            // The bound's own `bhi default` (or `bxhi lr`) is conditional.
            Op::B { .. } | Op::Bx { .. } if i.cond != super::decode::AL => continue,
            Op::B { .. } | Op::Bx { .. } | Op::BlxReg { .. } => break,
            Op::Dp { op: DpOp::Mov, s: false, rd, operand: Operand::Reg { rm: src, shift: Shift::Lsl, amount: 0 }, .. }
                if i.cond == super::decode::AL && rd < 15 && src < 15 && regs & (1 << rd) != 0 =>
            {
                regs |= 1 << src;
            }
            // Unoptimised code keeps the index on the stack: `str rX, [sp, #k]`
            // ... `ldr rI, [sp, #k]`.
            Op::Mem { load: true, size: Size::Word, rt, addr: Addr { rn: 13, offset: Offset::Imm(k), pre: true, writeback: false }, .. }
                if i.cond == super::decode::AL && rt < 15 && regs & (1 << rt) != 0 =>
            {
                slots.push(k);
            }
            Op::Mem { load: false, size: Size::Word, rt, addr: Addr { rn: 13, offset: Offset::Imm(k), pre: true, writeback: false }, .. }
                if rt < 15 && slots.contains(&k) =>
            {
                regs |= 1 << rt;
            }
            ref op if i.cond == super::decode::AL && writes(op).is_some_and(|r| r < 15 && regs & (1 << r) != 0) => break,
            _ => {}
        }
        window.push(i);
    }
    window.iter().find_map(|i| match i.op {
        Op::Dp { op: DpOp::Cmp, rn, operand: Operand::Imm { value, .. }, .. } if rn < 15 && regs & (1 << rn) != 0 => {
            (value < 4096).then_some(value + 1)
        }
        _ => None,
    })
}

/// The targets of the switch jump at `a`, for the forms compilers emit:
/// - `ldr pc, [pc, rX, lsl #2]` (usually `ldrls`): a table of addresses
///   right after it (from a + 8);
/// - `add pc, pc, rX, lsl #2`: a table of branch instructions from a + 8;
/// - `ldr pc, [rT, rX, lsl #2]` with `adr rT, table` (`add rT, pc, #imm`)
///   a few instructions before;
/// - `adr rT, table; ldr rY, [rT, rX, lsl #2]; add pc, rT, rY`: a table of
///   offsets from the table's start (what TMS's compiler emits).
pub fn jump_table(img: &Image, a: u64) -> Option<Vec<u64>> {
    jump_table_with(img, a, &|at, rm| switch_bound(img, at, rm), false)
}

/// `jump_table` with the bound from `bound(table read, index register)`;
/// `shape`: a table of offsets with no bound is taken by its shape
/// (`switches::offsets_by_shape`).
pub(super) fn jump_table_with(img: &Image, a: u64, bound: &dyn Fn(u64, u8) -> Option<u32>, shape: bool) -> Option<Vec<u64>> {
    let switch_bound = |_: &Image, at: u64, rm: u8| bound(at, rm);
    let i = dec(img, a)?;
    match i.op {
        Op::Mem {
            load: true,
            size: Size::Word,
            rt: 15,
            addr: Addr { rn, offset: Offset::Reg { rm, shift: Shift::Lsl, amount: 2, sub: false }, pre: true, writeback: false },
            ..
        } => {
            let n = switch_bound(img, a, rm)?;
            let base = if rn == 15 { a + 8 } else { adr_before(img, a, rn)? };
            let mut out = Vec::new();
            for k in 0..n as u64 {
                let t = img.read_u32(base + 4 * k)? as u64;
                if t & 3 != 0 || !img.in_text(t) {
                    return None;
                }
                out.push(t);
            }
            Some(out)
        }
        Op::Dp { op: DpOp::Add, rd: 15, rn: 15, operand: Operand::Reg { rm, shift: Shift::Lsl, amount: 2 }, .. } => {
            let n = switch_bound(img, a, rm)?;
            Some((0..n as u64).map(|k| a + 8 + 4 * k).filter(|t| img.in_text(*t)).collect())
        }
        Op::Dp { op: DpOp::Add, rd: 15, rn: rt, operand: Operand::Reg { rm: ry, shift: Shift::Lsl, amount: 0 }, .. } if rt < 15 => {
            // The load of the offset, from [rT, rX, lsl #2], up to 16
            // instructions before (compilers schedule it early), with
            // neither register written in between.
            let mut found = None;
            for k in 1..=16u64 {
                let p = a.checked_sub(4 * k)?;
                let i = dec(img, p)?;
                if let Op::Mem {
                    load: true,
                    size: Size::Word,
                    rt: dst,
                    addr: Addr { rn, offset: Offset::Reg { rm: rx, shift: Shift::Lsl, amount: 2, sub: false }, pre: true, writeback: false },
                    ..
                } = i.op
                    && dst == ry
                    && rn == rt
                {
                    found = Some((p, rx));
                    break;
                }
                if writes(&i.op).is_some_and(|r| r == ry || r == rt) || matches!(i.op, Op::B { .. } | Op::Bx { .. } | Op::BlxReg { .. }) {
                    break;
                }
            }
            let Some((ld, rx)) = found else {
                return scaled_offsets(img, a, rt, ry, bound, shape).or_else(|| scaled_offsets(img, a, ry, rt, bound, shape));
            };
            let base = adr_before(img, ld, rt)?;
            let bound = switch_bound(img, ld, rx);
            if shape {
                // A bound from a mask is only an upper bound (`sbfx; blt`
                // can send half the values to the default): the table is
                // the valid part of it, and its shape when there's none.
                let mut ts = super::switches::offsets_by_shape(img, base)?;
                // With no bound at all, a table read past its end only adds
                // junk cases (the emitted switch's default still goes to the
                // runtime lookup): cap it.
                ts.truncate(bound.map_or(super::switches::MAX_SHAPE_CASES, |n| n as usize));
                return Some(ts);
            }
            let n = bound?;
            let mut out = Vec::new();
            for k in 0..n as u64 {
                let off = img.read_u32(base + 4 * k)?;
                let t = (base as u32).wrapping_add(off) as u64;
                if t & 3 != 0 || !img.in_text(t) {
                    return None;
                }
                out.push(t);
            }
            Some(out)
        }
        _ => None,
    }
}

/// `lsl rS, rX, #2; adr rT, table; ldr rY, [rS, rT]; add pc, rY, rT`: a
/// table of offsets from its start read with an index scaled beforehand
/// (Monster Hunter Generations Ultimate's rtld). `a` is the `add pc`; `rt`
/// is taken as the table register and `ry` as the loaded offset.
fn scaled_offsets(img: &Image, a: u64, rt: u8, ry: u8, bound: &dyn Fn(u64, u8) -> Option<u32>, shape: bool) -> Option<Vec<u64>> {
    let mut ld = None;
    for k in 1..=16u64 {
        let p = a.checked_sub(4 * k)?;
        let i = dec(img, p)?;
        if let Op::Mem {
            load: true,
            size: Size::Word,
            rt: dst,
            addr: Addr { rn, offset: Offset::Reg { rm, shift: Shift::Lsl, amount: 0, sub: false }, pre: true, writeback: false },
            ..
        } = i.op
            && dst == ry
            && (rn == rt || rm == rt)
        {
            ld = Some((p, if rn == rt { rm } else { rn }));
            break;
        }
        if writes(&i.op).is_some_and(|r| r == ry || r == rt) || matches!(i.op, Op::B { .. } | Op::Bx { .. } | Op::BlxReg { .. }) {
            return None;
        }
    }
    let (ld, rs) = ld?;
    if rs == rt || rs >= 15 {
        return None;
    }
    let base = adr_within(img, ld, rt, 16)?;
    // The scaling `lsl rS, rX, #2` a few instructions before the load.
    let mut n = None;
    let mut scaled = false;
    for k in 1..=16u64 {
        let p = ld.checked_sub(4 * k)?;
        let i = dec(img, p)?;
        if let Op::Dp { op: DpOp::Mov, s: false, rd, operand: Operand::Reg { rm: rx, shift: Shift::Lsl, amount: 2 }, .. } = i.op
            && rd == rs
            && i.cond == super::decode::AL
            && rx < 15
        {
            n = bound(p, rx);
            scaled = true;
            break;
        }
        if writes(&i.op).is_some_and(|r| r == rs) || matches!(i.op, Op::B { .. } | Op::Bx { .. } | Op::BlxReg { .. }) {
            break;
        }
    }
    // (With no scaling seen, as when the scaled index comes from the stack,
    // only the table's shape can tell.)
    if !scaled && !shape {
        return None;
    }
    if shape {
        let mut ts = super::switches::offsets_by_shape(img, base)?;
        ts.truncate(n.map_or(super::switches::MAX_SHAPE_CASES, |n| n as usize));
        return Some(ts);
    }
    let n = n?;
    let mut out = Vec::new();
    for k in 0..n as u64 {
        let off = img.read_u32(base + 4 * k)?;
        let t = (base as u32).wrapping_add(off) as u64;
        if t & 3 != 0 || !img.in_text(t) {
            return None;
        }
        out.push(t);
    }
    Some(out)
}

/// The core register an instruction writes, for the common forms.
pub(super) fn writes(op: &Op) -> Option<u8> {
    match *op {
        Op::Dp { op, rd, .. } if !op.is_test() => Some(rd),
        Op::Movw { rd, .. } | Op::Movt { rd, .. } | Op::Clz { rd, .. } | Op::Crc32 { rd, .. } | Op::Extend { rd, .. } => Some(rd),
        Op::Mul { rd, .. } | Op::Bfx { rd, .. } | Op::Bfi { rd, .. } => Some(rd),
        Op::Mem { load: true, rt, .. } => Some(rt),
        _ => None,
    }
}

/// The address `adr rt, label` (add/sub rt, pc, #imm) sets within the eight
/// instructions before `a`.
fn adr_before(img: &Image, a: u64, rt: u8) -> Option<u64> {
    adr_within(img, a, rt, 8)
}

/// `adr_before` looking up to `n` instructions back.
fn adr_within(img: &Image, a: u64, rt: u8, n: u64) -> Option<u64> {
    for k in 1..=n {
        let p = a.checked_sub(4 * k)?;
        let i = dec(img, p)?;
        match i.op {
            Op::Dp { op: DpOp::Add, rd, rn: 15, operand: Operand::Imm { value, .. }, .. } if rd == rt => {
                return Some((p as u32).wrapping_add(8).wrapping_add(value) as u64);
            }
            Op::Dp { op: DpOp::Sub, rd, rn: 15, operand: Operand::Imm { value, .. }, .. } if rd == rt => {
                return Some((p as u32).wrapping_add(8).wrapping_sub(value) as u64);
            }
            Op::Dp { rd, .. } if rd == rt => return None,
            _ => {}
        }
    }
    None
}

/// Code addresses a function forms: `adr`, literal-pool constants that
/// point into text, and position-independent `ldr rX, =off; add rX, pc, rX`.
fn code_pointers(img: &Image, f: &Function) -> Vec<u64> {
    let mut out = Vec::new();
    let mut lit: [Option<u32>; 16] = [None; 16];
    let consider = |t: u64, out: &mut Vec<u64>| {
        if t & 3 == 0 && img.in_text(t) && !f.insns.contains_key(&t) && plausible_function(img, t, 24) {
            out.push(t);
        }
    };
    for (&a, l) in &f.insns {
        let Some(i) = decode(l.word, a as u32) else { continue };
        match i.op {
            Op::Mem { load: true, size: Size::Word, rt, .. } if rt < 15 => {
                lit[rt as usize] = None;
                if let Some((p, 4)) = i.literal(a as u32) {
                    // Absolute (relocated) and raw (for the PC-relative form).
                    if relocated(img, p as u64)
                        && let Some(v) = img.read_u32(p as u64)
                    {
                        consider(v as u64, &mut out);
                    }
                    lit[rt as usize] = img.raw.get((p as u64).wrapping_sub(img.base) as usize..).and_then(|s| s.get(..4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
                }
            }
            Op::Dp { op: DpOp::Add, rd, rn: 15, operand: Operand::Reg { rm, shift: Shift::Lsl, amount: 0 }, .. } if rd < 15 => {
                if let Some(v) = lit[rm as usize] {
                    consider((a as u32).wrapping_add(8).wrapping_add(v) as u64, &mut out);
                }
                lit[rd as usize] = None;
            }
            Op::Dp { op: DpOp::Add, rd, rn: 15, operand: Operand::Imm { value, .. }, .. } if rd < 15 => {
                consider((a as u32).wrapping_add(8).wrapping_add(value) as u64, &mut out);
                lit[rd as usize] = None;
            }
            // (Compares write no register: `cmp` between the load and the
            // add keeps the literal, as in Monster Hunter Generations
            // Ultimate's sdk.)
            Op::Dp { op, rd, .. } if rd < 15 && !op.is_test() => lit[rd as usize] = None,
            _ => {}
        }
    }
    out
}

/// Addresses in text formed position-independently through LR:
/// `bl .+8; .word off; ldr rX, [lr]; add rX, rX, lr` gives rX = (bl + 4) + off.
fn bl_literal_pointers(img: &Image) -> Vec<u64> {
    let mut out = Vec::new();
    for m in &img.modules {
        let mut a = m.text.0;
        while a + 16 <= m.text.1 {
            if img.read_u32(a) == Some(0xEB00_0000)
                && let (Some(off), Some(ld), Some(add)) = (img.read_u32(a + 4), img.read_u32(a + 8), img.read_u32(a + 12))
                && ld & 0xFFFF_0FFF == 0xE59E_0000
            {
                let rd = (ld >> 12) & 0xF;
                if rd < 15 && add == 0xE080_000E | (rd << 16) | (rd << 12) {
                    let t = ((a + 4) as u32).wrapping_add(off) as u64;
                    if t & 3 == 0 && img.in_text(t) {
                        out.push(t);
                    }
                }
            }
            a += 4;
        }
    }
    out
}

/// Whether code at `start` looks like a function: up to `limit` reachable
/// instructions all lift, the first is unconditional, and the code does
/// not run out of text.
pub fn plausible_function(img: &Image, start: u64, limit: usize) -> bool {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    let mut real = 0;
    while let Some(a) = todo.pop() {
        if !seen.insert(a) {
            continue;
        }
        if seen.len() > limit {
            return true;
        }
        if !img.in_text(a) {
            return false;
        }
        let Some(w) = img.read_u32(a) else { return false };
        let l = lift(w, a as u32);
        if l.unimpl.is_some() || (a == start && l.cond.is_some()) {
            return false;
        }
        let cond = l.cond.is_some();
        match l.flow {
            Flow::Stop => {
                if real == 0 {
                    return false;
                }
            }
            Flow::Next | Flow::Call(_) | Flow::IndirectCall => todo.push(a + 4),
            Flow::Branch(t) => {
                todo.push(t as u64);
                if cond {
                    todo.push(a + 4);
                }
            }
            Flow::Return | Flow::IndirectJump => {
                if cond {
                    todo.push(a + 4);
                }
            }
        }
        real += 1;
    }
    real > 0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::image::ModuleLayout;

    pub(crate) fn image_at(base: u64, words: &[u32]) -> Image {
        let mut mem = vec![0u8; 0x1000];
        for (i, w) in words.iter().enumerate() {
            mem[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        let text = (base, base + 4 * words.len() as u64);
        Image {
            base,
            text,
            rodata: (0, 0),
            data: (0, 0),
            entry: base,
            symbols: BTreeMap::new(),
            entry_points: Vec::new(),
            init_entries: Vec::new(),
            landing_pads: Vec::new(),
            reloc_tables: Vec::new(),
            imports: Vec::new(),
            relocs_applied: 0,
            relocs_unhandled: BTreeMap::new(),
            reloc_slots: Vec::new(),
            modules: vec![ModuleLayout {
                name: "main".into(),
                base,
                size: mem.len() as u64,
                text,
                rodata: (0, 0),
                data: (0, 0),
                late: false,
                module_id: None,
            }],
            exports: BTreeMap::new(),
            raw: mem.clone(),
            mem,
        }
    }

    #[test]
    fn pc_relative_pointer_with_a_compare_in_between() {
        // 0x1000 ldr r0, [pc, #8]; cmp r6, #0; add r0, pc, r0; bx lr
        // 0x1010 .word 4 (0x1010 + 4 = 0x1014)
        // 0x1014 push {r4, lr}; pop {r4, pc}
        let words = [0xE59F_0008, 0xE356_0000, 0xE08F_0000, 0xE12F_FF1E, 4, 0xE92D_4010, 0xE8BD_8010];
        let img = image_at(0x1000, &words);
        let prog = analyze(&img, &Config::default());
        assert!(prog.functions.contains_key(&0x1014), "{:?}", prog.functions.keys().collect::<Vec<_>>());
    }

    #[test]
    fn offset_table_read_with_a_scaled_index() {
        // Monster Hunter Generations Ultimate's rtld:
        // 0x1000 cmp r1, #2; bxhi lr; lsl r1, r1, #2; add r3, pc, #4
        // 0x1010 ldr r1, [r1, r3]; add pc, r1, r3
        // 0x1018 .word 0xc, 0x10, 0x14 (from 0x1018)
        // 0x1024 bx lr (x3)
        let words = [
            0xE351_0002, 0x812F_FF1E, 0xE1A0_1101, 0xE28F_3004, 0xE791_1003, 0xE081_F003, 0xc, 0x10, 0x14, 0xE12F_FF1E,
            0xE12F_FF1E, 0xE12F_FF1E,
        ];
        let img = image_at(0x1000, &words);
        assert_eq!(jump_table(&img, 0x1014), Some(vec![0x1024, 0x1028, 0x102c]));
    }

    #[test]
    fn calls_conditional_returns_and_switches() {
        // 0x1000 push {r4, lr}; cmp r0, #2; ldrls pc, [pc, r0, lsl #2]; b 0x1028
        // 0x1010 .word 0x101c, 0x1024, 0x102c
        // 0x101c bl 0x1034; popeq {r4, pc}
        // 0x1024 mov r0, #1; pop {r4, pc}
        // 0x102c mov r0, #0; pop {r4, pc}
        // 0x1034 bx lr
        let words = [
            0xE92D_4010, 0xE350_0002, 0x979F_F100, 0xEA00_0005, 0x101c, 0x1024, 0x102c, 0xEB00_0004, 0x08BD_8010,
            0xE3A0_0001, 0xE8BD_8010, 0xE3A0_0000, 0xE8BD_8010, 0xE12F_FF1E,
        ];
        let img = image_at(0x1000, &words);
        let prog = analyze(&img, &Config::default());
        let f = &prog.functions[&0x1000];
        assert_eq!(f.jump_tables.get(&0x1008), Some(&vec![0x101c, 0x1024, 0x102c]));
        assert!(prog.functions.contains_key(&0x1034), "{:?}", prog.functions.keys().collect::<Vec<_>>());
        // the popeq falls through to the next instruction too
        assert!(f.insns.contains_key(&0x1020));
        assert!(prog.unresolved_indirect_jumps.is_empty());
    }

    #[test]
    fn functions_whose_address_is_formed_through_lr() {
        // 0x1000 bl 0x1008; .word 0x10 (-> 0x1004 + 0x10 = 0x1014); ldr r2, [lr]; add r2, r2, lr; bx r2
        // 0x1014 mov r0, #1; bx lr (reached only through r2)
        let words = [0xEB00_0000, 0x10, 0xE59E_2000, 0xE082_200E, 0xE12F_FF12, 0xE3A0_0001, 0xE12F_FF1E];
        let img = image_at(0x1000, &words);
        assert_eq!(bl_literal_pointers(&img), vec![0x1014]);
        let prog = analyze(&img, &Config::default());
        assert!(prog.functions.contains_key(&0x1014), "{:?}", prog.functions.keys().collect::<Vec<_>>());
    }
}
