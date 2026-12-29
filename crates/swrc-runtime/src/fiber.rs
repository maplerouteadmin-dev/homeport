//! nn::os fibers (Super Smash Bros. Ultimate's phx::Fiber jobs).
//!
//! The SDK switches fibers in one routine,
//! `nn::os::detail::DispatchFiberContext(FiberContext** save, FiberContext** to)`:
//! it pushes the callee-saved registers on the current stack, stores the
//! stack pointer in `*save`, loads `*to` as the new one, pops and returns.
//! A fiber not started yet has a context made by FiberImplByHorizon::
//! Initialize at the top of its stack: x0 (the FiberType) at +0, the entry
//! (the SDK's trampoline) as the return address at +0x60.
//!
//! Recompiled code can't return into the middle of a function on another
//! stack: a suspended fiber's C frames have to stay where they are. So
//! every guest fiber runs on a host fiber of its own (Windows fibers,
//! ucontext elsewhere) with a Cpu of its own, and DispatchFiberContext
//! becomes a switch between host fibers. A fiber may be resumed by another
//! guest thread: the thread's identity (user pointer, TLS registers) comes
//! over from the Cpu that switches to it. So do FPCR and FPSR: the routine
//! leaves them alone, so on the console a fiber goes on with whatever the
//! thread had set (flush-to-zero, say), and the host's setting has to follow
//! (a host fiber starts with the default, or comes back with its own).
//!
//! A 32-bit program's SDK does the same with 4-byte slots: Initialize puts
//! the context 0x68 below the stack top, r0 (the FiberType) at +0 and the
//! trampoline as the saved LR at +0x24; the handler gets its arguments the
//! AArch64 way (abi32.rs), so only the context layout differs here.

use crate::cpu::Cpu;
use crate::hle::{GuestCall, Hle};
use std::collections::HashMap;
use std::sync::Mutex;

pub const DISPATCH: &str = "_ZN2nn2os6detail20DispatchFiberContextEPPNS1_22FiberContextForHorizonES4_";

/// Host stack of a fiber (reserved, committed as used).
const HOST_STACK: usize = 16 << 20;

/// A suspended context: its host fiber and the Cpu its frames use.
#[derive(Clone, Copy)]
struct Parked {
    host: usize,
    cpu: usize,
    /// The cookie written to the slot when it was parked. A slot holding
    /// another value was given a new context (InitializeFiber again: phx
    /// reuses fibers for new jobs), and the parked one is dead.
    sp: u64,
}

/// A context slot's state.
#[derive(Clone, Copy)]
enum Slot {
    /// Its context is switching away right now: parked once the switch is
    /// done, by what runs next on that thread (`finish_park`). Another
    /// thread resuming it meanwhile waits: phx job threads take each
    /// other's fibers, and switching to a host fiber still running (or
    /// starting the slot's stack pointer as a new context) broke jobs.
    Parking,
    Parked(Parked),
}

/// Suspended contexts by the guest address of their `FiberContext*` slot
/// (the FiberType's, or a thread's own).
static PARKED: Mutex<Option<HashMap<u64, Slot>>> = Mutex::new(None);

std::thread_local! {
    /// The context this thread just switched away from, to be parked.
    /// (slot, context, finished): a finished one is dropped, not parked.
    static PENDING: std::cell::Cell<Option<(u64, Parked, bool)>> = const { std::cell::Cell::new(None) };
}

/// Parks the context this thread switched away from (run right after
/// every switch lands, on the fiber now running). Not inlined, nor is
/// anything else touching a thread-local here: a host fiber moves between
/// threads at a switch, and the compiler may otherwise reuse the
/// thread-local's address from before it.
#[inline(never)]
fn finish_park() {
    if let Some((save, p, finished)) = PENDING.with(|c| c.take()) {
        let mut g = PARKED.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        if finished {
            // Its slot is the game's to initialize again; the host fiber
            // (suspended now) never runs again.
            if matches!(map.get(&save), Some(Slot::Parking)) {
                map.remove(&save);
            }
            drop(g);
            DEAD.lock().unwrap().insert(p.host);
            os::delete(p.host);
        } else {
            map.insert(save, Slot::Parked(p));
        }
    }
}

/// Host fibers deleted (debugging: none may be switched to again).
static DEAD: std::sync::LazyLock<Mutex<std::collections::HashSet<usize>>> = std::sync::LazyLock::new(Default::default);

/// The entry (the SDK's fiber trampoline) of each running fiber, by its Cpu.
static ENTRIES: std::sync::LazyLock<Mutex<HashMap<usize, u64>>> = std::sync::LazyLock::new(Default::default);

/// The body of a host fiber made by `spawn_host`.
pub type HostBody = Box<dyn FnOnce()>;

/// A new host fiber that runs `body` once switched to (`switch_host`). The
/// body must never return: it ends by switching away for good.
pub fn spawn_host(body: HostBody) -> usize {
    os::create_fn(Box::new(body))
}

/// This thread's host fiber now.
pub fn current_host() -> usize {
    os::current()
}

/// Frees a host fiber made by `spawn_host` that will never run again.
pub fn delete_host(f: usize) {
    os::delete(f)
}

/// Switches this thread to host fiber `to`; returns when switched back.
pub fn switch_host(to: usize) {
    os::switch(to)
}

/// What a new host fiber starts with.
struct Start {
    cpu: Box<Cpu>,
    entry: u64,
    run: crate::hle::RawRunner,
}

pub fn install(h: &mut Hle) {
    h.register_guest(DISPATCH, dispatch);
    // SWRC_THROWLOG=1 (with __cxa_throw under hle_try in recomp.toml): each
    // C++ throw, its type and where from; the throw itself then goes on.
    if crate::env_flag!("SWRC_THROWLOG") {
        h.register_guest("__cxa_throw", |c: &mut GuestCall| {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
                let (m, tinfo) = (c.m, c.cpu.x[1]);
                let name_ptr = if tinfo != 0 { rdp(m, tinfo + crate::abi32::ptr_size()) } else { 0 };
                let mut name = String::new();
                if name_ptr != 0 {
                    for i in 0..120u64 {
                        let b = unsafe { *m.add((name_ptr + i) as usize) };
                        if b == 0 {
                            break;
                        }
                        name.push(b as char);
                    }
                }
                eprintln!(
                    "[throw] {name} (object {:x}, typeinfo {tinfo:x}) from {:x}, sp {:x}",
                    c.cpu.x[0], c.cpu.x[30], c.cpu.x[31]
                );
            }
            c.decline();
        });
    }
}

fn rd64(m: *mut u8, a: u64) -> u64 {
    unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u64) }
}
fn wr64(m: *mut u8, a: u64, v: u64) {
    unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u64, v) }
}
/// A guest pointer: 4 bytes in a 32-bit program.
fn rdp(m: *mut u8, a: u64) -> u64 {
    if crate::abi32::is_32bit() { unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u32) as u64 } } else { rd64(m, a) }
}
fn wrp(m: *mut u8, a: u64, v: u64) {
    if crate::abi32::is_32bit() {
        unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u32, v as u32) }
    } else {
        wr64(m, a, v)
    }
}

/// The thread identity a fiber takes from the Cpu that resumes it.
fn take_identity(to: &mut Cpu, from: &Cpu) {
    to.user = from.user;
    to.tpidr_el0 = from.tpidr_el0;
    to.tpidrro_el0 = from.tpidrro_el0;
    to.fpcr = from.fpcr;
    to.fpsr = from.fpsr;
    to.excl_valid = 0;
    to.halt = from.halt;
}

#[inline(never)]
fn set_pending(save: u64, p: Parked, finished: bool) {
    PENDING.with(|c| c.set(Some((save, p, finished))));
}

fn dispatch(call: &mut GuestCall) {
    let m = call.m;
    let (save, to) = (call.cpu.x[0], call.cpu.x[1]);
    let me = os::current();
    // The fiber running this is alive: a thread turned into a host fiber
    // (ConvertThreadToFiber) can get the address of one deleted before, and
    // was then reported as "resuming deleted host" each time it was resumed
    // (Legends: Z-A, hundreds of times, harmless).
    {
        let mut dead = DEAD.lock().unwrap();
        if dead.remove(&me) && crate::env_flag!("SWRC_FIBERLOG") {
            eprintln!("[fiber] host {me:x} (running) had a deleted fiber's address");
        }
    }
    let my_cpu: *mut Cpu = call.cpu;
    // *save gets a cookie only this switch writes (misaligned: no context
    // InitializeFiber makes can equal it), so a slot given a new context
    // is told apart exactly. Only DispatchFiberContext (this) reads it.
    static COOKIE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut cookie = 0xF1BE_0000_0000_0001 | (COOKIE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 4);
    if crate::abi32::is_32bit() {
        // A 4-byte slot: still misaligned, so never a real context.
        cookie = cookie as u32 as u64 | 1;
    }
    // A fiber whose function has returned switches away from the SDK's
    // trampoline (the entry it was started at) for good. It marks itself
    // finished first, so another thread may already have initialized its
    // slot for a new job: that context is left alone, and the fiber isn't
    // parked (resuming it ran the trampoline past its end).
    let entry = ENTRIES.lock().unwrap().get(&(my_cpu as usize)).copied();
    let finished = entry.is_some_and(|e| call.cpu.x[30] >= e && call.cpu.x[30] < e + 0x100);
    if crate::env_flag!("SWRC_FIBERLOG") {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if finished || N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 40 {
            eprintln!(
                "[fiber] save {save:x} to {to:x} x30 {:x} cpu {:x} entry {entry:x?} finished {finished}",
                call.cpu.x[30], my_cpu as usize
            );
        }
    }
    if !finished {
        wrp(m, save, cookie);
    }
    let parked = Parked { host: me, cpu: my_cpu as usize, sp: cookie };
    let next = loop {
        let mut g = PARKED.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        match map.get(&to).copied() {
            // Still switching away on another thread: wait for it.
            Some(Slot::Parking) if to != save => {
                drop(g);
                std::thread::yield_now();
                continue;
            }
            Some(Slot::Parked(p)) => {
                map.remove(&to);
                map.insert(save, Slot::Parking);
                if rdp(m, to) != p.sp {
                    // Re-initialized: its old host fiber is never resumed.
                    DEAD.lock().unwrap().insert(p.host);
                    os::delete(p.host);
                    break None;
                }
                break Some(p);
            }
            _ => {
                map.remove(&to);
                map.insert(save, Slot::Parking);
                break None;
            }
        }
    };
    set_pending(save, parked, finished);
    match next {
        Some(p) => {
            if DEAD.lock().unwrap().contains(&p.host) {
                eprintln!("[fiber] BUG: resuming deleted host {:x} for slot {to:x}", p.host);
            }
            let cpu = unsafe { &mut *(p.cpu as *mut Cpu) };
            take_identity(cpu, call.cpu);
            os::switch(p.host);
        }
        None => {
            // Not started yet: its context, as Initialize left it.
            let ctx = rdp(m, to);
            // A bitwise copy (registers and raw pointers only).
            let mut cpu = Box::new(unsafe { std::ptr::read(&*call.cpu as *const Cpu) });
            cpu.x = [0; 32];
            let entry = if crate::abi32::is_32bit() {
                cpu.x[0] = rdp(m, ctx);
                cpu.x[13] = ctx + 0x68;
                rdp(m, ctx + 0x24)
            } else {
                cpu.x[0] = rd64(m, ctx);
                cpu.x[31] = ctx + 0xf0;
                rd64(m, ctx + 0x60)
            };
            cpu.unwind = 0;
            cpu.jmp = std::ptr::null_mut();
            // Every new context starts at the SDK's trampoline: another
            // entry means `to` wasn't a fresh context (a race on the slot).
            static FIRST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let first = FIRST.compare_exchange(0, entry, std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed);
            if let Err(t) = first
                && t != entry
            {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20 {
                    eprintln!(
                        "[fiber] BUG: new context in slot {to:x} starts at {entry:x}, not the trampoline {t:x}: ctx {ctx:x} x0 {:x} (save {save:x})",
                        rdp(m, ctx)
                    );
                }
            }
            let start = Box::new(Start { cpu, entry, run: call.env.raw_runner() });
            let f = os::create(start);
            // A new host fiber may reuse a deleted one's address.
            DEAD.lock().unwrap().remove(&f);
            os::switch(f);
        }
    }
    // Back here: someone switched to `save`. Our Cpu took that thread's
    // identity; callee-saved registers are as we left them. The context
    // that switched to us is parked now.
    finish_park();
    call.cpu.match_host_fp();
    crate::crash::set_current(my_cpu);
    if finished {
        eprintln!("[fiber] BUG: finished fiber resumed: save {save:x} to {to:x} cpu {:x}", my_cpu as usize);
    }
    call.cpu.unwind = 0;
    let _ = me;
}

/// The body of every host fiber: run the guest fiber until it ends (it
/// never returns on the console: CallFiberFunction switches away).
fn run_fiber(start: Box<Start>) {
    finish_park();
    let Start { mut cpu, entry, run } = *start;
    crate::crash::set_current(&*cpu);
    ENTRIES.lock().unwrap().insert(&*cpu as *const Cpu as usize, entry);
    let code = run.run(&mut cpu, entry);
    eprintln!(
        "swrc: a fiber's entry 0x{entry:x} returned (halt {code}); its thread stops [x30 {:x} sp {:x} unwind {:x} cpu {:x}]",
        cpu.x[30], cpu.x[31], cpu.unwind, &*cpu as *const Cpu as usize
    );
    // The whole program is stopping (a fatal error, an exit, or
    // ExecuteProgram handing over to another program of the title: Kingdom
    // Hearts II going back to the collection's menu halts its fibers this
    // way). A host fiber can't return, but this thread's own context can:
    // it is resumed halted, unwinds and ends the thread, and the run ends
    // and says why. If that context isn't parked here (another thread runs
    // it), the process stops as before.
    if (code == crate::cpu::halt::FATAL || code == crate::cpu::halt::EXIT_PROCESS) && go_home(&cpu, code) {
        unreachable!("a stopped fiber was resumed");
    }
    std::process::exit(101);
}

/// Switches from a stopped fiber to this thread's own context, halted with
/// `code`, if it is parked; the fiber is dropped. False if it isn't parked.
#[inline(never)]
fn go_home(cpu: &Cpu, code: u32) -> bool {
    let (home, me) = (os::home(), os::current());
    if home == 0 || home == me {
        return false;
    }
    let found = {
        let mut g = PARKED.lock().unwrap();
        let map = g.get_or_insert_with(HashMap::new);
        let slot = map.iter().find(|(_, s)| matches!(s, Slot::Parked(p) if p.host == home)).map(|(k, _)| *k);
        slot.and_then(|k| match map.remove(&k) {
            Some(Slot::Parked(p)) => Some(p),
            _ => None,
        })
    };
    let Some(p) = found else { return false };
    let to = unsafe { &mut *(p.cpu as *mut Cpu) };
    to.halt = code;
    // Dropped once the switch lands (slot 0 is no slot).
    set_pending(0, Parked { host: me, cpu: cpu as *const Cpu as usize, sp: 0 }, true);
    eprintln!("swrc: the thread goes back to its own context to stop");
    os::switch(p.host);
    true
}

#[cfg(windows)]
mod os {
    use super::{HOST_STACK, Start};
    use std::cell::Cell;
    use std::ffi::c_void;
    use windows_sys::Win32::System::Threading::{ConvertThreadToFiber, CreateFiber, SwitchToFiber};

    thread_local! {
        static CURRENT: Cell<usize> = const { Cell::new(0) };
        static HOME: Cell<usize> = const { Cell::new(0) };
    }

    /// This thread's current host fiber (the thread turned into one first).
    #[inline(never)]
    pub fn current() -> usize {
        CURRENT.with(|c| {
            if c.get() == 0 {
                let f = unsafe { ConvertThreadToFiber(std::ptr::null()) };
                assert!(!f.is_null(), "ConvertThreadToFiber failed");
                c.set(f as usize);
                HOME.with(|h| h.set(f as usize));
            }
            c.get()
        })
    }

    /// The host fiber this thread was turned into (its own context), 0 if
    /// it never switched.
    #[inline(never)]
    pub fn home() -> usize {
        HOME.with(|h| h.get())
    }

    #[inline(never)]
    pub fn switch(to: usize) {
        CURRENT.with(|c| c.set(to));
        unsafe { SwitchToFiber(to as *const c_void) };
        // Resumed (maybe on another thread): we are this thread's fiber now.
    }

    unsafe extern "system" fn entry(p: *mut c_void) {
        let start = unsafe { Box::from_raw(p as *mut Start) };
        super::run_fiber(start);
    }

    /// Frees a host fiber that will never run again (its Cpu is leaked:
    /// it lived in the fiber's frames).
    pub fn delete(f: usize) {
        unsafe { windows_sys::Win32::System::Threading::DeleteFiber(f as *const c_void) };
    }

    pub fn create(start: Box<Start>) -> usize {
        let f = unsafe { CreateFiber(HOST_STACK, Some(entry), Box::into_raw(start) as *const c_void) };
        assert!(!f.is_null(), "CreateFiber failed");
        f as usize
    }

    unsafe extern "system" fn entry_fn(p: *mut c_void) {
        let f = unsafe { Box::from_raw(p as *mut super::HostBody) };
        (*f)();
        unreachable!("a host fiber's body returned");
    }

    pub fn create_fn(f: Box<super::HostBody>) -> usize {
        let f = unsafe { CreateFiber(HOST_STACK, Some(entry_fn), Box::into_raw(f) as *const c_void) };
        assert!(!f.is_null(), "CreateFiber failed");
        f as usize
    }
}

#[cfg(unix)]
mod os {
    use super::{HOST_STACK, Start};
    use std::cell::Cell;

    /// One host context: a ucontext and, for fibers, the stack under it.
    struct Ctx {
        uc: libc::ucontext_t,
        _stack: Vec<u8>,
    }

    thread_local! {
        static CURRENT: Cell<usize> = const { Cell::new(0) };
        static HOME: Cell<usize> = const { Cell::new(0) };
    }

    #[inline(never)]
    pub fn current() -> usize {
        CURRENT.with(|c| {
            if c.get() == 0 {
                let ctx = Box::new(Ctx { uc: unsafe { std::mem::zeroed() }, _stack: Vec::new() });
                c.set(Box::into_raw(ctx) as usize);
                HOME.with(|h| h.set(c.get()));
            }
            c.get()
        })
    }

    /// The context this thread started in (its own), 0 if it never switched.
    #[inline(never)]
    pub fn home() -> usize {
        HOME.with(|h| h.get())
    }

    #[inline(never)]
    pub fn switch(to: usize) {
        let from = current();
        CURRENT.with(|c| c.set(to));
        unsafe {
            let (f, t) = (&mut (*(from as *mut Ctx)).uc, &(*(to as *mut Ctx)).uc);
            libc::swapcontext(f, t);
        }
    }

    extern "C" fn entry(lo: u32, hi: u32) {
        let p = ((hi as usize) << 32) | lo as usize;
        let start = unsafe { Box::from_raw(p as *mut Start) };
        super::run_fiber(start);
    }

    /// A context that will never run again: freed with its stack.
    pub fn delete(f: usize) {
        drop(unsafe { Box::from_raw(f as *mut Ctx) });
    }

    pub fn create(start: Box<Start>) -> usize {
        let mut ctx = Box::new(Ctx { uc: unsafe { std::mem::zeroed() }, _stack: vec![0u8; HOST_STACK] });
        let p = Box::into_raw(start) as usize;
        unsafe {
            libc::getcontext(&mut ctx.uc);
            ctx.uc.uc_stack.ss_sp = ctx._stack.as_mut_ptr() as *mut libc::c_void;
            ctx.uc.uc_stack.ss_size = HOST_STACK;
            ctx.uc.uc_link = std::ptr::null_mut();
            let f: extern "C" fn(u32, u32) = entry;
            libc::makecontext(&mut ctx.uc, std::mem::transmute::<extern "C" fn(u32, u32), extern "C" fn()>(f), 2, p as u32, (p >> 32) as u32);
        }
        Box::into_raw(ctx) as usize
    }

    extern "C" fn entry_fn(lo: u32, hi: u32) {
        let p = ((hi as usize) << 32) | lo as usize;
        let f = unsafe { Box::from_raw(p as *mut super::HostBody) };
        (*f)();
        unreachable!("a host fiber's body returned");
    }

    pub fn create_fn(body: Box<super::HostBody>) -> usize {
        let mut ctx = Box::new(Ctx { uc: unsafe { std::mem::zeroed() }, _stack: vec![0u8; HOST_STACK] });
        let p = Box::into_raw(body) as usize;
        unsafe {
            libc::getcontext(&mut ctx.uc);
            ctx.uc.uc_stack.ss_sp = ctx._stack.as_mut_ptr() as *mut libc::c_void;
            ctx.uc.uc_stack.ss_size = HOST_STACK;
            ctx.uc.uc_link = std::ptr::null_mut();
            let f: extern "C" fn(u32, u32) = entry_fn;
            libc::makecontext(&mut ctx.uc, std::mem::transmute::<extern "C" fn(u32, u32), extern "C" fn()>(f), 2, p as u32, (p >> 32) as u32);
        }
        Box::into_raw(ctx) as usize
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::cpu::host_fp;

    /// Guest addresses: two context slots, and the new fiber's context.
    const THREAD: u64 = 0x10;
    const FIBER: u64 = 0x20;
    const CONTEXT: u64 = 0x100;
    const FZ: u32 = 1 << 24;
    const TOWARD_ZERO: u32 = 3 << 22;

    /// What each side found after each switch: (FPCR, MXCSR without its
    /// exception flags).
    static SEEN: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

    struct Env;
    impl crate::hle::GuestEnv for Env {
        fn with_kernel(&self, _: &mut dyn FnMut(&mut crate::kernel::Kernel)) {
            unreachable!()
        }
        fn raw_runner(&self) -> crate::hle::RawRunner {
            crate::hle::RawRunner { run_fn: fiber, mem: MEM.load(std::sync::atomic::Ordering::SeqCst) }
        }
        fn run(&self, _: &mut Cpu, _: u64) -> u32 {
            unreachable!()
        }
    }
    static MEM: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// DispatchFiberContext(save, to), then what it left.
    fn switch(cpu: &mut Cpu, m: *mut u8, save: u64, to: u64) {
        (cpu.x[0], cpu.x[1]) = (save, to);
        dispatch(&mut GuestCall { cpu, m, name: DISPATCH, env: &Env, declined: false });
        SEEN.lock().unwrap().push((cpu.fpcr, host_fp::get() & !0x3F));
    }

    fn write_fpcr(cpu: &mut Cpu, v: u32) {
        cpu.fpcr = v;
        host_fp::set(host_fp::of_fpcr(v));
    }

    /// The fiber's guest code.
    unsafe extern "C" fn fiber(cpu: *mut Cpu, m: *mut u8, _: u64) -> u32 {
        let cpu = unsafe { &mut *cpu };
        SEEN.lock().unwrap().push((cpu.fpcr, host_fp::get() & !0x3F));
        write_fpcr(cpu, TOWARD_ZERO);
        loop {
            switch(cpu, m, FIBER, THREAD);
        }
    }

    /// FPCR stays the thread's through every switch, and the host calculates
    /// by it: in a new fiber, back in the thread, and in a resumed fiber.
    #[test]
    fn a_fiber_calculates_as_its_thread_is_set() {
        std::thread::spawn(|| {
            let mut mem = vec![0u64; 0x100];
            let m = mem.as_mut_ptr() as *mut u8;
            MEM.store(m as usize, std::sync::atomic::Ordering::SeqCst);
            wr64(m, FIBER, CONTEXT);
            wr64(m, CONTEXT + 0x60, 0x8000);
            let mut cpu = Cpu::boxed();
            write_fpcr(&mut cpu, FZ);
            switch(&mut cpu, m, THREAD, FIBER);
            write_fpcr(&mut cpu, 0);
            switch(&mut cpu, m, THREAD, FIBER);
        })
        .join()
        .unwrap();
        let want = [(FZ, 0x9FC0), (TOWARD_ZERO, 0x7F80), (0, 0x1F80), (0, 0x1F80)];
        assert_eq!(*SEEN.lock().unwrap(), want);
    }
}
