//! Diagnostics for host crashes inside recompiled code (Windows; on Linux
//! a signal handler reports the fault and guest backtrace, see `linux`).
//!
//! A bad guest pointer or an unhandled corner of the recompiled code can
//! fault on the host. A vectored exception handler reports the fault in
//! guest terms before the process dies: which recompiled function was running
//! (through the linker map `swrc build` writes beside the module, so the
//! guest address of that function) and which address was touched (as a guest
//! address when it is inside guest memory).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use swrc_profiles::gamestats::{CrashKind, Place};

struct Info {
    module_base: usize,
    mem_base: usize,
    map: PathBuf,
}

static INFO: OnceLock<Info> = OnceLock::new();

/// The module's recompiled functions: (host code address, guest address),
/// sorted by host address (from swrc_module_functions), for the profiler.
pub static GUEST_FNS: OnceLock<Vec<(u64, u64)>> = OnceLock::new();

/// The guest function whose recompiled code holds host address `pc`.
#[cfg_attr(not(windows), allow(dead_code))]
/// A crash in the game's recompiled code, for tests (SWRC_TEST_CRASH_GAME):
/// its first function, called without a CPU or memory.
pub fn crash_in_game() {
    if let Some(&(host, _)) = GUEST_FNS.get().and_then(|f| f.first()) {
        let f: unsafe extern "C" fn(*mut crate::cpu::Cpu, *mut u8) = unsafe { std::mem::transmute(host as usize) };
        unsafe { f(std::ptr::null_mut(), std::ptr::null_mut()) };
    }
}

fn guest_fn_at(pc: u64) -> Option<u64> {
    let fns = GUEST_FNS.get()?;
    let (lo, hi) = (fns.first()?.0, fns.last()?.0);
    // Past the last function: at most 1 MB (its body, then the glue).
    if pc < lo || pc > hi + (1 << 20) {
        return None;
    }
    let i = fns.partition_point(|(h, _)| *h <= pc);
    (i > 0).then(|| fns[i - 1].1)
}

thread_local! {
    /// The guest CPU state this host thread is running, for backtraces.
    static CURRENT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Guest threads for the sampler: (OS thread handle, CPU state).
#[cfg_attr(not(windows), allow(dead_code))]
static THREADS: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

/// Adds the calling host thread (no guest CPU) to the profiled threads.
pub fn profile_this_thread() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME};
        let h = unsafe { OpenThread(THREAD_GET_CONTEXT | THREAD_SUSPEND_RESUME, 0, GetCurrentThreadId()) };
        if !h.is_null() {
            THREADS.lock().unwrap_or_else(|e| e.into_inner()).push((h as usize, 0));
        }
    }
}

/// The CPU state the calling thread runs guest code on now (a fiber switch:
/// a crash on a fiber reports that fiber's frames, not the thread's).
pub fn set_current(cpu: *const crate::cpu::Cpu) {
    CURRENT.with(|c| c.set(cpu as usize));
}

/// Records the CPU state the calling thread is about to run guest code on.
pub fn enter(cpu: *const crate::cpu::Cpu) {
    CURRENT.with(|c| c.set(cpu as usize));
    crate::sampler::register_guest();
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME};
        let h = unsafe { OpenThread(THREAD_GET_CONTEXT | THREAD_SUSPEND_RESUME, 0, GetCurrentThreadId()) };
        if !h.is_null() {
            THREADS.lock().unwrap_or_else(|e| e.into_inner()).push((h as usize, cpu as usize));
        }
    }
}

/// The calling thread's guest code has ended (its CPU state is freed next):
/// stack dumps leave it out. (Its handle stays open: a sampler may hold a
/// copy of the list.)
pub fn leave(cpu: *const crate::cpu::Cpu) {
    CURRENT.with(|c| c.set(0));
    #[cfg(windows)]
    THREADS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(_, c)| *c != cpu as usize);
    #[cfg(not(windows))]
    let _ = cpu;
}

/// Host profiler (SWRC_PROFILE=1): every millisecond, unwinds each guest
/// thread's host stack and counts the executable's return addresses, self
/// (leaf) and inclusive; writes profile_host.txt (rva, self, inclusive) every
/// few seconds for tools/symbolize.py.
pub fn start_profiler() {
    #[cfg(windows)]
    std::thread::spawn(|| {
        use std::collections::HashMap;
        use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext, RtlLookupFunctionEntry, RtlVirtualUnwind};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::System::Threading::{ResumeThread, SuspendThread};
        let exe = unsafe { GetModuleHandleW(std::ptr::null()) } as u64;
        // SizeOfImage from the PE header (PE32+ optional header + 56).
        let image_size = unsafe {
            let pe = exe + *((exe + 0x3C) as *const u32) as u64;
            *((pe + 24 + 56) as *const u32) as u64
        };
        // (thread, rva) -> (self, inclusive); samples per thread.
        let mut counts: HashMap<(usize, u64), (u64, u64)> = HashMap::new();
        // The same for guest functions (recompiled code in the module).
        let mut game: HashMap<(usize, u64), (u64, u64)> = HashMap::new();
        // SWRC_PROFILE_PHASE=k: also counts, separately, the samples taken
        // while frames n with n % 30 == k are being made (periodic spikes).
        let phase: Option<u64> = crate::envs::var("SWRC_PROFILE_PHASE").and_then(|v| v.parse().ok());
        let mut game_phase: HashMap<(usize, u64), (u64, u64)> = HashMap::new();
        let mut phase_samples: HashMap<usize, u64> = HashMap::new();
        let mut samples: HashMap<usize, u64> = HashMap::new();
        let mut last = std::time::Instant::now();
        // SWRC_PROFILE_FROM=<frame>: samples only from that presented frame on.
        let from: u64 = crate::envs::var("SWRC_PROFILE_FROM").and_then(|v| v.parse().ok()).unwrap_or(0);
        // SWRC_PROFILE_TIMELINE=<file>: also writes every sample as
        // "us frame thread state fn" (state G = guest code, H = runtime,
        // W = outside the executable, i.e. waiting or in the OS).
        let mut timeline = crate::envs::var("SWRC_PROFILE_TIMELINE")
            .and_then(|p| std::fs::File::create(p).ok())
            .map(std::io::BufWriter::new);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1));
            if crate::nvn::presents() < from {
                continue;
            }
            let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for (t, (h, _)) in threads.into_iter().enumerate() {
                let h = h as windows_sys::Win32::Foundation::HANDLE;
                #[repr(align(16))]
                struct Aligned(CONTEXT);
                let mut ctx: Aligned = unsafe { std::mem::zeroed() };
                ctx.0.ContextFlags = 0x0010_000B; // CONTEXT_FULL (AMD64)
                if unsafe { SuspendThread(h) } == u32::MAX {
                    continue;
                }
                let ok = unsafe { GetThreadContext(h, &mut ctx.0) } != 0;
                // No allocation while the thread is suspended (it may hold the heap lock).
                let mut buf = [0u64; 24];
                let mut n = 0;
                if ok {
                    while n < buf.len() {
                        let pc = ctx.0.Rip;
                        if pc == 0 {
                            break;
                        }
                        buf[n] = pc;
                        n += 1;
                        let mut base = 0u64;
                        let f = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
                        if f.is_null() {
                            break;
                        }
                        let mut data = std::ptr::null_mut();
                        let mut frame = 0u64;
                        unsafe { RtlVirtualUnwind(0, base, pc, f, &mut ctx.0, &mut data, &mut frame, std::ptr::null_mut()) };
                    }
                }
                unsafe { ResumeThread(h) };
                let frames = &buf[..n];
                if let Some(w) = timeline.as_mut() {
                    use std::io::Write;
                    let leaf = frames.first().copied().unwrap_or(0);
                    let fns = GUEST_FNS.get();
                    let host = fns.map(|v| { let i = v.partition_point(|(h, _)| *h <= leaf); if i > 0 { v[i - 1].0 } else { 0 } }).unwrap_or(0);
                    let (st, f) = match guest_fn_at(leaf) {
                        Some(f) => ('G', (f << 24) | (leaf - host).min(0xff_ffff)),
                        None if leaf.checked_sub(exe).is_some_and(|r| r < image_size) => ('H', leaf - exe),
                        None => ('W', frames.iter().find_map(|pc| guest_fn_at(*pc)).unwrap_or(0)),
                    };
                    // Then the runtime functions on the stack (innermost
                    // first, up to 8) as offsets: what the thread waits or
                    // works in.
                    let mut chain = [0u64; 8];
                    let mut k = 0;
                    for pc in frames {
                        if k < chain.len() && let Some(r) = pc.checked_sub(exe).filter(|r| *r < image_size) {
                            chain[k] = r;
                            k += 1;
                        }
                    }
                    let _ = write!(w, "{} {} {t} {st} {f:x} ", crate::services::audren_engine::clock_us(), crate::nvn::presents());
                    for r in &chain[..k.max(1)] {
                        let _ = write!(w, "{r:x},");
                    }
                    let _ = writeln!(w);
                }
                let guest: Vec<u64> = frames.iter().filter_map(|pc| guest_fn_at(*pc)).collect();
                // With SWRC_PROFILE_PHASE: per frame phase (n % 30), keyed
                // as thread * 32 + phase.
                let bucket = (crate::nvn::presents() % 30) as usize;
                if phase.is_some() {
                    *phase_samples.entry(t * 32 + bucket).or_default() += 1;
                }
                if let Some(first) = frames.first().and_then(|pc| guest_fn_at(*pc)) {
                    game.entry((t, first)).or_default().0 += 1;
                }
                let mut g = guest.clone();
                g.sort();
                g.dedup();
                for a in g {
                    game.entry((t, a)).or_default().1 += 1;
                    if phase.is_some() {
                        game_phase.entry((t * 32 + bucket, a)).or_default().1 += 1;
                    }
                }
                let rvas: Vec<u64> = frames.iter().filter_map(|pc| pc.checked_sub(exe).filter(|r| *r < image_size)).collect();
                if rvas.is_empty() {
                    continue;
                }
                *samples.entry(t).or_default() += 1;
                if frames[0].checked_sub(exe).is_some_and(|r| r < image_size) {
                    counts.entry((t, rvas[0])).or_default().0 += 1;
                }
                let mut seen = rvas.clone();
                seen.sort();
                seen.dedup();
                for r in seen {
                    counts.entry((t, r)).or_default().1 += 1;
                }
            }
            if last.elapsed().as_secs() >= 5 {
                last = std::time::Instant::now();
                if let Some(w) = timeline.as_mut() {
                    use std::io::Write;
                    let _ = w.flush();
                }
                let mut v: Vec<_> = counts.iter().collect();
                v.sort_by_key(|(_, (_, inc))| std::cmp::Reverse(*inc));
                let mut out = String::new();
                for (t, n) in &samples {
                    out += &format!(
                        "thread {t} {n}
"
                    );
                }
                for ((t, rva), (s, i)) in v.iter().take(20000) {
                    out += &format!(
                        "{t} {rva:x} {s} {i}
"
                    );
                }
                let _ = std::fs::write("profile_host.txt", out);
                let mut v: Vec<_> = game.iter().collect();
                v.sort_by_key(|(_, (_, inc))| std::cmp::Reverse(*inc));
                let mut out = String::new();
                for (t, n) in &samples {
                    out += &format!("thread {t} {n}\n");
                }
                for ((t, a), (s, i)) in v.iter().take(40000) {
                    out += &format!("{t} {a:x} {s} {i}\n");
                }
                let _ = std::fs::write("profile_game.txt", out);
                if phase.is_some() {
                    let mut v: Vec<_> = game_phase.iter().collect();
                    v.sort_by_key(|(_, (_, inc))| std::cmp::Reverse(*inc));
                    let mut out = String::new();
                    for (t, n) in &phase_samples {
                        out += &format!(
                            "thread {t} {n}
"
                        );
                    }
                    for ((t, a), (s, i)) in v.iter().take(40000) {
                        out += &format!(
                            "{t} {a:x} {s} {i}
"
                        );
                    }
                    let _ = std::fs::write("profile_game_phase.txt", out);
                }
            }
        }
    });
}

/// Guest call-stack profiler (SWRC_GUEST_PROFILE=1): every millisecond,
/// walks each guest thread's frame-pointer chain and counts the guest
/// return addresses seen, per window of 30 presented frames, writing
/// profile_guest.txt ("window thread address count") every few seconds.
/// Shows which game code runs when (debugging).
pub fn start_guest_profiler() {
    #[cfg(windows)]
    std::thread::spawn(|| {
        use std::collections::HashMap;
        use windows_sys::Win32::System::Threading::{ResumeThread, SuspendThread};
        let mut counts: HashMap<(u64, usize, u64), u32> = HashMap::new();
        let mut last = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1));
            let Some(info) = INFO.get() else { continue };
            let window = crate::nvn::presents() / 30;
            let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for (t, (h, cpu)) in threads.into_iter().enumerate() {
                if cpu == 0 {
                    continue;
                }
                let h = h as windows_sys::Win32::Foundation::HANDLE;
                let mut ret = [0u64; 12];
                if unsafe { SuspendThread(h) } == u32::MAX {
                    continue;
                }
                // Copied while suspended, without allocating.
                let cpu = cpu as *const crate::cpu::Cpu;
                let (mut fp, lr) = unsafe { ((*cpu).x[29], (*cpu).x[30]) };
                ret[0] = lr;
                let mut n = 1;
                while n < ret.len() && fp != 0 && fp < (1 << 39) && fp % 8 == 0 {
                    let at = info.mem_base + fp as usize;
                    // ReadProcessMemory fails (rather than faulting) on unmapped pages.
                    let mut pair = [0u64; 2];
                    let mut got = 0usize;
                    let ok = unsafe {
                        windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
                            windows_sys::Win32::System::Threading::GetCurrentProcess(),
                            at as *const _,
                            pair.as_mut_ptr() as *mut _,
                            16,
                            &mut got,
                        )
                    };
                    if ok == 0 || got != 16 {
                        break;
                    }
                    let (next, r) = (pair[0], pair[1]);
                    ret[n] = r;
                    n += 1;
                    if next <= fp {
                        break;
                    }
                    fp = next;
                }
                unsafe { ResumeThread(h) };
                let mut seen: Vec<u64> = ret[..n].iter().copied().filter(|a| (0x800_0000..0x1000_0000).contains(a)).collect();
                seen.sort();
                seen.dedup();
                for a in seen {
                    *counts.entry((window, t, a)).or_default() += 1;
                }
            }
            if last.elapsed().as_secs() >= 3 {
                last = std::time::Instant::now();
                let mut out = String::new();
                for ((w, t, a), c) in &counts {
                    out += &format!("{w} {t} {a:x} {c}\n");
                }
                let _ = std::fs::write("profile_guest.txt", out);
            }
        }
    });
}

/// Every `secs` seconds, prints where each guest thread is: the recompiled
/// function it is in and its guest return addresses (SWRC_SAMPLE=secs).
pub fn start_sampler(secs: u64) {
    #[cfg(windows)]
    std::thread::spawn(move || {
        use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext};
        use windows_sys::Win32::System::Threading::{ResumeThread, SuspendThread};
        loop {
            std::thread::sleep(std::time::Duration::from_secs(secs.max(1)));
            let Some(info) = INFO.get() else { continue };
            let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for (h, cpu) in threads {
                if cpu == 0 {
                    continue;
                }
                let h = h as windows_sys::Win32::Foundation::HANDLE;
                #[repr(align(16))]
                struct Aligned(CONTEXT);
                let mut ctx: Aligned = unsafe { std::mem::zeroed() };
                ctx.0.ContextFlags = 0x0010_0001; // CONTEXT_CONTROL (AMD64)
                if unsafe { SuspendThread(h) } == u32::MAX {
                    continue;
                }
                let ok = unsafe { GetThreadContext(h, &mut ctx.0) } != 0;
                let cpu = cpu as *const crate::cpu::Cpu;
                let id = unsafe { (*cpu).user as usize };
                let trace = backtrace_of(cpu, info.mem_base);
                unsafe { ResumeThread(h) };
                if !ok {
                    continue;
                }
                let rip = ctx.0.Rip as usize;
                let at = match rip.checked_sub(info.module_base).filter(|r| *r < 0x4000_0000) {
                    Some(rva) => function_at(&info.map, rva as u64).unwrap_or_else(|| format!("game module +0x{rva:x}")),
                    None => format!("host code 0x{rip:x}"),
                };
                let t: Vec<String> = trace.iter().map(|a| format!("0x{a:x}{}", symbol(&info.map, *a))).collect();
                eprintln!("swrc: sample: thread {id:x} in {at}; guest {}", t.join(" <- "));
            }
        }
    });
    #[cfg(not(windows))]
    let _ = secs;
}

/// " (name+off)" for a guest address, from swrc_symbols.txt beside the module.
fn symbol(map: &Path, addr: u64) -> String {
    static SYMS: OnceLock<Vec<(u64, String)>> = OnceLock::new();
    let syms = SYMS.get_or_init(|| {
        let text = std::fs::read_to_string(map.with_file_name("swrc_symbols.txt")).unwrap_or_default();
        text.lines()
            .filter_map(|l| l.split_once(' ').and_then(|(a, n)| Some((u64::from_str_radix(a, 16).ok()?, n.to_string()))))
            .collect()
    });
    let i = syms.partition_point(|(a, _)| *a <= addr);
    match i.checked_sub(1).map(|i| &syms[i]) {
        Some((a, n)) if addr - a < 0x10000 => format!(" ({n}+0x{:x})", addr - a),
        _ => String::new(),
    }
}

/// Data watchpoint: (guest address, length), armed by `arm_watch`.
#[cfg_attr(not(windows), allow(dead_code))]
static WATCH: std::sync::Mutex<Option<(u64, u64)>> = std::sync::Mutex::new(None);
#[cfg_attr(not(windows), allow(dead_code))]
static WATCH_HITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
thread_local! {
    /// This thread stepped over a watched write and must re-protect.
    static REARM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The host address (8-aligned) of the watched access being stepped over.
    static LAST_HIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(windows)]
fn protect_watch(info: &Info, on: bool) {
    use windows_sys::Win32::System::Memory::{PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, VirtualProtect};
    let Some((addr, _)) = *WATCH.lock().unwrap_or_else(|e| e.into_inner()) else {
        return;
    };
    let page = (info.mem_base + addr as usize) & !0xFFF;
    let mut old = 0;
    let guard = if std::env::var_os("SWRC_WATCH_READS").is_some() {
        PAGE_NOACCESS
    } else {
        PAGE_READONLY
    };
    unsafe { VirtualProtect(page as _, 0x1000, if on { guard } else { PAGE_READWRITE }, &mut old) };
}

/// Polls a guest u64 from another thread and logs each change (debugging,
/// SWRC_POLL=addr, hex): catches writes the page-protection watchpoint
/// can't see (another mapping of the memory, the GPU).
pub fn poll(addr: u64) {
    let Some(info) = INFO.get() else { return };
    let p = (info.mem_base + addr as usize) as usize;
    eprintln!("swrc: polling 0x{addr:x}");
    std::thread::spawn(move || {
        let mut last = unsafe { std::ptr::read_volatile(p as *const u64) };
        loop {
            let v = unsafe { std::ptr::read_volatile(p as *const u64) };
            if v != last {
                #[cfg(windows)]
                if std::env::var_os("SWRC_POLL_STOP").is_some() {
                    poll_report(info);
                }
                eprintln!("[poll] 0x{addr:x}: {last:#x} -> {v:#x}");
                crate::calltrace::mark(addr, last, v);
                last = v;
            }
            std::hint::spin_loop();
        }
    });
}

/// SWRC_POLL_STOP: on a change, suspends every guest thread and prints
/// where each is (host function, guest x30/backtrace): finds the writer.
#[cfg(windows)]
fn poll_report(info: &Info) {
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, GetThreadContext};
    use windows_sys::Win32::System::Threading::{ResumeThread, SuspendThread};
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut got = Vec::new();
    for (h, cpu) in &threads {
        if *cpu == 0 {
            continue;
        }
        let h = *h as windows_sys::Win32::Foundation::HANDLE;
        if unsafe { SuspendThread(h) } != u32::MAX {
            got.push((h, *cpu));
        }
    }
    for (h, cpu) in &got {
        #[repr(align(16))]
        struct Aligned(CONTEXT);
        let mut ctx: Aligned = unsafe { std::mem::zeroed() };
        ctx.0.ContextFlags = 0x0010_0001;
        let ok = unsafe { GetThreadContext(*h, &mut ctx.0) } != 0;
        let c = *cpu as *const crate::cpu::Cpu;
        let (id, lr, x) = unsafe { ((*c).user as usize, (*c).x[30], (*c).x) };
        let trace = backtrace_of(c, info.mem_base);
        let rip = if ok { ctx.0.Rip as usize } else { 0 };
        let at = match rip.checked_sub(info.module_base).filter(|r| *r < 0x4000_0000) {
            Some(rva) => format!(
                "{} (guest fn 0x{:x})",
                function_at(&info.map, rva as u64).unwrap_or_else(|| format!("game module +0x{rva:x}")),
                guest_fn_at(rip as u64).unwrap_or(0)
            ),
            None => format!("host code 0x{rip:x}"),
        };
        let t: Vec<String> = trace.iter().map(|a| format!("0x{a:x}{}", symbol(&info.map, *a))).collect();
        eprintln!("[poll-stop] thread {id:x} rip {at} lr 0x{lr:x}; guest {}", t.join(" <- "));
        let regs: Vec<String> = x.iter().enumerate().map(|(i, v)| format!("x{i}={v:x}")).collect();
        eprintln!("[poll-stop]   {}", regs.join(" "));
    }
    for (h, _) in got {
        unsafe { ResumeThread(h) };
    }
}

/// Starts logging writes to [addr, addr + len) (guest addresses; debugging,
/// SWRC_WATCH=addr[,len]). Writes elsewhere on the page are let through.
pub fn arm_watch(addr: u64, len: u64) {
    #[cfg(windows)]
    {
        let Some(info) = INFO.get() else { return };
        *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = Some((addr, len.max(1)));
        protect_watch(info, true);
        eprintln!("swrc: watching writes to 0x{addr:x}..0x{:x}", addr + len.max(1));
    }
    #[cfg(not(windows))]
    let _ = (addr, len);
}

#[cfg(windows)]
unsafe fn watch_exception(ep: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS, info: &Info) -> Option<bool> {
    let (rec, ctx) = unsafe { (&*(*ep).ExceptionRecord, &mut *(*ep).ContextRecord) };
    let code = rec.ExceptionCode as u32;
    let watch = (*WATCH.lock().unwrap_or_else(|e| e.into_inner()))?;
    if code == 0x8000_0004 {
        // Single step after a watched write: protect again.
        if REARM.with(|r| r.replace(false)) {
            // The access is done: log what the watched bytes hold now.
            if let Some(host) = LAST_HIT.with(|h| h.replace(None)) {
                let v = unsafe { std::ptr::read_unaligned(host as *const u64) };
                eprintln!("swrc: watch:   now {v:#x} at 0x{:x}", host - info.mem_base);
            }
            protect_watch(info, true);
            ctx.EFlags &= !0x100;
            return Some(true);
        }
        return None;
    }
    let reads = std::env::var_os("SWRC_WATCH_READS").is_some();
    if code != 0xC000_0005 || (rec.ExceptionInformation[0] != 1 && !reads) {
        return None;
    }
    let kind = if rec.ExceptionInformation[0] == 1 { "write to" } else { "read of" };
    let host = rec.ExceptionInformation[1];
    let page = (info.mem_base + watch.0 as usize) & !0xFFF;
    if host & !0xFFF != page {
        return None;
    }
    let guest = (host - info.mem_base) as u64;
    let rip = ctx.Rip as usize;
    let rva = rip.checked_sub(info.module_base).filter(|r| *r < 0x4000_0000);
    // SWRC_WATCH_GUEST=1: only the guest's own accesses (the runtime writes
    // the hid shared memory every frame, which would use up the budget).
    let counts = rva.is_some() || guest_fn_at(rip as u64).is_some() || std::env::var_os("SWRC_WATCH_GUEST").is_none();
    // SWRC_WATCH_SKIP=lo-hi (hex guest addresses): writes from guest
    // functions in that range aren't logged (a heap's own bookkeeping).
    let counts = counts
        && !std::env::var("SWRC_WATCH_SKIP").ok().and_then(|v| {
            let (lo, hi) = v.split_once('-')?;
            let (lo, hi) = (u64::from_str_radix(lo.trim_start_matches("0x"), 16).ok()?, u64::from_str_radix(hi.trim_start_matches("0x"), 16).ok()?);
            guest_fn_at(rip as u64).map(|g| g >= lo && g < hi)
        }).unwrap_or(false);
    if counts
        && guest + 16 > watch.0
        && guest < watch.0 + watch.1
        && WATCH_HITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < std::env::var("SWRC_WATCH_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(64)
    {
        let at = match rva {
            Some(rva) => function_at(&info.map, rva as u64).unwrap_or_default(),
            None => format!("host code 0x{rip:x}"),
        };
        let exact = guest_fn_at(rip as u64).map(|g| format!(" [guest function 0x{g:x}]")).unwrap_or_default();
        eprintln!("swrc: watch: {kind} 0x{guest:x} in {at}{exact}; guest {}", backtrace_text());
        // SWRC_WATCH_REGS=1: the guest registers too (as last stored).
        if std::env::var_os("SWRC_WATCH_REGS").is_some() {
            eprintln!("swrc: watch:   registers {}", guest_registers());
            watch_regs_dump();
        }
        LAST_HIT.with(|h| h.set(Some(host & !7)));
    }
    protect_watch(info, false);
    REARM.with(|r| r.set(true));
    ctx.EFlags |= 0x100;
    Some(true)
}

/// The current thread's guest stack pointer (debugging).
pub fn current_sp() -> Option<u64> {
    let cpu = CURRENT.with(|c| c.get()) as *const crate::cpu::Cpu;
    (!cpu.is_null()).then(|| unsafe { (*cpu).x[31] })
}

/// The current thread's guest return addresses, as text (with symbols).
pub fn backtrace_text() -> String {
    let Some(info) = INFO.get() else { return String::new() };
    guest_backtrace(info.mem_base)
        .iter()
        .map(|a| format!("0x{a:x}{}", symbol(&info.map, *a)))
        .collect::<Vec<_>>()
        .join(" <- ")
}

/// Every guest thread's return addresses with names, one thread a line: what
/// each was doing when the game stalled (the threads are blocked, so their
/// saved registers hold still). Windows keeps the thread list.
pub fn all_backtraces_text() -> String {
    let Some(info) = INFO.get() else { return String::new() };
    let threads = THREADS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut out = String::new();
    for (i, (_, cpu)) in threads.iter().enumerate().filter(|(_, (_, c))| *c != 0) {
        let trace: Vec<String> = backtrace_of(*cpu as *const crate::cpu::Cpu, info.mem_base)
            .iter()
            .map(|a| format!("0x{a:x}{}", symbol(&info.map, *a)))
            .collect();
        out += &format!("  thread {i}: {}\n", trace.join(" <- "));
        // SWRC_STALL_REGS=1: the registers as last stored, and the word at
        // x1 (a mutex a thread waits for: its owner's handle).
        if crate::env_flag!("SWRC_STALL_REGS") {
            let x = unsafe { std::ptr::addr_of!((*(*cpu as *const crate::cpu::Cpu)).x).read() };
            let at = |a: u64| -> u32 {
                if !(0x1000..1 << 39).contains(&a) {
                    return 0;
                }
                #[cfg(windows)]
                {
                    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
                    use windows_sys::Win32::System::Threading::GetCurrentProcess;
                    let mut v = 0u32;
                    let mut got = 0usize;
                    let p = (info.mem_base + a as usize) as *const _;
                    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), p, &mut v as *mut u32 as *mut _, 4, &mut got) };
                    if ok != 0 && got == 4 { v } else { 0 }
                }
                #[cfg(not(windows))]
                0
            };
            out += &format!("    x0 {:x} x1 {:x} x2 {:x} x3 {:x} x19 {:x} x20 {:x} [x1] {:x} [x0] {:x}\n", x[0], x[1], x[2], x[3], x[19], x[20], at(x[1]), at(x[0]));
        }
    }
    // SWRC_STALL_WALK=<hex address>: follow the linked list headed there
    // (first word = next) for 24 steps (a thread going round a list).
    #[cfg(windows)]
    if let Some(head) = crate::envs::var("SWRC_STALL_WALK").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let rd = |a: u64| -> u64 {
            let mut v = 0u64;
            let mut got = 0usize;
            let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), (info.mem_base + a as usize) as *const _, &mut v as *mut u64 as *mut _, 8, &mut got) };
            if ok != 0 && got == 8 { v } else { 0 }
        };
        let mut n = rd(head);
        out += &format!("  list at {head:x}:");
        for _ in 0..24 {
            out += &format!(" {n:x}(prev {:x})", rd(n + 8));
            if n == head || n == 0 {
                break;
            }
            n = rd(n);
        }
        out += "\n";
    }
    if out.is_empty() {
        out = "  (no guest thread list on this system)\n".into();
    }
    out
}

/// Return addresses from the guest frame-pointer chain of the current
/// thread, reading guest memory directly (stack addresses only).
/// For SWRC_CRASH_REGS=n,m (registers holding guest object pointers;
/// default x24): whether each is in GPU-imported memory, and its first 0x300
/// bytes.
fn guest_objects(mem_base: usize) {
    let cpu = CURRENT.with(|c| c.get()) as *const crate::cpu::Cpu;
    if cpu.is_null() {
        return;
    }
    let x = unsafe { std::ptr::addr_of!((*cpu).x).read() };
    let list = std::env::var("SWRC_CRASH_REGS").unwrap_or_else(|_| "24".into());
    // SWRC_CRASH_DUMP=<hex>,<hex>: guest addresses dumped the same way
    // (objects found in an earlier run's dump; r is then 31 and up).
    let extra: Vec<u64> = std::env::var("SWRC_CRASH_DUMP")
        .map(|v| v.split(',').filter_map(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).collect())
        .unwrap_or_default();
    // SWRC_CRASH_WALK=reg,off,count,stride,ptroff (decimal reg, hex rest):
    // the array at [x<reg>+off], and the object each element points to at
    // ptroff, dumped too (arrays move between runs).
    let mut extra = extra;
    if let Ok(w) = std::env::var("SWRC_CRASH_WALK") {
        let f: Vec<u64> = w.split(',').enumerate().filter_map(|(i, a)| if i == 0 { a.trim().parse().ok() } else { u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok() }).collect();
        let ok = |a: u64| a >= 0x1000 && a < 1 << 39;
        let rd = |a: u64| unsafe { std::ptr::read_unaligned((mem_base + a as usize) as *const u64) };
        if f.len() == 5 && f[0] < 31 && ok(x[f[0] as usize]) {
            let base = rd(x[f[0] as usize] + f[1]);
            if ok(base) {
                extra.push(base);
                for i in 0..f[2].min(32) {
                    let p = rd(base + i * f[3] + f[4]);
                    if ok(p) {
                        extra.push(p);
                    }
                }
            }
        }
    }
    // SWRC_CRASH_TLS=<slot>: every thread's TLS block (tpidrro), its
    // nn::os ThreadType (+0x1f8) and that thread's nn::os TLS value in the
    // slot (ThreadType+0x88+8*slot): are two threads sharing one?
    if let Some(slot) = std::env::var("SWRC_CRASH_TLS").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        let rd = |a: u64| unsafe { std::ptr::read_unaligned((mem_base + a as usize) as *const u64) };
        let ok = |a: u64| a >= 0x1000 && a < 1 << 39;
        let me = unsafe { std::ptr::addr_of!((*cpu).tpidrro_el0).read() };
        let base = crate::kernel::layout::TLS_BASE;
        for i in 0..512u64 {
            let t = base + i * 0x200;
            if !crate::memory::mapped_now(t, 0x200) {
                break;
            }
            let tt = rd(t + 0x1f8);
            if ok(tt) {
                let v: Vec<String> = (0..8).map(|k| format!("{:x}", rd(tt + 0x88 + 8 * (slot + k)))).collect();
                eprintln!("swrc: tls {t:x}{} thread type {tt:x} slots {slot}..: {}", if t == me { " (crashed thread)" } else { "" }, v.join(" "));
            }
        }
    }
    // SWRC_CRASH_FIND=value,start,len (hex): where a u64 value sits in a
    // guest range at the crash (who wrote it is then a SWRC_WATCH away).
    if let Ok(w) = std::env::var("SWRC_CRASH_FIND") {
        let f: Vec<u64> = w.split(',').filter_map(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()).collect();
        if f.len() == 3 {
            let mut hits = 0;
            let mut a = f[1] & !7;
            while a < f[1] + f[2] && hits < 64 {
                if crate::memory::mapped_now(a & !0xfff, 0x1000) {
                    for o in (0..0x1000u64).step_by(8) {
                        let v = unsafe { std::ptr::read_unaligned((mem_base + ((a & !0xfff) + o) as usize) as *const u64) };
                        if v == f[0] && hits < 64 {
                            eprintln!("swrc: find {:x} at {:x}", f[0], (a & !0xfff) + o);
                            hits += 1;
                        }
                    }
                }
                a = (a & !0xfff) + 0x1000;
            }
        }
    }
    let regs = list.split(',').filter_map(|r| r.trim().parse::<usize>().ok()).filter(|r| *r < 31).map(|r| (r, x[r]));
    for (r, a) in regs.chain(extra.into_iter().enumerate().map(|(i, a)| (31 + i, a))) {
        if a < 0x1000 || a >= 1 << 39 {
            continue;
        }
        eprintln!("swrc: x{r} {a:x}: GPU-imported ranges holding it: {:x?}", crate::memory::pinned_at(a));
        let mut line = String::new();
        for i in 0..0x60u64 {
            let v = unsafe { std::ptr::read_unaligned((mem_base + (a + i * 8) as usize) as *const u64) };
            line += &format!(" {v:x}");
            if i % 8 == 7 {
                eprintln!("swrc:   +{:03x}:{line}", (i - 7) * 8);
                line.clear();
            }
        }
    }
}

/// The current guest Cpu's x0-x30 and sp, as last written to it (recompiled
/// code may hold newer values in host registers).
/// SWRC_WATCH_REGS: also code addresses on the guest stack (a backtrace
/// for code without frame pointers) and, for SWRC_WATCH_DUMP=n,m, 0x80
/// bytes at those registers.
fn watch_regs_dump() {
    let cpu = CURRENT.with(|c| c.get()) as *const crate::cpu::Cpu;
    let Some(info) = INFO.get() else { return };
    if cpu.is_null() {
        return;
    }
    let x = unsafe { std::ptr::addr_of!((*cpu).x).read() };
    let read = |a: u64| -> Option<u64> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let mut v = 0u64;
            let mut got = 0usize;
            let at = info.mem_base + a as usize;
            let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, &mut v as *mut u64 as *mut _, 8, &mut got) };
            (ok != 0 && got == 8).then_some(v)
        }
        #[cfg(not(windows))]
        {
            let _ = (a, info);
            None
        }
    };
    let code: Vec<String> = (0..0x400u64)
        .filter_map(|i| read(x[31] + i * 8).map(|v| (i, v)))
        .filter(|&(_, v)| (0x8004000..0xc000000).contains(&v) && v % 4 == 0)
        .map(|(i, v)| format!("sp+{:x}={v:x}", i * 8))
        .collect();
    eprintln!("swrc: watch:   stack code {}", code.join(" "));
    for r in std::env::var("SWRC_WATCH_DUMP").unwrap_or_default().split(',').filter_map(|r| r.trim().parse::<usize>().ok()) {
        let base = if r == 31 { x[31] } else { x[r.min(30)] };
        let w: Vec<String> = (0..16u64).map(|i| read(base + i * 8).map(|v| format!("{v:x}")).unwrap_or("?".into())).collect();
        eprintln!("swrc: watch:   [x{r}={base:x}] {}", w.join(" "));
    }
}

pub fn guest_registers() -> String {
    let cpu = CURRENT.with(|c| c.get()) as *const crate::cpu::Cpu;
    if cpu.is_null() {
        return "no current Cpu".into();
    }
    let x = unsafe { std::ptr::addr_of!((*cpu).x).read() };
    x.iter().enumerate().map(|(i, v)| if i == 31 { format!("sp {v:x}") } else { format!("x{i} {v:x}") }).collect::<Vec<_>>().join(" ")
}

/// The current thread's guest return addresses (game stats' crash trace).
pub fn guest_return_addresses() -> Vec<u64> {
    INFO.get().map(|info| guest_backtrace(info.mem_base)).unwrap_or_default()
}

fn guest_backtrace(mem_base: usize) -> Vec<u64> {
    backtrace_of(CURRENT.with(|c| c.get()) as *const crate::cpu::Cpu, mem_base)
}

fn backtrace_of(cpu: *const crate::cpu::Cpu, mem_base: usize) -> Vec<u64> {
    if cpu.is_null() {
        return Vec::new();
    }
    if crate::aarch32::active() {
        return backtrace_of_a32(cpu, mem_base);
    }
    // The state may belong to a thread that ends while the list is read
    // (its state freed): on Windows read so that freed memory gives up
    // instead of faulting.
    #[cfg(windows)]
    let (mut fp, lr) = {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut v = [0u64; 2];
        let mut got = 0usize;
        let at = unsafe { std::ptr::addr_of!((*cpu).x[29]) };
        let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, v.as_mut_ptr() as *mut _, 16, &mut got) };
        if ok == 0 || got != 16 {
            return Vec::new();
        }
        (v[0], v[1])
    };
    #[cfg(not(windows))]
    let (mut fp, lr) = unsafe { ((*cpu).x[29], (*cpu).x[30]) };
    let mut out = vec![lr];
    let stack = crate::kernel::layout::STACK_BASE..crate::kernel::layout::STACK_BASE + crate::kernel::layout::STACK_SIZE;
    for _ in 0..24 {
        // Fiber stacks are the title's own allocations, outside the thread
        // stack area: on Windows (reads that cannot fault) any guest address
        // is followed.
        if !(stack.contains(&fp) || (cfg!(windows) && fp >= 0x1000 && fp < 1 << 39)) || !fp.is_multiple_of(8) {
            break;
        }
        // Read so that an unmapped page gives up instead of faulting (stack
        // dumps read other threads' stacks while they run).
        let read = |a: u64| -> Option<u64> {
            let at = mem_base + a as usize;
            #[cfg(windows)]
            {
                use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
                use windows_sys::Win32::System::Threading::GetCurrentProcess;
                let mut v = 0u64;
                let mut got = 0usize;
                let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, &mut v as *mut u64 as *mut _, 8, &mut got) };
                (ok != 0 && got == 8).then_some(v)
            }
            #[cfg(not(windows))]
            Some(unsafe { std::ptr::read_unaligned(at as *const u64) })
        };
        let (Some(next), Some(ret)) = (read(fp), read(fp + 8)) else { break };
        if ret == 0 {
            break;
        }
        out.push(ret);
        if next <= fp {
            break;
        }
        fp = next;
    }
    out
}

/// A 32-bit game's thread (stall dumps and THREADS): x[15] (where lifted
/// code returns to, the nearest thing to its PC), LR, then the r11 frame
/// chain ({saved r11, saved lr}, as aarch32::backtrace), read so that a
/// freed state or unmapped page gives up instead of faulting.
fn backtrace_of_a32(cpu: *const crate::cpu::Cpu, mem_base: usize) -> Vec<u64> {
    // Reads `N` bytes at a host address (None: not readable).
    fn read_host<const N: usize>(at: usize) -> Option<[u8; N]> {
        let mut v = [0u8; N];
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let mut got = 0usize;
            let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const _, v.as_mut_ptr() as *mut _, N, &mut got) };
            (ok != 0 && got == N).then_some(v)
        }
        #[cfg(not(windows))]
        {
            unsafe { std::ptr::copy_nonoverlapping(at as *const u8, v.as_mut_ptr(), N) };
            Some(v)
        }
    }
    let reg = |i: usize| -> Option<u64> { read_host::<8>(unsafe { std::ptr::addr_of!((*cpu).x[i]) } as usize).map(|b| u64::from_le_bytes(b) & 0xFFFF_FFFF) };
    let (Some(ret), Some(lr), Some(mut fp)) = (reg(15), reg(14), reg(11)) else { return Vec::new() };
    let mut out = vec![ret, lr];
    let guest = |a: u64| -> Option<u64> {
        if !(0x1000..1 << 32).contains(&a) {
            return None;
        }
        read_host::<4>(mem_base + a as usize).map(|b| u32::from_le_bytes(b) as u64)
    };
    for _ in 0..24 {
        if fp == 0 || !fp.is_multiple_of(4) {
            break;
        }
        let (Some(next), Some(ret)) = (guest(fp), guest(fp + 4)) else { break };
        if ret == 0 {
            break;
        }
        out.push(ret);
        if next <= fp {
            break;
        }
        fp = next;
    }
    out
}

/// Installs the handler once. `symbol` is any address inside the module.
/// The game module's folder (where `learned_functions.txt` is kept).
static MODULE_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Records a guest address the game jumped to that has no recompiled
/// function, beside the module: the next recompile of this folder makes it
/// a function entry (swrc recomp reads `learned_functions.txt`).
pub fn learn_function(addr: u64) {
    let Some(dir) = MODULE_DIR.get() else { return };
    let path = dir.join("learned_functions.txt");
    let line = format!("0x{addr:x}");
    let known = std::fs::read_to_string(&path).unwrap_or_default();
    if known.lines().any(|l| l.trim() == line) {
        return;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}

pub fn install(module: &Path, symbol: *const std::ffi::c_void, mem_base: usize) {
    if let Some(dir) = module.parent() {
        let _ = MODULE_DIR.set(dir.to_path_buf());
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
        use windows_sys::Win32::System::LibraryLoader::{
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW,
        };
        let mut h = std::ptr::null_mut();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if unsafe { GetModuleHandleExW(flags, symbol as *const u16, &mut h) } == 0 {
            return;
        }
        let info = Info {
            module_base: h as usize,
            mem_base,
            map: module.with_extension("map"),
        };
        if INFO.set(info).is_ok() {
            unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
            // SWRC_WATCH_START=addr[,len] (hex, decimal): SWRC_WATCH armed
            // before the program's first instruction (static constructors).
            if let Ok(w) = std::env::var("SWRC_WATCH_START") {
                let mut it = w.split(',');
                if let Some(a) = it.next().and_then(|a| u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()) {
                    arm_watch(a, it.next().and_then(|l| l.trim().parse().ok()).unwrap_or(4));
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    linux::install(module, symbol, mem_base);
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (module, symbol, mem_base);
    }
}

/// Linux: SIGSEGV/SIGILL/SIGFPE/SIGBUS report the fault in guest terms
/// (the recompiled function by its exported name, the guest address
/// touched, the guest backtrace), then the default action ends the process.
#[cfg(target_os = "linux")]
mod linux {
    use super::{CrashKind, INFO, Info, Place, guest_backtrace, guest_fn_at};
    use std::path::Path;

    pub fn install(module: &Path, symbol: *const std::ffi::c_void, mem_base: usize) {
        let mut dl: libc::Dl_info = unsafe { std::mem::zeroed() };
        if unsafe { libc::dladdr(symbol, &mut dl) } == 0 {
            return;
        }
        let info = Info {
            module_base: dl.dli_fbase as usize,
            mem_base,
            map: module.with_extension("map"),
        };
        if INFO.set(info).is_err() {
            return;
        }
        for sig in [libc::SIGSEGV, libc::SIGILL, libc::SIGFPE, libc::SIGBUS] {
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = handler as *const () as usize;
                sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(sig, &sa, std::ptr::null_mut());
            }
        }
    }

    fn name_of(addr: usize) -> Option<(String, usize)> {
        let mut dl: libc::Dl_info = unsafe { std::mem::zeroed() };
        if unsafe { libc::dladdr(addr as *const _, &mut dl) } == 0 || dl.dli_sname.is_null() {
            return None;
        }
        let name = unsafe { std::ffi::CStr::from_ptr(dl.dli_sname) }.to_string_lossy().into_owned();
        Some((name, addr - dl.dli_saddr as usize))
    }

    extern "C" fn handler(sig: libc::c_int, si: *mut libc::siginfo_t, uc: *mut libc::c_void) {
        // A write into memory being moved to the GPU's: again, after that.
        if sig == libc::SIGSEGV && crate::memory::moved::waited(unsafe { (*si).si_addr() } as usize) {
            return;
        }
        // The process is ending: the report is worth the allocation.
        if let Some(info) = INFO.get() {
            #[cfg(target_arch = "x86_64")]
            let rip = unsafe { (*(uc as *const libc::ucontext_t)).uc_mcontext.gregs[libc::REG_RIP as usize] as usize };
            #[cfg(not(target_arch = "x86_64"))]
            let rip = {
                let _ = uc;
                0usize
            };
            let addr = unsafe { (*si).si_addr() } as usize;
            let what = match sig {
                libc::SIGSEGV | libc::SIGBUS => {
                    let guest = addr
                        .checked_sub(info.mem_base)
                        .filter(|g| *g < 1 << 40)
                        .map(|g| format!(" (guest 0x{g:x})"))
                        .unwrap_or_default();
                    format!("access violation at 0x{addr:x}{guest}")
                }
                libc::SIGILL => "illegal instruction".to_string(),
                _ => "integer division fault".to_string(),
            };
            let place = match rip.checked_sub(info.module_base).filter(|r| *r < 0x4000_0000) {
                Some(rva) => match name_of(rip) {
                    Some((n, off)) => format!("recompiled code, in {n}+0x{off:x}"),
                    None => format!("recompiled code, game module +0x{rva:x}"),
                },
                None => match name_of(rip) {
                    Some((n, off)) => format!("host code, {n}+0x{off:x}"),
                    None => format!("host code 0x{rip:x}"),
                },
            };
            eprintln!("swrc: host crash in {place}: {what}");
            let kind = match sig {
                libc::SIGSEGV | libc::SIGBUS => CrashKind::BadMemory,
                libc::SIGILL => CrashKind::BadInstruction,
                _ => CrashKind::Division,
            };
            let base = |a: usize| {
                let mut dl: libc::Dl_info = unsafe { std::mem::zeroed() };
                (unsafe { libc::dladdr(a as *const _, &mut dl) } != 0).then_some(dl.dli_fbase as usize)
            };
            let own = base(handler as *const () as usize);
            match base(rip) {
                Some(b) if b == info.module_base => crate::session::crash(kind, Place::Game, guest_fn_at(rip as u64)),
                Some(b) if own == Some(b) => crate::session::crash(kind, Place::Homeport, Some((rip - b) as u64)),
                _ => crate::session::crash(kind, Place::Other, None),
            }
            eprintln!("swrc: guest registers (as last stored): {}", super::guest_registers());
            super::guest_objects(info.mem_base);
            let trace: Vec<String> = guest_backtrace(info.mem_base).iter().map(|a| format!("0x{a:x}")).collect();
            if !trace.is_empty() {
                eprintln!("swrc: guest backtrace: {}", trace.join(" <- "));
            }
        }
        // Back to the default action: returning re-runs the fault and ends
        // the process as it would have without this handler.
        unsafe { libc::signal(sig, libc::SIG_DFL) };
    }
}

/// The recompiled function containing module offset `rva`, from the map:
/// lines "0001:00001234  swrc_f_8001234  0000000180002234 f  swrc_funcs_0.obj".
#[cfg_attr(not(windows), allow(dead_code))]
fn function_at(map: &Path, rva: u64) -> Option<String> {
    let text = std::fs::read_to_string(map).ok()?;
    let mut preferred = 0x1_8000_0000u64;
    let mut best: Option<(u64, String)> = None;
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Preferred load address is ") {
            preferred = u64::from_str_radix(rest.trim(), 16).unwrap_or(preferred);
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 3 || !f[0].contains(':') || f[2].len() != 16 {
            continue;
        }
        let Ok(addr) = u64::from_str_radix(f[2], 16) else { continue };
        let Some(r) = addr.checked_sub(preferred) else { continue };
        if r <= rva && best.as_ref().is_none_or(|(b, _)| r > *b) {
            best = Some((r, f[1].to_string()));
        }
    }
    best.map(|(r, name)| {
        let guest = name.strip_prefix("swrc_f_").map(|h| format!(" = guest function 0x{h}")).unwrap_or_default();
        format!("{name}+0x{:x}{guest}", rva - r)
    })
}

#[cfg(windows)]
unsafe extern "system" fn handler(ep: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    const CONTINUE_SEARCH: i32 = 0;
    const CONTINUE_EXECUTION: i32 = -1;
    let Some(info) = INFO.get() else { return CONTINUE_SEARCH };
    let code = unsafe { (*(*ep).ExceptionRecord).ExceptionCode as u32 };
    // Data watchpoint (SWRC_WATCH): log writes to the watched bytes.
    if let Some(r) = unsafe { watch_exception(ep, info) } {
        return if r { CONTINUE_EXECUTION } else { CONTINUE_SEARCH };
    }
    let (rec, ctx) = unsafe { (&*(*ep).ExceptionRecord, &*(*ep).ContextRecord) };
    // Stack overflow: where (once; little stack is left, so keep it short).
    if code == 0xC000_00FD {
        static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let rip = ctx.Rip as usize;
            let func = rip
                .checked_sub(info.module_base)
                .filter(|r| *r < 0x4000_0000)
                .map(|r| function_at(&info.map, r as u64).unwrap_or_else(|| format!("game module +0x{r:x}")))
                .unwrap_or_else(|| format!("host code 0x{rip:x}"));
            eprintln!("swrc: host stack overflow in {func}");
            let g = guest_fn_at(rip as u64);
            crate::session::crash(CrashKind::StackOverflow, if g.is_some() { Place::Game } else { Place::Homeport }, g);
            // Which recompiled functions fill the host stack (no allocation:
            // fixed tables).
            {
                use windows_sys::Win32::System::Diagnostics::Debug::{RtlLookupFunctionEntry, RtlVirtualUnwind};
                let mut uc = unsafe { std::ptr::read((*ep).ContextRecord) };
                let mut seen = [(0u64, 0u32); 24];
                let mut order = [0u64; 48];
                let mut outer = [0u64; 64];
                let (mut frames, mut no) = (0u32, 0usize);
                while frames < 200_000 {
                    let pc = uc.Rip;
                    if pc == 0 {
                        break;
                    }
                    let g = guest_fn_at(pc).unwrap_or(pc | 1 << 63);
                    if no < order.len() {
                        order[no] = g;
                        no += 1;
                    }
                    outer[frames as usize % 64] = g;
                    if let Some(e) = seen.iter_mut().find(|e| e.0 == g) {
                        e.1 += 1;
                    } else if let Some(e) = seen.iter_mut().find(|e| e.1 == 0) {
                        *e = (g, 1);
                    }
                    frames += 1;
                    let mut base = 0u64;
                    let f = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
                    if f.is_null() {
                        break;
                    }
                    let mut data = std::ptr::null_mut();
                    let mut frame = 0u64;
                    unsafe { RtlVirtualUnwind(0, base, pc, f, &mut uc, &mut data, &mut frame, std::ptr::null_mut()) };
                }
                eprintln!("swrc: {frames} host frames; innermost: {:x?}", &order[..no]);
                let k = frames as usize;
                let outermost: Vec<u64> = (k.saturating_sub(64)..k).rev().map(|i| outer[i % 64]).collect();
                eprintln!("swrc: outermost (outer first): {:x?}", outermost.iter().rev().collect::<Vec<_>>());
                for (g, n) in seen.iter().filter(|e| e.1 > 0) {
                    eprintln!("swrc:   {g:x}: {n} frames");
                }
            }
            let trace: Vec<String> = guest_backtrace(info.mem_base).iter().take(40).map(|a| format!("0x{a:x}")).collect();
            eprintln!("swrc: guest backtrace: {}", trace.join(" <- "));
        }
        return CONTINUE_SEARCH;
    }
    // Access violation, illegal instruction, integer divide by zero / overflow.
    if !matches!(code, 0xC000_0005 | 0xC000_001D | 0xC000_0094 | 0xC000_0095) {
        return CONTINUE_SEARCH;
    }
    let rip = ctx.Rip as usize;
    let Some(rva) = rip.checked_sub(info.module_base).filter(|r| *r < 0x4000_0000) else {
        // Host code (the runtime, a driver): name the module and offset. This
        // is a first-chance exception, so it may still be handled; reported
        // a few times only.
        static HOST_REPORTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if code == 0xC000_0005 && HOST_REPORTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
            use windows_sys::Win32::System::LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
            };
            let mut module = std::ptr::null_mut();
            let mut name = [0u16; 260];
            let ok = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    rip as *const u16,
                    &mut module,
                )
            };
            let n = if ok != 0 {
                (unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), 260) }) as usize
            } else {
                0
            };
            let file = String::from_utf16_lossy(&name[..n]);
            let file = file.rsplit('\\').next().unwrap_or("?").to_string();
            let own = unsafe { GetModuleHandleW(std::ptr::null()) };
            if ok != 0 && module == own {
                crate::session::crash(CrashKind::BadMemory, Place::Homeport, Some((rip - module as usize) as u64));
            } else {
                crate::session::crash(CrashKind::BadMemory, Place::Other, None);
            }
            let addr = rec.ExceptionInformation[1];
            let rw = if rec.ExceptionInformation[0] == 1 { "writing" } else { "reading" };
            let guest = addr
                .checked_sub(info.mem_base)
                .filter(|g| *g < 1 << 40)
                .map(|g| format!(" (guest 0x{g:x})"))
                .unwrap_or_default();
            eprintln!(
                "swrc: access violation {rw} 0x{addr:x}{guest} in host code {file}+0x{:x} (first chance)",
                rip - module as usize
            );
            let trace: Vec<String> = guest_backtrace(info.mem_base).iter().map(|a| format!("0x{a:x}")).collect();
            if !trace.is_empty() {
                eprintln!("swrc: guest backtrace: {}", trace.join(" <- "));
            }
            // The host stack (module+offset; tools/symbolize.py or
            // llvm-symbolizer with the .pdb names them).
            let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
            let mut uc = unsafe { std::ptr::read((*ep).ContextRecord) };
            let mut frames = Vec::new();
            for _ in 0..24 {
                use windows_sys::Win32::System::Diagnostics::Debug::{RtlLookupFunctionEntry, RtlVirtualUnwind};
                let pc = uc.Rip;
                if pc == 0 {
                    break;
                }
                let mut m = std::ptr::null_mut();
                let mut nm = [0u16; 260];
                let n = if unsafe {
                    GetModuleHandleExW(
                        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                        pc as *const u16,
                        &mut m,
                    )
                } != 0
                {
                    (unsafe { GetModuleFileNameW(m, nm.as_mut_ptr(), 260) }) as usize
                } else {
                    0
                };
                let f = String::from_utf16_lossy(&nm[..n]);
                let f = f.rsplit('\\').next().unwrap_or("?").to_string();
                let g = guest_fn_at(pc).map(|g| format!(" [guest fn 0x{g:x}]")).unwrap_or_default();
                frames.push(format!("{f}+0x{:x}{g}", pc as usize - m as usize));
                let mut base = 0u64;
                let fe = unsafe { RtlLookupFunctionEntry(pc, &mut base, std::ptr::null_mut()) };
                if fe.is_null() {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frame = 0u64;
                unsafe { RtlVirtualUnwind(0, base, pc, fe, &mut uc, &mut data, &mut frame, std::ptr::null_mut()) };
            }
            eprintln!("swrc: host stack on thread {thread}: {}", frames.join(" <- "));
        }
        return CONTINUE_SEARCH;
    };
    let what = match code {
        0xC000_0005 => {
            let addr = rec.ExceptionInformation[1];
            let rw = if rec.ExceptionInformation[0] == 1 { "writing" } else { "reading" };
            let guest = addr
                .checked_sub(info.mem_base)
                .filter(|g| *g < 1 << 40)
                .map(|g| format!(" (guest 0x{g:x})"))
                .unwrap_or_default();
            format!("access violation {rw} 0x{addr:x}{guest}")
        }
        0xC000_001D => "illegal instruction".to_string(),
        _ => "integer division fault".to_string(),
    };
    let func = function_at(&info.map, rva as u64).unwrap_or_else(|| format!("game module +0x{rva:x}"));
    // The module the address is in, when it isn't the game's (a driver
    // loaded right after it can be within reach of the check above).
    let func = {
        use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW};
        let mut module = std::ptr::null_mut();
        let mut name = [0u16; 260];
        let ok = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, rip as *const u16, &mut module) };
        if ok != 0 && module as usize != info.module_base {
            let n = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), 260) } as usize;
            let file = String::from_utf16_lossy(&name[..n]);
            format!("{}+0x{:x}", file.rsplit('\\').next().unwrap_or("?"), rip - module as usize)
        } else {
            func
        }
    };
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
    eprintln!("swrc: host crash in recompiled code: {what}, in {func}, on thread {thread}");
    let kind = match code {
        0xC000_0005 => CrashKind::BadMemory,
        0xC000_001D => CrashKind::BadInstruction,
        _ => CrashKind::Division,
    };
    crate::session::crash(kind, Place::Game, guest_fn_at(rip as u64));
    eprintln!("swrc: guest registers (as last stored): {}", guest_registers());
    guest_objects(info.mem_base);
    crate::calltrace::flush("host crash");
    let trace: Vec<String> = guest_backtrace(info.mem_base).iter().map(|a| format!("0x{a:x}")).collect();
    if !trace.is_empty() {
        eprintln!("swrc: guest backtrace: {}", trace.join(" <- "));
    }
    CONTINUE_SEARCH
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real crash in Homeport's own code, in a program of its own: noted
    /// for game stats with its place and address and nothing else, and the
    /// program still ends by it.
    #[test]
    fn a_crash_is_noted_for_game_stats() {
        use swrc_profiles::gamestats::Crash;
        const CHILD: &str = "SWRC_TEST_CRASH";
        if std::env::var_os(CHILD).is_some() {
            crate::session::start();
            // The "game" is the system's library: this code is Homeport's.
            #[cfg(windows)]
            let game = {
                use windows_sys::Win32::System::Diagnostics::Debug::{SEM_NOGPFAULTERRORBOX, SetErrorMode};
                unsafe { SetErrorMode(SEM_NOGPFAULTERRORBOX) };
                windows_sys::Win32::System::Threading::GetCurrentProcessId as *const std::ffi::c_void
            };
            #[cfg(unix)]
            let game = libc::getpid as *const std::ffi::c_void;
            install(Path::new("game"), game, 1 << 45);
            unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
            std::process::exit(0);
        }
        let file = std::env::temp_dir().join(format!("swrc_crash_{}.json", std::process::id()));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["crash::tests::a_crash_is_noted_for_game_stats", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("SWRC_SESSION_STATS", &file)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let noted = file.with_extension("crash");
        let text = std::fs::read_to_string(&noted).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        let _ = std::fs::remove_file(noted);
        let c: Crash = serde_json::from_str(&text).unwrap();
        assert_eq!((c.kind, c.place), (CrashKind::BadMemory, Place::Homeport), "{text}");
        assert!(c.address.is_some_and(|a| a.0 > 0 && a.0 < 1 << 32), "{text}");
    }

    #[test]
    fn finds_the_function_in_a_linker_map() {
        let dir = std::env::temp_dir().join(format!("swrc-map-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let map = dir.join("game.map");
        std::fs::write(
            &map,
            " Preferred load address is 0000000180000000\n\n  Address         Publics by Value              Rva+Base               Lib:Object\n\n \
             0001:00000000       swrc_f_8000000             0000000180001000 f   swrc_funcs_0.obj\n \
             0001:00000100       swrc_f_8000040             0000000180001100 f   swrc_funcs_0.obj\n",
        )
        .unwrap();
        let f = function_at(&map, 0x1150).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(f, "swrc_f_8000040+0x50 = guest function 0x8000040");
    }
}
