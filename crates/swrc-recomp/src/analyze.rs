//! Function discovery and per-function control-flow recovery.

use crate::config::Config;
use crate::image::Image;
use crate::jumptable;
use crate::lift::{Flow, Lifted, lift};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct Function {
    pub start: u64,
    pub name: Option<String>,
    pub insns: BTreeMap<u64, Lifted>,
    /// Addresses that are targets of in-function branches.
    pub labels: BTreeSet<u64>,
    /// In-function branch targets for `br` instructions, keyed by the `br` address.
    pub jump_tables: BTreeMap<u64, Vec<u64>>,
    pub skipped: bool,
    /// The runtime is asked first (`hle_try`): it handles the call, or the
    /// body runs as usual.
    pub hle_try: bool,
    /// Return addresses of this function's calls to setjmp: a longjmp comes
    /// back to one of them while the function's frame is live, from deeper
    /// down a different call (see `setjmp_resumes`).
    pub resume: BTreeSet<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub functions: BTreeMap<u64, Function>,
    /// `br` instructions with no known targets (lifted as tail calls).
    pub unresolved_indirect_jumps: Vec<u64>,
    /// Instructions the runtime is asked about first (hooks.rs).
    pub hooks: BTreeSet<u64>,
    /// Functions compiled for size (the config's `small`).
    pub small: BTreeSet<u64>,
}

/// How a direct branch target is treated from inside function `start`.
fn is_tail_call(img: &Image, strong: &BTreeSet<u64>, start: u64, t: u64) -> bool {
    if t == start {
        return false;
    }
    t < start || !img.in_text(t) || strong.contains(&t)
}

/// SDK functions the runtime replaces in every program, by symbol name: the
/// graphics API's entry points (the runtime implements NVN natively).
pub const HLE_DEFAULT: &[&str] = &[
    "nvnBootstrapLoader",
    // nn::os fibers switch stacks (fiber.rs in the runtime).
    "_ZN2nn2os6detail20DispatchFiberContextEPPNS1_22FiberContextForHorizonES4_",
];

/// SDK functions the runtime may take over call by call (`hle_try`): the
/// body stays, behind a check. nn::movie's decoder constructor: the runtime
/// decodes VP8/VP9 and Vorbis itself and leaves other codecs to the SDK.
pub const HLE_TRY_DEFAULT: &[&str] = &[
    "_ZN5movie7DecoderC1ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
    "_ZN5movie7DecoderC2ENS_11DecoderTypeENS_19DecoderOutputFormatENS_11DecoderModeEi",
    // Patch controller prompt glyphs before the SDK consumes a font.
    "_ZN2nn6fontll18ScalableFontEngine8LoadFontEPcPKvjj",
];

/// Addresses of the `hle_try` functions (built-in list plus the config's
/// `hle_try`), with their names.
pub fn hle_try_addresses(img: &Image, cfg: &Config) -> Vec<(u64, String)> {
    let wanted: BTreeSet<&str> = HLE_TRY_DEFAULT.iter().copied().chain(cfg.hle_try.iter().map(String::as_str)).collect();
    img.symbols
        .iter()
        .filter(|(_, n)| wanted.contains(n.as_str()))
        .map(|(a, n)| (*a, n.clone()))
        .collect()
}

/// Addresses of the functions replaced by the runtime (built-in list plus
/// the config's `hle`), with their names.
pub fn hle_addresses(img: &Image, cfg: &Config) -> Vec<(u64, String)> {
    let wanted: BTreeSet<&str> = HLE_DEFAULT.iter().copied().chain(cfg.hle.iter().map(String::as_str)).collect();
    img.symbols
        .iter()
        .filter(|(_, n)| wanted.contains(n.as_str()))
        .map(|(a, n)| (*a, n.clone()))
        .collect()
}

pub fn analyze(img: &Image, cfg: &Config) -> Program {
    analyze_with(img, cfg, &mut |_, _, _| {})
}

/// [`analyze`] reporting (functions found, found + still queued) as it goes.
pub fn analyze_with(img: &Image, cfg: &Config, progress: crate::Progress) -> Program {
    // Strong function starts bound functions: entry, symbols, config, BL targets.
    let mut strong: BTreeSet<u64> = BTreeSet::new();
    strong.insert(img.entry);
    strong.extend(img.symbols.keys().copied().filter(|a| img.in_text(*a)));
    strong.extend(img.entry_points.iter().copied().filter(|a| img.in_text(*a)));
    strong.extend(cfg.functions.iter().copied());
    strong.extend(cfg.skip.iter().copied());
    strong.extend(hle_addresses(img, cfg).into_iter().map(|(a, _)| a));
    strong.extend(hle_try_addresses(img, cfg).into_iter().map(|(a, _)| a));
    for m in &img.modules {
        let mut a = m.text.0;
        while a + 4 <= m.text.1 {
            if let Some(word) = img.read_u32(a)
                && word & 0xFC00_0000 == 0x9400_0000
            {
                let t = a.wrapping_add((((word & 0x03FF_FFFF) << 6) as i32 >> 4) as i64 as u64);
                if img.in_text(t) {
                    strong.insert(t);
                }
            }
            a += 4;
        }
    }
    // Weak seeds: code pointers found in data (vtables, init arrays, callbacks).
    let mut seeds = strong.clone();
    if cfg.pointer_scan.unwrap_or(true) {
        for (lo, hi) in img.modules.iter().flat_map(|m| [m.rodata, m.data]) {
            let mut p = (lo + 7) & !7;
            while p + 8 <= hi {
                if let Some(v) = img.read_u64(p)
                    && v & 3 == 0
                    && img.in_text(v)
                {
                    seeds.insert(v);
                }
                p += 8;
            }
        }
    }
    // C++ exception landing pads: the unwinder resumes there, so each one is
    // entered as a function of its own. They stay weak starts so the function
    // holding them is still lifted in one piece.
    // In NROs the program loads itself (late modules), Super Smash Bros.
    // Ultimate's fighter scripts have a landing pad every few instructions
    // (2.8 million in 98 NROs), each a branch into shared cleanup: lifted as
    // weak starts, the cleanup was lifted again for every one (23 GB of C).
    // They can't be left out: its fighter scripts (lua2cpp) end a script by
    // throwing L2CExceptionShutdown through it, so any fighter's pads may be
    // reached. So late modules' pads are strong starts: a pad
    // branching into the next scope's cleanup (another pad) tail-calls it
    // instead of lifting the chain again, so each instruction is lifted
    // about once. SWRC_LATE_PADS=0: skipped, as before.
    let late: Vec<(u64, u64)> = img.modules.iter().filter(|m| m.late).map(|m| (m.base, m.base + m.size)).collect();
    let in_late = |a: &u64| late.iter().any(|(lo, hi)| (*lo..*hi).contains(a));
    let late_pads = std::env::var("SWRC_LATE_PADS").map_or(true, |v| v != "0");
    let mut stops: BTreeSet<u64> = BTreeSet::new();
    let split = |a: u64| cfg.split_pads.iter().any(|[lo, hi]| (*lo..*hi).contains(&a));
    for &a in &img.landing_pads {
        if !img.in_text(a) {
            continue;
        }
        if !in_late(&a) && !split(a) {
            seeds.insert(a);
        } else if late_pads || split(a) {
            seeds.insert(a);
            strong.insert(a);
            stops.insert(a);
        }
    }
    // Code addresses built in registers (adrp + add, or adr), e.g. a resolver
    // or callback stored at run time: kept when they look like functions.
    if cfg.pointer_scan.unwrap_or(true) {
        for t in computed_code_addresses(img) {
            if !seeds.contains(&t) && plausible_function_with(img, t, !in_late(&t)) {
                seeds.insert(t);
            }
        }
    }
    // Code entered only through its own function's branches (config
    // `inline`): weak starts there are dropped, strong ones (and landing
    // pads, which the unwinder enters) kept.
    let pads: BTreeSet<u64> = if cfg.inline.is_empty() {
        BTreeSet::new()
    } else {
        img.landing_pads.iter().copied().collect()
    };
    let inline = |a: u64| !strong.contains(&a) && !pads.contains(&a) && cfg.inline.iter().any(|[lo, hi]| (*lo..*hi).contains(&a));
    seeds.retain(|a| !inline(*a));
    let tables: BTreeMap<u64, Vec<u64>> = cfg.jump_tables.iter().map(|t| (t.branch, t.targets.clone())).collect();
    let mut skip: BTreeSet<u64> = cfg.skip.iter().copied().collect();
    skip.extend(hle_addresses(img, cfg).into_iter().map(|(a, _)| a));

    let mut prog = Program::default();
    let mut queue: Vec<u64> = seeds.into_iter().rev().collect();
    let mut queued: BTreeSet<u64> = queue.iter().copied().collect();
    let mut tables = tables;
    // A table resolved in one function is the same table in every function
    // holding its `br`: a loop head or shared tail promoted to an entry of its
    // own sees the `br` but not where its base register was set. Functions
    // with such a `br` are lifted again with the table known (a few rounds:
    // a re-lift can reach more code and more tables).
    for round in 0..4 {
        while let Some(start) = queue.pop() {
            if prog.functions.contains_key(&start) || !img.in_text(start) {
                continue;
            }
            let block = stops.contains(&start);
            let (func, new_funcs, new_blocks) = walk(img, &strong, &stops, &tables, start, skip.contains(&start), block, cfg.end_at_starts);
            for t in new_blocks {
                if img.in_text(t) && !prog.functions.contains_key(&t) {
                    stops.insert(t);
                }
            }
            for t in new_funcs {
                if img.in_text(t) && !inline(t) && queued.insert(t) {
                    queue.push(t);
                }
            }
            prog.functions.insert(start, func);
            if prog.functions.len().is_multiple_of(2000) {
                let found = prog.functions.len() as u64;
                progress("analyze", found, found + queue.len() as u64);
            }
        }
        let before = tables.len();
        for f in prog.functions.values() {
            for (br, ts) in &f.jump_tables {
                tables.entry(*br).or_insert_with(|| ts.clone());
            }
        }
        let stale: Vec<u64> = prog
            .functions
            .values()
            .filter(|f| {
                f.insns
                    .iter()
                    .any(|(a, l)| matches!(l.flow, Flow::IndirectJump(_)) && !f.jump_tables.contains_key(a) && tables.contains_key(a))
            })
            .map(|f| f.start)
            .collect();
        if stale.is_empty() || (round > 0 && tables.len() == before) {
            break;
        }
        for start in stale {
            prog.functions.remove(&start);
            queue.push(start);
        }
    }
    progress("analyze", prog.functions.len() as u64, prog.functions.len() as u64);
    setjmp_resumes(img, &mut prog);
    for (a, _) in hle_try_addresses(img, cfg) {
        if let Some(f) = prog.functions.get_mut(&a) {
            f.hle_try = true;
        }
    }
    prog.unresolved_indirect_jumps = prog
        .functions
        .values()
        .flat_map(|f| {
            f.insns
                .iter()
                .filter(|(a, l)| matches!(l.flow, Flow::IndirectJump(_)) && !f.jump_tables.contains_key(a))
                .map(|(a, _)| *a)
        })
        .collect();
    prog.unresolved_indirect_jumps.sort_unstable();
    prog.unresolved_indirect_jumps.dedup();
    prog
}

/// Lifts the function at `start`: its instructions, in-function labels and
/// jump tables (`tables` first, then detection), and the functions it calls
/// or tail-calls (returned).
/// `stops`: addresses no function runs on into (late modules' landing pads):
/// code falling through into one tail-calls it.
fn walk(
    img: &Image,
    strong: &BTreeSet<u64>,
    stops: &BTreeSet<u64>,
    tables: &BTreeMap<u64, Vec<u64>>,
    start: u64,
    skipped: bool,
    block: bool,
    end_at_starts: bool,
) -> (Function, Vec<u64>, Vec<u64>) {
    let mut func = Function {
        start,
        name: img.symbols.get(&start).cloned(),
        insns: BTreeMap::new(),
        labels: BTreeSet::new(),
        jump_tables: BTreeMap::new(),
        skipped,
        hle_try: false,
        resume: BTreeSet::new(),
    };
    let mut new_funcs = Vec::new();
    // Block mode (late landing pads and the code they reach): a forward
    // branch starts a function of its own, also in block mode, so the many
    // pads of one fighter script share their continuation instead of each
    // copying the rest of the script (18 GB of C).
    let mut new_blocks = Vec::new();
    if func.skipped {
        return (func, new_funcs, new_blocks);
    }
    let mut todo = vec![start];
    // Addresses right after a call that another function starts at.
    let mut ends: BTreeSet<u64> = BTreeSet::new();
    while let Some(a) = todo.pop() {
        if func.insns.contains_key(&a) || !img.in_text(a) {
            continue;
        }
        if a != start && (stops.contains(&a) || ends.contains(&a)) {
            new_funcs.push(a);
            continue;
        }
        let Some(word) = img.read_u32(a) else { continue };
        let l = lift(word, a);
        match &l.flow {
            Flow::Next | Flow::IndirectCall(_) => todo.push(a + 4),
            Flow::Call(t) => {
                new_funcs.push(*t);
                if end_at_starts && strong.contains(&(a + 4)) {
                    ends.insert(a + 4);
                }
                todo.push(a + 4);
            }
            Flow::Branch(t) => {
                if is_tail_call(img, strong, start, *t) {
                    new_funcs.push(*t);
                } else if block && *t > a {
                    new_funcs.push(*t);
                    new_blocks.push(*t);
                } else {
                    func.labels.insert(*t);
                    todo.push(*t);
                }
            }
            Flow::CondBranch { target, .. } => {
                if is_tail_call(img, strong, start, *target) {
                    new_funcs.push(*target);
                } else if block && *target > a {
                    new_funcs.push(*target);
                    new_blocks.push(*target);
                } else {
                    func.labels.insert(*target);
                    todo.push(*target);
                }
                todo.push(a + 4);
            }
            Flow::IndirectJump(_) => {
                let found = tables.get(&a).cloned().or_else(|| jumptable::detect(img, start, a));
                if let Some(ts) = found {
                    for t in &ts {
                        func.labels.insert(*t);
                        todo.push(*t);
                    }
                    func.jump_tables.insert(a, ts);
                }
            }
            Flow::Return | Flow::Stop => {}
        }
        // The C is made again when the function is written (emit.rs):
        // kept for every instruction it was most of the memory (Smash with
        // its NROs, 89 million instructions, ran out of 32 GB).
        let mut l = l;
        l.code = String::new();
        func.insns.insert(a, l);
    }
    // Code addresses materialised in code (adr, adrp+add) are callbacks:
    // bsearch/qsort comparators, thread entries, vtable-less dispatch.
    new_funcs.extend(code_pointers(img, &func));
    (func, new_funcs, new_blocks)
}

/// setjmp's names (C library and SDK spellings).
const SETJMP: &[&str] = &["setjmp", "_setjmp", "__setjmp", "sigsetjmp", "__sigsetjmp"];

/// Marks the return address of every call to setjmp (by symbol, or through a
/// PLT stub whose slot holds it) as a place its function can be resumed: a
/// later longjmp restores the registers setjmp saved and returns there.
fn setjmp_resumes(img: &Image, prog: &mut Program) {
    let mut targets: BTreeSet<u64> = img.symbols.iter().filter(|(_, n)| SETJMP.contains(&n.as_str())).map(|(a, _)| *a).collect();
    if targets.is_empty() {
        return;
    }
    // PLT stubs: adrp x16, page; ldr x17, [x16, #off]; add x16, x16, #off; br x17.
    let stubs: Vec<u64> = prog
        .functions
        .keys()
        .copied()
        .filter(|&a| plt_slot(img, a).and_then(|slot| img.read_u64(slot)).is_some_and(|t| targets.contains(&t)))
        .collect();
    targets.extend(stubs);
    for f in prog.functions.values_mut() {
        let sites: Vec<u64> = f
            .insns
            .iter()
            .filter(|(_, l)| matches!(l.flow, Flow::Call(t) if targets.contains(&t)))
            .map(|(a, _)| a + 4)
            .filter(|r| f.insns.contains_key(r))
            .collect();
        for r in sites {
            f.labels.insert(r);
            f.resume.insert(r);
        }
    }
}

/// The GOT slot a PLT stub at `a` jumps through, if it is one.
fn plt_slot(img: &Image, a: u64) -> Option<u64> {
    let (w0, w1, w3) = (img.read_u32(a)?, img.read_u32(a + 4)?, img.read_u32(a + 12)?);
    // adrp x16 (rd 16), ldr x17, [x16, #imm12*8], br x17.
    if w0 & 0x9F00_001F != 0x9000_0010 || w1 & 0xFFC0_03FF != 0xF940_0211 || w3 != 0xD61F_0220 {
        return None;
    }
    let imm = (((w0 >> 29) & 3) | (((w0 >> 5) & 0x7_FFFF) << 2)) as u64;
    let imm = ((imm << 43) as i64 >> 43) as u64; // sign-extend 21 bits
    let page = (a & !0xFFF).wrapping_add(imm << 12);
    Some(page + ((w1 >> 10) & 0xFFF) as u64 * 8)
}

/// Text addresses formed by `adr` or `adrp`+`add` inside `f` that point
/// outside `f` itself.
fn code_pointers(img: &Image, f: &Function) -> Vec<u64> {
    let mut pages: [Option<u64>; 32] = [None; 32];
    let mut out = Vec::new();
    // adr/adrp also point at data that lives in .text, so only accept targets
    // whose whole reachable code decodes cleanly.
    let consider = |t: u64, out: &mut Vec<u64>| {
        if t.is_multiple_of(4) && img.in_text(t) && !f.insns.contains_key(&t) && plausible_function(img, t) {
            out.push(t);
        }
    };
    for (&pc, l) in &f.insns {
        let w = l.word;
        let rd = (w & 31) as usize;
        let imm21 = || {
            let v = (((w >> 5) & 0x7ffff) << 2) | ((w >> 29) & 3);
            ((v as i64) << 43) >> 43
        };
        if w & 0x9F00_0000 == 0x9000_0000 {
            pages[rd] = Some((pc & !0xfff).wrapping_add((imm21() << 12) as u64));
            continue;
        }
        if w & 0x9F00_0000 == 0x1000_0000 {
            consider(pc.wrapping_add(imm21() as u64), &mut out);
            pages[rd] = None;
            continue;
        }
        // add xD, xN, #imm{, lsl 12}
        if w & 0xFF80_0000 == 0x9100_0000 {
            let rn = ((w >> 5) & 31) as usize;
            if let Some(page) = pages[rn] {
                let imm = (((w >> 10) & 0xfff) as u64) << (12 * ((w >> 22) & 1));
                consider(page + imm, &mut out);
            }
            pages[rd] = None;
            continue;
        }
        if rd != 31 {
            pages[rd] = None;
        }
    }
    out
}

/// Trial traversal from `start`: true when every reachable instruction (up to a
/// bound) is supported and the code does not run off the end of .text.
/// Addresses in text formed by `adr xD, label`, by `adrp xD, page` followed
/// (within four instructions) by `add xD', xD, #off`, or by rtld's
/// `bl`-over-a-word sequence.
fn computed_code_addresses(img: &Image) -> BTreeSet<u64> {
    let mut out = BTreeSet::new();
    // The signed 21-bit immediate of adr/adrp.
    let imm21 = |w: u32| -> u64 {
        let imm = ((((w >> 5) & 0x7_FFFF) << 2) | ((w >> 29) & 3)) as u64;
        ((imm << 43) as i64 >> 43) as u64
    };
    for m in &img.modules {
        let mut a = m.text.0;
        while a + 4 <= m.text.1 {
            let Some(w) = img.read_u32(a) else { break };
            if w & 0x9F00_0000 == 0x1000_0000 {
                // adr
                let t = a.wrapping_add(imm21(w));
                if t.is_multiple_of(4) && img.in_text(t) {
                    out.insert(t);
                }
            } else if w == 0x9400_0002
                && let Some(next) = img.read_u32(a + 8)
                && next & 0xFFFF_FFE0 == 0xB940_03C0
            {
                // Position-independent address in Nintendo's rtld:
                //   bl 1f; .word OFFSET; 1: ldr wN, [x30]; sxtw xN, wN; add xN, xN, x30
                // giving (address of the word) + OFFSET.
                if let Some(word) = img.read_u32(a + 4) {
                    let t = (a + 4).wrapping_add(word as i32 as i64 as u64);
                    if t.is_multiple_of(4) && img.in_text(t) {
                        out.insert(t);
                    }
                }
            } else if w & 0x9F00_0000 == 0x9000_0000 {
                // adrp: look for the add that completes the address.
                let rd = w & 0x1F;
                let page = (a & !0xFFF).wrapping_add(imm21(w) << 12);
                for k in 1..=4u64 {
                    let Some(n) = img.read_u32(a + 4 * k) else { break };
                    if n & 0xFFC0_0000 == 0x9100_0000 && (n >> 5) & 0x1F == rd {
                        let t = page.wrapping_add(((n >> 10) & 0xFFF) as u64);
                        if t.is_multiple_of(4) && img.in_text(t) {
                            out.insert(t);
                        }
                        break;
                    }
                }
            }
            a += 4;
        }
    }
    out
}

fn plausible_function(img: &Image, start: u64) -> bool {
    plausible_function_with(img, start, false)
}

/// `lenient`: past the first 16 instructions, a path that meets an
/// instruction we don't lift (or leaves text) only ends there: data fails
/// early, while a real function can tail-call into code with an
/// unsupported instruction (Super Smash Bros. Ultimate's match callbacks,
/// registered with adrp+add, were dropped so).
fn plausible_function_with(img: &Image, start: u64, lenient: bool) -> bool {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    let mut real = 0;
    while let Some(a) = todo.pop() {
        if !seen.insert(a) {
            continue;
        }
        if seen.len() > 4096 {
            return true;
        }
        let deep = lenient && real >= 16;
        if !img.in_text(a) {
            if deep {
                continue;
            }
            return false;
        }
        let Some(w) = img.read_u32(a) else { return false };
        let l = lift(w, a);
        if l.unimpl.is_some() {
            if deep {
                continue;
            }
            return false;
        }
        match l.flow {
            // A trap is only plausible after real code (padding after noreturn calls).
            Flow::Stop => {
                if real == 0 {
                    return false;
                }
            }
            Flow::Next | Flow::Call(_) | Flow::IndirectCall(_) => todo.push(a + 4),
            Flow::Branch(t) => todo.push(t),
            Flow::CondBranch { target, .. } => {
                todo.push(target);
                todo.push(a + 4);
            }
            Flow::Return | Flow::IndirectJump(_) => {}
        }
        real += 1;
    }
    real > 0
}

#[cfg(test)]
mod setjmp_tests {
    use super::*;
    use crate::image::ModuleLayout;

    fn image_at(base: u64, words: &[u32]) -> Image {
        let mut mem = vec![0u8; 0x10_0000];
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
            landing_pads: Vec::new(),
            imports: Vec::new(),
            relocs_applied: 0,
            relocs_unhandled: BTreeMap::new(),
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
    fn reads_plt_stub_slots() {
        // Animal Crossing 1.0.0's setjmp stub at 0xc6e9350: slot 0xd3a0da0.
        let img = image_at(0xc6e9350, &[0xf000_65b0, 0xf946_d211, 0x9136_8210, 0xd61f_0220]);
        assert_eq!(plt_slot(&img, 0xc6e9350), Some(0xd3a_0da0));
        let img = image_at(0x1000, &[0xd503_201f, 0xd503_201f, 0xd503_201f, 0xd65f_03c0]);
        assert_eq!(plt_slot(&img, 0x1000), None);
    }
}
