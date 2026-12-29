//! An AArch64 interpreter for code generated at run time (jit.rs).
//!
//! It runs on the guest thread's own `Cpu`, from a call into generated code
//! until that code returns to its caller. Calls out of the generated code
//! (to recompiled functions: the program's helpers) go through `call`, which
//! runs them as recompiled code and comes back. Branches between generated
//! blocks stay in the interpreter.
//!
//! It knows the integer, load/store, branch and scalar floating-point
//! instructions a code generator emits; anything else stops it with the
//! word and its address (`Err`).

use crate::cpu::Cpu;

/// How the interpreter leaves.
pub enum Exit {
    /// Returned to the caller (the link register it was entered with).
    Returned,
    /// The thread halted (exit, fatal) in a call out.
    Halted,
    /// A branch out of generated code to an address that is no return:
    /// left for the caller to unwind to (Cpu::unwind is set).
    Unwind(u64),
}

/// Instructions run (all threads), for the log.
pub static EXECUTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[inline(always)]
fn rd64(m: *mut u8, a: u64) -> u64 {
    unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u64) }
}
#[inline(always)]
fn rd32(m: *mut u8, a: u64) -> u32 {
    unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u32) }
}
#[inline(always)]
fn rd16(m: *mut u8, a: u64) -> u16 {
    unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u16) }
}
#[inline(always)]
fn rd8(m: *mut u8, a: u64) -> u8 {
    unsafe { *m.add(a as usize) }
}
#[inline(always)]
fn wr64(m: *mut u8, a: u64, v: u64) {
    unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u64, v) }
}
#[inline(always)]
fn wr32(m: *mut u8, a: u64, v: u32) {
    unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u32, v) }
}
#[inline(always)]
fn wr16(m: *mut u8, a: u64, v: u16) {
    unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u16, v) }
}
#[inline(always)]
fn wr8(m: *mut u8, a: u64, v: u8) {
    unsafe { *m.add(a as usize) = v }
}

#[inline(always)]
fn bits(w: u32, lo: u32, n: u32) -> u32 {
    (w >> lo) & ((1u32 << n) - 1)
}
#[inline(always)]
fn sext(v: u64, n: u32) -> u64 {
    (((v << (64 - n)) as i64) >> (64 - n)) as u64
}

/// Register r as a source, register 31 = zero.
#[inline(always)]
fn xr(c: &Cpu, r: u32) -> u64 {
    if r == 31 { 0 } else { c.x[r as usize] }
}
/// Register r as a destination, 31 = discarded.
#[inline(always)]
fn setx(c: &mut Cpu, r: u32, v: u64) {
    if r != 31 {
        c.x[r as usize] = v;
    }
}
#[inline(always)]
fn trunc(sf: bool, v: u64) -> u64 {
    if sf { v } else { v as u32 as u64 }
}

fn cond_holds(c: &Cpu, cond: u32) -> bool {
    let (n, z, cf, v) = (c.n != 0, c.z != 0, c.c != 0, c.v != 0);
    let r = match cond >> 1 {
        0 => z,
        1 => cf,
        2 => n,
        3 => v,
        4 => cf && !z,
        5 => n == v,
        6 => n == v && !z,
        _ => true,
    };
    if cond & 1 == 1 && cond != 15 { !r } else { r }
}

/// x + y + carry with flags, at 32 or 64 bits.
fn add_with_carry(sf: bool, x: u64, y: u64, carry: u64) -> (u64, [u8; 4]) {
    if sf {
        let (r1, c1) = x.overflowing_add(y);
        let (r, c2) = r1.overflowing_add(carry);
        let v = ((x ^ r) & (y ^ r)) >> 63;
        (r, [(r >> 63) as u8, (r == 0) as u8, (c1 || c2) as u8, v as u8])
    } else {
        let (x, y) = (x as u32, y as u32);
        let (r1, c1) = x.overflowing_add(y);
        let (r, c2) = r1.overflowing_add(carry as u32);
        let v = ((x ^ r) & (y ^ r)) >> 31;
        (r as u64, [(r >> 31) as u8, (r == 0) as u8, (c1 || c2) as u8, v as u8])
    }
}
fn set_nzcv(c: &mut Cpu, f: [u8; 4]) {
    c.n = f[0];
    c.z = f[1];
    c.c = f[2];
    c.v = f[3];
}
fn set_nz(c: &mut Cpu, sf: bool, r: u64) {
    let neg = if sf { r >> 63 } else { (r >> 31) & 1 };
    set_nzcv(c, [neg as u8, (trunc(sf, r) == 0) as u8, 0, 0]);
}

fn shift(sf: bool, v: u64, kind: u32, amount: u32) -> u64 {
    let size = if sf { 64 } else { 32 };
    let amount = amount % size;
    let v = trunc(sf, v);
    let r = match kind {
        0 => v << amount,
        1 => v >> amount,
        2 => {
            if sf {
                ((v as i64) >> amount) as u64
            } else {
                ((v as u32 as i32) >> amount) as u32 as u64
            }
        }
        _ => {
            if sf {
                v.rotate_right(amount)
            } else {
                (v as u32).rotate_right(amount) as u64
            }
        }
    };
    trunc(sf, r)
}

fn extend(v: u64, option: u32, amount: u32) -> u64 {
    let e = match option {
        0 => v as u8 as u64,
        1 => v as u16 as u64,
        2 => v as u32 as u64,
        3 => v,
        4 => v as u8 as i8 as i64 as u64,
        5 => v as u16 as i16 as i64 as u64,
        6 => v as u32 as i32 as i64 as u64,
        _ => v,
    };
    e << amount
}

fn ones(n: u32) -> u64 {
    if n >= 64 { u64::MAX } else { (1u64 << n) - 1 }
}
fn ror(v: u64, r: u32, esize: u32) -> u64 {
    let v = v & ones(esize);
    if r == 0 { v } else { ((v >> r) | (v << (esize - r))) & ones(esize) }
}
fn replicate(v: u64, esize: u32) -> u64 {
    let mut r = 0u64;
    let mut i = 0;
    while i < 64 {
        r |= v << i;
        i += esize;
    }
    r
}

/// DecodeBitMasks: (wmask, tmask), None when reserved.
fn bit_masks(n: u32, imms: u32, immr: u32, immediate: bool, datasize: u32) -> Option<(u64, u64)> {
    let combined = (n << 6) | (!imms & 0x3F);
    if combined == 0 {
        return None;
    }
    let len = 31 - combined.leading_zeros();
    if len < 1 {
        return None;
    }
    let levels = (1u32 << len) - 1;
    if immediate && (imms & levels) == levels {
        return None;
    }
    let s = imms & levels;
    let r = immr & levels;
    let diff = (s.wrapping_sub(r)) & 0x3F;
    let esize = 1u32 << len;
    let d = diff & levels;
    let welem = ones(s + 1);
    let telem = ones(d + 1);
    let wmask = replicate(ror(welem, r, esize), esize);
    let tmask = replicate(telem, esize);
    let m = ones(datasize);
    Some((wmask & m, tmask & m))
}

// ---- floating point helpers ----

#[inline(always)]
fn s_get(c: &Cpu, r: u32) -> f32 {
    f32::from_bits(unsafe { c.q[r as usize].d[0] } as u32)
}
#[inline(always)]
fn d_get(c: &Cpu, r: u32) -> f64 {
    f64::from_bits(unsafe { c.q[r as usize].d[0] })
}
/// Writes a scalar: the rest of the vector register becomes zero.
#[inline(always)]
fn v_set(c: &mut Cpu, r: u32, lo: u64) {
    c.q[r as usize].d = [lo, 0];
}
fn s_set(c: &mut Cpu, r: u32, v: f32) {
    v_set(c, r, v.to_bits() as u64);
}
fn d_set(c: &mut Cpu, r: u32, v: f64) {
    v_set(c, r, v.to_bits());
}

fn fcmp_flags(a: f64, b: f64) -> [u8; 4] {
    if a.is_nan() || b.is_nan() {
        [0, 0, 1, 1]
    } else if a == b {
        [0, 1, 1, 0]
    } else if a < b {
        [1, 0, 0, 0]
    } else {
        [0, 0, 1, 0]
    }
}

/// Rounds as `mode`: 0 nearest even, 1 +inf, 2 -inf, 3 zero, 4 nearest away.
fn round_f64(v: f64, mode: u32) -> f64 {
    match mode {
        0 => {
            let r = v.round();
            if (v - v.trunc()).abs() == 0.5 { 2.0 * (v / 2.0).round() } else { r }
        }
        1 => v.ceil(),
        2 => v.floor(),
        3 => v.trunc(),
        _ => v.round(),
    }
}
fn fpcr_mode(c: &Cpu) -> u32 {
    match (c.fpcr >> 22) & 3 {
        0 => 0,
        1 => 1,
        2 => 2,
        _ => 3,
    }
}

/// FP to integer with the architecture's saturation (NaN -> 0).
fn f_to_int(v: f64, mode: u32, signed: bool, sf: bool) -> u64 {
    if v.is_nan() {
        return 0;
    }
    let r = round_f64(v, mode);
    match (signed, sf) {
        (true, true) => {
            if r >= 9.223372036854775807e18 {
                i64::MAX as u64
            } else if r <= -9.223372036854775808e18 {
                i64::MIN as u64
            } else {
                r as i64 as u64
            }
        }
        (true, false) => (r.clamp(i32::MIN as f64, i32::MAX as f64) as i32) as u32 as u64,
        (false, true) => {
            if r <= 0.0 {
                0
            } else if r >= 1.8446744073709552e19 {
                u64::MAX
            } else {
                r as u64
            }
        }
        (false, false) => (r.clamp(0.0, u32::MAX as f64) as u32) as u64,
    }
}

fn vfp_expand_imm(imm8: u32, double: bool) -> u64 {
    let sign = (imm8 >> 7) as u64;
    let b6 = ((imm8 >> 6) & 1) as u64;
    let frac = (imm8 & 0x3F) as u64;
    if double {
        let exp = ((1 - b6) << 10) | (if b6 == 1 { 0xFF << 2 } else { 0 }) | ((imm8 as u64 >> 4) & 3);
        (sign << 63) | (exp << 52) | ((frac & 0xF) << 48)
    } else {
        let exp = ((1 - b6) << 7) | (if b6 == 1 { 0x1F << 2 } else { 0 }) | ((imm8 as u64 >> 4) & 3);
        (sign << 31) | (exp << 23) | ((frac & 0xF) << 19)
    }
}

/// Runs generated code at `entry` until it returns to the link register it
/// was called with. `call(cpu, addr)` runs a recompiled function (returns
/// the module's halt code); `inside(addr)` says whether an address is
/// generated code.
pub fn run(c: &mut Cpu, m: *mut u8, entry: u64, call: &mut dyn FnMut(&mut Cpu, u64) -> u32, inside: &dyn Fn(u64) -> bool) -> Result<Exit, String> {
    let ret_to = c.x[30];
    let mut pc = entry;
    let mut count: u64 = 0;
    // Leaving generated code for `target` (a branch, not a call).
    macro_rules! leave {
        ($target:expr, $link:expr) => {{
            let t: u64 = $target;
            if inside(t) {
                pc = t;
                continue;
            }
            if t == ret_to && !$link {
                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                return Ok(Exit::Returned);
            }
            // A jump to a recompiled function: it returns to x30 as a call.
            let code = call(c, t);
            if code != 0 || c.halt != 0 {
                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                return Ok(Exit::Halted);
            }
            if c.unwind != 0 {
                let u = c.unwind;
                if inside(u) {
                    c.unwind = 0;
                    pc = u;
                    continue;
                }
                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                return Ok(Exit::Unwind(u));
            }
            let back = c.x[30];
            if inside(back) {
                pc = back;
                continue;
            }
            if back == ret_to {
                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                return Ok(Exit::Returned);
            }
            c.unwind = back;
            EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
            return Ok(Exit::Unwind(back));
        }};
    }
    macro_rules! bad {
        ($w:expr) => {{
            EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
            return Err(format!("instruction 0x{:08x} at 0x{pc:x} is not interpreted", $w));
        }};
    }
    loop {
        let w = rd32(m, pc);
        count += 1;
        let op0 = bits(w, 25, 4);
        let next = pc + 4;
        match op0 {
            // ---------------- data processing (immediate)
            0b1000 | 0b1001 => {
                let sf = w >> 31 == 1;
                let rd = bits(w, 0, 5);
                let rn = bits(w, 5, 5);
                match bits(w, 23, 3) {
                    0b000 | 0b001 => {
                        // ADR / ADRP
                        let imm = sext(((bits(w, 5, 19) << 2) | bits(w, 29, 2)) as u64, 21);
                        let v = if w >> 31 == 1 { (pc & !0xFFF).wrapping_add(imm << 12) } else { pc.wrapping_add(imm) };
                        setx(c, rd, v);
                    }
                    0b010 => {
                        // ADD/SUB (immediate)
                        let op = bits(w, 30, 1);
                        let s = bits(w, 29, 1) == 1;
                        let mut imm = bits(w, 10, 12) as u64;
                        if bits(w, 22, 1) == 1 {
                            imm <<= 12;
                        }
                        let a = c.x[rn as usize]; // register 31 is SP here
                        let (r, f) = if op == 0 { add_with_carry(sf, a, imm, 0) } else { add_with_carry(sf, a, !imm, 1) };
                        let r = trunc(sf, r);
                        if s {
                            set_nzcv(c, f);
                            setx(c, rd, r);
                        } else {
                            c.x[rd as usize] = r; // SP as destination
                        }
                    }
                    0b100 => {
                        // logical (immediate)
                        let Some((imm, _)) = bit_masks(bits(w, 22, 1), bits(w, 10, 6), bits(w, 16, 6), true, if sf { 64 } else { 32 }) else { bad!(w) };
                        let a = trunc(sf, xr(c, rn));
                        let opc = bits(w, 29, 2);
                        let r = match opc {
                            0 | 3 => a & imm,
                            1 => a | imm,
                            _ => a ^ imm,
                        };
                        if opc == 3 {
                            set_nz(c, sf, r);
                            setx(c, rd, r);
                        } else {
                            c.x[rd as usize] = r; // AND/ORR/EOR may write SP
                        }
                    }
                    0b101 => {
                        // move wide
                        let hw = bits(w, 21, 2) * 16;
                        let imm = (bits(w, 5, 16) as u64) << hw;
                        let r = match bits(w, 29, 2) {
                            0 => !imm,
                            2 => imm,
                            3 => (xr(c, rd) & !(0xFFFFu64 << hw)) | imm,
                            _ => bad!(w),
                        };
                        setx(c, rd, trunc(sf, r));
                    }
                    0b110 => {
                        // bitfield
                        let size = if sf { 64 } else { 32 };
                        let (immr, imms) = (bits(w, 16, 6), bits(w, 10, 6));
                        let Some((wmask, tmask)) = bit_masks(bits(w, 22, 1), imms, immr, false, size) else { bad!(w) };
                        let src = trunc(sf, xr(c, rn));
                        let rot = ror(src, immr, size);
                        let r = match bits(w, 29, 2) {
                            0 => {
                                // SBFM
                                let bot = rot & wmask;
                                let top = if (src >> imms) & 1 == 1 { ones(size) } else { 0 };
                                (top & !tmask) | (bot & tmask)
                            }
                            1 => {
                                let dst = trunc(sf, xr(c, rd));
                                let bot = (dst & !wmask) | (rot & wmask);
                                (dst & !tmask) | (bot & tmask)
                            }
                            2 => rot & wmask & tmask,
                            _ => bad!(w),
                        };
                        setx(c, rd, trunc(sf, r));
                    }
                    _ => {
                        // EXTR
                        if bits(w, 29, 2) != 0 {
                            bad!(w);
                        }
                        let lsb = bits(w, 10, 6);
                        let (hi, lo) = (xr(c, rn), xr(c, bits(w, 16, 5)));
                        let r = if sf {
                            if lsb == 0 { lo } else { (lo >> lsb) | (hi << (64 - lsb)) }
                        } else {
                            let v = ((hi as u32 as u64) << 32) | lo as u32 as u64;
                            (v >> lsb) as u32 as u64
                        };
                        setx(c, rd, r);
                    }
                }
                pc = next;
            }
            // ---------------- branches, exceptions, system
            0b1010 | 0b1011 => {
                if bits(w, 26, 5) == 0b00101 {
                    // B / BL
                    let t = pc.wrapping_add(sext((bits(w, 0, 26) as u64) << 2, 28));
                    if w >> 31 == 1 {
                        c.x[30] = next;
                        if inside(t) {
                            pc = t;
                            continue;
                        }
                        let code = call(c, t);
                        if code != 0 || c.halt != 0 {
                            EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                            return Ok(Exit::Halted);
                        }
                        if c.unwind != 0 {
                            let u = c.unwind;
                            if inside(u) {
                                c.unwind = 0;
                                pc = u;
                                continue;
                            }
                            EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                            return Ok(Exit::Unwind(u));
                        }
                        pc = next;
                    } else {
                        leave!(t, false);
                    }
                } else if bits(w, 24, 8) == 0b01010100 {
                    // B.cond
                    if cond_holds(c, bits(w, 0, 4)) {
                        let t = pc.wrapping_add(sext((bits(w, 5, 19) as u64) << 2, 21));
                        leave!(t, false);
                    }
                    pc = next;
                } else if bits(w, 25, 6) == 0b011010 {
                    // CBZ / CBNZ
                    let sf = w >> 31 == 1;
                    let v = trunc(sf, xr(c, bits(w, 0, 5)));
                    if (v == 0) == (bits(w, 24, 1) == 0) {
                        let t = pc.wrapping_add(sext((bits(w, 5, 19) as u64) << 2, 21));
                        leave!(t, false);
                    }
                    pc = next;
                } else if bits(w, 25, 6) == 0b011011 {
                    // TBZ / TBNZ
                    let b = (bits(w, 31, 1) << 5) | bits(w, 19, 5);
                    let set = (xr(c, bits(w, 0, 5)) >> b) & 1 == 1;
                    if set == (bits(w, 24, 1) == 1) {
                        let t = pc.wrapping_add(sext((bits(w, 5, 14) as u64) << 2, 16));
                        leave!(t, false);
                    }
                    pc = next;
                } else if bits(w, 25, 7) == 0b1101011 {
                    // BR / BLR / RET
                    let opc = bits(w, 21, 4);
                    let t = xr(c, bits(w, 5, 5));
                    if bits(w, 10, 11) != 0b11111_000000 || bits(w, 0, 5) != 0 {
                        bad!(w);
                    }
                    match opc {
                        0 | 2 => leave!(t, false),
                        1 => {
                            c.x[30] = next;
                            if inside(t) {
                                pc = t;
                                continue;
                            }
                            let code = call(c, t);
                            if code != 0 || c.halt != 0 {
                                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                                return Ok(Exit::Halted);
                            }
                            if c.unwind != 0 {
                                let u = c.unwind;
                                if inside(u) {
                                    c.unwind = 0;
                                    pc = u;
                                    continue;
                                }
                                EXECUTED.fetch_add(count, std::sync::atomic::Ordering::Relaxed);
                                return Ok(Exit::Unwind(u));
                            }
                            pc = next;
                        }
                        _ => bad!(w),
                    }
                } else if bits(w, 22, 10) == 0b1101010100 {
                    // system
                    let l = bits(w, 21, 1);
                    let op0s = bits(w, 19, 2);
                    let rt = bits(w, 0, 5);
                    if op0s == 0 {
                        // hints, barriers, PSTATE: nothing to do here
                    } else {
                        // MRS / MSR (register): NZCV, FPCR, FPSR, TPIDR_EL0, TPIDRRO_EL0, CNTVCT
                        let key = bits(w, 5, 16);
                        const NZCV: u32 = 0b11_011_0100_0010_000;
                        const FPCR: u32 = 0b11_011_0100_0100_000;
                        const FPSR: u32 = 0b11_011_0100_0100_001;
                        const TPIDR: u32 = 0b11_011_1101_0000_010;
                        const TPIDRRO: u32 = 0b11_011_1101_0000_011;
                        if l == 1 {
                            let v = match key {
                                NZCV => ((c.n as u64) << 31) | ((c.z as u64) << 30) | ((c.c as u64) << 29) | ((c.v as u64) << 28),
                                FPCR => c.fpcr as u64,
                                FPSR => c.fpsr as u64,
                                TPIDR => c.tpidr_el0,
                                TPIDRRO => c.tpidrro_el0,
                                _ => bad!(w),
                            };
                            setx(c, rt, v);
                        } else {
                            let v = xr(c, rt);
                            match key {
                                NZCV => set_nzcv(c, [(v >> 31 & 1) as u8, (v >> 30 & 1) as u8, (v >> 29 & 1) as u8, (v >> 28 & 1) as u8]),
                                FPCR => {
                                    c.fpcr = v as u32;
                                    c.match_host_fp();
                                }
                                FPSR => c.fpsr = v as u32,
                                TPIDR => c.tpidr_el0 = v,
                                _ => bad!(w),
                            }
                        }
                    }
                    pc = next;
                } else {
                    bad!(w);
                }
            }
            // ---------------- loads and stores
            0b0100 | 0b0110 | 0b1100 | 0b1110 => {
                let rt = bits(w, 0, 5);
                let rn = bits(w, 5, 5);
                let vec = bits(w, 26, 1) == 1;
                if bits(w, 27, 3) == 0b011 {
                    // load literal
                    let a = pc.wrapping_add(sext((bits(w, 5, 19) as u64) << 2, 21));
                    let opc = bits(w, 30, 2);
                    if vec {
                        match opc {
                            0 => v_set(c, rt, rd32(m, a) as u64),
                            1 => v_set(c, rt, rd64(m, a)),
                            2 => c.q[rt as usize].d = [rd64(m, a), rd64(m, a + 8)],
                            _ => bad!(w),
                        }
                    } else {
                        match opc {
                            0 => setx(c, rt, rd32(m, a) as u64),
                            1 => setx(c, rt, rd64(m, a)),
                            2 => setx(c, rt, rd32(m, a) as i32 as i64 as u64),
                            _ => {} // PRFM
                        }
                    }
                    pc = next;
                    continue;
                }
                if bits(w, 27, 3) == 0b101 {
                    // load/store pair
                    let opc = bits(w, 30, 2);
                    let l = bits(w, 22, 1) == 1;
                    let idx = bits(w, 23, 2);
                    let rt2 = bits(w, 10, 5);
                    let (scale, signed) = if vec { (2 + opc, false) } else { (if opc & 2 != 0 { 3 } else { 2 }, opc == 1) };
                    let off = sext(bits(w, 15, 7) as u64, 7) << scale;
                    let base = c.x[rn as usize];
                    let a = if idx == 1 { base } else { base.wrapping_add(off) };
                    let size = 1u64 << scale;
                    if vec {
                        for (k, r) in [rt, rt2].into_iter().enumerate() {
                            let at = a + k as u64 * size;
                            if l {
                                match scale {
                                    2 => v_set(c, r, rd32(m, at) as u64),
                                    3 => v_set(c, r, rd64(m, at)),
                                    _ => c.q[r as usize].d = [rd64(m, at), rd64(m, at + 8)],
                                }
                            } else {
                                let d = unsafe { c.q[r as usize].d };
                                match scale {
                                    2 => wr32(m, at, d[0] as u32),
                                    3 => wr64(m, at, d[0]),
                                    _ => {
                                        wr64(m, at, d[0]);
                                        wr64(m, at + 8, d[1]);
                                    }
                                }
                            }
                        }
                    } else if l {
                        let (v1, v2) = if scale == 3 {
                            (rd64(m, a), rd64(m, a + 8))
                        } else if signed {
                            (rd32(m, a) as i32 as i64 as u64, rd32(m, a + 4) as i32 as i64 as u64)
                        } else {
                            (rd32(m, a) as u64, rd32(m, a + 4) as u64)
                        };
                        setx(c, rt, v1);
                        setx(c, rt2, v2);
                    } else {
                        let (v1, v2) = (xr(c, rt), xr(c, rt2));
                        if scale == 3 {
                            wr64(m, a, v1);
                            wr64(m, a + 8, v2);
                        } else {
                            wr32(m, a, v1 as u32);
                            wr32(m, a + 4, v2 as u32);
                        }
                    }
                    if idx == 1 || idx == 3 {
                        c.x[rn as usize] = base.wrapping_add(off);
                    }
                    pc = next;
                    continue;
                }
                if bits(w, 24, 6) == 0b001000 && !vec {
                    // exclusives / acquire-release (one thread at a time here: they always succeed)
                    let size = bits(w, 30, 2);
                    let l = bits(w, 22, 1) == 1;
                    let o2 = bits(w, 23, 1);
                    let rs = bits(w, 16, 5);
                    let a = c.x[rn as usize];
                    if bits(w, 21, 1) == 1 {
                        bad!(w); // pairs
                    }
                    if l {
                        let v = match size {
                            0 => rd8(m, a) as u64,
                            1 => rd16(m, a) as u64,
                            2 => rd32(m, a) as u64,
                            _ => rd64(m, a),
                        };
                        setx(c, rt, v);
                    } else {
                        let v = xr(c, rt);
                        match size {
                            0 => wr8(m, a, v as u8),
                            1 => wr16(m, a, v as u16),
                            2 => wr32(m, a, v as u32),
                            _ => wr64(m, a, v),
                        }
                        if o2 == 0 {
                            setx(c, rs, 0); // STXR status: success
                        }
                    }
                    pc = next;
                    continue;
                }
                if bits(w, 27, 3) != 0b111 {
                    bad!(w);
                }
                // load/store register: unsigned offset, imm9 forms, register offset
                let size = bits(w, 30, 2);
                let opc = bits(w, 22, 2);
                let base = c.x[rn as usize];
                let (scale, addr, wb) = {
                    let scale = if vec { if opc & 2 != 0 && size == 0 { 4 } else { size } } else { size };
                    if bits(w, 24, 1) == 1 {
                        (scale, base.wrapping_add((bits(w, 10, 12) as u64) << scale), None)
                    } else if bits(w, 21, 1) == 0 {
                        let imm = sext(bits(w, 12, 9) as u64, 9);
                        match bits(w, 10, 2) {
                            0 | 2 => (scale, base.wrapping_add(imm), None),
                            1 => (scale, base, Some(base.wrapping_add(imm))),
                            _ => (scale, base.wrapping_add(imm), Some(base.wrapping_add(imm))),
                        }
                    } else if bits(w, 10, 2) == 2 {
                        let option = bits(w, 13, 3);
                        let s = bits(w, 12, 1);
                        let off = extend(xr(c, bits(w, 16, 5)), option, if s == 1 { scale } else { 0 });
                        (scale, base.wrapping_add(off), None)
                    } else {
                        bad!(w);
                    }
                };
                if vec {
                    let load = opc & 1 == 1;
                    if load {
                        match scale {
                            0 => v_set(c, rt, rd8(m, addr) as u64),
                            1 => v_set(c, rt, rd16(m, addr) as u64),
                            2 => v_set(c, rt, rd32(m, addr) as u64),
                            3 => v_set(c, rt, rd64(m, addr)),
                            _ => c.q[rt as usize].d = [rd64(m, addr), rd64(m, addr + 8)],
                        }
                    } else {
                        let d = unsafe { c.q[rt as usize].d };
                        match scale {
                            0 => wr8(m, addr, d[0] as u8),
                            1 => wr16(m, addr, d[0] as u16),
                            2 => wr32(m, addr, d[0] as u32),
                            3 => wr64(m, addr, d[0]),
                            _ => {
                                wr64(m, addr, d[0]);
                                wr64(m, addr + 8, d[1]);
                            }
                        }
                    }
                } else {
                    match opc {
                        0 => {
                            let v = xr(c, rt);
                            match size {
                                0 => wr8(m, addr, v as u8),
                                1 => wr16(m, addr, v as u16),
                                2 => wr32(m, addr, v as u32),
                                _ => wr64(m, addr, v),
                            }
                        }
                        1 => {
                            let v = match size {
                                0 => rd8(m, addr) as u64,
                                1 => rd16(m, addr) as u64,
                                2 => rd32(m, addr) as u64,
                                _ => rd64(m, addr),
                            };
                            setx(c, rt, v);
                        }
                        2 => {
                            // signed to 64 bits (size 3: PRFM)
                            let v = match size {
                                0 => rd8(m, addr) as i8 as i64 as u64,
                                1 => rd16(m, addr) as i16 as i64 as u64,
                                2 => rd32(m, addr) as i32 as i64 as u64,
                                _ => {
                                    pc = next;
                                    continue;
                                }
                            };
                            setx(c, rt, v);
                        }
                        _ => {
                            let v = match size {
                                0 => rd8(m, addr) as i8 as i32 as u32 as u64,
                                1 => rd16(m, addr) as i16 as i32 as u32 as u64,
                                _ => bad!(w),
                            };
                            setx(c, rt, v);
                        }
                    }
                }
                if let Some(v) = wb {
                    c.x[rn as usize] = v;
                }
                pc = next;
            }
            // ---------------- data processing (register)
            0b0101 | 0b1101 => {
                let sf = w >> 31 == 1;
                let rd = bits(w, 0, 5);
                let rn = bits(w, 5, 5);
                let rm = bits(w, 16, 5);
                if bits(w, 24, 5) == 0b01010 {
                    // logical (shifted register)
                    let b = shift(sf, xr(c, rm), bits(w, 22, 2), bits(w, 10, 6));
                    let b = if bits(w, 21, 1) == 1 { trunc(sf, !b) } else { b };
                    let a = trunc(sf, xr(c, rn));
                    let opc = bits(w, 29, 2);
                    let r = match opc {
                        0 | 3 => a & b,
                        1 => a | b,
                        _ => a ^ b,
                    };
                    if opc == 3 {
                        set_nz(c, sf, r);
                    }
                    setx(c, rd, r);
                } else if bits(w, 24, 5) == 0b01011 {
                    // add/sub (shifted or extended register)
                    let op = bits(w, 30, 1);
                    let s = bits(w, 29, 1) == 1;
                    let (a, b, to_sp) = if bits(w, 21, 1) == 0 {
                        (xr(c, rn), shift(sf, xr(c, rm), bits(w, 22, 2), bits(w, 10, 6)), false)
                    } else {
                        let a = c.x[rn as usize]; // register 31 is SP here
                        (a, extend(xr(c, rm), bits(w, 13, 3), bits(w, 10, 3)), !s)
                    };
                    let (r, f) = if op == 0 { add_with_carry(sf, a, b, 0) } else { add_with_carry(sf, a, !b, 1) };
                    let r = trunc(sf, r);
                    if s {
                        set_nzcv(c, f);
                    }
                    if to_sp {
                        c.x[rd as usize] = r;
                    } else {
                        setx(c, rd, r);
                    }
                } else {
                    match bits(w, 21, 8) {
                        0b11010000 => {
                            // ADC / SBC
                            let (a, b) = (xr(c, rn), xr(c, rm));
                            let carry = c.c as u64;
                            let (r, f) = if bits(w, 30, 1) == 0 { add_with_carry(sf, a, b, carry) } else { add_with_carry(sf, a, !b, carry) };
                            if bits(w, 29, 1) == 1 {
                                set_nzcv(c, f);
                            }
                            setx(c, rd, trunc(sf, r));
                        }
                        0b11010010 => {
                            // CCMN / CCMP (register or immediate)
                            let a = xr(c, rn);
                            let b = if bits(w, 11, 1) == 1 { rm as u64 } else { xr(c, rm) };
                            if cond_holds(c, bits(w, 12, 4)) {
                                let (_, f) = if bits(w, 30, 1) == 1 { add_with_carry(sf, a, !b, 1) } else { add_with_carry(sf, a, b, 0) };
                                set_nzcv(c, f);
                            } else {
                                let nzcv = bits(w, 0, 4);
                                set_nzcv(c, [(nzcv >> 3) as u8 & 1, (nzcv >> 2) as u8 & 1, (nzcv >> 1) as u8 & 1, nzcv as u8 & 1]);
                            }
                        }
                        0b11010100 => {
                            // conditional select
                            let r = if cond_holds(c, bits(w, 12, 4)) {
                                xr(c, rn)
                            } else {
                                let b = xr(c, rm);
                                match (bits(w, 30, 1), bits(w, 10, 2)) {
                                    (0, 0) => b,
                                    (0, 1) => b.wrapping_add(1),
                                    (1, 0) => !b,
                                    (1, 1) => b.wrapping_neg(),
                                    _ => bad!(w),
                                }
                            };
                            setx(c, rd, trunc(sf, r));
                        }
                        0b11010110 => {
                            if bits(w, 30, 1) == 0 {
                                // two sources
                                let (a, b) = (trunc(sf, xr(c, rn)), trunc(sf, xr(c, rm)));
                                let r = match bits(w, 10, 6) {
                                    0b000010 => {
                                        if b == 0 { 0 } else { a / b }
                                    }
                                    0b000011 => {
                                        if b == 0 {
                                            0
                                        } else if sf {
                                            (a as i64).wrapping_div(b as i64) as u64
                                        } else {
                                            (a as u32 as i32).wrapping_div(b as u32 as i32) as u32 as u64
                                        }
                                    }
                                    0b001000 => shift(sf, a, 0, b as u32),
                                    0b001001 => shift(sf, a, 1, b as u32),
                                    0b001010 => shift(sf, a, 2, b as u32),
                                    0b001011 => shift(sf, a, 3, b as u32),
                                    _ => bad!(w),
                                };
                                setx(c, rd, trunc(sf, r));
                            } else {
                                // one source
                                let a = trunc(sf, xr(c, rn));
                                let r = match (bits(w, 10, 6), sf) {
                                    (0, true) => a.reverse_bits(),
                                    (0, false) => (a as u32).reverse_bits() as u64,
                                    (1, true) => {
                                        let mut r = 0u64;
                                        for i in 0..4 {
                                            r |= (((a >> (16 * i)) as u16).swap_bytes() as u64) << (16 * i);
                                        }
                                        r
                                    }
                                    (1, false) => {
                                        let x = a as u32;
                                        (((x & 0x00FF00FF) << 8) | ((x >> 8) & 0x00FF00FF)) as u64
                                    }
                                    (2, true) => {
                                        let lo = (a as u32).swap_bytes() as u64;
                                        let hi = ((a >> 32) as u32).swap_bytes() as u64;
                                        (hi << 32) | lo
                                    }
                                    (2, false) => (a as u32).swap_bytes() as u64,
                                    (3, true) => a.swap_bytes(),
                                    (4, true) => a.leading_zeros() as u64,
                                    (4, false) => (a as u32).leading_zeros() as u64,
                                    (5, true) => ((a ^ ((a as i64 >> 1) as u64)) << 1 | 1).leading_zeros() as u64,
                                    (5, false) => {
                                        let x = a as u32;
                                        ((x ^ ((x as i32 >> 1) as u32)) << 1 | 1).leading_zeros() as u64
                                    }
                                    _ => bad!(w),
                                };
                                setx(c, rd, r);
                            }
                        }
                        x if x >> 3 == 0b11011 => {
                            // three sources
                            let ra = bits(w, 10, 5);
                            let o0 = bits(w, 15, 1);
                            let (a, b, acc) = (xr(c, rn), xr(c, rm), xr(c, ra));
                            let r = match (bits(w, 21, 3), o0) {
                                (0, 0) => trunc(sf, acc.wrapping_add(a.wrapping_mul(b))),
                                (0, 1) => trunc(sf, acc.wrapping_sub(a.wrapping_mul(b))),
                                (1, 0) => acc.wrapping_add((a as i32 as i64).wrapping_mul(b as i32 as i64) as u64),
                                (1, 1) => acc.wrapping_sub((a as i32 as i64).wrapping_mul(b as i32 as i64) as u64),
                                (2, 0) => (((a as i64 as i128) * (b as i64 as i128)) >> 64) as u64,
                                (5, 0) => acc.wrapping_add((a as u32 as u64).wrapping_mul(b as u32 as u64)),
                                (5, 1) => acc.wrapping_sub((a as u32 as u64).wrapping_mul(b as u32 as u64)),
                                (6, 0) => (((a as u128) * (b as u128)) >> 64) as u64,
                                _ => bad!(w),
                            };
                            setx(c, rd, r);
                        }
                        _ => bad!(w),
                    }
                }
                pc = next;
            }
            // ---------------- scalar floating point and a little SIMD
            0b0111 | 0b1111 => {
                let rd = bits(w, 0, 5);
                let rn = bits(w, 5, 5);
                let rm = bits(w, 16, 5);
                if bits(w, 24, 8) == 0b0001_1110 && bits(w, 21, 1) == 1 || bits(w, 24, 8) == 0b1001_1110 && bits(w, 21, 1) == 1 {
                    let ty = bits(w, 22, 2); // 0 single, 1 double
                    if ty > 1 {
                        bad!(w);
                    }
                    let dbl = ty == 1;
                    let sf = w >> 31 == 1;
                    if bits(w, 10, 6) == 0 {
                        // conversions between FP and integer
                        let rmode = bits(w, 19, 2);
                        let opcode = bits(w, 16, 3);
                        let fv = |c: &Cpu| if dbl { d_get(c, rn) } else { s_get(c, rn) as f64 };
                        match (rmode, opcode) {
                            (0, 2) | (0, 3) => {
                                // SCVTF / UCVTF
                                let a = trunc(sf, xr(c, rn));
                                let v = if opcode == 2 {
                                    if sf { a as i64 as f64 } else { a as u32 as i32 as f64 }
                                } else {
                                    a as f64
                                };
                                if dbl {
                                    d_set(c, rd, v);
                                } else {
                                    // Directly from the integer, rounded once.
                                    let s = if opcode == 2 {
                                        if sf { a as i64 as f32 } else { a as u32 as i32 as f32 }
                                    } else if sf {
                                        a as f32
                                    } else {
                                        a as u32 as f32
                                    };
                                    s_set(c, rd, s);
                                }
                            }
                            (0, 6) => {
                                // FMOV to general
                                let v = unsafe { c.q[rn as usize].d[0] };
                                setx(c, rd, if dbl { v } else { v as u32 as u64 });
                            }
                            (0, 7) => {
                                let v = xr(c, rn);
                                v_set(c, rd, if dbl { v } else { v as u32 as u64 });
                            }
                            (_, 0) | (_, 1) | (0, 4) | (0, 5) => {
                                let mode = match (rmode, opcode) {
                                    (0, 4) | (0, 5) => 4,
                                    (0, _) => 0,
                                    (1, _) => 1,
                                    (2, _) => 2,
                                    _ => 3,
                                };
                                let signed = opcode & 1 == 0;
                                let v = f_to_int(fv(c), mode, signed, sf);
                                setx(c, rd, trunc(sf, v));
                            }
                            _ => bad!(w),
                        }
                        pc = next;
                        continue;
                    }
                    if bits(w, 10, 5) == 0b10000 {
                        // one source
                        let opcode = bits(w, 15, 6);
                        let a = if dbl { d_get(c, rn) } else { s_get(c, rn) as f64 };
                        match opcode {
                            0 => {
                                let v = unsafe { c.q[rn as usize].d[0] };
                                v_set(c, rd, if dbl { v } else { v as u32 as u64 });
                            }
                            1 => {
                                if dbl {
                                    d_set(c, rd, d_get(c, rn).abs())
                                } else {
                                    s_set(c, rd, s_get(c, rn).abs())
                                }
                            }
                            2 => {
                                if dbl {
                                    d_set(c, rd, -d_get(c, rn))
                                } else {
                                    s_set(c, rd, -s_get(c, rn))
                                }
                            }
                            3 => {
                                if dbl {
                                    d_set(c, rd, d_get(c, rn).sqrt())
                                } else {
                                    s_set(c, rd, s_get(c, rn).sqrt())
                                }
                            }
                            4 => s_set(c, rd, a as f32), // FCVT to single
                            5 => d_set(c, rd, a),        // FCVT to double
                            8..=15 if opcode != 13 => {
                                let mode = match opcode {
                                    8 => 0,
                                    9 => 1,
                                    10 => 2,
                                    11 => 3,
                                    12 => 4,
                                    _ => fpcr_mode(c),
                                };
                                if dbl {
                                    d_set(c, rd, round_f64(a, mode))
                                } else {
                                    s_set(c, rd, round_f64(s_get(c, rn) as f64, mode) as f32)
                                }
                            }
                            _ => bad!(w),
                        }
                        pc = next;
                        continue;
                    }
                    if bits(w, 10, 4) == 0b1000 {
                        // compare
                        let a = if dbl { d_get(c, rn) } else { s_get(c, rn) as f64 };
                        let b = if bits(w, 3, 1) == 1 { 0.0 } else if dbl { d_get(c, rm) } else { s_get(c, rm) as f64 };
                        set_nzcv(c, fcmp_flags(a, b));
                        pc = next;
                        continue;
                    }
                    if bits(w, 10, 3) == 0b100 {
                        // FMOV (immediate)
                        let v = vfp_expand_imm(bits(w, 13, 8), dbl);
                        v_set(c, rd, v);
                        pc = next;
                        continue;
                    }
                    match bits(w, 10, 2) {
                        1 => {
                            // FCCMP
                            let a = if dbl { d_get(c, rn) } else { s_get(c, rn) as f64 };
                            let b = if dbl { d_get(c, rm) } else { s_get(c, rm) as f64 };
                            if cond_holds(c, bits(w, 12, 4)) {
                                set_nzcv(c, fcmp_flags(a, b));
                            } else {
                                let nzcv = bits(w, 0, 4);
                                set_nzcv(c, [(nzcv >> 3) as u8 & 1, (nzcv >> 2) as u8 & 1, (nzcv >> 1) as u8 & 1, nzcv as u8 & 1]);
                            }
                        }
                        2 => {
                            // two sources
                            let op = bits(w, 12, 4);
                            if dbl {
                                let (a, b) = (d_get(c, rn), d_get(c, rm));
                                let r = match op {
                                    0 => a * b,
                                    1 => a / b,
                                    2 => a + b,
                                    3 => a - b,
                                    4 | 6 => a.max(b),
                                    5 | 7 => a.min(b),
                                    8 => -(a * b),
                                    _ => bad!(w),
                                };
                                d_set(c, rd, r);
                            } else {
                                let (a, b) = (s_get(c, rn), s_get(c, rm));
                                let r = match op {
                                    0 => a * b,
                                    1 => a / b,
                                    2 => a + b,
                                    3 => a - b,
                                    4 | 6 => a.max(b),
                                    5 | 7 => a.min(b),
                                    8 => -(a * b),
                                    _ => bad!(w),
                                };
                                s_set(c, rd, r);
                            }
                        }
                        3 => {
                            // FCSEL
                            let src = if cond_holds(c, bits(w, 12, 4)) { rn } else { rm };
                            let v = unsafe { c.q[src as usize].d[0] };
                            v_set(c, rd, if dbl { v } else { v as u32 as u64 });
                        }
                        _ => bad!(w),
                    }
                    pc = next;
                    continue;
                }
                if bits(w, 24, 8) == 0b0001_1111 {
                    // FMADD / FMSUB / FNMADD / FNMSUB
                    let ty = bits(w, 22, 2);
                    let ra = bits(w, 10, 5);
                    let o1 = bits(w, 21, 1);
                    let o0 = bits(w, 15, 1);
                    if ty == 1 {
                        let (a, b, acc) = (d_get(c, rn), d_get(c, rm), d_get(c, ra));
                        let r = match (o1, o0) {
                            (0, 0) => a.mul_add(b, acc),
                            (0, 1) => (-a).mul_add(b, acc),
                            (1, 0) => (-a).mul_add(b, -acc),
                            _ => a.mul_add(b, -acc),
                        };
                        d_set(c, rd, r);
                    } else if ty == 0 {
                        let (a, b, acc) = (s_get(c, rn), s_get(c, rm), s_get(c, ra));
                        let r = match (o1, o0) {
                            (0, 0) => a.mul_add(b, acc),
                            (0, 1) => (-a).mul_add(b, acc),
                            (1, 0) => (-a).mul_add(b, -acc),
                            _ => a.mul_add(b, -acc),
                        };
                        s_set(c, rd, r);
                    } else {
                        bad!(w);
                    }
                    pc = next;
                    continue;
                }
                // ORR Vd.16b/8b, Vn, Vm (MOV vector)
                if w & 0xBFE0_FC00 == 0x0EA0_1C00 {
                    let q = bits(w, 30, 1);
                    let (a, b) = unsafe { (c.q[rn as usize].d, c.q[rm as usize].d) };
                    c.q[rd as usize].d = [a[0] | b[0], if q == 1 { a[1] | b[1] } else { 0 }];
                    pc = next;
                    continue;
                }
                // MOVI Dd, #0 / Vd.2D, #0 (only zero)
                if w & 0xFFFF_FFE0 == 0x2F00_E400 || w & 0xFFFF_FFE0 == 0x6F00_E400 {
                    v_set(c, rd, 0);
                    pc = next;
                    continue;
                }
                // UMOV Wd/Xd, Vn.S[i]/D[i]; INS Vd.S[i]/D[i], Rn
                if w & 0xFFE0_FC00 == 0x0E00_3C00 || w & 0xFFE0_FC00 == 0x4E00_3C00 {
                    let imm5 = bits(w, 16, 5);
                    let d = unsafe { c.q[rn as usize].b };
                    let (size, idx) = if imm5 & 1 == 1 {
                        (1, imm5 >> 1)
                    } else if imm5 & 2 == 2 {
                        (2, imm5 >> 2)
                    } else if imm5 & 4 == 4 {
                        (4, imm5 >> 3)
                    } else {
                        (8, imm5 >> 4)
                    };
                    let mut v = 0u64;
                    for k in 0..size {
                        v |= (d[(idx * size + k) as usize] as u64) << (8 * k);
                    }
                    setx(c, rd, v);
                    pc = next;
                    continue;
                }
                if w & 0xFFE0_FC00 == 0x4E00_1C00 {
                    let imm5 = bits(w, 16, 5);
                    let v = xr(c, rn);
                    let (size, idx) = if imm5 & 1 == 1 {
                        (1, imm5 >> 1)
                    } else if imm5 & 2 == 2 {
                        (2, imm5 >> 2)
                    } else if imm5 & 4 == 4 {
                        (4, imm5 >> 3)
                    } else {
                        (8, imm5 >> 4)
                    };
                    let mut b = unsafe { c.q[rd as usize].b };
                    for k in 0..size {
                        b[(idx * size + k) as usize] = (v >> (8 * k)) as u8;
                    }
                    c.q[rd as usize].b = b;
                    pc = next;
                    continue;
                }
                bad!(w);
            }
            _ => bad!(w),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `code` at 0x1000 in a small memory; returns the CPU.
    fn exec(code: &[u32], setup: impl Fn(&mut Cpu)) -> Box<Cpu> {
        let mut mem = vec![0u8; 0x4000];
        for (i, w) in code.iter().enumerate() {
            mem[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_le_bytes());
        }
        let mut c = Cpu::boxed();
        c.x[30] = 0x9990;
        c.x[31] = 0x3800;
        setup(&mut c);
        let m = mem.as_mut_ptr();
        let mut call = |_: &mut Cpu, a: u64| -> u32 { panic!("call to 0x{a:x}") };
        let r = run(&mut c, m, 0x1000, &mut call, &|a| (0x1000..0x2000).contains(&a)).unwrap();
        assert!(matches!(r, Exit::Returned));
        c
    }

    #[test]
    fn integer_basics() {
        let c = exec(
            &[
                0xd28000a0, // movz x0, #5
                0x91000c00, // add x0, x0, #3
                0xf1002001, // subs x1, x0, #8
                0x1a9f17e2, // cset w2, eq
                0xd37cec03, // lsl x3, x0, #4
                0x12800005, // mov w5, #-1
                0x92401ca6, // and x6, x5, #0xff
                0x13017ca7, // asr w7, w5, #1
                0x9b037c08, // mul x8, x0, x3
                0xd65f03c0, // ret
            ],
            |_| {},
        );
        assert_eq!(c.x[0], 8);
        assert_eq!(c.x[1], 0);
        assert_eq!(c.x[2], 1);
        assert_eq!(c.x[3], 128);
        assert_eq!(c.x[5], 0xffff_ffff);
        assert_eq!(c.x[6], 0xff);
        assert_eq!(c.x[7], 0xffff_ffff);
        assert_eq!(c.x[8], 1024);
    }

    #[test]
    fn loads_stores_and_branches() {
        let c = exec(
            &[
                0xa9bf7bfd, // stp x29, x30, [sp, #-16]!
                0xd2800541, // mov x1, #42
                0xf90003e1, // str x1, [sp]
                0xf94003e2, // ldr x2, [sp]
                0xb4000062, // cbz x2, +12 (not taken)
                0x91000442, // add x2, x2, #1
                0x14000002, // b +8
                0xd2800002, // mov x2, #0 (skipped)
                0xa8c17bfd, // ldp x29, x30, [sp], #16
                0xd65f03c0, // ret
            ],
            |_| {},
        );
        assert_eq!(c.x[2], 43);
        assert_eq!(c.x[31], 0x3800);
        assert_eq!(c.x[30], 0x9990);
    }

    #[test]
    fn floating_point() {
        let c = exec(
            &[
                0x1e2e1000, // fmov s0, #1.0
                0x1e201801, // fdiv s1, s0, s0  -> 1.0
                0x1e212822, // fadd s2, s1, s1  -> 2.0
                0x1e22c043, // fcvt d3, s2
                0x9e780064, // fcvtzs x4, d3
                0x1e222020, // fcmp s1, s2 -> less
                0x1a9fa7e5, // cset w5, lt
                0xd65f03c0, // ret
            ],
            |_| {},
        );
        assert_eq!(c.x[4], 2);
        assert_eq!(c.x[5], 1);
    }
}
