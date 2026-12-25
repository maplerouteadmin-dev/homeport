//! Pausing guest threads (svcSetThreadActivity) and reading their registers
//! (svcGetThreadContext3), as a stop-the-world garbage collector does: Unity's
//! IL2CPP runtime (Boehm GC: Final Fantasy XV Pocket Edition, Sports Story)
//! pauses every other thread, reads each one's registers and stack pointer,
//! scans their stacks and resumes them.
//!
//! Each guest thread runs on its own host thread, and a pause is cooperative:
//! a paused thread stops where its registers are all in its `Cpu`, on its way
//! back into guest code from the host (a system call, a host function) or at
//! a function entry (the module's call-trace flag makes those call the host
//! while a pause is pending). A thread waiting in the host (blocked in a
//! system call: its core let go, `quiet`) counts as stopped too: it parks
//! before it runs guest code again, and it takes its `Cpu`'s lock to stop
//! waiting, so its registers are not copied while host code writes them
//! (a system call's results). A thread running host code that isn't
//! waiting is not stopped (that code reads and writes its `Cpu`):
//! GetThreadContext3 waits for it to wait or park. Nor is a thread in host
//! code called from guest code run by the host (a callback: `nested`),
//! where no thread parks. Like Horizon's, GetThreadContext3 of a paused
//! thread returns its registers once it has stopped, never those of a
//! thread still running: it waits as long as that takes (a loop without
//! calls doesn't stop; logged after STOP_WAIT). Nothing is suspended on the host: a
//! thread stopped by the OS could hold a host lock (the heap's, the one-core
//! lock, a fast host function's) that the collector then waits on, and the
//! values recompiled code keeps in host registers would be missing from its
//! `Cpu`.
//!
//! Cost when nothing is paused: entering and leaving the host touch only the
//! thread's own counter (plain loads and stores) and read one shared word.
//! The ordering that needs (a thread going back into guest code must either
//! see a pause or be seen leaving the host) is paid on the pausing side by a
//! process-wide barrier (FlushProcessWriteBuffers, membarrier).

use crate::cpu::Cpu;
use parking_lot::{Condvar, Mutex};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering, compiler_fence, fence};
use std::time::{Duration, Instant};

/// After this long waiting for a paused thread to stop, GetThreadContext3
/// logs that it is still waiting (a loop without calls never reaches a
/// function entry).
const STOP_WAIT: Duration = Duration::from_secs(1);

struct State {
    /// The thread's `Cpu` (0: not running guest code yet, or ended). Held
    /// while its registers are copied, so the thread can't free it then.
    cpu: Mutex<usize>,
    paused: AtomicBool,
    parked: AtomicBool,
    /// Host frames the thread is in (leave_guest +1, enter_guest -1). Written
    /// by its own thread only, read by a pausing one. A started thread that
    /// hasn't run yet counts as one (it enters guest code through
    /// `entering`, and parks there if paused).
    outside: AtomicI32,
    /// Callbacks the thread is in (`nested`): it parks nowhere then.
    nested: AtomicU32,
    /// Waiting in the host (core let go: `waiting` .. `waking`), not
    /// touching its `Cpu`; set from svcStartThread until its thread first
    /// takes its core. Cleared under the `cpu` lock.
    quiet: AtomicBool,
    /// Paused and not yet seen stopped: function entries poll for it.
    flagged: AtomicBool,
}

impl State {
    fn new() -> Self {
        State {
            cpu: Mutex::new(0),
            paused: AtomicBool::new(false),
            parked: AtomicBool::new(false),
            outside: AtomicI32::new(1),
            nested: AtomicU32::new(0),
            quiet: AtomicBool::new(true),
            flagged: AtomicBool::new(false),
        }
    }

    /// With `cpu` (its value) locked: the thread can't start writing its
    /// registers until that lock is let go.
    fn stopped_with(&self, cpu: usize) -> bool {
        cpu != 0
            && (self.parked.load(Ordering::SeqCst)
                || (self.quiet.load(Ordering::SeqCst)
                    && self.outside.load(Ordering::SeqCst) > 0
                    && self.nested.load(Ordering::SeqCst) == 0))
    }

    fn stopped(&self) -> bool {
        self.stopped_with(*self.cpu.lock())
    }
}

/// Every guest thread from svcStartThread (or the main thread's start) to
/// its end. Pauses, resumes and ends change the counters under this lock.
static THREADS: Mutex<Option<HashMap<u64, Arc<State>>>> = Mutex::new(None);
static PARK: Mutex<()> = Mutex::new(());
static PARK_CV: Condvar = Condvar::new();
/// Threads asked to pause and not resumed yet.
static PENDING: AtomicUsize = AtomicUsize::new(0);
/// Paused threads not yet seen stopped (`State::flagged`): only while some
/// are does every function entry call the host (the collector itself runs
/// at full speed once the others have stopped; a stopped thread in the host
/// parks at `entering` through PENDING).
static FLAGGED: AtomicUsize = AtomicUsize::new(0);
/// The process is exiting: parked threads go.
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
/// The pausing side's barrier orders the hot path (else it fences itself).
static HEAVY_BARRIER: AtomicBool = AtomicBool::new(cfg!(windows));

thread_local! {
    static CURRENT: Cell<*const State> = const { Cell::new(std::ptr::null()) };
    static OWNED: RefCell<Option<Arc<State>>> = const { RefCell::new(None) };
    /// Callbacks on a thread that isn't a guest thread (no State).
    static NESTED: Cell<u32> = const { Cell::new(0) };
}

/// Whether function entries should call the host (a paused thread may still
/// be running guest code).
pub fn pending() -> bool {
    FLAGGED.load(Ordering::Relaxed) > 0
}

/// Under the THREADS lock.
fn unflag(s: &State) {
    if s.flagged.swap(false, Ordering::SeqCst) {
        FLAGGED.fetch_sub(1, Ordering::SeqCst);
        crate::calltrace::refresh_flag();
    }
}

/// SWRC_SUSPENDLOG: each pause, resume and context read.
fn log(what: std::fmt::Arguments) {
    if crate::env_flag!("SWRC_SUSPENDLOG") {
        eprintln!("[suspend] {what}");
    }
}

/// The process is exiting (the kernel's exit flag): parked threads go, none
/// parks again. (Not in unit tests: other modules' tests exit their kernels
/// while these run.)
pub fn shutdown() {
    #[cfg(not(test))]
    release_all();
}

fn release_all() {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let _g = PARK.lock();
    PARK_CV.notify_all();
}

/// A full barrier on every CPU running this process, or false.
fn heavy_barrier() -> bool {
    #[cfg(windows)]
    {
        unsafe { windows_sys::Win32::System::Threading::FlushProcessWriteBuffers() };
        true
    }
    #[cfg(target_os = "linux")]
    {
        const MEMBARRIER_CMD_PRIVATE_EXPEDITED: libc::c_long = 1 << 3;
        if !HEAVY_BARRIER.load(Ordering::SeqCst) {
            return false;
        }
        if unsafe { libc::syscall(libc::SYS_membarrier, MEMBARRIER_CMD_PRIVATE_EXPEDITED, 0, 0) } == 0 {
            return true;
        }
        // Can't happen after a successful registration; from now on the
        // threads fence themselves (one that has just passed its compiler
        // fence is caught by the wait in `context` seeing it in guest code).
        HEAVY_BARRIER.store(false, Ordering::SeqCst);
        eprintln!("[swrc] membarrier failed after registering: threads fence on every system call now");
        false
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    false
}

fn init_barrier() {
    #[cfg(target_os = "linux")]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            const MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED: libc::c_long = 1 << 4;
            let ok = unsafe { libc::syscall(libc::SYS_membarrier, MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED, 0, 0) } == 0;
            HEAVY_BARRIER.store(ok, Ordering::SeqCst);
        });
    }
}

fn entry(id: u64) -> Arc<State> {
    THREADS.lock().get_or_insert_with(HashMap::new).entry(id).or_insert_with(|| Arc::new(State::new())).clone()
}

/// svcStartThread: thread `id` can be paused from now on, before its host
/// thread runs.
pub fn prepare(id: u64) {
    init_barrier();
    entry(id);
}

/// The calling host thread runs guest thread `id` with `cpu` (then enters
/// guest code through `entering`).
pub fn register(id: u64, cpu: *mut Cpu) {
    init_barrier();
    let s = entry(id);
    *s.cpu.lock() = cpu as usize;
    CURRENT.with(|c| c.set(Arc::as_ptr(&s)));
    OWNED.with(|o| *o.borrow_mut() = Some(s));
    let _g = PARK.lock();
    PARK_CV.notify_all();
}

/// The calling thread's guest thread has ended (its `Cpu` is about to go).
pub fn unregister(id: u64) {
    let mut m = THREADS.lock();
    if let Some(s) = m.as_mut().and_then(|m| m.remove(&id)) {
        *s.cpu.lock() = 0;
        if s.paused.swap(false, Ordering::SeqCst) {
            PENDING.fetch_sub(1, Ordering::SeqCst);
        }
        unflag(&s);
    }
    drop(m);
    CURRENT.with(|c| c.set(std::ptr::null()));
    OWNED.with(|o| *o.borrow_mut() = None);
    let _g = PARK.lock();
    PARK_CV.notify_all();
}

fn state(id: u64) -> Option<Arc<State>> {
    THREADS.lock().as_ref().and_then(|m| m.get(&id).cloned())
}

/// Host code runs guest code (a callback) / has finished running it.
pub fn nested(on: bool) {
    let s = CURRENT.with(|c| c.get());
    let step = |n: u32| if on { n + 1 } else { n.saturating_sub(1) };
    if s.is_null() {
        NESTED.with(|n| n.set(step(n.get())));
    } else {
        let s = unsafe { &*s };
        s.nested.store(step(s.nested.load(Ordering::Relaxed)), Ordering::SeqCst);
    }
}

fn is_nested(s: &State) -> bool {
    s.nested.load(Ordering::Relaxed) > 0 || NESTED.with(|n| n.get()) > 0
}

/// leave_guest: the thread enters host code.
#[inline]
pub fn left() {
    let s = CURRENT.with(|c| c.get());
    if s.is_null() {
        return;
    }
    let s = unsafe { &*s };
    s.outside.store(s.outside.load(Ordering::Relaxed) + 1, Ordering::Relaxed);
}

/// enter_guest: the thread goes back to guest code; parks first if paused.
#[inline]
pub fn entering() {
    let s = CURRENT.with(|c| c.get());
    if s.is_null() {
        return;
    }
    let s = unsafe { &*s };
    let n = (s.outside.load(Ordering::Relaxed) - 1).max(0);
    s.outside.store(n, Ordering::Relaxed);
    if HEAVY_BARRIER.load(Ordering::Relaxed) {
        compiler_fence(Ordering::SeqCst);
    } else {
        fence(Ordering::SeqCst);
    }
    if n == 0 && PENDING.load(Ordering::Relaxed) > 0 {
        park(s, false);
    }
}

/// Whether guest thread `id` is in the host now (false if not known), for
/// the scheduler: one that enters guest code after this sees what the caller
/// wrote before it (as for a pause).
pub fn in_host(id: u64) -> bool {
    if !heavy_barrier() {
        fence(Ordering::SeqCst);
    }
    state(id).is_some_and(|s| s.outside.load(Ordering::SeqCst) > 0)
}

/// The thread waits in the host with its core let go (sched::release): it
/// doesn't touch its `Cpu` until `waking`.
#[inline]
pub fn waiting() {
    let s = CURRENT.with(|c| c.get());
    if !s.is_null() {
        unsafe { &*s }.quiet.store(true, Ordering::SeqCst);
    }
}

/// The thread has its core back (sched::acquire) and may write its `Cpu`
/// again: not while a pausing thread copies it.
#[inline]
pub fn waking() {
    let s = CURRENT.with(|c| c.get());
    if s.is_null() {
        return;
    }
    let s = unsafe { &*s };
    if s.quiet.load(Ordering::Relaxed) {
        let _c = s.cpu.lock();
        s.quiet.store(false, Ordering::SeqCst);
    }
}

/// A function entry while the module flag is set.
pub fn poll() {
    if !pending() {
        return;
    }
    let s = CURRENT.with(|c| c.get());
    if !s.is_null() {
        park(unsafe { &*s }, true);
    }
}

/// Blocks the calling thread while it is paused, with its core let go (and,
/// from guest code (`in_guest`: a function entry), the one-core lock: the
/// collector needs it to run).
#[cold]
fn park(s: &State, in_guest: bool) {
    if !s.paused.load(Ordering::SeqCst) || is_nested(s) || SHUTDOWN.load(Ordering::SeqCst) {
        return;
    }
    crate::sched::blocking(|| {
        if in_guest {
            crate::host::leave_guest();
        }
        {
            let mut g = PARK.lock();
            s.parked.store(true, Ordering::SeqCst);
            PARK_CV.notify_all();
            while s.paused.load(Ordering::SeqCst) && !SHUTDOWN.load(Ordering::SeqCst) {
                PARK_CV.wait_for(&mut g, Duration::from_millis(50));
            }
            // Not while its registers are copied.
            let _c = s.cpu.lock();
            s.parked.store(false, Ordering::SeqCst);
        }
        if in_guest {
            crate::host::enter_guest();
        }
    });
}

/// Why svcSetThreadActivity / svcGetThreadContext3 failed.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not started, or ended.
    NoThread,
    /// Pausing a paused thread, resuming a running one, or reading the
    /// registers of a running one.
    InvalidState,
}

/// svcSetThreadActivity(thread, 0 runnable / 1 paused).
pub fn set_activity(id: u64, paused: bool) -> Result<(), Error> {
    let m = THREADS.lock();
    let s = m.as_ref().and_then(|m| m.get(&id)).ok_or(Error::NoThread)?;
    if s.paused.load(Ordering::SeqCst) == paused {
        return Err(Error::InvalidState);
    }
    s.paused.store(paused, Ordering::SeqCst);
    if paused {
        PENDING.fetch_add(1, Ordering::SeqCst);
        if !s.flagged.swap(true, Ordering::SeqCst) {
            FLAGGED.fetch_add(1, Ordering::SeqCst);
        }
        crate::calltrace::refresh_flag();
    } else {
        PENDING.fetch_sub(1, Ordering::SeqCst);
        unflag(s);
    }
    drop(m);
    if !paused {
        let _g = PARK.lock();
        PARK_CV.notify_all();
    }
    log(format_args!("thread {id:x} {}", if paused { "paused" } else { "resumed" }));
    Ok(())
}

/// svcGetThreadContext3: paused thread `id`'s registers as a ThreadContext
/// (0x320 bytes), once it has stopped (parked, or waiting in the host where
/// it will park on its way out). Waits as long as that takes (Horizon's
/// pause takes the thread off its core first); NoThread if it ends or the
/// process exits meanwhile, InvalidState if it is resumed meanwhile.
pub fn context(id: u64) -> Result<[u8; 0x320], Error> {
    let s = state(id).ok_or(Error::NoThread)?;
    if !s.paused.load(Ordering::SeqCst) {
        return Err(Error::InvalidState);
    }
    // Pairs with the plain store in `entering`: a thread that left the host
    // before this point shows `outside` 0 now; one that leaves after sees
    // the pause and parks.
    if !heavy_barrier() {
        fence(Ordering::SeqCst);
    }
    let start = Instant::now();
    let mut warned = false;
    loop {
        {
            let round = Instant::now();
            let mut g = PARK.lock();
            while !s.stopped()
                && s.paused.load(Ordering::SeqCst)
                && !SHUTDOWN.load(Ordering::SeqCst)
                && round.elapsed() < Duration::from_millis(50)
            {
                PARK_CV.wait_for(&mut g, Duration::from_millis(1));
            }
        }
        if SHUTDOWN.load(Ordering::SeqCst) || state(id).is_none() {
            return Err(Error::NoThread);
        }
        if !s.paused.load(Ordering::SeqCst) {
            return Err(Error::InvalidState);
        }
        let cpu = s.cpu.lock();
        if s.stopped_with(*cpu) {
            let out = unsafe { copy_context(*cpu as *const Cpu) };
            drop(cpu);
            let _m = THREADS.lock();
            if s.paused.load(Ordering::SeqCst) {
                unflag(&s);
            }
            log(format_args!("thread {id:x} context after {:?}", start.elapsed()));
            return Ok(out);
        }
        drop(cpu);
        if !warned && start.elapsed() >= STOP_WAIT {
            warned = true;
            eprintln!("[swrc] thread {id:x} has not stopped for GetThreadContext3 after {STOP_WAIT:?} (a loop without calls?): still waiting");
        }
    }
}

/// A stopped thread's registers (its `Cpu` lock held).
unsafe fn copy_context(cpu: *const Cpu) -> [u8; 0x320] {
    let mut out = [0u8; 0x320];
    unsafe {
        let x = std::ptr::addr_of!((*cpu).x).read();
        // x0..x28, fp, lr, sp.
        for (i, r) in x.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&r.to_le_bytes());
        }
        // pc: not kept by recompiled code; where the thread returns to.
        out[0x100..0x108].copy_from_slice(&x[30].to_le_bytes());
        let (n, z, c, v) = ((*cpu).n as u32, (*cpu).z as u32, (*cpu).c as u32, (*cpu).v as u32);
        let pstate = ((n & 1) << 31) | ((z & 1) << 30) | ((c & 1) << 29) | ((v & 1) << 28);
        out[0x108..0x10C].copy_from_slice(&pstate.to_le_bytes());
        let q = std::ptr::addr_of!((*cpu).q) as *const u8;
        std::ptr::copy_nonoverlapping(q, out[0x110..0x310].as_mut_ptr(), 0x200);
        out[0x310..0x314].copy_from_slice(&(*cpu).fpcr.to_le_bytes());
        out[0x314..0x318].copy_from_slice(&(*cpu).fpsr.to_le_bytes());
        out[0x318..0x320].copy_from_slice(&(*cpu).tpidr_el0.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;
    use std::thread;

    /// The counters are process-wide: one test at a time, each checks they
    /// are back to 0.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> parking_lot::MutexGuard<'static, ()> {
        let g = SERIAL.lock();
        SHUTDOWN.store(false, Ordering::SeqCst);
        g
    }

    fn balanced() {
        assert_eq!(PENDING.load(Ordering::SeqCst), 0, "PENDING");
        assert_eq!(FLAGGED.load(Ordering::SeqCst), 0, "FLAGGED");
    }

    fn u64_at(c: &[u8; 0x320], off: usize) -> u64 {
        u64::from_le_bytes(c[off..off + 8].try_into().unwrap())
    }

    fn wait_until(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(5), "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// A guest thread whose guest code is a loop of function entries (polls)
    /// counting `progress`; `calls` false: a loop with no calls.
    fn guest_loop(id: u64, calls: bool, stop: Arc<AtomicBool>, progress: Arc<AtomicU64>) -> thread::JoinHandle<()> {
        guest_loop_calling(id, Arc::new(AtomicBool::new(calls)), stop, progress)
    }

    fn guest_loop_calling(id: u64, calls: Arc<AtomicBool>, stop: Arc<AtomicBool>, progress: Arc<AtomicU64>) -> thread::JoinHandle<()> {
        let (tx, rx) = mpsc::channel();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            cpu.x[0] = 0x1234;
            cpu.x[29] = 0xF0F0;
            cpu.x[30] = 0x8001000;
            cpu.x[31] = 0x4000_0000;
            cpu.tpidr_el0 = 0x77;
            cpu.z = 1;
            register(id, &mut *cpu as *mut Cpu);
            // Its core taken (sched::acquire).
            waking();
            entering();
            tx.send(()).unwrap();
            while !stop.load(Ordering::SeqCst) {
                if calls.load(Ordering::SeqCst) {
                    poll();
                }
                progress.fetch_add(1, Ordering::SeqCst);
                std::hint::spin_loop();
            }
            left();
            unregister(id);
        });
        rx.recv().unwrap();
        h
    }

    #[test]
    fn a_thread_in_guest_code_parks_at_a_function_entry() {
        let _s = serial();
        let (stop, progress) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let h = guest_loop(0x5101, true, stop.clone(), progress.clone());
        set_activity(0x5101, true).unwrap();
        let c = context(0x5101).unwrap();
        // Parked, or on its way there from its function entry (in the host).
        assert!(state(0x5101).unwrap().stopped(), "stopped before its registers were read");
        wait_until("parked", || state(0x5101).unwrap().parked.load(Ordering::SeqCst));
        // Stopped: function entries need not call the host for it any more.
        assert!(!state(0x5101).unwrap().flagged.load(Ordering::SeqCst));
        assert!(!pending());
        assert_eq!(u64_at(&c, 0), 0x1234);
        assert_eq!(u64_at(&c, 0xE8), 0xF0F0, "fp");
        assert_eq!(u64_at(&c, 0xF0), 0x8001000, "lr");
        assert_eq!(u64_at(&c, 0xF8), 0x4000_0000, "sp");
        assert_eq!(u64_at(&c, 0x100), 0x8001000, "pc");
        assert_eq!(u32::from_le_bytes(c[0x108..0x10C].try_into().unwrap()), 1 << 30, "pstate Z");
        assert_eq!(u64_at(&c, 0x318), 0x77, "tpidr");
        // It stays stopped while paused.
        let p = progress.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(progress.load(Ordering::SeqCst), p);
        // Pausing again / resuming twice: InvalidState, as on Horizon.
        assert_eq!(set_activity(0x5101, true), Err(Error::InvalidState));
        set_activity(0x5101, false).unwrap();
        assert_eq!(set_activity(0x5101, false), Err(Error::InvalidState));
        wait_until("resumed", || progress.load(Ordering::SeqCst) != p);
        stop.store(true, Ordering::SeqCst);
        h.join().unwrap();
        balanced();
    }

    #[test]
    fn a_thread_waiting_in_the_host_counts_as_stopped_and_parks_on_its_way_back() {
        let _s = serial();
        let (go_back, rx_back) = mpsc::channel::<()>();
        let (tx_ready, ready) = mpsc::channel::<()>();
        let back_in_guest = Arc::new(AtomicBool::new(false));
        let b = back_in_guest.clone();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            cpu.x[31] = 0x4100_0000;
            register(0x5102, &mut *cpu as *mut Cpu);
            waking();
            entering();
            // A system call that blocks (its core let go).
            left();
            waiting();
            tx_ready.send(()).unwrap();
            rx_back.recv().unwrap();
            waking();
            // Its result.
            cpu.x[0] = 0;
            entering();
            b.store(true, Ordering::SeqCst);
            left();
            unregister(0x5102);
        });
        ready.recv().unwrap();
        set_activity(0x5102, true).unwrap();
        let t = Instant::now();
        let c = context(0x5102).unwrap();
        assert!(t.elapsed() < STOP_WAIT, "no wait for a thread in the host");
        assert_eq!(u64_at(&c, 0xF8), 0x4100_0000);
        // The call returns: it must not run guest code while paused.
        go_back.send(()).unwrap();
        wait_until("parked", || state(0x5102).unwrap().parked.load(Ordering::SeqCst));
        assert!(!back_in_guest.load(Ordering::SeqCst));
        set_activity(0x5102, false).unwrap();
        h.join().unwrap();
        assert!(back_in_guest.load(Ordering::SeqCst));
        balanced();
    }

    /// Not stopped yet (a loop without calls): GetThreadContext3 waits on
    /// (it never reads a running thread's registers) until it stops.
    #[test]
    fn a_loop_without_calls_is_waited_for_until_it_stops() {
        let _s = serial();
        let (stop, progress) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let calls = Arc::new(AtomicBool::new(false));
        let h = guest_loop_calling(0x5103, calls.clone(), stop.clone(), progress);
        set_activity(0x5103, true).unwrap();
        let c2 = calls.clone();
        let later = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            c2.store(true, Ordering::SeqCst);
        });
        let t = Instant::now();
        let c = context(0x5103).unwrap();
        assert!(t.elapsed() >= Duration::from_millis(150), "read before it stopped");
        assert!(calls.load(Ordering::SeqCst));
        assert!(state(0x5103).unwrap().stopped());
        assert_eq!(u64_at(&c, 0), 0x1234);
        assert!(!pending());
        later.join().unwrap();
        set_activity(0x5103, false).unwrap();
        stop.store(true, Ordering::SeqCst);
        h.join().unwrap();
        balanced();
    }

    /// A thread running host code that writes its registers (a system
    /// call's results) is not read until it waits or parks.
    #[test]
    fn a_thread_busy_in_the_host_is_read_once_it_waits() {
        let _s = serial();
        let (tx_ready, ready) = mpsc::channel::<()>();
        let (go_back, rx_back) = mpsc::channel::<()>();
        let go = Arc::new(AtomicBool::new(false));
        let g2 = go.clone();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            register(0x510A, &mut *cpu as *mut Cpu);
            waking();
            entering();
            left();
            tx_ready.send(()).unwrap();
            // Host code writing the registers.
            while !g2.load(Ordering::SeqCst) {
                cpu.x[0] = cpu.x[0].wrapping_add(1);
                std::hint::black_box(&mut cpu.x[0]);
            }
            cpu.x[0] = 0xD0E;
            waiting();
            rx_back.recv().unwrap();
            waking();
            entering();
            left();
            unregister(0x510A);
        });
        ready.recv().unwrap();
        set_activity(0x510A, true).unwrap();
        let g3 = go.clone();
        let later = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            g3.store(true, Ordering::SeqCst);
        });
        let c = context(0x510A).unwrap();
        assert!(go.load(Ordering::SeqCst), "read while busy");
        assert_eq!(u64_at(&c, 0), 0xD0E);
        later.join().unwrap();
        go_back.send(()).unwrap();
        wait_until("parked", || state(0x510A).unwrap().parked.load(Ordering::SeqCst));
        set_activity(0x510A, false).unwrap();
        h.join().unwrap();
        balanced();
    }

    #[test]
    fn context_needs_a_paused_thread() {
        let _s = serial();
        assert_eq!(context(0x5199).unwrap_err(), Error::NoThread);
        assert_eq!(set_activity(0x5199, true), Err(Error::NoThread));
        let (stop, progress) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let h = guest_loop(0x5104, true, stop.clone(), progress);
        assert_eq!(context(0x5104).unwrap_err(), Error::InvalidState);
        stop.store(true, Ordering::SeqCst);
        h.join().unwrap();
        // Ended: gone, and nothing left counted.
        assert_eq!(set_activity(0x5104, true), Err(Error::NoThread));
        balanced();
    }

    /// A thread in a callback (host code running guest code) parks nowhere,
    /// so it doesn't count as stopped even while it is in the host there.
    #[test]
    fn a_thread_in_a_callback_does_not_park_and_is_not_stopped() {
        let _s = serial();
        let (tx_in, rx_in) = mpsc::channel::<()>();
        let (tx_go, rx_go) = mpsc::channel::<()>();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            register(0x5105, &mut *cpu as *mut Cpu);
            waking();
            entering();
            // Guest code calls a host function that runs a guest callback,
            // which makes a system call.
            left();
            nested(true);
            entering();
            left();
            tx_in.send(()).unwrap();
            rx_go.recv().unwrap();
            entering();
            poll();
            r.store(true, Ordering::SeqCst);
            left();
            nested(false);
            entering();
            left();
            unregister(0x5105);
        });
        rx_in.recv().unwrap();
        set_activity(0x5105, true).unwrap();
        assert!(!state(0x5105).unwrap().stopped());
        tx_go.send(()).unwrap();
        // Back in the callback's guest code: it runs on instead of parking.
        wait_until("ran in the callback", || ran.load(Ordering::SeqCst));
        // Out of the callback, it parks on its way back into guest code.
        wait_until("parked after the callback", || state(0x5105).unwrap().parked.load(Ordering::SeqCst));
        assert!(context(0x5105).is_ok());
        set_activity(0x5105, false).unwrap();
        h.join().unwrap();
        balanced();
    }

    /// svcStartThread to the thread's first guest code: it can be paused,
    /// and parks before running any.
    #[test]
    fn a_started_thread_can_be_paused_before_it_runs() {
        let _s = serial();
        prepare(0x5106);
        set_activity(0x5106, true).unwrap();
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            cpu.x[31] = 0x4200_0000;
            register(0x5106, &mut *cpu as *mut Cpu);
            waking();
            entering();
            r.store(true, Ordering::SeqCst);
            left();
            unregister(0x5106);
        });
        let c = context(0x5106).unwrap();
        assert_eq!(u64_at(&c, 0xF8), 0x4200_0000);
        thread::sleep(Duration::from_millis(30));
        assert!(!ran.load(Ordering::SeqCst));
        set_activity(0x5106, false).unwrap();
        h.join().unwrap();
        assert!(ran.load(Ordering::SeqCst));
        balanced();
    }

    /// A thread that ends while paused (it was in the host) leaves nothing
    /// counted: function entries stop polling.
    #[test]
    fn a_paused_thread_that_ends_leaves_nothing_counted() {
        let _s = serial();
        let (tx, rx) = mpsc::channel::<()>();
        let (tx_end, rx_end) = mpsc::channel::<()>();
        let h = thread::spawn(move || {
            let mut cpu = Cpu::boxed();
            register(0x5107, &mut *cpu as *mut Cpu);
            waking();
            entering();
            left();
            tx.send(()).unwrap();
            rx_end.recv().unwrap();
            unregister(0x5107);
        });
        rx.recv().unwrap();
        set_activity(0x5107, true).unwrap();
        tx_end.send(()).unwrap();
        h.join().unwrap();
        assert_eq!(context(0x5107).unwrap_err(), Error::NoThread);
        assert_eq!(set_activity(0x5107, false), Err(Error::NoThread));
        assert!(!pending());
        balanced();
    }

    /// Process exit (the kernel's exit flag) lets parked threads go.
    #[test]
    fn exit_wakes_parked_threads() {
        let _s = serial();
        let (stop, progress) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let h = guest_loop(0x5108, true, stop.clone(), progress.clone());
        set_activity(0x5108, true).unwrap();
        context(0x5108).unwrap();
        let p = progress.load(Ordering::SeqCst);
        release_all();
        wait_until("woken by exit", || progress.load(Ordering::SeqCst) != p);
        stop.store(true, Ordering::SeqCst);
        h.join().unwrap();
        SHUTDOWN.store(false, Ordering::SeqCst);
        balanced();
    }

    /// Entering and leaving the host with nothing paused touch only the
    /// thread's own state (no lock, no read-modify-write on shared words).
    #[test]
    fn entering_and_leaving_cost_little_when_nothing_is_paused() {
        let _s = serial();
        let mut cpu = Cpu::boxed();
        register(0x5109, &mut *cpu as *mut Cpu);
        entering();
        let t = Instant::now();
        for _ in 0..1_000_000 {
            left();
            entering();
        }
        let per = t.elapsed() / 1_000_000;
        left();
        unregister(0x5109);
        eprintln!("suspend: {per:?} per host entry and exit, nothing paused");
        // Generous for a debug build on a loaded machine.
        assert!(per < Duration::from_micros(2), "{per:?} per system call");
    }
}
