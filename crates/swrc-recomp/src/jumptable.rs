//! Recovers `switch` jump tables from the usual GCC/Clang AArch64 sequence:
//!
//! ```text
//!   cmp   wI, #N            ; bound (N+1 entries)
//!   b.hi  default
//!   ldrh  wE, [xT, wI, uxtw #1]   ; xT = table, set earlier by adrp/add
//!   adr   xB, base
//!   add   xD, xB, wE, sxth #2
//!   br    xD
//! ```

use crate::image::Image;

const MAX_ENTRIES: u64 = 4096;

fn bits(w: u32, lo: u32, len: u32) -> u32 {
    (w >> lo) & ((1 << len) - 1)
}
fn sext(v: u64, n: u32) -> i64 {
    ((v << (64 - n)) as i64) >> (64 - n)
}

fn adr_target(w: u32, pc: u64) -> Option<(u32, u64)> {
    if w & 0x9F00_0000 != 0x1000_0000 {
        return None;
    }
    let imm = sext(((bits(w, 5, 19) << 2) | bits(w, 29, 2)) as u64, 21);
    Some((bits(w, 0, 5), pc.wrapping_add(imm as u64)))
}
fn adrp_target(w: u32, pc: u64) -> Option<(u32, u64)> {
    if w & 0x9F00_0000 != 0x9000_0000 {
        return None;
    }
    let imm = sext(((bits(w, 5, 19) << 2) | bits(w, 29, 2)) as u64, 21);
    Some((bits(w, 0, 5), (pc & !0xfff).wrapping_add((imm << 12) as u64)))
}

/// Finds the address held in `reg` by scanning back for adrp(+add) or adr.
fn find_address(img: &Image, lo: u64, mut pc: u64, reg: u32) -> Option<u64> {
    let mut want = reg;
    let mut offset = 0u64;
    let mut steps = 0;
    while pc >= lo + 4 && steps < 2048 {
        pc -= 4;
        steps += 1;
        let w = img.read_u32(pc)?;
        // mov xWANT, xS: follow the copy.
        if w & 0xFFE0_FFE0 == 0xAA00_03E0 && bits(w, 0, 5) == want {
            want = bits(w, 16, 5);
            continue;
        }
        // ldr xWANT, [sp, #imm]: follow the spill slot back to its store.
        if w & 0xFFC0_03E0 == 0xF940_03E0 && bits(w, 0, 5) == want {
            let slot = bits(w, 10, 12);
            want = spilled_from(img, lo, pc, slot)?;
            continue;
        }
        if w & 0xFF80_0000 == 0x9100_0000 && bits(w, 0, 5) == want && offset == 0 {
            offset = (bits(w, 10, 12) as u64) << (12 * bits(w, 22, 1));
            want = bits(w, 5, 5);
            if want == 31 {
                return None;
            }
            continue;
        }
        if let Some((rd, page)) = adrp_target(w, pc)
            && rd == want
        {
            return Some(page + offset);
        }
        if let Some((rd, a)) = adr_target(w, pc)
            && rd == want
        {
            return Some(a + offset);
        }
    }
    None
}

/// Set by the config's `follow_paths`.
static FOLLOW_PATHS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// (target, source) of every direct branch in a program, sorted.
type Branches = std::sync::Arc<Vec<(u64, u64)>>;
/// Those of the program being analyzed, filled when paths are followed. A
/// game's NROs are analyzed in the same process as its main program.
static BRANCHES: std::sync::Mutex<Option<((u64, usize, (u64, u64)), Branches)>> = std::sync::Mutex::new(None);

fn branches(img: &Image) -> Branches {
    let key = (img.base, img.mem.len(), img.text);
    let mut cached = BRANCHES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, v)) = &*cached
        && *k == key
    {
        return v.clone();
    }
    let mut v: Vec<(u64, u64)> = (0..img.mem.len() as u64 / 4)
        .map(|i| img.base + i * 4)
        .filter(|a| img.in_text(*a))
        .filter_map(|a| branch_target(img.read_u32(a)?, a).map(|(t, _)| (t, a)))
        .collect();
    v.sort_unstable();
    let v = Branches::new(v);
    *cached = Some((key, v.clone()));
    v
}

static LIVE_INDEX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A bounds check counts only on a register that still holds the index
/// where it is compared (see `Config::live_index`).
pub fn live_index(on: bool) {
    LIVE_INDEX.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// For each instruction up to `n` before the load at `load_pc`, the
/// registers holding the index there (walking back as `index_aliases` does:
/// copies and masks of it, a write ends a register's part). The source of a
/// copy holds the index below the copy too, until it is written (Final
/// Fantasy XV Pocket Edition's 0xb5de5e4: `mov w8, w22; cmp w22, #3; b.hi`).
fn live_index_regs(img: &Image, func_start: u64, load_pc: u64, index_reg: u32, n: u64) -> std::collections::HashMap<u64, Vec<u32>> {
    let mut at: std::collections::HashMap<u64, Vec<u32>> = std::collections::HashMap::new();
    // The nearest write of each register below the current instruction.
    let mut written: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    let mut live = vec![index_reg];
    for i in 1..=n {
        let p = load_pc.wrapping_sub(4 * i);
        if p < func_start || live.is_empty() {
            break;
        }
        let Some(w) = img.read_u32(p) else { break };
        let (rd, rn) = (bits(w, 0, 5), bits(w, 5, 5));
        let source = if w & 0x7FE0_FFE0 == 0x2A00_03E0 {
            live.contains(&rd).then_some(bits(w, 16, 5))
        } else if is_low_mask(w).is_some() {
            live.contains(&rd).then_some(rn)
        } else if w & 0xFFC0_03E0 == 0xF940_03E0 && live.contains(&rd) {
            spilled_from(img, func_start, p, bits(w, 10, 12))
        } else {
            None
        };
        if writes_rd(w) && rd != 31 {
            live.retain(|&r| r != rd);
        }
        if let Some(r) = source
            && r != 31
        {
            if !live.contains(&r) {
                live.push(r);
            }
            let until = written.get(&r).copied().unwrap_or(load_pc);
            let mut q = p + 4;
            while q < until {
                let l = at.entry(q).or_default();
                if !l.contains(&r) {
                    l.push(r);
                }
                q += 4;
            }
        }
        if writes_rd(w) && rd != 31 {
            written.insert(rd, p);
        }
        at.insert(p, live.clone());
    }
    at
}

/// Finds table addresses along the branches that lead to a switch (see
/// `Config::follow_paths`), where the scan up the listing disagrees.
pub fn follow_paths(on: bool) {
    FOLLOW_PATHS.store(on, std::sync::atomic::Ordering::Relaxed);
    *BRANCHES.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Where a direct branch goes (not `bl`), and whether it always does.
fn branch_target(w: u32, pc: u64) -> Option<(u64, bool)> {
    let to = |off: i64| pc.wrapping_add((off * 4) as u64);
    if w & 0xFC00_0000 == 0x1400_0000 {
        return Some((to(sext(bits(w, 0, 26) as u64, 26)), true));
    }
    if w & 0xFF00_0010 == 0x5400_0000 || w & 0x7E00_0000 == 0x3400_0000 {
        return Some((to(sext(bits(w, 5, 19) as u64, 19)), false));
    }
    (w & 0x7E00_0000 == 0x3600_0000).then(|| (to(sext(bits(w, 5, 14) as u64, 14)), false))
}

/// The address `reg` holds at `pc`, found by walking back along the code's
/// branches: the one every path that sets it agrees on. None if they don't,
/// or none is found (paths through a computed jump or a spill end there).
fn address_on_paths(img: &Image, lo: u64, pc: u64, reg: u32) -> Option<u64> {
    let branches = branches(img);
    let mut found: Option<u64> = None;
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = vec![(pc, reg, 0u64)];
    while let Some((at, want, offset)) = todo.pop() {
        if !seen.insert((at, want, offset)) || seen.len() > 20_000 {
            continue;
        }
        // What can run just before `at`: branches to it, and the
        // instruction above unless that one never goes on.
        let from = branches.partition_point(|b| b.0 < at);
        let mut before: Vec<u64> = branches[from..].iter().take_while(|b| b.0 == at).map(|b| b.1).filter(|a| *a >= lo).collect();
        if at >= lo + 4
            && let Some(w) = img.read_u32(at - 4)
            && !branch_target(w, at - 4).is_some_and(|(_, always)| always)
            && !matches!(w & 0xFFFF_FC1F, 0xD61F_0000 | 0xD65F_0000) // br, ret
        {
            before.push(at - 4);
        }
        for p in before {
            let Some(w) = img.read_u32(p) else { continue };
            let rd = bits(w, 0, 5);
            if rd == want && w & 0xFFE0_FFE0 == 0xAA00_03E0 {
                todo.push((p, bits(w, 16, 5), offset));
                continue;
            }
            if rd == want && w & 0xFF80_0000 == 0x9100_0000 {
                if offset == 0 && bits(w, 5, 5) != 31 {
                    todo.push((p, bits(w, 5, 5), (bits(w, 10, 12) as u64) << (12 * bits(w, 22, 1))));
                }
                continue;
            }
            if let Some((_, a)) = adrp_target(w, p).or_else(|| adr_target(w, p)).filter(|(r, _)| *r == want) {
                if found.is_some_and(|f| f != a + offset) {
                    return None;
                }
                found = Some(a + offset);
                continue;
            }
            // Set to something else, or lost in a call: not this path.
            let pair = w & 0x3A40_0000 == 0x2840_0000 && bits(w, 26, 1) == 0 && bits(w, 10, 5) == want;
            let exclusive = w & 0x3F40_0000 == 0x0840_0000 && rd == want;
            let call = (w & 0xFC00_0000 == 0x9400_0000 || w & 0xFFFF_FC1F == 0xD63F_0000) && want <= 18;
            if (writes_rd(w) && !writes_vector(w) && rd == want) || (w & 0x3A40_0000 == 0x2840_0000 && rd == want) || pair || exclusive || call {
                continue;
            }
            todo.push((p, want, offset));
        }
    }
    found
}

/// The address the first `adrp xR, page; add xR, xR, #off` after `pc` puts
/// in `reg` (within 16,384 instructions).
fn address_set_after(img: &Image, pc: u64, reg: u32) -> Option<u64> {
    for i in 1..=16384u64 {
        let p = pc + 4 * i;
        let w = img.read_u32(p)?;
        if let Some((rd, page)) = adrp_target(w, p)
            && rd == reg
        {
            let n = img.read_u32(p + 4)?;
            if n & 0xFFC0_0000 == 0x9100_0000 && bits(n, 0, 5) == reg && bits(n, 5, 5) == reg {
                return Some(page + bits(n, 10, 12) as u64);
            }
            return None;
        }
    }
    None
}

/// Finds the register stored to [sp, #slot*8] before `pc` (str or stp).
fn spilled_from(img: &Image, lo: u64, mut pc: u64, slot: u32) -> Option<u32> {
    let mut steps = 0;
    while pc >= lo + 4 && steps < 2048 {
        pc -= 4;
        steps += 1;
        let w = img.read_u32(pc)?;
        if w & 0xFFC0_03E0 == 0xF900_03E0 && bits(w, 10, 12) == slot {
            return Some(bits(w, 0, 5));
        }
        // stp x1, x2, [sp, #imm7*8] (signed offset form)
        if w & 0xFFC0_03E0 == 0xA900_03E0 {
            let imm = sext(bits(w, 15, 7) as u64, 7);
            if imm == slot as i64 {
                return Some(bits(w, 0, 5));
            }
            if imm + 1 == slot as i64 {
                return Some(bits(w, 10, 5));
            }
        }
    }
    None
}

/// Number of table entries from the bounds check on `index_reg`:
/// `cmp wI, #N` followed by `b.hi/b.hs default` (falling through to the load)
/// close before it, or `b.ls/b.lo` to the load's block anywhere earlier.
/// `and wD/xD, wN/xN, #(2^k - 1)`: Some(k). A low-bit mask has immr = 0 and
/// imms = k - 1, with N = 0 for 32-bit elements or N = 1 for 64-bit ones.
fn is_low_mask(w: u32) -> Option<u32> {
    if w & 0x7F80_0000 != 0x1200_0000 || bits(w, 16, 6) != 0 {
        return None;
    }
    let (sf, n, imms) = (bits(w, 31, 1), bits(w, 22, 1), bits(w, 10, 6));
    match (sf, n) {
        (_, 0) if imms < 31 => Some(imms + 1),
        (1, 1) if imms < 63 => Some(imms + 1),
        _ => None,
    }
}

/// How many entries a table has: exactly (from a compare), or at most (from a
/// mask such as `and w8, w8, #7`, where the table may be shorter).
enum Bound {
    Exact(u64),
    AtMost(u64),
    /// No check found (a state or opcode trusted to be in range, a
    /// dispatcher whose check is in another block): entries are read while
    /// they point into this function.
    Guess(u64),
}

/// Loads, stores, register moves, wide immediates (`movz`/`movn`/`movk`),
/// `adr`/`adrp`, logical immediates and add/sub without flags, and test-and-branch (`tbz`/`tbnz`/`cbz`/`cbnz`):
/// instructions that leave the flags alone and may be scheduled between a
/// compare and its branch (Animal Crossing 0x9c44864: `cmp w8, #6; tbz w0,
/// #0, other; b.hi default`, the other path reusing the flags; 0x84dcf7c:
/// `cmp w8, #0x1e; mov x24, #0x2100000000; b.hi`).
fn keeps_flags(w: u32) -> bool {
    let loadstore = w & 0x0A00_0000 == 0x0800_0000;
    let mov = w & 0x7FE0_FFE0 == 0x2A00_03E0;
    // Move wide (immediate): opc 00 (movn), 10 (movz), 11 (movk).
    let mov_wide = w & 0x1F80_0000 == 0x1280_0000 && w & 0x6000_0000 != 0x2000_0000;
    let adr = w & 0x1F00_0000 == 0x1000_0000;
    // Logical immediate other than ands (`mov w20, #1` is orr w20, wzr, #1).
    let logic_imm = w & 0x1F80_0000 == 0x1200_0000 && w & 0x6000_0000 != 0x6000_0000;
    // add/sub (immediate or shifted register) without S.
    let add_sub = (w & 0x1F00_0000 == 0x1100_0000 || w & 0x1F20_0000 == 0x0B00_0000) && w & 0x2000_0000 == 0;
    let test_branch = w & 0x7E00_0000 == 0x3600_0000 || w & 0x7E00_0000 == 0x3400_0000;
    // Shifts by register, divides (2-source) and multiplies (3-source):
    // `cmp w2, #0x15; ldr w9, [x9, x10]; lsr w9, w9, w2; ...; b.hi` in
    // Animal Crossing 3.0.3's 0xb8de0c4.
    let two_source = w & 0x5FE0_0000 == 0x1AC0_0000;
    let three_source = w & 0x1F00_0000 == 0x1B00_0000;
    loadstore || mov || mov_wide || adr || logic_imm || add_sub || test_branch || two_source || three_source || fp_simd_keeps_flags(w)
}

/// Scalar floating-point and SIMD data processing other than the float
/// compares (`fcmp`/`fcmpe`, `fccmp`/`fccmpe`), which alone set NZCV:
/// Animal Crossing 3.0.3's 0xa36333c checks its 4-way index with `cmp w8,
/// #3; scvtf s2, s2; fmul s2, s2, s10; b.hi` and was left unresolved (its
/// function starts 1.3 MB before it, too far for entries read without a
/// bound), which would stop the game the first time it switched there.
fn fp_simd_keeps_flags(w: u32) -> bool {
    if w & 0x0E00_0000 != 0x0E00_0000 {
        return false;
    }
    let fcmp = w & 0xFF20_FC07 == 0x1E20_2000;
    let fccmp = w & 0xFF20_0C00 == 0x1E20_0400;
    !(fcmp || fccmp)
}

/// Registers holding the table index shortly before the load: copies
/// (`mov`, either way: a sibling copy of the same source counts, as in
/// Animal Crossing's 0xbbabd60: `mov w22, w1; ...; mov w9, w1; ...;
/// cmp w22, #0x25; b.hi; ...` with w9 the index), wide masks (`and w11,
/// w10, #0x7fffffff`, either direction) and stack spills (`ldr x10, [sp,
/// #72]` of a register stored there).
fn index_aliases(img: &Image, func_start: u64, load_pc: u64, index_reg: u32) -> Vec<u32> {
    // `live` holds the registers whose value at this point (walking back)
    // still is the index; a register written here held something else before
    // (Animal Crossing 3.0.3's 0xb8de100: `and w0, w9, #1` on an older w9,
    // then `mov w9, w2` for the index, `cmp w2, #0x15` above both).
    let mut regs = vec![index_reg];
    let mut live = vec![index_reg];
    for i in 1..=32u64 {
        let p = load_pc.wrapping_sub(4 * i);
        if p < func_start {
            break;
        }
        let Some(w) = img.read_u32(p) else { break };
        let (rd, rn) = (bits(w, 0, 5), bits(w, 5, 5));
        // (alias, whether the alias is the source this value came from)
        let found = if w & 0x7FE0_FFE0 == 0x2A00_03E0 {
            let rm = bits(w, 16, 5);
            if live.contains(&rd) {
                Some((rm, true))
            } else {
                live.contains(&rm).then_some((rd, false))
            }
        } else if is_low_mask(w).is_some() {
            // and xD, xS, #low-bit mask: the same index (masked copies are
            // checked as often as the original).
            if live.contains(&rd) {
                Some((rn, true))
            } else {
                live.contains(&rn).then_some((rd, false))
            }
        } else if w & 0xFFC0_03E0 == 0xF940_03E0 && live.contains(&rd) {
            spilled_from(img, func_start, p, bits(w, 10, 12)).map(|r| (r, true))
        } else {
            None
        };
        if writes_rd(w) && rd != 31 {
            live.retain(|&r| r != rd);
        }
        if let Some((r, source)) = found
            && r != 31
        {
            if !regs.contains(&r) {
                regs.push(r);
            }
            if source && !live.contains(&r) {
                live.push(r);
            }
        }
    }
    regs
}

/// Whether the instruction writes its Rd/Rt field (bits 0..5): data
/// processing (immediate or register) and loads.
fn writes_rd(w: u32) -> bool {
    let dp_imm = (w >> 26) & 7 == 0b100;
    // ccmp/ccmn keep nzcv where Rd would be.
    let dp_reg = (w >> 25) & 7 == 0b101 && w & 0x1FE0_0000 != 0x1A40_0000;
    let load = (w >> 27) & 7 == 0b111 && (w >> 26) & 1 == 0 && (w >> 22) & 3 != 0;
    dp_imm || dp_reg || load
}

fn bound(img: &Image, func_start: u64, load_pc: u64, index_reg: u32) -> Option<Bound> {
    exact_bound(img, func_start, load_pc, index_reg)
        .map(Bound::Exact)
        .or_else(|| mask_bound(img, func_start, load_pc, index_reg))
        .or_else(|| nearby_bound(img, func_start, load_pc))
        // Byte offsets always land near the base, so they can't show where
        // a table ends: a byte table without a check is read whole.
        .or(Some(Bound::Guess(256)))
}

/// `cmp wX, #N` + `b.hi/b.hs` just before the table setup, on any register:
/// the index was copied out of wX in an earlier block (Shield's 0x936aeb4:
/// `mov w8, w1` before a first dispatch, `cmp w1, #8` before the second).
/// Only an upper bound: entries stop at the first one that is not code.
fn nearby_bound(img: &Image, func_start: u64, load_pc: u64) -> Option<Bound> {
    for i in 1..=6u64 {
        let p = load_pc.wrapping_sub(4 * i);
        if p < func_start {
            break;
        }
        let w = img.read_u32(p)?;
        if w & 0x7F80_001F != 0x7100_001F {
            continue;
        }
        let n = (bits(w, 10, 12) as u64) << (12 * bits(w, 22, 1));
        let b = img.read_u32(p + 4)?;
        if b & 0xFF00_0010 == 0x5400_0000 {
            match bits(b, 0, 4) {
                8 => return Some(Bound::AtMost(n + 1)),
                2 => return Some(Bound::AtMost(n)),
                _ => {}
            }
        }
        return None;
    }
    None
}

/// `and wI, wX, #(2^k - 1)` shortly before the load bounds the index to 2^k values.
fn mask_bound(img: &Image, func_start: u64, load_pc: u64, index_reg: u32) -> Option<Bound> {
    let regs = index_aliases(img, func_start, load_pc, index_reg);
    for i in 1..=12u64 {
        let p = load_pc.wrapping_sub(4 * i);
        if p < func_start {
            break;
        }
        let w = img.read_u32(p)?;
        // AND (immediate) with a low-bit mask bounds the index.
        if let Some(ones) = is_low_mask(w)
            && regs.contains(&bits(w, 0, 5))
            && ones < 12
        {
            return Some(Bound::AtMost(1 << ones));
        }
        // A bit field (`ubfx w9, w23, #1, #2`, `lsr w9, w8, #29`: UBFM with
        // imms >= immr) holds imms - immr + 1 bits (Animal Crossing 3.0.3's
        // 0x8083374, the inflate state machine).
        if w & 0x7F80_0000 == 0x5300_0000 && regs.contains(&bits(w, 0, 5)) {
            let (immr, imms) = (bits(w, 16, 6), bits(w, 10, 6));
            if imms >= immr && imms - immr + 1 < 12 {
                return Some(Bound::AtMost(1 << (imms - immr + 1)));
            }
        }
    }
    None
}

fn exact_bound(img: &Image, func_start: u64, load_pc: u64, index_reg: u32) -> Option<u64> {
    // The check may be on a copy of the index (`mov w8, w21`, spills, masks).
    let regs = index_aliases(img, func_start, load_pc, index_reg);
    let live = LIVE_INDEX
        .load(std::sync::atomic::Ordering::Relaxed)
        .then(|| live_index_regs(img, func_start, load_pc, index_reg, 1024));
    let index_at = |p: u64, r: u32| match &live {
        Some(m) => m.get(&p).is_some_and(|l| l.contains(&r)),
        None => regs.contains(&r),
    };
    let cmp_at = |p: u64| -> Option<(u64, u32, u64)> {
        let w = img.read_u32(p)?;
        // cmp wI, #N; or ccmp wI, #N, #nzcv, cond after another compare
        // (Animal Crossing's 0x8d7bbb8: `cmp w8, w25; ccmp w27, #4, #2, ne;
        // b.hi`): when its condition fails the flags become nzcv instead, and
        // that only bounds the index if nzcv also takes b.hi/b.hs (checked
        // below against the branch).
        let (n, forced) = if w & 0x7F80_001F == 0x7100_001F && index_at(p, bits(w, 5, 5)) {
            ((bits(w, 10, 12) as u64) << (12 * bits(w, 22, 1)), None)
        } else if w & 0x7FE0_0C10 == 0x7A40_0800 && index_at(p, bits(w, 5, 5)) {
            (bits(w, 16, 5) as u64, Some(bits(w, 0, 4)))
        } else {
            return None;
        };
        // The conditional branch may follow many loads/stores later (the
        // compiler schedules a struct's initialisation in between).
        let mut q = p + 4;
        for _ in 0..24 {
            let b = img.read_u32(q)?;
            if b & 0xFF00_0010 == 0x5400_0000 {
                let target = q.wrapping_add((sext(bits(b, 5, 19) as u64, 19) * 4) as u64);
                let cond = bits(b, 0, 4);
                // ccmp's fixed flags (N Z C V = bits 3..0) must take the
                // branch to the default: hi needs C and not Z, hs needs C.
                if let Some(f) = forced {
                    let (z, c) = (f & 0b0100 != 0, f & 0b0010 != 0);
                    let taken = match cond {
                        8 => c && !z,
                        2 => c,
                        _ => false,
                    };
                    if !taken {
                        return None;
                    }
                }
                return Some((n, cond, target));
            }
            if !keeps_flags(b) {
                return None;
            }
            q += 4;
        }
        None
    };
    let entries = |n: u64, cond: u32| if cond == 2 || cond == 3 { n } else { n + 1 };
    // The compiler may hoist the check well above the load (35 instructions
    // in one of Shield's float-heavy switches).
    for i in 1..=64u64 {
        let p = load_pc.wrapping_sub(4 * i);
        if p < func_start {
            break;
        }
        // b.hi (8) / b.hs (2) to the default case, falling through towards the load.
        if let Some((n, cond, _)) = cmp_at(p)
            && (cond == 8 || cond == 2)
        {
            return Some(entries(n, cond));
        }
    }
    let mut p = load_pc;
    for _ in 0..1024 {
        if p < func_start + 4 {
            break;
        }
        p -= 4;
        // b.ls (9) / b.lo (3) to the table load or the start of its block.
        if let Some((n, cond, target)) = cmp_at(p)
            && (cond == 9 || cond == 3)
            && target <= load_pc
            && load_pc - target <= 32
        {
            return Some(entries(n, cond));
        }
    }
    None
}

/// Whether the unresolved `br` at `br_pc` still looks like a switch: its
/// register comes from an add fed by a scaled, narrow table load. A tail
/// call or a virtual call doesn't; a switch `detect` missed does, and the
/// game stops the first time it takes it (the report lists these so a
/// missed pattern is seen when a game is prepared, not when it is played).
pub fn looks_like_table(img: &Image, br_pc: u64) -> bool {
    let Some(br) = img.read_u32(br_pc) else { return false };
    if br & 0xFFFF_FC1F != 0xD61F_0000 {
        return false;
    }
    let reg = bits(br, 5, 5);
    for i in 1..=32u64 {
        let Some(w) = img.read_u32(br_pc.wrapping_sub(4 * i)) else { return false };
        if bits(w, 0, 5) != reg {
            continue;
        }
        if w & 0xFF00_0000 != 0x8B00_0000 {
            return false;
        }
        return (i + 1..i + 24).any(|j| {
            img.read_u32(br_pc.wrapping_sub(4 * j))
                .is_some_and(|y| y & 0x3B20_0C00 == 0x3820_0800 && y & (1 << 26) == 0 && bits(y, 22, 2) != 0 && bits(y, 30, 2) != 3)
        });
    }
    false
}

/// Whether `w` writes a SIMD/FP register (not a general one) with its Rd/Rt
/// field: FP and Advanced SIMD data processing, or a load/store with V set.
/// Moves from a vector to a general register (fmov, umov, fcvtzs and the
/// like) are data processing too but write an X register: those still count.
fn writes_vector(w: u32) -> bool {
    let to_general = (w & 0x5F20_FC00 == 0x1E20_0000 && matches!(bits(w, 16, 5), 0b00000 | 0b00001 | 0b00100 | 0b00101 | 0b00110 | 0b01000 | 0b01001 | 0b01110 | 0b10000 | 0b10001 | 0b11000 | 0b11001 | 0b11110))
        || (w & 0xBFE0_FC00 == 0x0E00_3C00) // umov
        || (w & 0xBFE0_FC00 == 0x0E00_2C00); // smov
    let dp = bits(w, 25, 3) == 0b111;
    let ldst_v = bits(w, 25, 1) == 0 && bits(w, 27, 1) == 1 && bits(w, 26, 1) == 1;
    (dp && !to_general) || ldst_v
}

/// Returns the in-function targets of the `br` at `br_pc`, if it is a recognised table jump.
pub fn detect(img: &Image, func_start: u64, br_pc: u64) -> Option<Vec<u64>> {
    let found = trace(img, func_start, br_pc);
    // The instruction after the br is reached only by a jump, normally from
    // this very table: when it is missing, the table may be the wrong one.
    if found.as_ref().is_some_and(|t| t.contains(&(br_pc + 4))) {
        return found;
    }
    let mut more = nearby_tables(img, func_start, br_pc, found.is_none());
    match found {
        // Both: an extra case label is harmless, a missing one stops the game.
        Some(mut t) => {
            more.retain(|a| !t.contains(a));
            t.extend(more);
            Some(t)
        }
        None => (!more.is_empty()).then_some(more),
    }
}

/// The targets of `ldrsw xE, [xT, xI, lsl #2]; add xE, xE, xT; br xE` when
/// following xT back doesn't lead to its table: in a large function the
/// compiler moves table addresses between registers around its loops (Super
/// Smash Bros. Ultimate's 0x8606910: `mov x28, x6; mov x6, x2` and back),
/// and the nearest set-up above may be another path's. Tries every address
/// an adrp + add or adr nearby forms: a table is this one's if each entry up
/// to the bounds check is code close by and one is the instruction after the
/// br. With `any` and none like that, one will do whose cases all
/// lie between the function's start and a little past the br, if it is long
/// or its gaps go to the switch's own default case (the check's b.hi/b.hs).
fn nearby_tables(img: &Image, func_start: u64, br_pc: u64, any: bool) -> Vec<u64> {
    const BACK: u64 = 0x2_0000;
    const AHEAD: u64 = 0x1_0000;
    const NEAR: u64 = 0x4000;
    let shape = || {
        let reg = bits(img.read_u32(br_pc)?, 5, 5);
        let at = |from: u64, n: u64| (1..=n).map(move |i| from.wrapping_sub(4 * i)).filter(move |p| *p >= func_start);
        let (add_pc, add) = at(br_pc, 32).find_map(|p| {
            let w = img.read_u32(p)?;
            (bits(w, 0, 5) == reg && !writes_vector(w)).then_some((p, w))
        })?;
        if add & 0xFFE0_FC00 != 0x8B00_0000 {
            return None;
        }
        let (rn, rm) = (bits(add, 5, 5), bits(add, 16, 5));
        // ldrsw xE, [xT, xI, lsl #2] (or a W index extended), the add's
        // operands being xE and xT.
        let (load_pc, load) = at(add_pc, 16).find_map(|p| {
            let w = img.read_u32(p)?;
            let (e, t) = (bits(w, 0, 5), bits(w, 5, 5));
            (w & 0xFFE0_1C00 == 0xB8A0_1800 && ((e, t) == (rn, rm) || (e, t) == (rm, rn))).then_some((p, w))
        })?;
        match bound(img, func_start, load_pc, bits(load, 16, 5))? {
            Bound::Exact(n) if (2..=MAX_ENTRIES).contains(&n) => Some(n),
            _ => None,
        }
    };
    let Some(count) = shape() else { return Vec::new() };
    let mut tables: Vec<u64> = Vec::new();
    let mut pc = br_pc.saturating_sub(BACK).max(img.base);
    while pc < br_pc + AHEAD {
        if let Some(w) = img.read_u32(pc) {
            if let Some((_, a)) = adr_target(w, pc) {
                tables.push(a);
            } else if let Some((rd, page)) = adrp_target(w, pc) {
                // The add may come a few instructions later.
                let add = (1..=8u64).find_map(|i| {
                    let n = img.read_u32(pc + 4 * i)?;
                    (n & 0xFFC0_0000 == 0x9100_0000 && bits(n, 5, 5) == rd).then_some(bits(n, 10, 12) as u64)
                });
                tables.extend(add.map(|off| page + off));
            }
        }
        pc += 4;
    }
    tables.sort_unstable();
    tables.dedup();
    let default = (1..=24u64).find_map(|i| {
        let p = br_pc.wrapping_sub(4 * i);
        let b = img.read_u32(p)?;
        (b & 0xFF00_0010 == 0x5400_0000 && matches!(bits(b, 0, 4), 2 | 8)).then(|| p.wrapping_add((sext(bits(b, 5, 19) as u64, 19) * 4) as u64))
    });
    let (mut sure, mut maybe) = (Vec::new(), Vec::new());
    for t in tables.into_iter().filter(|t| t % 4 == 0 && !img.in_text(*t)) {
        let entries: Option<Vec<u64>> = (0..count)
            .map(|i| {
                let a = t.wrapping_add(sext(img.read_u32(t + 4 * i)? as u64, 32) as u64);
                (img.in_text(a) && a.is_multiple_of(4) && a.abs_diff(br_pc) < BACK).then_some(a)
            })
            .collect();
        let Some(entries) = entries else { continue };
        let into = if entries.contains(&(br_pc + 4)) {
            &mut sure
        } else if (count >= 16 || default.is_some_and(|d| entries.contains(&d))) && entries.iter().all(|a| *a >= func_start && *a < br_pc + NEAR) {
            &mut maybe
        } else {
            continue;
        };
        for a in entries {
            if !into.contains(&a) {
                into.push(a);
            }
        }
    }
    if sure.is_empty() && any { maybe } else { sure }
}

/// `detect`, and a second look at compact switches (`adr xB, <after the br>;
/// ldrb/ldrh wE, [xT, wI..]; add xD, xB, xE, lsl #2; br xD`) whose table was
/// found through copies of xT, or doesn't lead to the instruction after the
/// br: V8's scanner (Civilization VII) keeps its tables in registers it
/// shuffles at the end of a loop placed above the switch, and the copies lead
/// to another table. Tries every address adrp + add or adr puts in xT itself,
/// the nearest before the br first.
pub fn detect_compact(img: &Image, func_start: u64, br_pc: u64) -> Option<Vec<u64>> {
    let found = detect(img, func_start, br_pc);
    let mut table_reg = None;
    trace_with(img, func_start, br_pc, None, &mut table_reg);
    let Some((reg, copied)) = table_reg else { return found };
    if !copied && found.as_ref().is_some_and(|t| t.contains(&(br_pc + 4))) {
        return found;
    }
    const AHEAD: u64 = 0x1_0000;
    let before = (1..=br_pc.saturating_sub(func_start) / 4).map(|i| br_pc - 4 * i);
    let after = (br_pc + 4..br_pc + AHEAD).step_by(4);
    for p in before.chain(after) {
        let Some(w) = img.read_u32(p) else { break };
        let table = if let Some((rd, a)) = adr_target(w, p) {
            (rd == reg).then_some(a)
        } else if let Some((rd, page)) = adrp_target(w, p) {
            (1..=8u64).find_map(|i| {
                let n = img.read_u32(p + 4 * i)?;
                (n & 0xFFC0_0000 == 0x9100_0000 && bits(n, 5, 5) == rd && bits(n, 0, 5) == reg).then_some(page + bits(n, 10, 12) as u64)
            })
        } else {
            None
        };
        let Some(table) = table else { continue };
        if let Some(mut t) = trace_with(img, func_start, br_pc, Some(table), &mut None)
            && t.contains(&(br_pc + 4))
        {
            // As in `detect`: an extra case label is harmless.
            t.extend(found.into_iter().flatten());
            t.sort_unstable();
            t.dedup();
            return Some(t);
        }
    }
    found
}

/// The table jump at `br_pc` by following its registers back.
fn trace(img: &Image, func_start: u64, br_pc: u64) -> Option<Vec<u64>> {
    trace_with(img, func_start, br_pc, None, &mut None)
}

/// `trace`, given the table's address if it is `known`, and telling which
/// register holds it in a switch with entries of 8 or 16 bits, and whether
/// the nearest instruction before the load to write it is a copy.
fn trace_with(img: &Image, func_start: u64, br_pc: u64, known: Option<u64>, table_in: &mut Option<(u32, bool)>) -> Option<Vec<u64>> {
    let br = img.read_u32(br_pc)?;
    if br & 0xFFFF_FC1F != 0xD61F_0000 {
        return None;
    }
    let target_reg = bits(br, 5, 5);
    // The add that forms the target: usually right before the br, but the
    // compiler may schedule unrelated instructions (mov x19, x0) in between:
    // eight address set-ups for the case blocks in Animal Crossing 3.0.3's
    // 0xb88d390, a 221-way switch (`add x9, x9, x10, lsl #2` nine back).
    // Animal Crossing 3.0.3's 0xa8da8c4 sets up 22 registers for its cases
    // between the add and the br.
    let mut add = None;
    for i in 1..=32u64 {
        let p = br_pc.wrapping_sub(4 * i);
        if p < func_start {
            break;
        }
        let w = img.read_u32(p)?;
        // FP/SIMD instructions name a V register there, not an X one
        // (Super Smash Bros. Ultimate's 0x83db950: `fmul v8.4s` between
        // the add into x8 and the br, among 15 vector instructions).
        if writes_vector(w) {
            continue;
        }
        // The nearest instruction naming the target register decides.
        if bits(w, 0, 5) == target_reg {
            if w & 0xFF00_0000 == 0x8B00_0000 {
                add = Some((p, w));
            }
            break;
        }
    }
    let why = |stage: &str| {
        if std::env::var_os("SWRC_JTLOG").is_some() {
            eprintln!("[jt] 0x{br_pc:x}: no {stage} (function 0x{func_start:x})");
        }
    };
    let Some((add_pc, add)) = add else {
        why("add");
        return None;
    };
    let window = |n: u64| (1..=n).map(move |i| br_pc.wrapping_sub(4 * i)).filter(move |p| *p >= func_start);
    // The entry load comes shortly before the add (however far the add is
    // from the br).
    let before_add = move |n: u64| (1..=n).map(move |i| add_pc.wrapping_sub(4 * i)).filter(move |p| *p >= func_start);
    // The load of a table entry into `reg`:
    // ldr{b,h,sb,sh,,sw} wE/xE, [xT, wI/xI, <ext> {#s}]. A store of the
    // same form (opc 0, e.g. `str x9, [x10, x25, lsl #3]` storing the
    // register) does not define it.
    let load_of = |reg: u32| {
        before_add(16).find_map(|p| {
            let w = img.read_u32(p)?;
            // Not a 64-bit load: table entries are narrower, and an unrelated
            // `ldr x10, [x8, x9, lsl #3]` further up must not be taken for
            // the entry load (Shield's 0x843476c: `ldrsw x9, [x10, x9, lsl
            // #2]; add x9, x9, x10`, x10 loaded that way 14 back).
            (w & 0x3B20_0C00 == 0x3820_0800 && !w & (1 << 26) != 0 && bits(w, 22, 2) != 0 && bits(w, 30, 2) != 3 && bits(w, 0, 5) == reg).then_some((p, w))
        })
    };
    // Two forms of the final add:
    //   add xD, xB, wE, <extend> #shift   (GCC: entries scaled from a base)
    //   add xD, xE, xB / add xD, xB, xE, lsl #shift   (Clang: ldrsw offsets from the table)
    let (base_reg, option, shift, load_pc, load) = if add & 0xFFE0_0000 == 0x8B20_0000 {
        let (base_reg, entry_reg) = (bits(add, 5, 5), bits(add, 16, 5));
        let Some((load_pc, load)) = load_of(entry_reg) else {
            why("load");
            return None;
        };
        (base_reg, bits(add, 13, 3), bits(add, 10, 3), load_pc, load)
    } else if add & 0xFFE0_0000 == 0x8B00_0000 {
        let (rn, rm, amount) = (bits(add, 5, 5), bits(add, 16, 5), bits(add, 10, 6));
        // Either operand may be the entry when nothing is shifted: the load
        // nearer the jump is the table's.
        let (by_rm, by_rn) = (load_of(rm), if amount == 0 { load_of(rn) } else { None });
        if let Some((load_pc, load)) = by_rm
            && by_rn.is_none_or(|(p, _)| p < load_pc)
        {
            (rn, 7, amount, load_pc, load)
        } else if amount == 0 {
            let Some((load_pc, load)) = load_of(rn) else {
                why("load");
                return None;
            };
            (rm, 7, 0, load_pc, load)
        } else {
            why("load");
            return None;
        }
    } else {
        return None;
    };
    // The base: adr right beside the jump, or adrp/add (or adr) earlier.
    let base = window(6)
        .find_map(|p| adr_target(img.read_u32(p)?, p).filter(|(rd, _)| *rd == base_reg).map(|(_, a)| a))
        .or_else(|| find_address(img, func_start, add_pc, base_reg));
    let Some(base) = base else {
        why("base");
        return None;
    };
    let opc = bits(load, 22, 2);
    if bits(load, 30, 2) == 3 || opc == 0 {
        why("narrow load");
        return None;
    }
    let signed_load = opc >= 2;
    let (table_reg, index_reg) = (bits(load, 5, 5), bits(load, 16, 5));
    let size = bits(load, 30, 2);
    if size < 2 && !signed_load && base == br_pc + 4 {
        let copied = (1..=2048u64)
            .map(|i| load_pc.wrapping_sub(4 * i))
            .take_while(|p| *p >= func_start)
            .find_map(|p| {
                let w = img.read_u32(p)?;
                (bits(w, 0, 5) == table_reg).then(|| {
                    let mov = w & 0xFFE0_FFE0 == 0xAA00_03E0;
                    let reload = w & 0xFFC0_03E0 == 0xF940_03E0;
                    let address = w & 0xFF80_0000 == 0x9100_0000 || adrp_target(w, p).is_some() || adr_target(w, p).is_some();
                    (mov || reload || address).then_some(mov || reload)
                })?
            });
        *table_in = Some((table_reg, copied.unwrap_or(false)));
    }
    let (count, exact, guess) = match bound(img, func_start, load_pc, index_reg) {
        Some(Bound::Exact(n)) => (n, true, false),
        Some(Bound::AtMost(n)) => (n, false, false),
        Some(Bound::Guess(n)) => (n, false, true),
        None => {
            why("bound");
            return None;
        }
    };
    if std::env::var_os("SWRC_JTLOG").is_some() {
        eprintln!("[jt] {br_pc:#x}: bound {count} (exact {exact}, guess {guess})");
    }
    if count > MAX_ENTRIES {
        why("sane count");
        return None;
    }
    // The table's address: set before the load, or (a dispatcher whose set-up
    // block the compiler placed further down, Animal Crossing 3.0.3's
    // 0xb4cfa74 with `adrp x26; add x26` at 0xb4d0090) by the first
    // adrp + add into that register after it. Entries are then only taken
    // while they point into this function.
    let mut above = known.or_else(|| find_address(img, func_start, load_pc, table_reg));
    if known.is_none()
        && FOLLOW_PATHS.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(a) = address_on_paths(img, func_start, load_pc, table_reg)
        && above != Some(a)
    {
        if std::env::var_os("SWRC_JTLOG").is_some() {
            eprintln!("[jt] {br_pc:#x}: table {a:#x} along its branches, {above:x?} up the listing (function {func_start:#x})");
        }
        above = Some(a);
    }
    let (table, guess) = match above {
        Some(t) => (t, guess),
        None => match address_set_after(img, br_pc, table_reg) {
            Some(t) => (t, true),
            None => {
                why("table");
                return None;
            }
        },
    };
    let esize = 1u64 << size;
    let mut targets = Vec::with_capacity(count as usize);
    // Entries past the bound are read too while they still point into this
    // function: a bound taken from a compare that guards another dispatch of
    // the same index can undercount, and an extra case label is harmless
    // where a missing one stops the program.
    const EXTRA: u64 = 16;
    let extra = if known.is_some() { 0 } else { EXTRA };
    // Either side of the start: a shared tail split off as its own function
    // jumps back into the code before it (Animal Crossing 3.0.3's
    // 0xb5220e0, cases from 0xb521fd8).
    const NEAR: u64 = 0x2_0000;
    for i in 0..if guess { count } else { count + extra } {
        let a = table + i * esize;
        let beyond = i >= count || guess;
        let raw = match esize {
            1 => img.mem.get((a - img.base) as usize).map(|b| *b as u64),
            2 => {
                let lo = (a - img.base) as usize;
                img.mem.get(lo..lo + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u64)
            }
            _ => img.read_u32(a).map(|v| v as u64),
        };
        let Some(raw) = raw else {
            if beyond {
                break;
            }
            return None;
        };
        // Loads into a W register zero the top half; ldrsw into an X register sign-extends to 64 bits.
        let to_x = bits(load, 22, 2) == 2 && esize == 4;
        let loaded = match (signed_load, to_x) {
            (true, true) => sext(raw, 32) as u64,
            (true, false) => sext(raw, esize as u32 * 8) as u64 & 0xffff_ffff,
            _ => raw,
        };
        let ext = match option {
            0 => loaded & 0xff,
            1 => loaded & 0xffff,
            2 => loaded & 0xffff_ffff,
            4 => sext(loaded & 0xff, 8) as u64,
            5 => sext(loaded & 0xffff, 16) as u64,
            6 => sext(loaded & 0xffff_ffff, 32) as u64,
            // Plain register add: the loaded value as it is.
            _ => loaded,
        };
        let t = base.wrapping_add(ext << shift);
        if beyond && !(img.in_text(t) && t.is_multiple_of(4) && t.abs_diff(func_start) < NEAR) {
            break;
        }
        if !img.in_text(t) || t % 4 != 0 {
            // A masked index may cover more slots than the table has: keep
            // the entries before the first one that is not code.
            if exact || targets.is_empty() {
                why("code at every entry");
                return None;
            }
            break;
        }
        if !targets.contains(&t) {
            targets.push(t);
        }
    }
    if targets.is_empty() {
        why("targets");
        return None;
    }
    Some(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_formats::nso::{Nso, Segment};

    #[test]
    fn table_address_set_on_the_path_not_above() {
        // The code right above the switch belongs to another switch; the one
        // that leads here jumps over it. (The only test that may use
        // address_on_paths: its branch list is kept for the process.)
        let code: [u32; 7] = [
            0xB000_000B, // adrp x11, 0x11000
            0x9100_816B, // add x11, x11, #0x20
            0x1400_0004, // b +0x10
            0xB000_000B, // adrp x11, 0x11000
            0x9101_816B, // add x11, x11, #0x60
            0xD65F_03C0, // ret
            0x3868_696A, // ldrb w10, [x11, x8]
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: vec![0; 0x100],
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        assert_eq!(find_address(&img, base, base + 0x18, 11), Some(0x11060));
        assert_eq!(address_on_paths(&img, base, base + 0x18, 11), Some(0x11020));
    }

    #[test]
    fn ccmp_bound() {
        // Animal Crossing 0x8d7bb94: the bound is a ccmp after another
        // compare, and the table holds bytes (word offsets from after the br).
        let code: [u32; 10] = [
            0x6B19_011F, // cmp w8, w25
            0x7A44_1B62, // ccmp w27, #4, #2, ne
            0x5400_0208, // b.hi +0x40 (default)
            0x2A1B_03E8, // mov w8, w27
            0xB000_000B, // adrp x11, 0x11000
            0x9100_816B, // add x11, x11, #0x20
            0x1000_0089, // adr x9, +0x10 (after the br)
            0x3868_696A, // ldrb w10, [x11, x8]
            0x8B0A_0929, // add x9, x9, x10, lsl #2
            0xD61F_0120, // br x9
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (0x28..0x60).step_by(4) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        ro[0x20..0x28].copy_from_slice(&[0, 1, 2, 3, 4, 0xFF, 0xFF, 0xFF]);
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let cases: Vec<u64> = (0..5).map(|i| base + 0x28 + 4 * i).collect();
        assert_eq!(detect(&img, base, base + 0x24), Some(cases));
    }

    #[test]
    fn unchecked_table_and_an_unrelated_load() {
        // Shield 0x843476c's shape: `ldrsw x9, [x10, x9, lsl #2]; add x9,
        // x9, x10` with x10 itself loaded by a scaled 64-bit load further
        // up (not the entry load), and no bounds check: entries are read
        // while they point into the function.
        let code: [u32; 6] = [
            0xF869_790A, // ldr x10, [x8, x9, lsl #3]
            0xB000_000A, // adrp x10, 0x11000
            0x9100_814A, // add x10, x10, #0x20
            0xB8A9_7949, // ldrsw x9, [x10, x9, lsl #2]
            0x8B0A_0129, // add x9, x9, x10
            0xD61F_0120, // br x9
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (0x18..0x60).step_by(4) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        // Three cases after the br, then something that is not this table.
        for (i, off) in [-0x1008i32, -0x1004, -0x1000, -0x10_0000].iter().enumerate() {
            ro[0x20 + i * 4..0x24 + i * 4].copy_from_slice(&off.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let cases: Vec<u64> = (0..3).map(|i| base + 0x18 + 4 * i).collect();
        assert_eq!(detect(&img, base, base + 0x14), Some(cases));
        // Unresolved, it would have been listed as a suspect.
        assert!(looks_like_table(&img, base + 0x14));
    }

    #[test]
    fn wide_moves_and_adr_keep_the_flags() {
        assert!(keeps_flags(0xD2C0_0438)); // mov x24, #0x2100000000 (movz)
        assert!(keeps_flags(0x1280_0000)); // movn w0, #0
        assert!(keeps_flags(0xF2A0_0000)); // movk x0, #0, lsl #16
        assert!(keeps_flags(0x1000_008A)); // adr x10, +0x10
        assert!(keeps_flags(0x9000_0009)); // adrp x9
        assert!(keeps_flags(0x3200_03F4)); // mov w20, #1 (orr)
        assert!(keeps_flags(0x9100_0129)); // add x9, x9, #0
        assert!(keeps_flags(0x8B0B_094A)); // add x10, x10, x11, lsl #2
        assert!(!keeps_flags(0x7200_001F)); // tst w0, #1 (ands)
        assert!(!keeps_flags(0x7100_791F)); // cmp w8, #0x1e
        assert!(keeps_flags(0x5100_0908)); // sub w8, w8, #2 (no S)
        assert!(!keeps_flags(0x7100_091F)); // cmp w8, #2 (subs)
    }

    #[test]
    fn float_arithmetic_keeps_the_flags() {
        assert!(keeps_flags(0x5E21_D842)); // scvtf s2, s2
        assert!(keeps_flags(0x1E2A_0842)); // fmul s2, s2, s10
        assert!(keeps_flags(0x4EA1_1C20)); // mov v0.16b, v1.16b
        assert!(keeps_flags(0x1E26_0000)); // fmov w0, s0
        assert!(!keeps_flags(0x1E21_2000)); // fcmp s0, s1
        assert!(!keeps_flags(0x1E20_2018)); // fcmpe s0, #0.0
        assert!(!keeps_flags(0x1E21_0400)); // fccmp s0, s1, #0, eq
    }

    #[test]
    fn bound_across_float_arithmetic_far_from_the_function_start() {
        // Animal Crossing 3.0.3's 0xa36333c: float work between the compare
        // and its b.hi, in a function that starts far (more than 128 KB)
        // before the switch, so entries can't be read without a bound.
        let code: [u32; 10] = [
            0x7100_0D1F, // cmp w8, #3
            0x5E21_D842, // scvtf s2, s2
            0x1E2A_0842, // fmul s2, s2, s10
            0x5400_0208, // b.hi +0x40 (default)
            0x9000_0049, // adrp x9, +0x8000
            0x9100_8129, // add x9, x9, #0x20
            0x1000_008A, // adr x10, +0x10 (after the br)
            0x3868_692B, // ldrb w11, [x9, x8]
            0x8B0B_094A, // add x10, x10, x11, lsl #2
            0xD61F_0140, // br x10
        ];
        let base = 0x10000u64;
        let at = 0x28000usize;
        let mut text = vec![0u8; 0x30000];
        for (i, w) in code.iter().enumerate() {
            text[at + i * 4..at + i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (at + 0x28..at + 0x60).step_by(4) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        ro[0x20..0x28].copy_from_slice(&[0, 1, 2, 3, 4, 5, 6, 0xFF]);
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x30000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x31000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let after = base + at as u64 + 0x28;
        let cases: Vec<u64> = (0..4).map(|i| after + 4 * i).collect();
        assert_eq!(detect(&img, base, base + at as u64 + 0x24), Some(cases));
    }

    #[test]
    fn bound_on_a_sibling_copy_of_the_index() {
        // Animal Crossing 0xbbabd60: w22 and w9 are both copies of w1; the
        // check is on w22, the table index is x9 (halfword entries).
        let code: [u32; 15] = [
            0x2A01_03F6, // mov w22, w1
            0x2A01_03E9, // mov w9, w1
            0xAA1F_03F8, // mov x24, xzr
            0x7100_96DF, // cmp w22, #0x25
            0x5400_0408, // b.hi +0x80 (default)
            0xB000_000B, // adrp x11, 0x11000
            0x9100_816B, // add x11, x11, #0x20
            0x1000_00AC, // adr x12, +0x14 (after the br)
            0x7869_796D, // ldrh w13, [x11, x9, lsl #1]
            0x8B0D_098C, // add x12, x12, x13, lsl #2
            0x3200_07F7, // mov w23, #3
            0xD61F_0180, // br x12
            0xD65F_03C0,
            0xD65F_03C0,
            0xD65F_03C0,
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        // 38 entries (0..=0x25): halfwords 0, 1, 2, then 0 for the rest.
        for (i, e) in [0u16, 1, 2].iter().enumerate() {
            ro[0x20 + 2 * i..0x22 + 2 * i].copy_from_slice(&e.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let after = base + 0x30;
        assert_eq!(detect(&img, base, base + 0x2C), Some(vec![after, after + 4, after + 8]));
    }

    #[test]
    fn bound_on_another_register_than_the_index() {
        // Shield 0x936ae9c: the index (x8) was copied from w1 in an earlier
        // block; the check right before the table is on w1.
        let code: [u32; 7] = [
            0x7100_203F, // cmp w1, #8
            0x5400_08E8, // b.hi (default)
            0xB000_0009, // adrp x9, 0x11000
            0x9100_8129, // add x9, x9, #0x20
            0xB8A8_7928, // ldrsw x8, [x9, x8, lsl #2]
            0x8B09_0108, // add x8, x8, x9
            0xD61F_0100, // br x8
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (0x20..0x44).step_by(4) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        let cases: Vec<u64> = (0..9).map(|i| base + 0x20 + 4 * i).collect();
        for (i, t) in cases.iter().enumerate() {
            let off = (*t as i64 - (base + 0x1020) as i64) as i32;
            ro[0x20 + i * 4..0x24 + i * 4].copy_from_slice(&off.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        assert_eq!(detect(&img, base, base + 0x18), Some(cases));
    }

    #[test]
    fn mask_on_an_older_value_of_the_index_register() {
        // Animal Crossing 3.0.3's 0xb8de0c4: `and w0, w9, #1` works on w9
        // before `mov w9, w2` makes it the index, so it doesn't bound the
        // table; `cmp w2` does, past a shift by register.
        let code: [u32; 11] = [
            0x7100_4C5F, // cmp w2, #19
            0x1AC2_2529, // lsr w9, w9, w2
            0x1200_0120, // and w0, w9, #1
            0x5400_01A8, // b.hi 0x40
            0xB000_000A, // adrp x10, 0x11000
            0x9100_814A, // add x10, x10, #0x20
            0x2A02_03E9, // mov w9, w2
            0x1000_008B, // adr x11, 0x2c
            0x3869_694C, // ldrb w12, [x10, x9]
            0x8B0C_096B, // add x11, x11, x12, lsl #2
            0xD61F_0160, // br x11
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x200];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (0x2c..0x60).step_by(4) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        for i in 0..19 {
            ro[0x20 + i] = (i % 5) as u8;
        }
        ro[0x20 + 19] = 10;
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let mut want: Vec<u64> = (0..5).map(|i| base + 0x2c + 4 * i).collect();
        want.push(base + 0x2c + 40);
        assert_eq!(detect(&img, base, base + 0x28), Some(want));
    }

    #[test]
    fn ldrsw_table_after_register_offset_store() {
        // Clang: the table register also appears as the data of an earlier
        // `str x9, [x10, x25, lsl #3]`, which must not be taken for the load.
        let code: [u32; 12] = [
            0xF940_0909, // ldr x9, [x8, #0x10]
            0xF940_010A, // ldr x10, [x8]
            0xF839_7949, // str x9, [x10, x25, lsl #3]
            0xF900_0919, // str x25, [x8, #0x10]
            0x3940_9288, // ldrb w8, [x20, #0x24]
            0x7100_151F, // cmp w8, #5
            0x5400_0248, // b.hi 0x60
            0xB000_0009, // adrp x9, 0x11000
            0x9100_8129, // add x9, x9, #0x20
            0xB8A8_7928, // ldrsw x8, [x9, x8, lsl #2]
            0x8B09_0108, // add x8, x8, x9
            0xD61F_0100, // br x8
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x100];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        for a in (0x30..0x48).chain([0x60]) {
            text[a..a + 4].copy_from_slice(&0xD65F_03C0u32.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        let cases: Vec<u64> = (0..6).map(|i| base + 0x30 + 4 * i).collect();
        for (i, t) in cases.iter().enumerate() {
            let off = (*t as i64 - (base + 0x1020) as i64) as i32;
            ro[0x20 + i * 4..0x24 + i * 4].copy_from_slice(&off.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        assert_eq!(detect(&img, base, base + 0x2c), Some(cases));
    }

    #[test]
    fn table_register_changed_on_another_path() {
        // The nearest write of the table's register above the load belongs to
        // another path (Super Smash Bros. Ultimate's 0x8606910).
        let code: [u32; 10] = [
            0xB000_0006, // adrp x6, 0x11000
            0x9100_80C6, // add x6, x6, #0x20
            0x1400_0002, // b 0x10
            0xAA02_03E6, // mov x6, x2
            0x5100_0508, // sub w8, w8, #1
            0x7100_151F, // cmp w8, #5
            0x5400_0248, // b.hi 0x60
            0xB8A8_78C8, // ldrsw x8, [x6, x8, lsl #2]
            0x8B06_0108, // add x8, x8, x6
            0xD61F_0100, // br x8
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x100];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        let cases: Vec<u64> = (0..6).map(|i| base + 0x28 + 4 * i).collect();
        for (i, t) in cases.iter().enumerate() {
            let off = (*t as i64 - (base + 0x1020) as i64) as i32;
            ro[0x20 + i * 4..0x24 + i * 4].copy_from_slice(&off.to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        assert_eq!(trace(&img, base, base + 0x24), None);
        assert_eq!(detect(&img, base, base + 0x24), Some(cases));
    }

    #[test]
    fn compact_switch_with_shuffled_table_registers() {
        // x23 holds the switch's table; the end of a loop placed above it
        // puts x27 (another table) there.
        let code: [u32; 12] = [
            0xB000_001B, // adrp x27, 0x11000
            0x9101_037B, // add x27, x27, #0x40
            0xB000_0017, // adrp x23, 0x11000
            0x9100_82F7, // add x23, x23, #0x20
            0x1400_0002, // b 0x18
            0xAA1B_03F7, // mov x23, x27
            0x7100_0C1F, // cmp w0, #3
            0x5400_0128, // b.hi 0x40
            0x1000_0088, // adr x8, 0x30
            0x7860_7AE9, // ldrh w9, [x23, x0, lsl #1]
            0x8B09_0908, // add x8, x8, x9, lsl #2
            0xD61F_0100, // br x8
        ];
        let base = 0x10000u64;
        let mut text = vec![0u8; 0x100];
        for (i, w) in code.iter().enumerate() {
            text[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        let mut ro = vec![0u8; 0x100];
        for i in 0..4u16 {
            ro[0x20 + i as usize * 2..][..2].copy_from_slice(&i.to_le_bytes());
        }
        for i in 0..32u16 {
            ro[0x40 + i as usize * 2..][..2].copy_from_slice(&(5 + i % 4).to_le_bytes());
        }
        let nso = Nso {
            text: Segment { memory_offset: 0, bytes: text },
            rodata: Segment {
                memory_offset: 0x1000,
                bytes: ro,
            },
            data: Segment {
                memory_offset: 0x2000,
                bytes: vec![0; 0x10],
            },
            bss_size: 0,
            module_id: [0; 32],
        };
        let img = crate::image::from_module(&nso, base).unwrap();
        let at = |n: u64| base + 0x30 + 4 * n;
        assert_eq!(detect(&img, base, base + 0x2C), Some((5..9).map(at).collect()));
        assert_eq!(detect_compact(&img, base, base + 0x2C), Some([0, 1, 2, 3, 5, 6, 7, 8].map(at).to_vec()));
    }
}
