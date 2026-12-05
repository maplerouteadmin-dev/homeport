//! Loads a recompiled module (shared library) and runs it against the HLE kernel.
//!
//! State shared with guest threads lives in an `Arc<Inner>`: threads hold a
//! reference while they run, so neither the kernel nor the module can go away
//! underneath them, even if they outlive the main thread.

use crate::cpu::{Cpu, HostTable, ModuleInfo, halt};
use crate::kernel::{GuestThread, Kernel};
use crate::loader::{self, HOST_RETURN, LaunchOptions};
use crate::memory::GuestMemory;
use crate::svc::{self, MAIN_THREAD_ID};
use crate::threads;
use libloading::Library;
use parking_lot::{Condvar, Mutex, MutexGuard};
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const ABI_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("loading module {0}: {1}")]
    Load(String, String),
    #[error("module ABI mismatch: {0} (rebuild it with this version of swrc)")]
    Abi(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Setup(String),
}

type RunFn = unsafe extern "C" fn(*mut Cpu, *mut u8, u64) -> u32;

/// Woken whenever a guest thread may have something to do: a system call
/// that changes state, the process exiting, or a host-side event signal
/// (`wake()`); blocked guest threads re-check their condition on it.
pub static KERNEL_CV: Condvar = Condvar::new();

/// Wakes blocked guest threads to re-check what they wait on, after a host
/// thread signalled an event (the vsync clock).
pub fn wake() {
    KERNEL_CV.notify_all();
}

pub struct Inner {
    run_fn: RunFn,
    pub info: ModuleInfo,
    /// Host address of guest address 0; fixed for the reservation's lifetime.
    mem_base: usize,
    kernel: Mutex<Kernel>,
    image: Vec<u8>,
    /// `swrc_modules.json` and `main.npdm` beside the image, when present.
    pub layout: Option<loader::Layout>,
    pub npdm: Option<loader::Npdm>,
    start: Instant,
    // Last field: dropped after everything that points into it.
    _lib: Library,
}

pub struct Runtime {
    inner: Arc<Inner>,
    /// Kept so the C side's host table stays valid for the module's lifetime.
    _table: Box<HostTable>,
}

/// Ends the process at a moment no guest thread is inside a service call:
/// with the kernel lock held, no save write is half done (they happen in
/// fs service calls, under that lock). Then the logs are flushed and the
/// process ends without running global teardown, which on Linux raced the
/// game's and the GPU worker's threads still running and crashed (exit 139,
/// seen on the Steam Deck after --exit-after-frames).
pub struct ExitHandle(Arc<Inner>);

impl ExitHandle {
    pub fn exit(&self, code: i32) -> ! {
        let _quiet = self.0.kernel.lock();
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        #[cfg(unix)]
        unsafe {
            libc::_exit(code)
        }
        #[cfg(not(unix))]
        std::process::exit(code)
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub exit_code: Option<u64>,
    pub fatal: Option<String>,
    pub log: Vec<String>,
}

fn sym(lib: &Library, s: &[u8], name: &str) -> Result<*const c_void, Error> {
    unsafe { lib.get::<*const c_void>(s) }
        .map(|p| *p)
        .map_err(|e| Error::Load(name.to_string(), e.to_string()))
}

impl Runtime {
    /// Loads `module` (built by `swrc build`) and the image beside it.
    pub fn load(module: &Path, image: &Path) -> Result<Runtime, Error> {
        let name = module.display().to_string();
        let lib = unsafe { Library::new(module) }.map_err(|e| Error::Load(name.clone(), e.to_string()))?;
        let abi: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(sym(&lib, b"swrc_module_abi\0", &name)?) };
        let info_fn: unsafe extern "C" fn(*mut ModuleInfo) = unsafe { std::mem::transmute(sym(&lib, b"swrc_module_info\0", &name)?) };
        let run_fn: RunFn = unsafe { std::mem::transmute(sym(&lib, b"swrc_module_run\0", &name)?) };
        if let Ok(p) = sym(&lib, b"swrc_trace_flag\0", &name) {
            let flag: unsafe extern "C" fn() -> *mut i32 = unsafe { std::mem::transmute(p) };
            crate::calltrace::set_flag_ptr(unsafe { flag() });
        }
        // The function table, for the profiler (modules built before it
        // was exported lack it).
        if let Ok(p) = sym(&lib, b"swrc_module_functions\0", &name) {
            #[repr(C)]
            struct Entry {
                addr: u64,
                fn_ptr: usize,
            }
            let f: unsafe extern "C" fn(*mut *const Entry) -> usize = unsafe { std::mem::transmute(p) };
            let mut table: *const Entry = std::ptr::null();
            let n = unsafe { f(&mut table) };
            if !table.is_null() {
                let entries = unsafe { std::slice::from_raw_parts(table, n) };
                let mut v: Vec<(u64, u64)> = entries.iter().map(|e| (e.fn_ptr as u64, e.addr)).collect();
                v.sort_unstable();
                // SWRC_FNGAPS: the largest gaps between recompiled functions
                // (host code that is not a guest function: glue, CRT).
                if crate::env_flag!("SWRC_FNGAPS") {
                    let mut gaps: Vec<(u64, u64, u64)> = v.windows(2).map(|w| (w[1].0 - w[0].0, w[0].1, w[0].0)).collect();
                    gaps.sort_unstable_by(|a, b| b.cmp(a));
                    for (g, a, h) in gaps.iter().take(8) {
                        eprintln!("[fngap] after guest 0x{a:x} (host 0x{h:x}): 0x{g:x} bytes");
                    }
                    if let Some(i) = v.iter().position(|e| e.1 == 0x801f980) {
                        eprintln!(
                            "[fngap] 0x801f980 at host 0x{:x}, next 0x{:x} (guest 0x{:x})",
                            v[i].0,
                            v.get(i + 1).map_or(0, |e| e.0),
                            v.get(i + 1).map_or(0, |e| e.1)
                        );
                    }
                }
                let _ = crate::crash::GUEST_FNS.set(v);
            }
        }
        let set_host: unsafe extern "C" fn(*const HostTable) -> i32 = unsafe { std::mem::transmute(sym(&lib, b"swrc_module_set_host\0", &name)?) };
        let v = unsafe { abi() };
        if v != ABI_VERSION {
            return Err(Error::Abi(format!("module ABI {v}, runtime ABI {ABI_VERSION}")));
        }
        let mut info = ModuleInfo::default();
        unsafe { info_fn(&mut info) };
        let host_size = info.host_size as usize;
        if info.cpu_size as usize != std::mem::size_of::<Cpu>()
            || (host_size != std::mem::size_of::<HostTable>() && host_size != crate::cpu::HOST_TABLE_V1_SIZE)
        {
            return Err(Error::Abi(format!(
                "SwrcCpu {} / SwrcHost {} bytes, runtime expects {} / {}",
                info.cpu_size,
                info.host_size,
                std::mem::size_of::<Cpu>(),
                std::mem::size_of::<HostTable>()
            )));
        }
        let image_path = image;
        let image = std::fs::read(image_path)?;
        let beside = |f: &str| image_path.parent().map(|d| d.join(f)).filter(|p| p.is_file());
        let layout = match beside("swrc_modules.json") {
            Some(p) => Some(loader::Layout::parse(&std::fs::read(p)?).map_err(Error::Setup)?),
            None => None,
        };
        let npdm = match beside("main.npdm") {
            Some(p) => Some(loader::Npdm::parse(&std::fs::read(&p)?).ok_or_else(|| Error::Setup(format!("{} is not an NPDM", p.display())))?),
            None => None,
        };
        let hle_symbols = match beside("swrc_hle.json") {
            Some(p) => crate::hle::Hle::parse_symbols(&std::fs::read(p)?).map_err(Error::Setup)?,
            None => Default::default(),
        };
        let mem = GuestMemory::new()?;
        crate::crash::install(module, sym(&lib, b"swrc_module_abi\0", &name)?, mem.host_base() as usize);
        if let Some(secs) = std::env::var("SWRC_SAMPLE").ok().and_then(|v| v.parse().ok()) {
            crate::crash::start_sampler(secs);
        }
        if std::env::var_os("SWRC_PROFILE").is_some() {
            crate::crash::start_profiler();
        }
        if std::env::var_os("SWRC_GUEST_PROFILE").is_some() {
            crate::crash::start_guest_profiler();
        }
        let inner = Arc::new(Inner {
            run_fn,
            info,
            mem_base: mem.host_base() as usize,
            kernel: Mutex::new(Kernel::new(mem)),
            image,
            layout,
            npdm,
            start: Instant::now(),
            _lib: lib,
        });
        inner.kernel.lock().hle.set_symbols(hle_symbols);
        // Every symbol, for handlers that call the title's own functions.
        if let Some(p) = beside("swrc_symbols.txt") {
            let text = std::fs::read_to_string(p).unwrap_or_default();
            let all = text
                .lines()
                .filter_map(|l| {
                    let (a, n) = l.split_once(' ')?;
                    Some((n.trim().to_string(), u64::from_str_radix(a, 16).ok()?))
                })
                .collect();
            inner.kernel.lock().hle.set_all_symbols(all);
        }
        let weak = Arc::downgrade(&inner);
        inner.kernel.lock().spawner = Some(Arc::new(move |t| spawn_thread(&weak, t)));
        // Modules built before `hle_try` take the table without it.
        let table = Box::new(HostTable {
            size: host_size as u32,
            ctx: Arc::as_ptr(&inner) as *mut c_void,
            svc: host_svc,
            unimpl: host_unimpl,
            brk: host_brk,
            mrs: host_mrs,
            msr: host_msr,
            cntvct: host_cntvct,
            missing_function: host_missing,
            stub: host_stub,
            hle_try: host_hle_try,
        });
        if unsafe { set_host(&*table) } != 0 {
            return Err(Error::Abi("module rejected the host table".into()));
        }
        Ok(Runtime { inner, _table: table })
    }

    pub fn info(&self) -> ModuleInfo {
        self.inner.info
    }

    pub fn kernel(&self) -> MutexGuard<'_, Kernel> {
        self.inner.kernel.lock()
    }

    /// Something that can end the process from any thread (see `ExitHandle`).
    pub fn exit_handle(&self) -> ExitHandle {
        ExitHandle(self.inner.clone())
    }

    /// Runs the module's entry point on the calling thread until the process exits.
    pub fn run(&self, opts: &LaunchOptions) -> Result<Outcome, Error> {
        let inner = &self.inner;
        let (mut cpu, m) = {
            let mut k = inner.kernel.lock();
            let cpu = loader::setup(&mut k, &inner.info, &inner.image, inner.layout.as_ref(), inner.npdm.as_ref(), opts).map_err(Error::Setup)?;
            (cpu, k.mem.host_base())
        };
        if let Ok(spec) = std::env::var("SWRC_MATHTEST") {
            start_math_test(inner.clone(), spec);
        }
        crate::diff::write_info(m as u64);
        crate::crash::enter(&*cpu);
        if let Some(t) = inner.kernel.lock().threads.get(&MAIN_THREAD_ID).cloned() {
            crate::sched::register(&t);
        }
        crate::sched::acquire(false);
        enter_guest();
        let code = unsafe { (inner.run_fn)(&mut *cpu, m, inner.info.entry) };
        leave_guest();
        crate::sched::shutdown();
        let mut k = inner.kernel.lock();
        if k.exit_code.is_none() {
            match code {
                0 | halt::EXIT_THREAD => k.exit_code = Some(cpu.x[0]),
                halt::EXIT_PROCESS => k.exit_code = Some(0),
                _ => {}
            }
        }
        // Stop the remaining guest threads: blocked ones wake up and exit,
        // running ones stop at their next system call.
        k.set_exiting();
        KERNEL_CV.notify_all();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline
            && k.threads
                .values()
                .any(|t| t.started.load(Ordering::SeqCst) && !t.exited.load(Ordering::SeqCst) && t.id != MAIN_THREAD_ID)
        {
            KERNEL_CV.wait_for(&mut k, Duration::from_millis(10));
        }
        Ok(Outcome {
            exit_code: if k.fatal.is_some() { None } else { k.exit_code },
            fatal: k.fatal.clone(),
            log: k.log.clone(),
        })
    }
}

/// SWRC_ONE_CORE: guest code runs on one thread at a time (a global lock
/// held while in guest code, released in system calls), to tell races in
/// the title from other bugs (debugging).
static ONE_CORE: parking_lot::Mutex<()> = parking_lot::const_mutex(());

fn one_core() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SWRC_ONE_CORE").is_some())
}

fn enter_guest() {
    if one_core() {
        std::mem::forget(ONE_CORE.lock());
    }
}

fn leave_guest() {
    if one_core() {
        unsafe { ONE_CORE.force_unlock() };
    }
}

fn spawn_thread(weak: &Weak<Inner>, t: Arc<GuestThread>) {
    // Called from svcStartThread, which holds the kernel lock: do not lock here.
    let Some(inner) = weak.upgrade() else { return };
    let m = inner.mem_base;
    let asked = std::time::Instant::now();
    std::thread::Builder::new()
        .name(format!("guest-{}", t.id))
        .stack_size(8 << 20)
        .spawn(move || {
            // SWRC_THREADLOG: how long a started thread takes to run.
            if crate::env_flag!("SWRC_THREADLOG") {
                eprintln!(
                    "[thread] {:x} entry 0x{:x} running after {} us (frame {})",
                    t.id,
                    t.entry,
                    asked.elapsed().as_micros(),
                    crate::nvn::presents()
                );
            }
            let mut cpu = Cpu::boxed();
            cpu.x[0] = t.arg;
            cpu.x[31] = t.stack_top;
            cpu.x[30] = HOST_RETURN;
            cpu.tpidrro_el0 = t.tls;
            cpu.user = t.id as usize as *mut c_void;
            crate::crash::enter(&*cpu);
            let debug = std::env::var_os("SWRC_SAMPLE").is_some();
            if debug {
                eprintln!("swrc: thread {:x} starts at 0x{:x}", t.id, t.entry);
            }
            crate::sched::register(&t);
            crate::sched::acquire(false);
            enter_guest();
            let code = unsafe { (inner.run_fn)(&mut *cpu, m as *mut u8, t.entry) };
            leave_guest();
            crate::sched::unregister();
            if debug {
                eprintln!("swrc: thread {:x} ended with {code}", t.id);
            }
            if crate::env_flag!("SWRC_THREADLOG") {
                eprintln!(
                    "[thread] {:x} ended after {} us (frame {})",
                    t.id,
                    asked.elapsed().as_micros(),
                    crate::nvn::presents()
                );
            }
            let mut k = inner.kernel.lock();
            t.exited.store(true, Ordering::SeqCst);
            k.release_thread_if_done(&t);
            if code == halt::EXIT_PROCESS || code == halt::FATAL {
                k.set_exiting();
            }
            KERNEL_CV.notify_all();
        })
        .expect("spawning a guest thread");
}

unsafe fn inner<'a>(ctx: *mut c_void) -> &'a Inner {
    unsafe { &*(ctx as *const Inner) }
}

fn is_main(cpu: &Cpu) -> bool {
    threads::current_id(cpu) == MAIN_THREAD_ID
}

fn set_fatal(inner: &Inner, cpu: &mut Cpu, msg: String) {
    let mut k = inner.kernel.lock();
    k.log_line(format!("[swrc] fatal: {msg}"));
    k.fatal = Some(msg);
    k.set_exiting();
    KERNEL_CV.notify_all();
    cpu.halt = halt::FATAL;
}

unsafe extern "C" fn host_svc(ctx: *mut c_void, cpu: *mut Cpu, _m: *mut u8, imm: u32, pc: u64) {
    leave_guest();
    let _back = GuestAgain;
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut g = inner.kernel.lock();
        if g.exiting {
            cpu.halt = if is_main(cpu) { halt::EXIT_PROCESS } else { halt::EXIT_THREAD };
            return;
        }
        let args = [cpu.x[0], cpu.x[1], cpu.x[2], cpu.x[3]];
        if g.trace_svc || crate::input::live_trace() {
            g.log_line(format!(
                "[svc] {:>8.3} t{:x} 0x{imm:02x} ({:x}, {:x}, {:x}, {:x}) at 0x{pc:x}",
                trace_clock(),
                threads::current_id(cpu),
                args[0],
                args[1],
                args[2],
                args[3]
            ));
        }
        if !threads::dispatch(&mut g, &KERNEL_CV, cpu, imm) {
            // SWRC_SLOWFRAMES: the longest kernel-locked system call this frame.
            if crate::env_flag!("SWRC_SLOWFRAMES") {
                let label = match imm {
                    0x21 | 0x22 => {
                        let h = if imm == 0x21 { cpu.x[0] as u32 } else { cpu.x[2] as u32 };
                        match g.get(h) {
                            Some(crate::kernel::Object::Session(crate::kernel::Session::Single(s))) => format!("ipc {}", s.name()),
                            Some(crate::kernel::Object::Session(_)) => "ipc (domain)".to_string(),
                            _ => "ipc".to_string(),
                        }
                    }
                    _ => format!("svc 0x{imm:x}"),
                };
                let t = std::time::Instant::now();
                svc::dispatch(&mut g, cpu, imm);
                crate::threads::note_locked(t.elapsed().as_micros() as u64, label);
            } else {
                svc::dispatch(&mut g, cpu, imm);
            }
            // A service call that waits (a socket receive, an ldn scan):
            // finished here, where the lock can be let go.
            if let Some(p) = g.pending_ipc.take() {
                cpu.x[0] = svc::complete_blocking(&mut g, p) as u64;
                if g.fatal.is_some() {
                    cpu.halt = halt::FATAL;
                } else if g.exiting {
                    cpu.halt = if is_main(cpu) { halt::EXIT_PROCESS } else { halt::EXIT_THREAD };
                }
            }
        }
        // SWRC_FPCR_LOG: report every distinct FPCR value a thread runs with.
        if crate::env_flag!("SWRC_FPCR_LOG") {
            static SEEN: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());
            let mut seen = SEEN.lock().unwrap();
            if !seen.contains(&cpu.fpcr) {
                seen.push(cpu.fpcr);
                eprintln!("swrc: fpcr 0x{:x} on thread {:x}", cpu.fpcr, threads::current_id(cpu));
            }
        }
        if g.trace_svc || crate::input::live_trace() {
            g.log_line(format!(
                "[svc] {:>8.3} t{:x} 0x{imm:02x} -> {:x}, {:x}",
                trace_clock(),
                threads::current_id(cpu),
                cpu.x[0],
                cpu.x[1]
            ));
        }
        if g.exiting {
            KERNEL_CV.notify_all();
        }
        let sys = g.registry.system.clone();
        sys.update_input(&mut g.mem);
        drop(g);
        crate::display::wait_for_pacing();
        crate::nvn::after_unlock();
    }));
    if r.is_err() {
        set_fatal(inner, cpu, format!("runtime panic while handling svc 0x{imm:x} at 0x{pc:x}"));
    }
}

unsafe extern "C" fn host_unimpl(ctx: *mut c_void, cpu: *mut Cpu, pc: u64, word: u32) {
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    let what = if word >> 16 == 0 {
        "udf (permanently undefined) instruction"
    } else {
        "unimplemented instruction"
    };
    set_fatal(inner, cpu, format!("{what} 0x{word:08x} at 0x{pc:x}"));
}

unsafe extern "C" fn host_brk(ctx: *mut c_void, cpu: *mut Cpu, imm: u32, pc: u64) {
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    if imm == 0xF005 {
        let k = inner.kernel.lock();
        let vt = k.mem.read_u64(cpu.x[0]).unwrap_or(0);
        drop(k);
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 400 {
            eprintln!(
                "[pxattach] t{:x} fn 0x{pc:x} actor 0x{:x} (vt 0x{vt:x}) shape 0x{:x} lr 0x{:x}",
                threads::current_id(cpu),
                cpu.x[0],
                cpu.x[1],
                cpu.x[30]
            );
        }
        return;
    }
    if imm == 0xF004 {
        // PxScene::addActor(scene, actor) / addActors(scene, actors, n) / removeActor.
        let what = match pc {
            0x80fb110 => "addActor",
            0x80fb760 => "addActors",
            _ => "removeActor",
        };
        let k = inner.kernel.lock();
        let vt = |a: u64| k.mem.read_u64(a).unwrap_or(0);
        if pc == 0x80fb760 {
            let n = cpu.x[2] as u32;
            let list: Vec<String> = (0..n.min(16) as u64)
                .map(|i| {
                    let a = vt(cpu.x[1] + 8 * i);
                    format!("0x{a:x}(vt 0x{:x})", vt(a))
                })
                .collect();
            eprintln!(
                "[pxscene] t{:x} {what} scene 0x{:x} n {n} {}",
                threads::current_id(cpu),
                cpu.x[0],
                list.join(" ")
            );
        } else {
            eprintln!(
                "[pxscene] t{:x} {what} scene 0x{:x} actor 0x{:x} (vt 0x{:x}) lr 0x{:x}",
                threads::current_id(cpu),
                cpu.x[0],
                cpu.x[1],
                vt(cpu.x[1]),
                cpu.x[30]
            );
        }
        return;
    }
    if imm == 0xF003 {
        // PhysX Foundation::error(code, file, line, fmt, ...).
        let k = inner.kernel.lock();
        let file = k.mem.read_cstr(cpu.x[2], 0x100).unwrap_or_default();
        let fmt = k.mem.read_cstr(cpu.x[4], 0x200).unwrap_or_default();
        drop(k);
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
            eprintln!(
                "[physx] t{:x} code {} {}:{} {} (x5 0x{:x})",
                threads::current_id(cpu),
                cpu.x[1] as i32,
                file,
                cpu.x[3],
                fmt,
                cpu.x[5]
            );
        }
        return;
    }
    if imm == 0xF002 {
        // Format-string log (vsnprintf/vsprintf: x2/x1; snprintf/sprintf: x2/x1).
        let fmt_reg = match pc {
            0xbc860d0 | 0xbc84ee8 => cpu.x[2],
            _ => cpu.x[1],
        };
        let fmt = inner.kernel.lock().mem.read_cstr(fmt_reg, 0x200).unwrap_or_default();
        static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let mut seen = SEEN.lock().unwrap();
        if !seen.contains(&fmt) && seen.len() < 5000 {
            seen.push(fmt.clone());
            eprintln!("[fmtlog] t{:x} lr 0x{:x} {}", threads::current_id(cpu), cpu.x[30], fmt.replace('\n', "\\n"));
        }
        return;
    }
    if imm == 0xF001 {
        // File-system call log (entry hooks patched into the generated code).
        let path = inner.kernel.lock().mem.read_cstr(cpu.x[1], 0x301).unwrap_or_default();
        let what = match pc {
            0xb983700 => "OpenFile",
            0xb983550 => "GetEntryType",
            0xb983a10 => "OpenDirectory",
            _ => "fs",
        };
        eprintln!("[fslog] t{:x} {what} {path}", threads::current_id(cpu));
        return;
    }
    if imm == 0xF000 {
        // A function entry while the module flag is set: a scheduler poll
        // (SWRC_CORES) and/or a call-trace entry (SWRC_CALLTRACE).
        crate::sched::poll();
        if crate::diff::enabled() {
            crate::diff::hook(cpu, pc, is_main(cpu));
        }
        if crate::calltrace::tracing() {
            crate::calltrace::record(threads::current_id(cpu), pc, cpu.x[0], cpu.x[1]);
        }
        return;
    }
    set_fatal(inner, cpu, format!("brk #0x{imm:x} at 0x{pc:x}"));
}

unsafe extern "C" fn host_mrs(ctx: *mut c_void, _cpu: *mut Cpu, key: u32) -> u64 {
    let inner = unsafe { inner(ctx) };
    inner.kernel.lock().log_line(format!("[swrc] read of unsupported system register 0x{key:x}"));
    0
}

unsafe extern "C" fn host_msr(ctx: *mut c_void, _cpu: *mut Cpu, key: u32, v: u64) {
    let inner = unsafe { inner(ctx) };
    inner
        .kernel
        .lock()
        .log_line(format!("[swrc] ignored write 0x{v:x} to system register 0x{key:x}"));
}

unsafe extern "C" fn host_cntvct(ctx: *mut c_void) -> u64 {
    let inner = unsafe { inner(ctx) };
    let ns = inner.start.elapsed().as_nanos() as u64;
    ns / 10_000 * 192 + (ns % 10_000) * 192 / 10_000
}

unsafe extern "C" fn host_missing(ctx: *mut c_void, cpu: *mut Cpu, m: *mut u8, addr: u64) {
    // Trivial host functions run without the kernel lock.
    if let Some(f) = crate::hle::fast(addr) {
        f(unsafe { &mut *cpu }, m);
        return;
    }
    leave_guest();
    let _back = GuestAgain;
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    // Host functions (NVN procs and the like) are called through pointers.
    if addr >= crate::hle::HOST_FN_BASE && run_guest_handler(inner, cpu, addr).is_some() {
        return;
    }
    if addr >= crate::hle::HOST_FN_BASE {
        let mut k = inner.kernel.lock();
        let t = std::time::Instant::now();
        if crate::hle::dispatch(&mut k, cpu, addr) {
            if crate::env_flag!("SWRC_SLOWFRAMES") {
                crate::threads::note_locked(t.elapsed().as_micros() as u64, format!("host fn 0x{addr:x}"));
            }
            if k.exiting {
                KERNEL_CV.notify_all();
            }
            drop(k);
            // GPU waits (syncs, frame backpressure) happen unlocked.
            crate::nvn::after_unlock();
            return;
        }
    }
    if addr == crate::diff::MAGIC_RETURN {
        let view = inner.kernel.lock().mem.view();
        if crate::diff::on_magic_return(cpu, &view) {
            return;
        }
    }
    if addr == HOST_RETURN {
        // Returning from an entry point: the main thread ends the process,
        // other threads just end.
        if is_main(cpu) {
            let mut k = inner.kernel.lock();
            if k.exit_code.is_none() {
                k.exit_code = Some(cpu.x[0]);
            }
            cpu.halt = halt::EXIT_PROCESS;
        } else {
            cpu.halt = halt::EXIT_THREAD;
        }
        return;
    }
    crate::crash::learn_function(addr);
    set_fatal(
        inner,
        cpu,
        format!(
            "jump to 0x{addr:x}, which has no recompiled function (recorded in learned_functions.txt beside the game module: the next recompile adds it); lr 0x{:x}, sp 0x{:x}, x0 0x{:x}, x16 0x{:x}, x17 0x{:x}",
            cpu.x[30], cpu.x[31], cpu.x[0], cpu.x[16], cpu.x[17]
        ),
    );
}

/// Guest handlers' access to the kernel and to guest code.
struct HostEnv<'a>(&'a Inner);

impl crate::hle::GuestEnv for HostEnv<'_> {
    fn with_kernel(&self, f: &mut dyn FnMut(&mut Kernel)) {
        let mut k = self.0.kernel.lock();
        f(&mut k);
    }
    fn run(&self, cpu: &mut Cpu, addr: u64) -> u32 {
        enter_guest();
        let code = unsafe { (self.0.run_fn)(cpu, self.0.mem_base as *mut u8, addr) };
        leave_guest();
        code
    }
}

/// Runs the guest handler for `addr`, if there is one, without the kernel
/// lock (the caller has left guest code). Some(declined) when it ran.
fn run_guest_handler(inner: &Inner, cpu: &mut Cpu, addr: u64) -> Option<bool> {
    let (name, h) = inner.kernel.lock().hle.guest(addr)?;
    let env = HostEnv(inner);
    let mut call = crate::hle::GuestCall {
        cpu,
        m: inner.mem_base as *mut u8,
        name: &name,
        env: &env,
        declined: false,
    };
    h(&mut call);
    Some(call.declined)
}

unsafe extern "C" fn host_hle_try(ctx: *mut c_void, cpu: *mut Cpu, _m: *mut u8, addr: u64) -> u32 {
    leave_guest();
    let _back = GuestAgain;
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    match run_guest_handler(inner, cpu, addr) {
        Some(false) => 1,
        _ => 0,
    }
}

unsafe extern "C" fn host_stub(ctx: *mut c_void, cpu: *mut Cpu, _m: *mut u8, addr: u64) {
    leave_guest();
    let _back = GuestAgain;
    let (inner, cpu) = unsafe { (inner(ctx), &mut *cpu) };
    if run_guest_handler(inner, cpu, addr).is_some() {
        return;
    }
    let handled = {
        let mut k = inner.kernel.lock();
        let handled = crate::hle::dispatch(&mut k, cpu, addr);
        if k.exiting {
            KERNEL_CV.notify_all();
        }
        handled
    };
    crate::nvn::after_unlock();
    if !handled {
        set_fatal(inner, cpu, format!("function 0x{addr:x} is marked `skip` but has no replacement"));
    }
}

/// Seconds since the first traced call.
fn trace_clock() -> f64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

/// Re-enters guest code (SWRC_ONE_CORE) when a host call returns.
struct GuestAgain;
impl Drop for GuestAgain {
    fn drop(&mut self) {
        enter_guest();
    }
}

/// SWRC_MATHTEST=name@addr,...: once the title is running, calls each of its
/// own float math functions (f32 -> f32, or (f32, f32) -> f32 for names
/// ending in "2", "pow", "fmod" or "hypot") with many inputs on a separate
/// host thread and compares the results with the host's, writing
/// mathtest.txt. A mistranslated floating-point instruction shows up as
/// wrong results there (debugging).
fn start_math_test(inner: Arc<Inner>, spec: String) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        // A private stack for the calls.
        const STACK: u64 = 0xF_E000_0000;
        const STACK_SIZE: u64 = 0x10_0000;
        {
            let mut k = inner.kernel.lock();
            if let Err(e) = k.mem.map(STACK, STACK_SIZE, crate::memory::state::NORMAL, crate::memory::perm::RW) {
                let _ = std::fs::write("mathtest.txt", format!("could not map a stack: 0x{e:x}"));
                return;
            }
        }
        let m = inner.mem_base as *mut u8;
        let call = |addr: u64, a: f32, b: f32| -> f32 {
            let mut cpu = Cpu::boxed();
            cpu.x[31] = STACK + STACK_SIZE - 0x100;
            cpu.x[30] = HOST_RETURN;
            cpu.user = 0xFFFF_0000usize as *mut c_void;
            unsafe {
                cpu.q[0].d[0] = a.to_bits() as u64;
                cpu.q[1].d[0] = b.to_bits() as u64;
                (inner.run_fn)(&mut *cpu, m, addr);
                f32::from_bits(cpu.q[0].d[0] as u32)
            }
        };
        // Deterministic inputs over useful ranges.
        let mut seed = 0x1234_5678u32;
        let mut rnd = move |lo: f32, hi: f32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            lo + (seed as f32 / u32::MAX as f32) * (hi - lo)
        };
        let mut report = String::new();
        for item in spec.split(',') {
            let Some((name, addr)) = item.split_once('@') else { continue };
            let Ok(addr) = u64::from_str_radix(addr.trim_start_matches("0x"), 16) else {
                continue;
            };
            let two = name.ends_with('2') || name.starts_with("pow") || name.starts_with("fmod") || name.starts_with("hypot");
            let host = |a: f32, b: f32| -> f32 {
                match name {
                    "atan2f" => a.atan2(b),
                    "powf" => a.powf(b),
                    "fmodf" => a % b,
                    "hypotf" => a.hypot(b),
                    "sinf" => a.sin(),
                    "cosf" => a.cos(),
                    "tanf" => a.tan(),
                    "asinf" => a.asin(),
                    "acosf" => a.acos(),
                    "atanf" => a.atan(),
                    "expf" => a.exp(),
                    "logf" => a.ln(),
                    "sqrtf" => a.sqrt(),
                    "floorf" => a.floor(),
                    "ceilf" => a.ceil(),
                    "roundf" => a.round(),
                    _ => f32::NAN,
                }
            };
            let (lo, hi) = match name {
                "asinf" | "acosf" => (-1.0, 1.0),
                "logf" | "sqrtf" => (0.0, 1000.0),
                "expf" => (-20.0, 20.0),
                "powf" => (0.0, 10.0),
                _ => (-10.0, 10.0),
            };
            let mut bad = 0;
            let mut first = Vec::new();
            let n = 20000;
            for _ in 0..n {
                let a = rnd(lo, hi);
                let b = if two {
                    rnd(if name == "powf" { -4.0 } else { lo }, if name == "powf" { 4.0 } else { hi })
                } else {
                    0.0
                };
                let got = call(addr, a, b);
                let want = host(a, b);
                let ok = (got.is_nan() && want.is_nan()) || (got - want).abs() <= 1e-5 * want.abs().max(1.0);
                if !ok {
                    bad += 1;
                    if first.len() < 8 {
                        first.push(format!("({a}, {b}) -> {got} want {want}"));
                    }
                }
            }
            report += &format!("{name} @0x{addr:x}: {bad} of {n} wrong\n");
            for f in first {
                report += &format!("    {f}\n");
            }
        }
        let _ = std::fs::write("mathtest.txt", report);
        eprintln!("swrc: math test written to mathtest.txt");
    });
}
