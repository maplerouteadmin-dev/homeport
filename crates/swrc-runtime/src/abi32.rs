//! The HLE call ABI for 32-bit (AArch32) programs.
//!
//! Handlers are written for AArch64: integer arguments in X0-X7 (then the
//! stack, 8-byte slots at SP), floating-point ones in V0-V7, the result in
//! X0 (or V0), an indirect result pointer in X8. A 32-bit program calls the
//! same functions with the AAPCS hard-float convention: integer words in
//! r0-r3 then the stack (4-byte slots), 64-bit values in an even/odd
//! register pair or an 8-byte aligned stack slot, floats in s0-s15 and
//! doubles in d0-d7 (back-filling), a 64-bit result in r0:r1, an indirect
//! result pointer in r0 ahead of the arguments.
//!
//! So for a 32-bit process each handler call is wrapped: [`enter`] moves
//! the arguments to where an AArch64 handler reads them (X0-X7, V0-V7, X8,
//! X30 = the caller's LR, X31 = a stack area holding arguments 8 and up),
//! the handler runs unchanged (`Call::arg`, `farg`, fast functions reading
//! `cpu.x` directly), and [`leave`] puts the result in r0:r1 / s0 / d0 and
//! restores every other register as the caller had it (r4-r11 and d8-d15
//! are callee-saved in AAPCS but are where X4-X11 / V4-V7 live), then sets
//! x[15] = LR (the A32 code's return target, see `swrc_a32.h`).
//!
//! Where an argument sits depends on the whole signature (a 64-bit value
//! skips to an even register and pushes everything after it along), so a
//! handler with 64-bit arguments needs one: [`set_signature`], or the
//! built-in table [`BUILTIN`]. Without one every integer argument is taken
//! as a 32-bit word and every float as a single, which is right for most
//! functions: pointers, `size_t`, `int`, enums and `bool` are all one word.
//! The result needs nothing: r1 always gets the high half (it is scratch in
//! AAPCS), s0/d0 are where V0 is.
//!
//! Signature strings, one letter per argument in order:
//! `w` 32-bit word (pointer, int, size_t, enum, bool), `l` 64-bit integer,
//! `f` float, `d` double; a leading `>` marks an indirect result (struct
//! returned in memory). Spaces are ignored. E.g. nvnCommandBufferBindTexture
//! (cmd, stage, index, NVNtextureHandle) is `"wwwl"`.
//!
//! None of this runs for a 64-bit process: [`is_32bit`] is false and the
//! callers take exactly the old path.

use crate::cpu::{Cpu, VReg};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};

static AARCH32: AtomicBool = AtomicBool::new(false);

/// Whether the running program is 32-bit (set by the loader for "nso32").
#[inline]
pub fn is_32bit() -> bool {
    AARCH32.load(Ordering::Relaxed)
}

/// Marks the program 32-bit (before it starts, and before any host
/// function address is handed out: those must fit in 32 bits).
pub fn set_32bit(on: bool) {
    AARCH32.store(on, Ordering::Relaxed);
}

/// The size of a guest pointer (and `size_t`): 4 or 8.
#[inline]
pub fn ptr_size() -> u64 {
    if is_32bit() { 4 } else { 8 }
}

/// Integer arguments an AArch64 handler finds in registers (X0-X7), and
/// floating-point ones (V0-V7).
const A64_INT_REGS: usize = 8;
const A64_FP_REGS: usize = 8;

/// Where an integer-class argument is in a 32-bit call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loc {
    /// One core register.
    R(u8),
    /// A 64-bit value in r(n):r(n+1) (n even).
    Pair(u8),
    /// A word on the stack, at this offset from SP.
    Stack(u32),
    /// A 64-bit value on the stack (8-byte aligned offset).
    Stack64(u32),
}

/// Where a floating-point argument is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FLoc {
    /// s(n), n in 0..16.
    S(u8),
    /// d(n), n in 0..8.
    D(u8),
    /// A float on the stack.
    Stack(u32),
    /// A double on the stack.
    Stack64(u32),
}

/// Where each argument of a 32-bit call is, by class: `ints[i]` is the
/// argument a handler reads as `arg(i)`, `fps[i]` the one it reads as
/// `farg(i)` (AArch64 counts the two classes separately too).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// An indirect result pointer in r0 (the handler reads it as X8).
    pub sret: bool,
    pub ints: Vec<Loc>,
    pub fps: Vec<FLoc>,
    /// Whether an argument is double (the handler reads V(i).d[0] as f64).
    pub fp_double: Vec<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ty {
    W,
    L,
    F,
    D,
}

fn parse(sig: &str) -> Result<(bool, Vec<Ty>), String> {
    let mut sret = false;
    let mut out = Vec::new();
    for (i, ch) in sig.chars().enumerate() {
        match ch {
            '>' if i == 0 => sret = true,
            'w' | 'p' | 'i' => out.push(Ty::W),
            'l' => out.push(Ty::L),
            'f' => out.push(Ty::F),
            'd' => out.push(Ty::D),
            ' ' => {}
            _ => return Err(format!("signature {sig:?}: unknown letter {ch:?}")),
        }
    }
    Ok((sret, out))
}

impl Layout {
    /// The AAPCS hard-float layout of `sig`, extended with word and single
    /// arguments up to what an AArch64 handler can read from registers
    /// (8 of each), so a signature only has to go as far as its last
    /// argument that isn't a word or a float.
    pub fn of(sig: &str) -> Result<Layout, String> {
        let (sret, mut tys) = parse(sig)?;
        let ints = tys.iter().filter(|t| matches!(t, Ty::W | Ty::L)).count();
        let fps = tys.iter().filter(|t| matches!(t, Ty::F | Ty::D)).count();
        tys.extend(std::iter::repeat_n(Ty::W, A64_INT_REGS.saturating_sub(ints)));
        tys.extend(std::iter::repeat_n(Ty::F, A64_FP_REGS.saturating_sub(fps)));
        let mut l = Layout { sret, ints: Vec::new(), fps: Vec::new(), fp_double: Vec::new() };
        let mut ncrn: u8 = sret as u8;
        let mut nsaa: u32 = 0;
        let mut vfp_free: u16 = 0xFFFF;
        let mut vfp_done = false;
        for t in tys {
            match t {
                Ty::W => {
                    if ncrn < 4 {
                        l.ints.push(Loc::R(ncrn));
                        ncrn += 1;
                    } else {
                        l.ints.push(Loc::Stack(nsaa));
                        nsaa += 4;
                    }
                }
                Ty::L => {
                    ncrn = (ncrn + 1) & !1;
                    if ncrn <= 2 {
                        l.ints.push(Loc::Pair(ncrn));
                        ncrn += 2;
                    } else {
                        ncrn = 4;
                        nsaa = (nsaa + 7) & !7;
                        l.ints.push(Loc::Stack64(nsaa));
                        nsaa += 8;
                    }
                }
                Ty::F => {
                    let free = (!vfp_done).then(|| (0..16u8).find(|i| vfp_free & (1 << i) != 0)).flatten();
                    match free {
                        Some(i) => {
                            vfp_free &= !(1 << i);
                            l.fps.push(FLoc::S(i));
                        }
                        None => {
                            vfp_done = true;
                            l.fps.push(FLoc::Stack(nsaa));
                            nsaa += 4;
                        }
                    }
                    l.fp_double.push(false);
                }
                Ty::D => {
                    let free = (!vfp_done).then(|| (0..8u8).find(|i| vfp_free & (3 << (2 * i)) == 3 << (2 * i))).flatten();
                    match free {
                        Some(i) => {
                            vfp_free &= !(3 << (2 * i));
                            l.fps.push(FLoc::D(i));
                        }
                        None => {
                            vfp_done = true;
                            nsaa = (nsaa + 7) & !7;
                            l.fps.push(FLoc::Stack64(nsaa));
                            nsaa += 8;
                        }
                    }
                    l.fp_double.push(true);
                }
            }
        }
        Ok(l)
    }
}

/// The registers a call had before [`enter`], for [`leave`].
pub struct Saved {
    x: [u64; 32],
    q: [VReg; A64_FP_REGS],
}

/// Guest memory as [`enter`] needs it: word reads (0 where unmapped) and
/// 64-bit writes (the stack area for arguments past the eighth).
pub trait Mem {
    fn r32(&self, a: u64) -> u32;
    fn w64(&mut self, a: u64, v: u64);
}

/// Generated code's view: the reservation base.
pub struct Raw(pub *mut u8);

impl Mem for Raw {
    fn r32(&self, a: u64) -> u32 {
        if crate::memory::mapped_now(a, 4) { crate::hle::guest::r32(self.0, a) } else { 0 }
    }
    fn w64(&mut self, a: u64, v: u64) {
        if crate::memory::mapped_now(a, 8) {
            crate::hle::guest::w64(self.0, a, v)
        }
    }
}

impl Mem for crate::memory::GuestMemory {
    fn r32(&self, a: u64) -> u32 {
        self.read_u32(a).unwrap_or(0)
    }
    fn w64(&mut self, a: u64, v: u64) {
        let _ = self.write(a, &v.to_le_bytes());
    }
}

fn s_reg(q: &[VReg], n: u8) -> u32 {
    let n = n as usize;
    let d = unsafe { q[n / 4].d[(n % 4) / 2] };
    (d >> (32 * (n % 2))) as u32
}

fn d_reg(q: &[VReg], n: u8) -> u64 {
    let n = n as usize;
    unsafe { q[n / 2].d[n % 2] }
}

/// Moves a 32-bit call's arguments to where an AArch64 handler reads them
/// (see the module comment). Returns what [`leave`] needs.
pub fn enter(cpu: &mut Cpu, mem: &mut dyn Mem, l: &Layout) -> Saved {
    let saved = Saved { x: cpu.x, q: std::array::from_fn(|i| cpu.q[i]) };
    let reg = |r: u8| saved.x[r as usize] as u32 as u64;
    let sp = saved.x[13] as u32 as u64;
    let ints: Vec<u64> = l
        .ints
        .iter()
        .map(|loc| match *loc {
            Loc::R(r) => reg(r),
            Loc::Pair(r) => reg(r) | reg(r + 1) << 32,
            Loc::Stack(o) => mem.r32(sp + o as u64) as u64,
            Loc::Stack64(o) => mem.r32(sp + o as u64) as u64 | (mem.r32(sp + o as u64 + 4) as u64) << 32,
        })
        .collect();
    for (i, v) in ints.iter().take(A64_INT_REGS).enumerate() {
        cpu.x[i] = *v;
    }
    if l.sret {
        cpu.x[8] = reg(0);
    }
    cpu.x[30] = reg(14);
    cpu.x[31] = sp;
    // Arguments 8 and up: an AArch64 stack area below the caller's stack,
    // and the 32-bit SP below that, so guest code the handler calls keeps
    // off it.
    if ints.len() > A64_INT_REGS {
        let extra = &ints[A64_INT_REGS..];
        let area = (sp - 8 * extra.len() as u64 - 0x40) & !0xF;
        for (i, v) in extra.iter().enumerate() {
            mem.w64(area + 8 * i as u64, *v);
        }
        cpu.x[31] = area;
        cpu.x[13] = area - 0x40;
    }
    for (i, loc) in l.fps.iter().take(A64_FP_REGS).enumerate() {
        let bits = match *loc {
            FLoc::S(n) => s_reg(&saved.q, n) as u64,
            FLoc::D(n) => d_reg(&saved.q, n),
            FLoc::Stack(o) => mem.r32(sp + o as u64) as u64,
            FLoc::Stack64(o) => mem.r32(sp + o as u64) as u64 | (mem.r32(sp + o as u64 + 4) as u64) << 32,
        };
        cpu.q[i] = VReg { d: [bits, 0] };
    }
    saved
}

/// After the handler: its result to r0:r1 (and s0/d0, which are V0's low
/// half already), every other register back as the caller had it, x[15] =
/// LR. A declined call (`GuestCall::decline`: the original code runs next)
/// gets all of its registers back unchanged.
pub fn leave(cpu: &mut Cpu, saved: Saved, declined: bool) {
    let v = cpu.x[0];
    cpu.x = saved.x;
    let first = if declined { 0 } else { 1 };
    cpu.q[first..A64_FP_REGS].copy_from_slice(&saved.q[first..]);
    if declined {
        return;
    }
    cpu.x[0] = v as u32 as u64;
    cpu.x[1] = v >> 32;
    cpu.x[15] = cpu.x[14] as u32 as u64;
}

/// Signatures of functions with arguments that aren't words or singles
/// (64-bit integers, doubles) or with an indirect result, by name (host
/// functions without their "nvn:"-style prefix). The ones the 32-bit
/// titles brought up so far reach; the rest take the default.
///
/// NVN: NVNbufferAddress, NVNtextureHandle and the other handles,
/// NVNcommandHandle and timeouts are 64-bit; `size_t` and `ptrdiff_t`
/// (sizes, offsets, strides) are words in a 32-bit program. Results need
/// no signature.
pub const BUILTIN: &[(&str, &str)] = &[
    ("nvnSyncWait", "wl"),
    ("nvnDeviceFinalizeCommandHandle", "wl"),
    ("nvnEventBuilderSetStorage", "wwl"),
    ("nvnCommandBufferBindVertexBuffer", "wwlw"),
    ("nvnCommandBufferBindUniformBuffer", "wwwlw"),
    ("nvnCommandBufferBindStorageBuffer", "wwwlw"),
    ("nvnCommandBufferBindTransformFeedbackBuffer", "wwlw"),
    ("nvnCommandBufferBindTexture", "wwwl"),
    ("nvnCommandBufferBindImage", "wwwl"),
    ("nvnCommandBufferBindSeparateTexture", "wwwl"),
    ("nvnCommandBufferBindSeparateSampler", "wwwl"),
    ("nvnCommandBufferUpdateUniformBuffer", "wlwwww"),
    ("nvnCommandBufferDrawElements", "wwwwl"),
    ("nvnCommandBufferDrawElementsBaseVertex", "wwwwlw"),
    ("nvnCommandBufferDrawElementsInstanced", "wwwwlwww"),
    ("nvnCommandBufferDrawArraysIndirect", "wwl"),
    ("nvnCommandBufferDrawElementsIndirect", "wwwll"),
    ("nvnCommandBufferMultiDrawArraysIndirectCount", "wwllww"),
    ("nvnCommandBufferMultiDrawElementsIndirectCount", "wwwlllww"),
    ("nvnCommandBufferDispatchComputeIndirect", "wl"),
    ("nvnCommandBufferCopyBufferToBuffer", "wllww"),
    ("nvnCommandBufferCopyBufferToTexture", "wlwwww"),
    ("nvnCommandBufferCopyTextureToBuffer", "wwwwlw"),
    ("nvnCommandBufferClearBuffer", "wlww"),
    ("nvnCommandBufferReportCounter", "wwl"),
    ("nvnCommandBufferReportValue", "wwl"),
    ("nvnCommandBufferSaveZCullData", "wlw"),
    ("nvnCommandBufferRestoreZCullData", "wlw"),
    ("nvnCommandBufferSetRenderEnableConditional", "wwl"),
    ("nvnCommandBufferDrawTexture", "wlww"),
    // nn::movie (32-bit mangling: int64_t is `x`, size_t `j`).
    ("_ZN5movie7Decoder24SendInputBufferForDecodeEiiixj", "wwwwlw"),
    // The same through the runtime's own decoder vtable (movie.rs SLOTS).
    ("movie::Decoder::SendInputBufferForDecode", "wwwwlw"),
    ("_ZN5movie6Buffer12SetInt64DataEx", "wl"),
    ("_ZN5movie9MediaData8SetInt64EPKcx", "wwl"),
    ("_ZN5movie9MediaData9SetDoubleEPKcd", "wwd"),
];

/// Signatures added at run time (`set_signature`), by name.
static ADDED: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// Layouts by name, made on first use (leaked: a few hundred at most).
static LAYOUTS: LazyLock<RwLock<HashMap<String, &'static Layout>>> = LazyLock::new(Default::default);

static DEFAULT: LazyLock<Layout> = LazyLock::new(|| Layout::of("").expect("the empty signature parses"));

/// Gives function `name` (an SDK symbol, or a host function's name with or
/// without its prefix) the signature `sig`. Panics on a malformed one: the
/// strings are in the source.
pub fn set_signature(name: &str, sig: &str) {
    Layout::of(sig).unwrap_or_else(|e| panic!("{name}: {e}"));
    ADDED.lock().unwrap().insert(name.to_string(), sig.to_string());
    LAYOUTS.write().unwrap().remove(name);
}

/// The signature of `name`, if it has one.
pub fn signature(name: &str) -> Option<String> {
    let base = name.split_once(':').map_or(name, |(_, n)| n);
    let added = ADDED.lock().unwrap();
    for n in [name, base] {
        if let Some(s) = added.get(n) {
            return Some(s.clone());
        }
        if let Some((_, s)) = BUILTIN.iter().find(|(k, _)| *k == n) {
            return Some(s.to_string());
        }
    }
    None
}

/// The layout of a call to `name`.
pub fn layout(name: &str) -> &'static Layout {
    if let Some(l) = LAYOUTS.read().unwrap().get(name) {
        return l;
    }
    let l: &'static Layout = match signature(name) {
        Some(s) => Box::leak(Box::new(Layout::of(&s).expect("checked when added"))),
        None => &DEFAULT,
    };
    LAYOUTS.write().unwrap().insert(name.to_string(), l);
    l
}

/// Host function slots' layouts, for fast functions (no name at hand).
static SLOTS: [AtomicPtr<Layout>; crate::hle::FAST_SLOTS] = [const { AtomicPtr::new(std::ptr::null_mut()) }; crate::hle::FAST_SLOTS];

/// Records host function slot `i`'s name (32-bit programs only).
pub fn note_slot(i: usize, name: &str) {
    if is_32bit()
        && let Some(s) = SLOTS.get(i)
    {
        s.store(layout(name) as *const Layout as *mut Layout, Ordering::Release);
    }
}

/// The layout of host function slot `i`.
pub fn slot_layout(i: usize) -> &'static Layout {
    let p = SLOTS.get(i).map_or(std::ptr::null_mut(), |s| s.load(Ordering::Acquire));
    if p.is_null() { &DEFAULT } else { unsafe { &*p } }
}

/// Runs `f` (a handler) on a 32-bit call's arguments: [`enter`], `f`,
/// [`leave`]. `f` says whether it declined.
pub fn wrap(cpu: &mut Cpu, mem: &mut dyn Mem, l: &Layout, f: impl FnOnce(&mut Cpu) -> bool) {
    let saved = enter(cpu, mem, l);
    let declined = f(cpu);
    leave(cpu, saved, declined);
}

thread_local! {
    static TOP_RETURN: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// Whether `addr` is where the guest function the host is calling
/// ([`call_guest`]) on this thread returns to.
pub fn is_top_return(addr: u64) -> bool {
    TOP_RETURN.get() == addr
}

/// Calls guest code from a handler of a 32-bit program: `args` (words)
/// in r0-r3 and on the stack, LR and callee-saved registers as AAPCS
/// leaves them. `run` runs the function at `f` on `cpu`. Returns r0 and
/// the halt code.
pub fn call_guest(cpu: &mut Cpu, mem: &mut dyn Mem32, f: u64, args: &[u64], run: impl FnOnce(&mut Cpu, u64) -> u32) -> (u64, u32) {
    let saved_x = cpu.x;
    let sp = cpu.x[13] as u32 as u64;
    let stacked = args.len().saturating_sub(4);
    let new_sp = (sp - 4 * stacked as u64) & !7;
    for (i, a) in args.iter().enumerate() {
        if i < 4 {
            cpu.x[i] = *a as u32 as u64;
        } else {
            mem.w32(new_sp + 4 * (i as u64 - 4), *a as u32);
        }
    }
    cpu.x[13] = new_sp;
    // The callee returns to the LR it was entered with: through lazy binding
    // (rtld's resolver, whose own LR is a GOT address) that return reaches
    // the top of this run as an unwind no frame claims (host_missing).
    let prev = TOP_RETURN.replace(cpu.x[14] as u32 as u64);
    let code = run(cpu, f);
    TOP_RETURN.set(prev);
    let r = cpu.x[0] as u32 as u64;
    // r4-r11, SP and LR back (the callee keeps r4-r11; this keeps the
    // handler's own view of the marshalled X registers too).
    cpu.x = saved_x;
    (r, code)
}

/// Return addresses from a 32-bit program's frame-pointer chain (r11 =
/// fp, [fp] = the caller's fp, [fp + 4] = return address: clang's
/// `push {..., fp, lr}; add fp, sp, #n`), innermost first: LR, then up to
/// `depth` callers.
pub fn backtrace(mem: &dyn Mem, cpu: &Cpu, depth: usize) -> Vec<u64> {
    let mut out = vec![cpu.x[14] as u32 as u64];
    let mut fp = cpu.x[11] as u32 as u64;
    for _ in 0..depth {
        if fp == 0 || !fp.is_multiple_of(4) {
            break;
        }
        let (next, lr) = (mem.r32(fp) as u64, mem.r32(fp + 4) as u64);
        if lr == 0 {
            break;
        }
        out.push(lr);
        if next <= fp {
            break;
        }
        fp = next;
    }
    out
}

/// Word writes, for [`call_guest`]'s stack arguments.
pub trait Mem32 {
    fn w32(&mut self, a: u64, v: u32);
}

impl Mem32 for Raw {
    fn w32(&mut self, a: u64, v: u32) {
        if crate::memory::mapped_now(a, 4) {
            crate::hle::guest::w32(self.0, a, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_fill_r0_to_r3_then_the_stack() {
        let l = Layout::of("").unwrap();
        assert_eq!(&l.ints[..6], &[Loc::R(0), Loc::R(1), Loc::R(2), Loc::R(3), Loc::Stack(0), Loc::Stack(4)]);
        assert_eq!(l.ints.len(), 8);
        assert_eq!(l.fps.len(), 8);
        assert_eq!(l.fps[0], FLoc::S(0));
        assert_eq!(l.fps[7], FLoc::S(7));
    }

    #[test]
    fn a_64_bit_value_takes_an_even_pair() {
        // BindTexture(cmd, stage, index, handle): handle can't start at r3.
        let l = Layout::of("wwwl").unwrap();
        assert_eq!(&l.ints[..4], &[Loc::R(0), Loc::R(1), Loc::R(2), Loc::Stack64(0)]);
        // ...and no word goes back to r3 after it: the next is on the stack.
        assert_eq!(l.ints[4], Loc::Stack(8));
        // BindVertexBuffer(cmd, index, addr, size): addr in r2:r3.
        let l = Layout::of("wwlw").unwrap();
        assert_eq!(&l.ints[..4], &[Loc::R(0), Loc::R(1), Loc::Pair(2), Loc::Stack(0)]);
        // SyncWait(sync, timeout): r1 is skipped.
        let l = Layout::of("wl").unwrap();
        assert_eq!(&l.ints[..3], &[Loc::R(0), Loc::Pair(2), Loc::Stack(0)]);
        // DrawElementsIndirect(cmd, mode, type, index addr, indirect addr).
        let l = Layout::of("wwwll").unwrap();
        assert_eq!(&l.ints[..5], &[Loc::R(0), Loc::R(1), Loc::R(2), Loc::Stack64(0), Loc::Stack64(8)]);
        // A word on the stack, then a 64-bit value: 8-byte alignment.
        let l = Layout::of("wwwwwl").unwrap();
        assert_eq!(&l.ints[4..6], &[Loc::Stack(0), Loc::Stack64(8)]);
    }

    #[test]
    fn floats_back_fill() {
        // f, d, f: s0, d1 (s2-s3), s1 back-filled.
        let l = Layout::of("fdf").unwrap();
        assert_eq!(&l.fps[..3], &[FLoc::S(0), FLoc::D(1), FLoc::S(1)]);
        assert_eq!(&l.fp_double[..3], &[false, true, false]);
        // Integer and float classes count separately (as AArch64's do).
        let l = Layout::of("wfwf").unwrap();
        assert_eq!(&l.ints[..2], &[Loc::R(0), Loc::R(1)]);
        assert_eq!(&l.fps[..2], &[FLoc::S(0), FLoc::S(1)]);
    }

    #[test]
    fn vfp_overflow_goes_to_the_stack_and_stops_back_filling() {
        let sig = "d".repeat(8) + "fd";
        let l = Layout::of(&sig).unwrap();
        assert_eq!(l.fps[7], FLoc::D(7));
        assert_eq!(l.fps[8], FLoc::Stack(0));
        assert_eq!(l.fps[9], FLoc::Stack64(8));
    }

    #[test]
    fn indirect_result_takes_r0() {
        let l = Layout::of(">ww").unwrap();
        assert!(l.sret);
        assert_eq!(&l.ints[..4], &[Loc::R(1), Loc::R(2), Loc::R(3), Loc::Stack(0)]);
    }

    #[test]
    fn bad_letters_are_refused() {
        assert!(Layout::of("wq").is_err());
        assert!(Layout::of("w>").is_err());
    }

    #[test]
    fn builtin_signatures_parse() {
        for (n, s) in BUILTIN {
            Layout::of(s).unwrap_or_else(|e| panic!("{n}: {e}"));
        }
    }

    /// A flat little guest memory for the marshalling tests.
    struct Flat {
        base: u64,
        bytes: Vec<u8>,
    }
    impl Flat {
        fn new(base: u64, len: usize) -> Flat {
            Flat { base, bytes: vec![0; len] }
        }
        fn put32(&mut self, a: u64, v: u32) {
            let o = (a - self.base) as usize;
            self.bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        fn get64(&self, a: u64) -> u64 {
            let o = (a - self.base) as usize;
            u64::from_le_bytes(self.bytes[o..o + 8].try_into().unwrap())
        }
    }
    impl Mem for Flat {
        fn r32(&self, a: u64) -> u32 {
            let o = (a - self.base) as usize;
            self.bytes.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
        }
        fn w64(&mut self, a: u64, v: u64) {
            let o = (a - self.base) as usize;
            self.bytes[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
    }
    impl Mem32 for Flat {
        fn w32(&mut self, a: u64, v: u32) {
            self.put32(a, v)
        }
    }

    fn set_s(cpu: &mut Cpu, n: usize, v: f32) {
        let mut d = unsafe { cpu.q[n / 4].d };
        let lane = (n % 4) / 2;
        let shift = 32 * (n % 2);
        d[lane] = (d[lane] & !(0xFFFF_FFFFu64 << shift)) | (v.to_bits() as u64) << shift;
        cpu.q[n / 4] = VReg { d };
    }

    #[test]
    fn marshals_words_pairs_stack_and_floats() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        let sp = 0x1800u64;
        cpu.x[13] = sp;
        cpu.x[14] = 0x20_1234;
        // UpdateUniformBuffer(cmd, addr, bufferSize, offset, size, data)
        // = "wlwwww": cmd r0, addr r2:r3, then four stack words.
        cpu.x[0] = 0xAAAA_0000 | 0xFFFF_FFFF_0000_0000; // high garbage
        cpu.x[1] = 0xDEAD;
        cpu.x[2] = 0x5000_0000;
        cpu.x[3] = 0x0000_0012;
        for (i, v) in [0x100u32, 0x20, 0x40, 0x7777_0000].iter().enumerate() {
            mem.put32(sp + 4 * i as u64, *v);
        }
        cpu.x[4] = 0x4444; // r4 (callee-saved): must come back
        cpu.x[15] = 0;
        set_s(&mut cpu, 0, 1.5);
        set_s(&mut cpu, 1, -2.0);
        cpu.q[4] = VReg { d: [0x8888, 0x9999] }; // d8/d9: callee-saved
        let l = Layout::of("wlwwww").unwrap();
        let saved = enter(&mut cpu, &mut mem, &l);
        assert_eq!(&cpu.x[..6], &[0xAAAA_0000, 0x12_5000_0000, 0x100, 0x20, 0x40, 0x7777_0000]);
        assert_eq!(cpu.x[30], 0x20_1234);
        assert_eq!(cpu.x[31], sp);
        // farg(0), farg(1) as handlers read them.
        assert_eq!(f32::from_bits(unsafe { cpu.q[0].d[0] } as u32), 1.5);
        assert_eq!(f32::from_bits(unsafe { cpu.q[1].d[0] } as u32), -2.0);
        // The handler returns a 64-bit value and scribbles over registers.
        cpu.x[0] = 0x1_2345_6789;
        cpu.x[4] = 0;
        cpu.q[4] = VReg { d: [0, 0] };
        leave(&mut cpu, saved, false);
        assert_eq!(cpu.x[0], 0x2345_6789);
        assert_eq!(cpu.x[1], 1);
        assert_eq!(cpu.x[4], 0x4444);
        assert_eq!(cpu.x[13], sp);
        assert_eq!(unsafe { cpu.q[4].d }, [0x8888, 0x9999]);
        assert_eq!(cpu.x[15], 0x20_1234);
    }

    #[test]
    fn a_declined_call_gets_everything_back() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        cpu.x[13] = 0x1800;
        let before: Vec<u64> = (0..32).map(|i| 0x100 + i).collect();
        cpu.x.copy_from_slice(&before);
        cpu.x[13] = 0x1800;
        let x_before = cpu.x;
        cpu.q[0] = VReg { d: [0x3F80_0000_4000_0000, 7] };
        let saved = enter(&mut cpu, &mut mem, &Layout::of("wl").unwrap());
        assert_eq!(cpu.x[1], 0x103_0000_0102);
        cpu.x[0] = 1;
        leave(&mut cpu, saved, true);
        assert_eq!(cpu.x, x_before);
        assert_eq!(unsafe { cpu.q[0].d }, [0x3F80_0000_4000_0000, 7]);
    }

    #[test]
    fn doubles_and_singles_come_from_their_lanes() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        cpu.x[13] = 0x1800;
        // s0 = 3.0, d1 (q0 high half) = 0.25, s1 = 9.0 ("fdf").
        set_s(&mut cpu, 0, 3.0);
        set_s(&mut cpu, 1, 9.0);
        let mut d = unsafe { cpu.q[0].d };
        d[1] = 0.25f64.to_bits();
        cpu.q[0] = VReg { d };
        let saved = enter(&mut cpu, &mut mem, &Layout::of("fdf").unwrap());
        assert_eq!(f32::from_bits(unsafe { cpu.q[0].d[0] } as u32), 3.0);
        assert_eq!(f64::from_bits(unsafe { cpu.q[1].d[0] }), 0.25);
        assert_eq!(f32::from_bits(unsafe { cpu.q[2].d[0] } as u32), 9.0);
        // A float result in V0's low lane is s0 already.
        cpu.q[0] = VReg { d: [2.5f32.to_bits() as u64, 0] };
        leave(&mut cpu, saved, false);
        assert_eq!(f32::from_bits(unsafe { cpu.q[0].d[0] } as u32), 2.5);
    }

    #[test]
    fn arguments_past_the_eighth_go_to_an_a64_stack_area() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        let sp = 0x1800u64;
        cpu.x[13] = sp;
        for i in 0..4 {
            cpu.x[i] = i as u64;
        }
        for i in 0..6u32 {
            mem.put32(sp + 4 * i as u64, 4 + i);
        }
        let saved = enter(&mut cpu, &mut mem, &Layout::of("wwwwwwwwww").unwrap());
        assert_eq!(&cpu.x[..8], &[0, 1, 2, 3, 4, 5, 6, 7]);
        let area = cpu.x[31];
        assert!(area < sp && area % 16 == 0);
        assert_eq!(mem.get64(area), 8);
        assert_eq!(mem.get64(area + 8), 9);
        assert!(cpu.x[13] < area);
        leave(&mut cpu, saved, false);
        assert_eq!(cpu.x[13], sp);
    }

    #[test]
    fn indirect_result_pointer_is_x8() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        cpu.x[13] = 0x1800;
        cpu.x[0] = 0x9000;
        cpu.x[1] = 0x11;
        let saved = enter(&mut cpu, &mut mem, &Layout::of(">w").unwrap());
        assert_eq!(cpu.x[8], 0x9000);
        assert_eq!(cpu.x[0], 0x11);
        leave(&mut cpu, saved, false);
    }

    #[test]
    fn guest_calls_put_args_past_r3_on_the_stack() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        cpu.x[13] = 0x1800;
        cpu.x[5] = 0x55;
        let (r, code) = call_guest(&mut cpu, &mut mem, 0x4000, &[1, 2, 3, 0x1_0000_0004, 5, 6], |c, f| {
            assert_eq!(f, 0x4000);
            assert_eq!(&c.x[..4], &[1, 2, 3, 4]);
            assert_eq!(c.x[13], 0x1800 - 8);
            c.x[0] = 0xFFFF_FFFF_0000_0042;
            c.x[5] = 0;
            0
        });
        // The stacked words (the closure can't borrow `mem`).
        let sp = 0x1800u64 - 8;
        assert_eq!((mem.r32(sp), mem.r32(sp + 4)), (5, 6));
        assert_eq!((r, code), (0x42, 0));
        assert_eq!(cpu.x[5], 0x55);
        assert_eq!(cpu.x[13], 0x1800);
    }

    #[test]
    fn walks_the_32_bit_frame_chain() {
        let mut cpu = Cpu::boxed();
        let mut mem = Flat::new(0x1000, 0x1000);
        cpu.x[14] = 0x20_0100;
        cpu.x[11] = 0x1400;
        mem.put32(0x1400, 0x1500);
        mem.put32(0x1404, 0x20_0200);
        mem.put32(0x1500, 0);
        mem.put32(0x1504, 0x20_0300);
        assert_eq!(backtrace(&mem, &cpu, 8), vec![0x20_0100, 0x20_0200, 0x20_0300]);
    }

    #[test]
    fn signatures_are_found_with_or_without_a_prefix() {
        assert_eq!(signature("nvn:nvnCommandBufferBindTexture").as_deref(), Some("wwwl"));
        assert_eq!(signature("nvnCommandBufferBindTexture").as_deref(), Some("wwwl"));
        assert!(signature("nvn:nvnCommandBufferDrawArrays").is_none());
        set_signature("test:thing", "wd");
        assert_eq!(layout("test:thing").fps[0], FLoc::D(0));
        assert_eq!(layout("nothing at all"), &*DEFAULT);
    }
}
