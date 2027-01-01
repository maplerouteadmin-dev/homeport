//! Function discovery and per-function control-flow recovery.

use crate::config::Config;
use crate::image::Image;
use crate::jumptable;
use crate::lift::{Flow, lift};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub struct Function {
    pub start: u64,
    pub name: Option<String>,
    pub insns: Insns,
    /// Addresses that are targets of in-function branches.
    pub labels: BTreeSet<u64>,
    /// In-function branch targets for `br` instructions, keyed by the `br` address.
    pub jump_tables: BTreeMap<u64, Vec<u64>>,
    pub skipped: bool,
    /// Returns at once: a start-up or shut-down function of a module the
    /// program doesn't use (config `unused_modules`).
    pub empty: bool,
    /// The runtime is asked first (`hle_try`): it handles the call, or the
    /// body runs as usual.
    pub hle_try: bool,
    /// Return addresses of this function's calls to setjmp: a longjmp comes
    /// back to one of them while the function's frame is live, from deeper
    /// down a different call (see `setjmp_resumes`).
    pub resume: BTreeSet<u64>,
    /// One of V8's embedded builtins (or a part of one): config `v8`.
    pub v8: bool,
}

/// What analysis keeps of an instruction: its word, where it goes and
/// whether it is supported. The C, the operands in `Flow` and the class of
/// an unsupported one are made again when needed (emit.rs, lib.rs). Smash
/// with its NROs has 114 million instructions: kept as `Lifted` in a tree
/// per function they took more than 12 GB, and Prepare was stopped on 16 GB
/// computers.
#[derive(Clone, Copy, Debug)]
pub struct Insn {
    pub word: u32,
    pub unsupported: bool,
    pub flow: Goes,
}

/// A function's instructions in address order: a sorted vector, 32 bytes an
/// instruction (most functions are a few dozen instructions, and a tree of
/// that size is mostly empty nodes). Built once, at the end of `walk`.
#[derive(Clone, Debug, Default)]
pub struct Insns(Vec<(u64, Insn)>);

fn pair(e: &(u64, Insn)) -> (&u64, &Insn) {
    (&e.0, &e.1)
}

impl Insns {
    pub fn get(&self, a: &u64) -> Option<&Insn> {
        self.0.binary_search_by_key(a, |e| e.0).ok().map(|i| &self.0[i].1)
    }
    pub fn contains_key(&self, a: &u64) -> bool {
        self.get(a).is_some()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&u64, &Insn)> {
        self.0.iter().map(pair)
    }
    pub fn keys(&self) -> impl Iterator<Item = &u64> {
        self.0.iter().map(|e| &e.0)
    }
    pub fn values(&self) -> impl Iterator<Item = &Insn> {
        self.0.iter().map(|e| &e.1)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<BTreeMap<u64, Insn>> for Insns {
    fn from(m: BTreeMap<u64, Insn>) -> Insns {
        Insns(m.into_iter().collect())
    }
}

impl<'a> IntoIterator for &'a Insns {
    type Item = (&'a u64, &'a Insn);
    type IntoIter = std::iter::Map<std::slice::Iter<'a, (u64, Insn)>, fn(&(u64, Insn)) -> (&u64, &Insn)>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(pair as fn(&(u64, Insn)) -> (&u64, &Insn))
    }
}

/// `Flow` without its C operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    Next,
    Branch(u64),
    CondBranch(u64),
    Call(u64),
    IndirectCall,
    IndirectJump,
    Return,
    Stop,
}

impl From<&Flow> for Goes {
    fn from(f: &Flow) -> Goes {
        match f {
            Flow::Next => Goes::Next,
            Flow::Branch(t) => Goes::Branch(*t),
            Flow::CondBranch { target, .. } => Goes::CondBranch(*target),
            Flow::Call(t) => Goes::Call(*t),
            Flow::IndirectCall(_) => Goes::IndirectCall,
            Flow::IndirectJump(_) => Goes::IndirectJump,
            Flow::Return => Goes::Return,
            Flow::Stop => Goes::Stop,
        }
    }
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
    /// Functions compiled without optimisation (the config's `plain`).
    pub plain: BTreeSet<u64>,
}

/// How a direct branch target is treated from inside function `start`.
/// The address of the next function's frame push at or after `a`, past at
/// most eight `nop`s (config `end_at_prologues`): `stp x29, x30, [sp, #-n]!`,
/// or `sub sp, sp, #n` when there was padding.
fn frame_push_after(img: &Image, a: u64) -> Option<u64> {
    const NOP: u32 = 0xd503_201f;
    let mut at = a;
    for _ in 0..8 {
        if img.read_u32(at)? != NOP {
            break;
        }
        at += 4;
    }
    let w = img.read_u32(at)?;
    let push = w & 0xffc0_7fff == 0xa980_7bfd;
    let sub_sp = at != a && w & 0xff80_03ff == 0xd100_03ff;
    (img.in_text(at) && (push || sub_sp)).then_some(at)
}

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
        .chain(cfg.hle_at.iter().map(|(n, a)| (*a, n.clone())))
        .collect()
}

pub fn analyze(img: &Image, cfg: &Config) -> Program {
    analyze_with(img, cfg, &mut |_, _, _| {})
}

/// [`analyze`] reporting (functions found, found + still queued) as it goes.
pub fn analyze_with(img: &Image, cfg: &Config, progress: crate::Progress) -> Program {
    jumptable::follow_paths(cfg.follow_paths);
    jumptable::live_index(cfg.live_index);
    // Strong function starts bound functions: entry, symbols, config, BL targets.
    let mut strong: BTreeSet<u64> = BTreeSet::new();
    strong.insert(img.entry);
    strong.extend(img.symbols.keys().copied().filter(|a| img.in_text(*a)));
    strong.extend(img.entry_points.iter().copied().filter(|a| img.in_text(*a)));
    strong.extend(cfg.functions.iter().copied());
    strong.extend(cfg.skip.iter().copied());
    strong.extend(hle_addresses(img, cfg).into_iter().map(|(a, _)| a));
    strong.extend(hle_try_addresses(img, cfg).into_iter().map(|(a, _)| a));
    let v8 = v8_builtins(img, cfg);
    strong.extend(v8.iter().map(|b| b.0));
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
    if cfg.pointer_scan.unwrap_or(true) && cfg.pointer_scan_relocated {
        let ranges: Vec<(u64, u64)> = img.modules.iter().flat_map(|m| [m.rodata, m.data]).collect();
        for &p in &img.reloc_slots {
            if ranges.iter().any(|(lo, hi)| (*lo..*hi).contains(&p))
                && let Some(v) = img.read_u64(p)
                && v & 3 == 0
                && img.in_text(v)
            {
                seeds.insert(v);
            }
        }
    } else if cfg.pointer_scan.unwrap_or(true) {
        let relocs: &[(u64, u64)] = if cfg.scan_skips_relocs { &img.reloc_tables } else { &[] };
        for (lo, hi) in img.modules.iter().flat_map(|m| [m.rodata, m.data]) {
            let mut p = (lo + 7) & !7;
            while p + 8 <= hi {
                if let Some(&(_, end)) = relocs.iter().find(|(a, b)| (*a..*b).contains(&p)) {
                    p = (end + 7) & !7;
                    continue;
                }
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
    // Where a function ends after a call (config `end_at_starts`): strong
    // starts, and with `end_at_pointed` the code pointers found in data.
    let pointed: Option<BTreeSet<u64>> = (cfg.end_at_starts && cfg.end_at_pointed).then(|| seeds.clone());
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
    let after_pads = seeds.len();
    // Code addresses built in registers (adrp + add, or adr), e.g. a resolver
    // or callback stored at run time: kept when they look like functions.
    if cfg.pointer_scan.unwrap_or(true) {
        for t in computed_code_addresses(img, cfg.inline_switch_bases) {
            if !seeds.contains(&t) && plausible_function_with(img, t, !in_late(&t)) {
                seeds.insert(t);
            }
        }
    }
    if std::env::var_os("SWRC_SEED_STATS").is_some() {
        eprintln!(
            "seeds: {} strong, {} landing pads, {} with data pointers and pads, {} with computed addresses",
            strong.len(),
            img.landing_pads.len(),
            after_pads,
            seeds.len()
        );
    }
    // Code entered only through its own function's branches (config
    // `inline`): weak starts there are dropped, strong ones (and landing
    // pads, which the unwinder enters) kept.
    let pads: BTreeSet<u64> = if cfg.inline.is_empty() {
        BTreeSet::new()
    } else {
        img.landing_pads.iter().copied().collect()
    };
    // V8's builtins are entered at their starts and at their exception
    // handlers (found below); the addresses they form of their own insides
    // are return addresses.
    let inline = |a: u64| {
        !strong.contains(&a)
            && !pads.contains(&a)
            && (cfg.inline.iter().any(|[lo, hi]| (*lo..*hi).contains(&a)) || cfg.v8.as_ref().is_some_and(|v| v.contains(a)))
    };
    seeds.retain(|a| !inline(*a));
    let tables: BTreeMap<u64, Vec<u64>> = cfg.jump_tables.iter().map(|t| (t.branch, t.targets.clone())).collect();
    let mut skip: BTreeSet<u64> = cfg.skip.iter().copied().collect();
    skip.extend(hle_addresses(img, cfg).into_iter().map(|(a, _)| a));
    // Modules the program doesn't use (config `unused_modules`): only their
    // replaced functions and the ones the loader calls are kept, the latter
    // as functions that return at once.
    let unused: Vec<(u64, u64)> = img.modules.iter().filter(|m| cfg.unused_modules.contains(&m.name)).map(|m| (m.base, m.base + m.size)).collect();
    let in_unused = |a: u64| unused.iter().any(|&(lo, hi)| a >= lo && a < hi);
    let mut empty: BTreeSet<u64> = BTreeSet::new();
    if !unused.is_empty() {
        let before = seeds.len();
        seeds.retain(|a| !in_unused(*a) || skip.contains(a));
        let kept = seeds.len();
        empty.extend(img.init_entries.iter().copied().filter(|a| in_unused(*a) && img.in_text(*a) && !skip.contains(a)));
        seeds.extend(empty.iter().copied());
        skip.extend(empty.iter().copied());
        eprintln!("unused_modules: {} function starts left out, {} start-up and shut-down functions return at once", before - kept, empty.len());
    }

    let mut prog = Program::default();
    // Function starts right after a call and its nop padding
    // (`end_at_padded_starts`): code reaching one, from any path, tail-calls
    // it. Found before walking, so the split doesn't depend on which path a
    // walk takes first. A start only known as a seed must look like a
    // function, one whose branches stay at or after its start: a label
    // inside a function (a loop head) would turn the loop into C recursion.
    let padded: BTreeSet<u64> = if cfg.end_at_padded_starts {
        let (mut weak, mut rejected) = (0, 0);
        let set: BTreeSet<u64> = seeds
            .iter()
            .chain(strong.iter())
            .copied()
            .filter(|&a| a % 16 == 0 && after_padded_call(img, a))
            .filter(|a| {
                if strong.contains(a) {
                    return true;
                }
                let ok = plausible_function_with(img, *a, !in_late(a)) && !branches_back(img, &seeds, *a);
                if ok { weak += 1 } else { rejected += 1 }
                ok
            })
            .collect();
        eprintln!("end_at_padded_starts: {} function starts after a call, {weak} of them known only from pointers ({rejected} such not taken)", set.len());
        set
    } else {
        BTreeSet::new()
    };
    let mut queue: Vec<u64> = seeds.into_iter().rev().collect();
    let mut queued: BTreeSet<u64> = queue.iter().copied().collect();
    let mut tables = tables;
    // A table resolved in one function is the same table in every function
    // holding its `br`: a loop head or shared tail promoted to an entry of its
    // own sees the `br` but not where its base register was set. Functions
    // with such a `br` are lifted again with the table known (a few rounds:
    // a re-lift can reach more code and more tables).
    // Where a block split off in block mode came from: a switch in it finds
    // what was set up before the split there.
    let mut origin: BTreeMap<u64, u64> = BTreeMap::new();
    let mut v8_left = v8;
    let mut relifts = 0;
    let end_starts = pointed.as_ref().unwrap_or(&strong);
    for round in 0.. {
        while let Some(start) = queue.pop() {
            if prog.functions.contains_key(&start) || !img.in_text(start) {
                continue;
            }
            let block = stops.contains(&start);
            let from = origin.get(&start).copied().unwrap_or(start);
            let (mut func, new_funcs, new_blocks) = walk(img, &strong, end_starts, &padded, &stops, &tables, start, from, skip.contains(&start), block, cfg);
            func.empty = empty.contains(&start);
            for t in new_blocks {
                // (A block split off from a much earlier one is another
                // function's, or too far for its registers to matter.)
                origin.entry(t).or_insert(if t - from < 0x4000 { from } else { start });
                if img.in_text(t) && !prog.functions.contains_key(&t) {
                    stops.insert(t);
                }
            }
            for t in new_funcs {
                // A block of a V8 builtin before the handler that jumps back
                // to it: a function too (`walk` made it a tail call).
                let block = || func.insns.values().any(|l| matches!(l.flow, Goes::Branch(b) | Goes::CondBranch(b) if b == t));
                if img.in_text(t) && !in_unused(t) && (!inline(t) || block()) && queued.insert(t) {
                    queue.push(t);
                }
            }
            prog.functions.insert(start, func);
            if prog.functions.len().is_multiple_of(2000) {
                let found = prog.functions.len() as u64;
                progress("analyze", found, found + queue.len() as u64);
            }
        }
        // The code of a V8 builtin nothing branches to: its exception
        // handlers, entered by a throw.
        v8_left.retain(|&(lo, hi)| match v8_unreached(img, &prog, lo, hi) {
            Some(a) => {
                if queued.insert(a) {
                    queue.push(a);
                }
                true
            }
            None => false,
        });
        if !queue.is_empty() {
            continue;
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
                    .any(|(a, l)| matches!(l.flow, Goes::IndirectJump) && !f.jump_tables.contains_key(a) && tables.contains_key(a))
            })
            .map(|f| f.start)
            .collect();
        if stale.is_empty() || relifts > 2 || (round > 0 && tables.len() == before) {
            break;
        }
        relifts += 1;
        for start in stale {
            prog.functions.remove(&start);
            queue.push(start);
        }
    }
    progress("analyze", prog.functions.len() as u64, prog.functions.len() as u64);
    setjmp_resumes(img, cfg, &mut prog);
    if let Some(v) = &cfg.v8 {
        for (_, f) in prog.functions.range_mut(v.code..v.code + v.code_size) {
            f.v8 = true;
        }
    }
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
                .filter(|(a, l)| matches!(l.flow, Goes::IndirectJump) && !f.jump_tables.contains_key(a))
                .map(|(a, _)| *a)
        })
        .collect();
    prog.unresolved_indirect_jumps.sort_unstable();
    prog.unresolved_indirect_jumps.dedup();
    prog
}

/// V8's embedded builtins as [start, end) (config `v8`).
fn v8_builtins(img: &Image, cfg: &Config) -> Vec<(u64, u64)> {
    let Some(v) = &cfg.v8 else { return Vec::new() };
    (0..v.builtins)
        .filter_map(|i| {
            let at = v.code + img.read_u32(v.table + 16 * i)? as u64;
            let len = img.read_u32(v.table + 16 * i + 4)? as u64;
            (len >= 4 && at % 4 == 0 && v.contains(at) && img.in_text(at)).then_some((at, at + len))
        })
        .collect()
}

/// The first instruction in [lo, hi) that no function starting there holds
/// (padding and traps apart).
fn v8_unreached(img: &Image, prog: &Program, lo: u64, hi: u64) -> Option<u64> {
    let held: Vec<&Function> = prog.functions.range(lo..hi).map(|(_, f)| f).collect();
    (lo..hi).step_by(4).find(|a| {
        let filler = img.read_u32(*a).is_none_or(|w| w == 0xD503_201F || w & 0xFFE0_001F == 0xD420_0000);
        !filler && !held.iter().any(|f| f.insns.contains_key(a))
    })
}

/// Lifts the function at `start`: its instructions, in-function labels and
/// jump tables (`tables` first, then detection), and the functions it calls
/// or tail-calls (returned).
/// `origin`: where the code `start` was split off from begins (block mode),
/// or `start`; a switch's table and bound are looked for from there.
/// `stops`: addresses no function runs on into (late modules' landing pads):
/// code falling through into one tail-calls it.
fn walk(
    img: &Image,
    strong: &BTreeSet<u64>,
    end_starts: &BTreeSet<u64>,
    padded: &BTreeSet<u64>,
    stops: &BTreeSet<u64>,
    tables: &BTreeMap<u64, Vec<u64>>,
    start: u64,
    origin: u64,
    skipped: bool,
    block: bool,
    cfg: &Config,
) -> (Function, Vec<u64>, Vec<u64>) {
    let mut func = Function {
        start,
        name: img.symbols.get(&start).cloned(),
        insns: Insns::default(),
        labels: BTreeSet::new(),
        jump_tables: BTreeMap::new(),
        skipped,
        empty: false,
        hle_try: false,
        resume: BTreeSet::new(),
        v8: false,
    };
    let (end_at_starts, inline_switch_bases, compact) = (cfg.end_at_starts, cfg.inline_switch_bases, cfg.compact_switches);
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
    // In a tree while they are found, a sorted vector once done (`Insns`).
    let mut insns: BTreeMap<u64, Insn> = BTreeMap::new();
    while let Some(a) = todo.pop() {
        if insns.contains_key(&a) || !img.in_text(a) {
            continue;
        }
        if a != start && (stops.contains(&a) || ends.contains(&a) || padded.contains(&a)) {
            new_funcs.push(a);
            continue;
        }
        let Some(word) = img.read_u32(a) else { continue };
        let l = lift(word, a);
        match &l.flow {
            Flow::Next | Flow::IndirectCall(_) => todo.push(a + 4),
            Flow::Call(t) => {
                new_funcs.push(*t);
                if end_at_starts && end_starts.contains(&(a + 4)) {
                    ends.insert(a + 4);
                }
                if cfg.end_at_prologues {
                    if let Some(p) = frame_push_after(img, a + 4) {
                        ends.insert(p);
                    }
                }
                if !cfg.noreturn.contains(t) {
                    todo.push(a + 4);
                }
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
                let found = tables.get(&a).cloned().or_else(|| {
                    if compact {
                        jumptable::detect_compact(img, origin, a)
                    } else {
                        jumptable::detect(img, origin, a)
                    }
                });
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
        // its NROs, 89 million instructions, ran out of 32 GB). See `Insn`.
        insns.insert(a, Insn { word: l.word, unsupported: l.unimpl.is_some(), flow: (&l.flow).into() });
    }
    func.insns = insns.into();
    // Code addresses materialised in code (adr, adrp+add) are callbacks:
    // bsearch/qsort comparators, thread entries, vtable-less dispatch.
    new_funcs.extend(code_pointers(img, &func, inline_switch_bases, cfg.vector_keeps_pages));
    (func, new_funcs, new_blocks)
}

/// Whether the code from `start` (its first 4096 instructions) branches
/// back to before it, other than tail-calling a known start (`starts`):
/// `start` is then a label inside a function (a loop head), not a function.
/// The look stops at the next padded start (the code after a call that
/// doesn't return is the next function's).
fn branches_back(img: &Image, starts: &BTreeSet<u64>, start: u64) -> bool {
    let mut seen = BTreeSet::new();
    let mut todo = vec![start];
    while let Some(a) = todo.pop() {
        if seen.len() > 4096 || !seen.insert(a) || !img.in_text(a) {
            continue;
        }
        if a != start && a % 16 == 0 && starts.contains(&a) && after_padded_call(img, a) {
            continue;
        }
        let Some(w) = img.read_u32(a) else { continue };
        match lift(w, a).flow {
            Flow::Next | Flow::Call(_) | Flow::IndirectCall(_) => todo.push(a + 4),
            Flow::Branch(t) if t < start => {
                if !starts.contains(&t) {
                    return true;
                }
            }
            Flow::Branch(t) => {
                if !starts.contains(&t) {
                    todo.push(t);
                }
            }
            Flow::CondBranch { target, .. } => {
                if target < start {
                    return true;
                }
                todo.push(target);
                todo.push(a + 4);
            }
            Flow::Return | Flow::IndirectJump(_) | Flow::Stop => {}
        }
    }
    false
}

/// Whether `a` follows a call (`bl` or `blr`) and up to three `nop`s.
fn after_padded_call(img: &Image, a: u64) -> bool {
    let mut b = a;
    for _ in 0..4 {
        let Some(p) = b.checked_sub(4).filter(|p| img.in_text(*p)) else { return false };
        let Some(w) = img.read_u32(p) else { return false };
        if w & 0xFC00_0000 == 0x9400_0000 || w & 0xFFFF_FC1F == 0xD63F_0000 {
            return true;
        }
        if w != 0xD503_201F {
            return false;
        }
        b = p;
    }
    false
}

/// setjmp's names (C library and SDK spellings).
const SETJMP: &[&str] = &["setjmp", "_setjmp", "__setjmp", "sigsetjmp", "__sigsetjmp"];

/// Marks the return address of every call to setjmp (by symbol, or through a
/// PLT stub whose slot holds it) as a place its function can be resumed: a
/// later longjmp restores the registers setjmp saved and returns there.
fn setjmp_resumes(img: &Image, cfg: &Config, prog: &mut Program) {
    let mut targets: BTreeSet<u64> = img.symbols.iter().filter(|(_, n)| SETJMP.contains(&n.as_str())).map(|(a, _)| *a).collect();
    // A program's own setjmp without a symbol (config `setjmp`).
    targets.extend(cfg.setjmp.iter().copied());
    if targets.is_empty() && cfg.setjmp_slots.is_empty() {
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
            .filter(|(a, l)| matches!(l.flow, Goes::Call(t) if targets.contains(&t)) || through_slot(&f.insns, **a, l.word, &cfg.setjmp_slots))
            .map(|(a, _)| a + 4)
            .filter(|r| f.insns.contains_key(r))
            .collect();
        for r in sites {
            f.labels.insert(r);
            f.resume.insert(r);
        }
    }
}

/// Whether the `blr xN` at `a` (word `w`) calls through a register loaded,
/// a few instructions before in the same function, from one of the `slots`
/// offsets (`ldr xN, [xM, #off]`, nothing writing xN in between).
fn through_slot(insns: &Insns, a: u64, w: u32, slots: &[u64]) -> bool {
    if slots.is_empty() || w & 0xFFFF_FC1F != 0xD63F_0000 {
        return false;
    }
    let rn = (w >> 5) & 31;
    for k in 1..=12u64 {
        let Some(i) = a.checked_sub(4 * k).and_then(|p| insns.get(&p)) else { return false };
        let v = i.word;
        // ldr xT, [xN, #imm] (64-bit, unsigned offset)
        if v & 0xFFC0_0000 == 0xF940_0000 && v & 31 == rn {
            return slots.contains(&(((v >> 10) & 0xFFF) as u64 * 8));
        }
        // Anything else writing xN (most data-processing and load forms
        // put Rd/Rt in bits 0-4): give up.
        let store = v & 0x3B40_0000 == 0x3900_0000 || v & 0x3A40_0000 == 0x2800_0000;
        if v & 31 == rn && !store && v & 0x1C00_0000 != 0x1400_0000 {
            return false;
        }
        if !matches!(i.flow, Goes::Next) {
            return false;
        }
    }
    false
}

/// Whether the `adr` at `a` sets up a switch: within a few instructions, and
/// before any other branch, an offset is added to it and jumped to. (A
/// callback's address can come before a jump through another register: a tail
/// call through a vtable.)
fn switch_base(img: &Image, a: u64) -> bool {
    let Some(base) = img.read_u32(a).map(|w| w & 31) else { return false };
    let mut sum = None;
    for k in 1..=8u64 {
        let Some(w) = img.read_u32(a + 4 * k) else { return false };
        if w & 0xFFFF_FC1F == 0xD61F_0000 {
            return sum == Some((w >> 5) & 31);
        }
        // add xD, xN, xM (shifted or extended)
        if w & 0xFF00_0000 == 0x8B00_0000 && ((w >> 5) & 31 == base || (w >> 16) & 31 == base) {
            sum = Some(w & 31);
            continue;
        }
        // b, bl, b.cond, cbz/cbnz, tbz/tbnz, blr, ret.
        if w & 0x7C00_0000 == 0x1400_0000 || w & 0xFF00_0000 == 0x5400_0000 || w & 0x7C00_0000 == 0x3400_0000 || w & 0xFE00_0000 == 0xD600_0000 {
            return false;
        }
    }
    false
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
fn code_pointers(img: &Image, f: &Function, inline_switch_bases: bool, vector_keeps_pages: bool) -> Vec<u64> {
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
            if !(inline_switch_bases && switch_base(img, pc)) {
                consider(pc.wrapping_add(imm21() as u64), &mut out);
            }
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
        if rd != 31 && !(vector_keeps_pages && writes_vector_register(w)) {
            pages[rd] = None;
        }
    }
    out
}

/// Whether `w` is a SIMD/FP instruction (a data-processing one, or a load
/// with V set) whose bits 0-4 name a vector register, not a general one:
/// it leaves the general register of that number as it was. The transfers
/// to general registers (fmov/fcvt* to wN/xN, umov/smov) don't count.
fn writes_vector_register(w: u32) -> bool {
    if w & (3 << 26) != 3 << 26 {
        return false;
    }
    // Conversions between floating point and integer (fmov, fcvtzs, scvtf...).
    if w & 0x5F20_FC00 == 0x1E20_0000 {
        return false;
    }
    // umov / smov (Advanced SIMD copy, imm4 0101 or 0111).
    if w & 0x9FE0_8400 == 0x0E00_0400 && matches!((w >> 11) & 0xF, 0b0101 | 0b0111) {
        return false;
    }
    true
}

/// Trial traversal from `start`: true when every reachable instruction (up to a
/// bound) is supported and the code does not run off the end of .text.
/// Addresses in text formed by `adr xD, label`, by `adrp xD, page` followed
/// (within four instructions) by `add xD', xD, #off`, or by rtld's
/// `bl`-over-a-word sequence.
fn computed_code_addresses(img: &Image, inline_switch_bases: bool) -> BTreeSet<u64> {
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
                if t.is_multiple_of(4) && img.in_text(t) && !(inline_switch_bases && switch_base(img, a)) {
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

    /// `pointer_scan_relocated`: only data slots a relocation wrote seed
    /// functions; another value that happens to fall in the code doesn't.
    #[test]
    fn pointer_scan_relocated_reads_only_relocated_slots() {
        const RET: u32 = 0xd65f_03c0;
        const BRK: u32 = 0xd420_0000;
        // Three functions 16 bytes apart: `ret` and padding.
        let mut words = Vec::new();
        for _ in 0..3 {
            words.extend([RET, BRK, BRK, BRK]);
        }
        let mut img = image_at(0x1000, &words);
        img.mem[0x1000..0x1008].copy_from_slice(&0x1010u64.to_le_bytes());
        img.mem[0x1008..0x1010].copy_from_slice(&0x1020u64.to_le_bytes());
        img.data = (0x2000, 0x2010);
        img.modules[0].data = (0x2000, 0x2010);
        img.reloc_slots = vec![0x2000];
        let all = analyze(&img, &Config::default());
        assert!(all.functions.contains_key(&0x1010) && all.functions.contains_key(&0x1020));
        let relocated = analyze(&img, &Config::parse("pointer_scan_relocated = true\n").unwrap());
        assert!(relocated.functions.contains_key(&0x1010));
        assert!(!relocated.functions.contains_key(&0x1020));
    }

    /// `vector_keeps_pages`: `adrp x7` survives `ldr q7` (a vector register)
    /// on the way to the `add` that completes the callback's address.
    #[test]
    fn vector_keeps_pages_finds_callback_past_simd_load() {
        let words = [
            0x9000_0007u32, // adrp x7, (this page)
            0x3dc0_0107,    // ldr q7, [x8] (four times: past the global scan's window)
            0x3dc0_0107,
            0x3dc0_0107,
            0x3dc0_0107,
            0x9100_80e7, // add x7, x7, #0x20
            0xf900_0007, // str x7, [x0]
            0xd65f_03c0, // ret
            0xd65f_03c0, // 0x1020: the callback
            0xd420_0000,
        ];
        let img = image_at(0x1000, &words);
        let before = analyze(&img, &Config::default());
        assert!(!before.functions.contains_key(&0x1020));
        let after = analyze(&img, &Config::parse("vector_keeps_pages = true\n").unwrap());
        assert!(after.functions.contains_key(&0x1020));
    }

    #[test]
    fn v8_builtins_tail_call_and_catch() {
        // Two builtins: `bl second; brk; mov x0, x0 (a handler only a throw
        // reaches); b second` and `mov x17, x2; br x17`; then their table.
        let words = [
            0x9400_0004u32,
            0xd420_0000,
            0xaa00_03e0,
            0x1400_0001,
            0xaa02_03f1,
            0xd61f_0220,
            0x0,
            0x10,
            0,
            0,
            0x10,
            0x8,
            0,
            0,
        ];
        let mut img = image_at(0x1000, &words);
        img.text.1 = 0x1018;
        img.modules[0].text.1 = 0x1018;
        let cfg = Config::parse("pointer_scan = false\n[v8]\ncode = 0x1000\ncode_size = 0x18\ntable = 0x1018\nbuiltins = 2\n").unwrap();
        let prog = analyze(&img, &cfg);
        assert_eq!(prog.functions.keys().copied().collect::<Vec<_>>(), [0x1000, 0x1008, 0x1010]);
        assert!(prog.functions.values().all(|f| f.v8));
        let files = crate::emit::generate(&prog, &img, 20_000);
        let c = files.iter().find(|f| f.path.starts_with("swrc_funcs_")).unwrap();
        let c = String::from_utf8(c.contents.clone()).unwrap();
        assert!(c.contains("swrc_f_1010(c, m); SWRC_V8_AFTER_CALL(0x1004ull);"), "{c}");
        assert!(c.contains("SWRC_V8_TAIL(swrc_f_1010);"), "{c}");
        assert!(c.contains("SWRC_V8_JUMP(t);"), "{c}");
    }

    #[test]
    fn scan_skips_relocs_leaves_out_the_relocation_tables() {
        // Two functions (mov x0, x1; ret), a pointer to the second in rodata,
        // inside a relocation table (an r_offset that reads as code).
        let mut img = image_at(0x1000, &[0xaa01_03e0, 0xd65f_03c0, 0xaa01_03e0, 0xd65f_03c0]);
        img.mem[0x1000..0x1008].copy_from_slice(&0x1008u64.to_le_bytes());
        img.rodata = (0x2000, 0x2010);
        img.modules[0].rodata = img.rodata;
        img.reloc_tables = vec![(0x2000, 0x2008)];
        let prog = analyze(&img, &Config::parse("").unwrap());
        assert!(prog.functions.contains_key(&0x1008));
        let prog = analyze(&img, &Config::parse("scan_skips_relocs = true\n").unwrap());
        assert!(!prog.functions.contains_key(&0x1008));
        assert!(prog.functions.contains_key(&0x1000));
    }

    #[test]
    fn ends_at_a_padded_start() {
        // bl throw; nop x3; then a function known only as a seed (here a
        // landing pad): mov x0, x1; ret. The throw helper at 0x1040: brk.
        let mut words = vec![0x9400_0010u32, 0xd503_201f, 0xd503_201f, 0xd503_201f, 0xaa01_03e0, 0xd65f_03c0];
        words.resize(16, 0);
        words.push(0xd420_0000);
        let mut img = image_at(0x1000, &words);
        img.landing_pads = vec![0x1010];
        let off = Config::parse("pointer_scan = false\n").unwrap();
        let prog = analyze(&img, &off);
        assert!(prog.functions[&0x1000].insns.contains_key(&0x1014));
        let on = Config::parse("pointer_scan = false\nend_at_padded_starts = true\n").unwrap();
        let prog = analyze(&img, &on);
        let f = &prog.functions[&0x1000];
        assert!(f.insns.contains_key(&0x100c) && !f.insns.contains_key(&0x1010));
        assert!(prog.functions.contains_key(&0x1010));
        // The code after the call tail-calls the next function.
        let files = crate::emit::generate(&prog, &img, 20_000);
        let c: String = files.iter().filter(|f| f.path.starts_with("swrc_funcs_")).map(|f| String::from_utf8_lossy(&f.contents).into_owned()).collect();
        assert!(c.contains("swrc_f_1010(c, m)"), "{c}");
    }

    /// Incremental builds need a stable split: a code patch that changes a
    /// few functions changes only the files those functions are in, never
    /// moves others to another file. 64 functions, 4 to a file.
    #[test]
    fn a_small_patch_changes_only_its_files() {
        const RET: u32 = 0xd65f_03c0;
        let mov = |i: u32| 0xd280_0000 | (i << 5);
        // Every function: mov x0, #i; ret; then 62 words of padding (brk).
        let mut words = Vec::new();
        for i in 0..64u32 {
            words.push(mov(i));
            words.push(RET);
            words.extend(std::iter::repeat_n(0xd420_0000, 62));
        }
        let starts: Vec<String> = (0..64).map(|i| format!("0x{:x}", 0x1000 + 0x100 * i)).collect();
        let cfg = Config::parse(&format!("pointer_scan = false\nfunctions = [{}]\n", starts.join(", "))).unwrap();
        let files = |words: &[u32]| -> std::collections::BTreeMap<String, Vec<u8>> {
            let img = image_at(0x1000, words);
            let prog = analyze(&img, &cfg);
            crate::emit::generate(&prog, &img, 256).into_iter().filter(|f| f.path.ends_with(".c")).map(|f| (f.path, f.contents)).collect()
        };
        let before = files(&words);
        assert_eq!(before.keys().filter(|p| p.starts_with("swrc_funcs_")).count(), 16, "{:?}", before.keys());
        let changed = |after: &std::collections::BTreeMap<String, Vec<u8>>| -> Vec<String> {
            assert_eq!(after.keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>(), "the same files");
            after.iter().filter(|(p, c)| before[*p] != **c).map(|(p, _)| p.clone()).collect()
        };
        // A value changed (a 60 fps patch's frame rate).
        let mut p = words.clone();
        p[37 * 64] = mov(99);
        assert_eq!(changed(&files(&p)), ["swrc_funcs_9.c"]);
        // A call added (bl to function 50) and a function that now runs on
        // into the next one's code (ret patched to nop): still only theirs.
        let mut p = words.clone();
        p[10 * 64] = 0x9400_0000 | ((50 - 10) * 64);
        p[20 * 64 + 1] = 0xd503_201f;
        assert_eq!(changed(&files(&p)), ["swrc_funcs_2.c", "swrc_funcs_5.c"]);
    }

    /// Only a module named in light_modules is marked for lighter compiling.
    #[test]
    fn light_modules_are_marked() {
        let img = image_at(0x1000, &[0xd65f_03c0]);
        let name = img.modules[0].name.clone();
        let marks = |light: &[String]| {
            let prog = analyze(&img, &Config::parse("pointer_scan = false\n").unwrap());
            let (files, _) = crate::emit::generate_streamed(&prog, &img, 20_000, &mut |_, _, _| {}, None, light).unwrap();
            let marked = |p: &str| files.iter().filter(|f| f.path.starts_with(p)).all(|f| f.contents.starts_with(crate::compile::LIGHT_MARK.as_bytes()));
            (marked("swrc_funcs_"), marked("swrc_table"))
        };
        assert_eq!(marks(&[name]), (true, false));
        assert_eq!(marks(&["another".into()]), (false, false));
        assert_eq!(marks(&[]), (false, false));
    }

    /// A module the program doesn't use (`unused_modules`): its replaced
    /// functions stay, the ones the loader calls return at once, and nothing
    /// else of it is translated. Without the setting nothing changes.
    #[test]
    fn unused_modules_keep_only_replaced_and_start_up_functions() {
        let ret = 0xd65f_03c0u32;
        let mut img = image_at(0x1000, &[ret; 8]);
        let mut driver = img.modules[0].clone();
        (img.modules[0].size, img.modules[0].text) = (0x10, (0x1000, 0x1010));
        (driver.name, driver.base, driver.size, driver.text) = ("driver".into(), 0x1010, 0x10, (0x1010, 0x1020));
        img.modules.push(driver);
        img.symbols = [(0x1004, "game"), (0x1010, "vkFoo"), (0x1018, "inside")].into_iter().map(|(a, n)| (a, n.to_string())).collect();
        img.init_entries = vec![0x1014];
        let starts = |cfg: &str| analyze(&img, &Config::parse(cfg).unwrap()).functions.keys().copied().collect::<Vec<_>>();
        assert_eq!(starts("pointer_scan = false\nhle = [\"vkFoo\"]\n"), [0x1000, 0x1004, 0x1010, 0x1018]);
        let cfg = Config::parse("pointer_scan = false\nhle = [\"vkFoo\"]\nunused_modules = [\"driver\"]\n").unwrap();
        let prog = analyze(&img, &cfg);
        assert_eq!(prog.functions.keys().copied().collect::<Vec<_>>(), [0x1000, 0x1004, 0x1010, 0x1014]);
        let f = |a: u64| &prog.functions[&a];
        assert!(f(0x1010).skipped && !f(0x1010).empty, "the replaced function calls the runtime");
        assert!(f(0x1014).empty, "the start-up function returns at once");
        assert!(!f(0x1004).skipped && !f(0x1004).empty);
        let (files, _) = crate::emit::generate_streamed(&prog, &img, 20_000, &mut |_, _, _| {}, None, &[]).unwrap();
        let c: String = files.iter().filter(|f| f.path.starts_with("swrc_funcs_")).map(|f| String::from_utf8_lossy(&f.contents).into_owned()).collect();
        assert!(c.contains("swrc_stub(c, m, 0x1010ull)"));
        assert!(!c.contains("swrc_stub(c, m, 0x1014ull)") && c.contains("void swrc_f_1014(SwrcCpu *SWRC_RESTRICT c, uint8_t *SWRC_RESTRICT m) {"));
        assert!(!c.contains("swrc_f_1018"));
    }

    #[test]
    fn padded_start_doesnt_depend_on_the_path() {
        // cbz x0, 1008; b 1010; bl throw; nop; 1010: a seed (mov x0, x1; ret).
        // The walk reaches 0x1010 through the `b` first.
        let mut words = vec![0xb400_0040u32, 0x1400_0003, 0x9400_000e, 0xd503_201f, 0xaa01_03e0, 0xd65f_03c0];
        words.resize(16, 0);
        words.push(0xd420_0000);
        let mut img = image_at(0x1000, &words);
        img.landing_pads = vec![0x1010];
        let on = Config::parse("pointer_scan = false\nend_at_padded_starts = true\n").unwrap();
        let prog = analyze(&img, &on);
        assert!(!prog.functions[&0x1000].insns.contains_key(&0x1010));
        assert!(prog.functions.contains_key(&0x1010));
    }

    #[test]
    fn padded_label_inside_a_loop_stays() {
        // 1000: bl 1040 (returns); nop x3; 1010: subs x0, x0, #1; b.ne 1000; ret.
        // 0x1010 is a seed (a landing pad here) but branches back: a label.
        let mut words = vec![0x9400_0010u32, 0xd503_201f, 0xd503_201f, 0xd503_201f, 0xf100_0400, 0x54ff_ff61, 0xd65f_03c0];
        words.resize(16, 0);
        words.push(0xd65f_03c0);
        let mut img = image_at(0x1000, &words);
        img.landing_pads = vec![0x1010];
        let on = Config::parse("pointer_scan = false\nend_at_padded_starts = true\n").unwrap();
        let prog = analyze(&img, &on);
        assert!(prog.functions[&0x1000].insns.contains_key(&0x1014));
    }

    #[test]
    fn tells_a_switch_base_from_a_callback() {
        // adr x9, 1f; ldrb w10, [x8, x1]; add x9, x9, x10, lsl #2; br x9
        let img = image_at(0x1000, &[0x1000_0089, 0x3861_690a, 0x8b0a_0929, 0xd61f_0120, 0xd65f_03c0]);
        assert!(switch_base(&img, 0x1000));
        // Civilization VII: adr x4, callback; mov w3, #132; ldr x7, [x8, #72]; br x7
        let img = image_at(0x1000, &[0x1000_0084, 0x5280_1083, 0xf940_2507, 0xd61f_00e0, 0xd65f_03c0]);
        assert!(!switch_base(&img, 0x1000));
    }

    #[test]
    fn noreturn_calls_and_frame_pushes_end_functions() {
        // Two Unity methods, each `stp x29, x30, [sp, #-16]!; bl throw; nop;
        // nop`, then the throw helper (brk) at 0x1020.
        let words = [
            0xa9bf_7bfdu32,
            0x9400_0007,
            0xd503_201f,
            0xd503_201f,
            0xa9bf_7bfd,
            0x9400_0003,
            0xd503_201f,
            0xd503_201f,
            0xd420_0000,
        ];
        let img = image_at(0x1000, &words);
        let first = |cfg: &str| {
            let prog = analyze(&img, &Config::parse(cfg).unwrap());
            (prog.functions[&0x1000].insns.keys().copied().collect::<Vec<_>>(), prog.functions.contains_key(&0x1010))
        };
        // As before: the first method runs on into the second.
        let (insns, _) = first("pointer_scan = false\n");
        assert!(insns.contains(&0x1010));
        let (insns, second) = first("pointer_scan = false\nnoreturn = [0x1020]\n");
        assert_eq!(insns, [0x1000, 0x1004]);
        assert!(!second, "nothing else names the second method");
        let (insns, second) = first("pointer_scan = false\nend_at_prologues = true\n");
        assert_eq!(insns, [0x1000, 0x1004, 0x1008, 0x100c]);
        assert!(second);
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
