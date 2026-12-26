//! Emulated core scheduling (SWRC_CORES=1): Horizon runs one thread per
//! core, the runnable thread of highest priority (lowest number) first, and
//! threads of equal priority in order until they block or yield (only
//! priority 59 is time-sliced, which titles' threads are not). Titles lean on
//! that: a signalled higher-priority thread on the same core runs at once,
//! and a thread never races another of the same core. Without this mode every
//! guest thread runs on its own host thread at the same time.
//!
//! Each guest thread must hold its core to run guest code. It gives the core
//! up where Horizon would block it: kernel waits (`block`), sleeps and yields,
//! and host-side GPU waits. A thread wanting a core held by a lower-priority
//! thread asks for preemption: the module's call-trace flag makes every
//! function entry call into the host, where the holder hands the core over.
//! A holder that ignores the request for a while (a loop with no calls, a long
//! host call) has the core taken from it, so nothing deadlocks; it waits for
//! the core again before it goes on in guest code: at its next function entry
//! (the flag stays up until then), or on its way back from the host. (Without
//! that, SWRC_NO_CORE_HOLD=1, it runs on beside the new holder until it next
//! blocks.)

use crate::kernel::GuestThread;
use parking_lot::{Condvar, Mutex};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const CORES: usize = 4;
/// How long a preemption request may go unanswered before the core is taken.
const STEAL_AFTER: Duration = Duration::from_millis(20);
/// How long an equal-or-lower priority waiter waits before taking the core
/// from a holder that never blocks (a safety net, logged once).
const STARVE_AFTER: Duration = Duration::from_millis(500);
/// How long a thread that took its core after STARVE_AFTER keeps it before a
/// higher-priority one (likely the one it was taken from) may ask for it back:
/// at once, it would get nothing done.
const STARVED_TURN: Duration = Duration::from_millis(20);

struct Thread {
    g: Arc<GuestThread>,
    cv: Arc<Condvar>,
    /// Queue position among threads of the same priority (lower runs first).
    seq: u64,
    /// The core this thread holds, if any.
    holds: Option<usize>,
    /// The core this thread is queued on, if any.
    queued: Option<usize>,
    /// Another thread asked this one to give its core up, since when.
    preempt_since: Option<Instant>,
    /// The core was taken from this thread while it ran, and it hasn't
    /// stopped for it yet.
    stolen: bool,
    /// Counted in PENDING: function entries must poll for it.
    polled_for: bool,
    /// `poll` has something to do (read by the thread itself, without SCHED).
    called: Arc<AtomicBool>,
    /// Took its core after waiting too long: no one asks for it until then.
    turn_until: Option<Instant>,
    waiting_since: Option<Instant>,
    /// Its CPU state and the guest memory base (diagnostics: where a thread
    /// that does not block runs).
    cpu: usize,
    mem: usize,
}

#[derive(Default)]
struct Core {
    holder: Option<u64>,
    waiters: Vec<u64>,
}

struct Sched {
    threads: BTreeMap<u64, Thread>,
    cores: [Core; CORES],
    next_seq: u64,
    starved_logged: bool,
}

static SCHED: Mutex<Sched> = Mutex::new(Sched {
    threads: BTreeMap::new(),
    cores: [
        Core {
            holder: None,
            waiters: Vec::new(),
        },
        Core {
            holder: None,
            waiters: Vec::new(),
        },
        Core {
            holder: None,
            waiters: Vec::new(),
        },
        Core {
            holder: None,
            waiters: Vec::new(),
        },
    ],
    next_seq: 0,
    starved_logged: false,
});
/// 32-bit programs: how many starvation notes were logged (the first 20 are).
static STARVE_NOTES: AtomicUsize = AtomicUsize::new(0);
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
/// Threads that must stop at their next function entry (asked for their core,
/// or running on after losing it); while nonzero the module's trace flag is
/// set so function entries poll.
static PENDING: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CURRENT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The calling thread's `Thread::called`.
    static CALLED: std::cell::RefCell<Option<Arc<AtomicBool>>> = const { std::cell::RefCell::new(None) };
}

/// Whether a thread that lost its core stops until it has it again.
fn holds_back() -> bool {
    !crate::env_flag!("SWRC_NO_CORE_HOLD")
}

static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn enabled() -> bool {
    #[cfg(test)]
    if tests::ON.with(|on| on.get()) {
        return true;
    }
    *ON.get_or_init(|| crate::env_flag!("SWRC_CORES"))
}

/// Turns the mode on for a title that needs it (quirks.rs), before any guest
/// thread runs; SWRC_NO_CORES=1 keeps it off. False if it was settled already.
pub fn enable() -> bool {
    ON.set(!crate::env_flag!("SWRC_NO_CORES")).is_ok()
}

/// Whether preemption requests are outstanding (for the trace flag).
pub fn pending() -> bool {
    PENDING.load(Ordering::SeqCst) != 0
}

fn core_of(t: &GuestThread) -> usize {
    let c = t.core.load(Ordering::Relaxed);
    if c < 0 { 0 } else { (c as usize).min(CORES - 1) }
}

fn prio(s: &Sched, id: u64) -> u32 {
    s.threads.get(&id).map_or(u32::MAX, |t| t.g.priority.load(Ordering::Relaxed))
}

/// Registers the calling host thread as guest thread `g`.
pub fn register(g: &Arc<GuestThread>) {
    CURRENT.with(|c| c.set(g.id));
    if !enabled() {
        return;
    }
    let mut s = SCHED.lock();
    insert(&mut s, g);
}

fn insert(s: &mut Sched, g: &Arc<GuestThread>) {
    if s.threads.contains_key(&g.id) {
        return; // queued by `started`
    }
    let seq = s.next_seq;
    s.next_seq += 1;
    s.threads.insert(
        g.id,
        Thread {
            g: g.clone(),
            cv: Arc::new(Condvar::new()),
            seq,
            holds: None,
            queued: None,
            preempt_since: None,
            stolen: false,
            polled_for: false,
            called: Arc::default(),
            turn_until: None,
            waiting_since: None,
            cpu: 0,
            mem: 0,
        },
    );
}

/// svcStartThread, on the starting thread (32-bit programs): a started
/// thread of higher priority than its core's holder gets that core at the
/// holder's next function entry, as Horizon switches to it at once, rather
/// than when its host thread gets going (by then the starter may have
/// returned from the function whose stack holds the new thread's argument:
/// Tokyo Mirage Sessions).
pub fn started(g: &Arc<GuestThread>) {
    if !enabled() {
        return;
    }
    let mut s = SCHED.lock();
    insert(&mut s, g);
    let core = core_of(g);
    let Some(h) = s.cores[core].holder else { return };
    if prio(&s, g.id) < prio(&s, h) {
        s.cores[core].waiters.push(g.id);
        let t = s.threads.get_mut(&g.id).unwrap();
        t.queued = Some(core);
        t.waiting_since = Some(Instant::now());
        set_pending(&mut s, h, true);
    }
}

/// Records the CPU state the calling (registered) thread runs on.
pub fn note_cpu(cpu: *const crate::cpu::Cpu, mem: usize) {
    if !enabled() {
        return;
    }
    let id = current();
    if let Some(t) = SCHED.lock().threads.get_mut(&id) {
        (t.cpu, t.mem) = (cpu as usize, mem);
    }
}

/// Where thread `id` runs (32-bit: pc-ish x[15], LR and the r11 frame chain),
/// read without stopping it (diagnostics).
fn where_runs(s: &Sched, id: u64) -> String {
    let Some(t) = s.threads.get(&id) else { return String::new() };
    if t.cpu == 0 || !crate::aarch32::active() {
        return String::new();
    }
    let x = unsafe { std::ptr::addr_of!((*(t.cpu as *const crate::cpu::Cpu)).x).read() };
    let mut out = format!("x15 0x{:x} lr 0x{:x} sp 0x{:x} r0 0x{:x} r1 0x{:x} frames", x[15] as u32, x[14] as u32, x[13] as u32, x[0] as u32, x[1] as u32);
    let mut fp = x[11] as u32 as u64;
    for _ in 0..8 {
        if fp == 0 || fp % 4 != 0 || !crate::memory::mapped_now(fp, 8) {
            break;
        }
        let (next, lr) = (crate::hle::guest::r32(t.mem as *mut u8, fp) as u64, crate::hle::guest::r32(t.mem as *mut u8, fp + 4));
        out += &format!(" 0x{lr:x}");
        if next <= fp {
            break;
        }
        fp = next;
    }
    out
}

/// The guest thread running on the calling host thread (0 when none).
pub fn current() -> u64 {
    CURRENT.with(|c| c.get())
}

/// Lets every waiting thread go (process exit).
pub fn shutdown() {
    SHUTDOWN.store(true, Ordering::SeqCst);
    if !enabled() {
        return;
    }
    let s = SCHED.lock();
    for t in s.threads.values() {
        t.cv.notify_all();
    }
}

fn set_pending(s: &mut Sched, id: u64, on: bool) {
    let Some(t) = s.threads.get_mut(&id) else { return };
    if on != t.preempt_since.is_some() {
        t.preempt_since = on.then(Instant::now);
        call(t, on);
    }
}

/// The core was taken from `id` (or, `on` false, it has stopped for it). A
/// thread is either asked for its core or has lost it, never both.
fn set_stolen(s: &mut Sched, id: u64, on: bool) {
    let Some(t) = s.threads.get_mut(&id) else { return };
    if t.stolen == on || on && !holds_back() {
        return;
    }
    t.stolen = on;
    t.called.store(on, Ordering::SeqCst);
    // In the host it sees `called` on its way back (`returning`): every
    // thread's function entries needn't call here for as long as that takes
    // (compiling a pipeline, say).
    call(t, on && !crate::suspend::in_host(id));
}

/// Tells `t` whether to stop at its next function entry.
fn call(t: &mut Thread, poll: bool) {
    t.called.store(t.stolen || t.preempt_since.is_some(), Ordering::SeqCst);
    if t.polled_for == poll {
        return;
    }
    t.polled_for = poll;
    if poll {
        PENDING.fetch_add(1, Ordering::SeqCst);
    } else {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
    crate::calltrace::refresh_flag();
}

/// Hands a free core to its best waiter.
fn grant(s: &mut Sched, core: usize) {
    let best = s.cores[core]
        .waiters
        .iter()
        .copied()
        .min_by_key(|&w| (prio(s, w), s.threads.get(&w).map_or(u64::MAX, |t| t.seq)));
    if let Some(w) = best {
        s.cores[core].waiters.retain(|&x| x != w);
        s.cores[core].holder = Some(w);
        if let Some(t) = s.threads.get_mut(&w) {
            t.queued = None;
            t.holds = Some(core);
            t.waiting_since = None;
            t.turn_until = None;
            t.cv.notify_one();
        }
        set_stolen(s, w, false);
    }
}

fn take(s: &mut Sched, id: u64, core: usize) {
    s.cores[core].waiters.retain(|&x| x != id);
    s.cores[core].holder = Some(id);
    if let Some(t) = s.threads.get_mut(&id) {
        t.holds = Some(core);
        t.queued = None;
        t.waiting_since = None;
        t.turn_until = None;
    }
    set_stolen(s, id, false);
}

fn release_locked(s: &mut Sched, id: u64) {
    // It stops here: running on without its core is over.
    set_stolen(s, id, false);
    let Some(core) = s.threads.get(&id).and_then(|t| t.holds) else { return };
    if let Some(t) = s.threads.get_mut(&id) {
        t.holds = None;
    }
    set_pending(s, id, false);
    if s.cores[core].holder == Some(id) {
        s.cores[core].holder = None;
        grant(s, core);
    }
}

/// Gives the calling thread's core up (it is about to block).
pub fn release() {
    // Waiting from here to `acquire`: a paused thread counts as stopped.
    crate::suspend::waiting();
    if !enabled() {
        return;
    }
    let id = current();
    if id == 0 {
        return;
    }
    let mut s = SCHED.lock();
    release_locked(&mut s, id);
}

/// Waits for the calling thread's core. `yielded`: the thread gave the core
/// up voluntarily and goes behind threads of its priority.
pub fn acquire(yielded: bool) {
    acquire_timed(yielded);
    crate::suspend::waking();
}

fn acquire_timed(yielded: bool) {
    if !enabled() {
        return;
    }
    let id = current();
    if id == 0 {
        return;
    }
    if !crate::env_flag!("SWRC_SCHEDLOG") {
        return acquire_core(id, yielded);
    }
    // SWRC_SCHEDLOG=1: how long threads wait for their core, per priority,
    // every five seconds (a sound thread that waits longer than an audio
    // frame, 5 ms, is heard).
    static WAITS: Mutex<(Option<Instant>, BTreeMap<(u32, usize), (u32, u32, u32, f64, f64)>)> = Mutex::new((None, BTreeMap::new()));
    let t0 = Instant::now();
    acquire_core(id, yielded);
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let (p, core) = {
        let s = SCHED.lock();
        (prio(&s, id), s.threads.get(&id).map_or(0, |t| core_of(&t.g)))
    };
    let mut w = WAITS.lock();
    let e = w.1.entry((p, core)).or_default();
    e.0 += 1;
    e.1 += (ms > 2.0) as u32;
    e.2 += (ms > 5.0) as u32;
    e.3 += ms;
    e.4 = e.4.max(ms);
    if w.0.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
        w.0 = Some(Instant::now());
        let lines: Vec<String> = w.1.iter().filter(|(_, v)| v.1 > 0).map(|((p, c), v)| format!("prio {p} core {c}: {} waits, {} over 2 ms, {} over 5 ms, {:.0} ms in all, longest {:.1}", v.0, v.1, v.2, v.3, v.4)).collect();
        if !lines.is_empty() {
            eprintln!("[sched] waits for a core in 5 s: {}", lines.join("; "));
        }
        w.1.clear();
    }
}

fn acquire_core(id: u64, yielded: bool) {
    let mut s = SCHED.lock();
    let Some(called) = s.threads.get(&id).map(|t| &t.called) else { return };
    CALLED.with(|c| {
        c.borrow_mut().get_or_insert_with(|| called.clone());
    });
    if yielded {
        let seq = s.next_seq;
        s.next_seq += 1;
        s.threads.get_mut(&id).unwrap().seq = seq;
    }
    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            return;
        }
        let (holds, core, queued, cv, waiting) = {
            let t = &s.threads[&id];
            (t.holds, core_of(&t.g), t.queued, t.cv.clone(), t.waiting_since)
        };
        if holds.is_some() {
            return;
        }
        // Queued on a core this thread no longer belongs to.
        if let Some(q) = queued
            && q != core
        {
            s.cores[q].waiters.retain(|&x| x != id);
            s.threads.get_mut(&id).unwrap().queued = None;
        }
        let Some(h) = s.cores[core].holder else {
            take(&mut s, id, core);
            return;
        };
        let now = Instant::now();
        let (mine, theirs) = (prio(&s, id), prio(&s, h));
        if mine < theirs && s.threads.get(&h).and_then(|t| t.turn_until).is_none_or(|t| now >= t) {
            set_pending(&mut s, h, true);
        }
        let ignored = s
            .threads
            .get(&h)
            .and_then(|t| t.preempt_since)
            .is_some_and(|p| now.duration_since(p) > STEAL_AFTER);
        let starved = waiting.is_some_and(|w| now.duration_since(w) > STARVE_AFTER);
        if ignored || starved {
            if starved && (!s.starved_logged || (crate::aarch32::active() && STARVE_NOTES.fetch_add(1, Ordering::Relaxed) < 20)) {
                s.starved_logged = true;
                if crate::aarch32::active() {
                    eprintln!("[swrc] sched: thread {h:x} runs at {}", where_runs(&s, h));
                }
                let entry = |t: u64| s.threads.get(&t).map_or(0, |t| t.g.entry);
                eprintln!(
                    "[swrc] sched: thread {h:x} (priority {theirs}, entry 0x{:x}) held core {core} for {STARVE_AFTER:?} without blocking; thread {id:x} (priority {mine}, entry 0x{:x}) takes it",
                    entry(h),
                    entry(id)
                );
            }
            // SWRC_SCHEDLOG=1: each core taken.
            if crate::env_flag!("SWRC_SCHEDLOG") {
                eprintln!(
                    "[sched] thread {id:x} (priority {mine}) takes core {core} from {h:x} (priority {theirs}), {}, {}",
                    if ignored { "which didn't answer" } else { "having waited too long" },
                    if crate::suspend::in_host(h) { "in a host call" } else { "in guest code" }
                );
            }
            if let Some(ht) = s.threads.get_mut(&h) {
                ht.holds = None;
            }
            set_pending(&mut s, h, false);
            set_stolen(&mut s, h, true);
            take(&mut s, id, core);
            if !ignored && holds_back() {
                s.threads.get_mut(&id).unwrap().turn_until = Some(now + STARVED_TURN);
            }
            return;
        }
        if !s.cores[core].waiters.contains(&id) {
            s.cores[core].waiters.push(id);
        }
        {
            let t = s.threads.get_mut(&id).unwrap();
            t.queued = Some(core);
            if t.waiting_since.is_none() {
                t.waiting_since = Some(now);
            }
        }
        cv.wait_for(&mut s, Duration::from_millis(2));
    }
}

/// Back from the host, about to run guest code: as `poll`.
pub fn returning() {
    if enabled() && holds_back() {
        poll();
    }
}

/// Called at a function entry while the trace flag is set: a thread asked to
/// give up its core does so, and a thread whose core was taken waits for it.
pub fn poll() {
    if !enabled() || !CALLED.with(|c| c.borrow().as_ref().is_some_and(|c| c.load(Ordering::SeqCst))) {
        return;
    }
    let id = current();
    if id == 0 {
        return;
    }
    let act = {
        let mut s = SCHED.lock();
        match s.threads.get(&id) {
            Some(t) if t.preempt_since.is_some() => {
                release_locked(&mut s, id);
                true
            }
            Some(t) if t.stolen => {
                set_stolen(&mut s, id, false);
                true
            }
            _ => false,
        }
    };
    if act {
        // At a function entry the thread's registers are all in its Cpu:
        // waiting for its core it counts as stopped for a pause (else a
        // thread pausing it from that core would wait for it forever), and
        // parks on its way back if paused.
        crate::suspend::left();
        crate::suspend::waiting();
        acquire(false);
        crate::suspend::entering();
    }
}

/// Runs `f` (a host-side wait) with the core released.
pub fn blocking<R>(f: impl FnOnce() -> R) -> R {
    if !enabled() {
        crate::suspend::waiting();
        let r = f();
        crate::suspend::waking();
        return r;
    }
    release();
    let r = f();
    acquire(false);
    r
}

/// Removes an exited thread.
pub fn unregister() {
    if !enabled() {
        return;
    }
    let id = current();
    CALLED.with(|c| *c.borrow_mut() = None);
    let mut s = SCHED.lock();
    release_locked(&mut s, id);
    if let Some(t) = s.threads.remove(&id)
        && let Some(q) = t.queued
    {
        s.cores[q].waiters.retain(|&x| x != id);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::thread;

    thread_local! {
        /// The mode is on for this test's threads only.
        pub static ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// The last thread to have reached guest code (`guest`): holding its core
    /// it may still be on its way there.
    static RUNNING: AtomicU64 = AtomicU64::new(0);

    fn runs(id: u64) -> bool {
        RUNNING.load(Ordering::SeqCst) == id
    }

    /// PENDING is process-wide: one test at a time.
    static SERIAL: Mutex<()> = Mutex::new(());

    /// Waits for its turn; what a failed test left behind is gone.
    pub fn alone() -> parking_lot::MutexGuard<'static, ()> {
        let g = SERIAL.lock();
        let mut s = SCHED.lock();
        s.threads.clear();
        s.cores = Default::default();
        PENDING.store(0, Ordering::SeqCst);
        crate::calltrace::refresh_flag();
        g
    }

    fn wait_until(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// For loops that wait for the other thread: a failed check there must
    /// fail the test, not hang it (a scope waits for its threads).
    pub fn in_time(t: &Instant) -> bool {
        thread::yield_now();
        t.elapsed() < Duration::from_secs(20)
    }

    /// The calling thread is guest thread `id`, running guest code on core 3.
    pub fn guest(id: u64, priority: u32, cpu: &mut crate::cpu::Cpu) {
        ON.with(|on| on.set(true));
        register(&Arc::new(GuestThread::new(id, 0, 0, 0, 0, priority, 3)));
        crate::suspend::register(id, cpu);
        acquire(false);
        crate::suspend::entering();
        returning();
        RUNNING.store(id, Ordering::SeqCst);
    }

    pub fn gone(id: u64) {
        crate::suspend::left();
        crate::suspend::unregister(id);
        unregister();
    }

    pub fn holder() -> Option<u64> {
        SCHED.lock().cores[3].holder
    }

    pub fn queued(id: u64) -> bool {
        SCHED.lock().cores[3].waiters.contains(&id)
    }

    /// Someone asked for the calling thread's core.
    pub fn asked() -> bool {
        CALLED.with(|c| c.borrow().as_ref().is_some_and(|c| c.load(Ordering::SeqCst)))
    }

    /// A holds the core without a function entry, so B takes it. From A's
    /// next function entry on it must not run until B lets the core go.
    #[test]
    fn a_thread_that_lost_its_core_stops_at_its_next_function_entry() {
        let _s = alone();
        let (loops, b_runs, b_done) = (AtomicBool::new(true), AtomicBool::new(false), AtomicBool::new(false));
        let steps = AtomicU64::new(0);
        thread::scope(|s| {
            s.spawn(|| {
                let mut cpu = crate::cpu::Cpu::boxed();
                guest(0x7101, 44, &mut cpu);
                let t = Instant::now();
                while loops.load(Ordering::SeqCst) && in_time(&t) {}
                while !b_done.load(Ordering::SeqCst) && in_time(&t) {
                    poll();
                    steps.fetch_add(1, Ordering::SeqCst);
                }
                poll();
                assert_eq!(holder(), Some(0x7101), "it has its core back");
                gone(0x7101);
            });
            wait_until("A runs", || runs(0x7101));
            s.spawn(|| {
                let mut cpu = crate::cpu::Cpu::boxed();
                guest(0x7102, 20, &mut cpu);
                b_runs.store(true, Ordering::SeqCst);
                wait_until("the test", || !loops.load(Ordering::SeqCst));
                thread::sleep(Duration::from_millis(60));
                // A is at a function entry by now: once more at most.
                assert_eq!(steps.load(Ordering::SeqCst), 0, "A ran beside B");
                assert!(!pending(), "A has stopped: no more polling");
                b_done.store(true, Ordering::SeqCst);
                gone(0x7102);
            });
            wait_until("B runs", || b_runs.load(Ordering::SeqCst));
            assert_eq!(holder(), Some(0x7102));
            assert!(pending(), "A's function entries must poll");
            loops.store(false, Ordering::SeqCst);
        });
        assert!(!pending() && holder().is_none());
    }

    /// The same when A is in a long host call: it stops on its way back to
    /// guest code, and until then no function entry polls for it.
    #[test]
    fn a_thread_that_lost_its_core_in_a_host_call_waits_before_guest_code() {
        let _s = alone();
        let (in_call, host_call) = (AtomicBool::new(false), AtomicBool::new(true));
        let (back, b_runs) = (AtomicBool::new(false), AtomicBool::new(false));
        thread::scope(|s| {
            s.spawn(|| {
                let mut cpu = crate::cpu::Cpu::boxed();
                guest(0x7103, 44, &mut cpu);
                crate::suspend::left();
                in_call.store(true, Ordering::SeqCst);
                wait_until("the test", || !host_call.load(Ordering::SeqCst));
                crate::suspend::entering();
                returning();
                back.store(true, Ordering::SeqCst);
                assert_eq!(holder(), Some(0x7103));
                gone(0x7103);
            });
            wait_until("A is in its host call", || in_call.load(Ordering::SeqCst));
            s.spawn(|| {
                let mut cpu = crate::cpu::Cpu::boxed();
                guest(0x7104, 20, &mut cpu);
                b_runs.store(true, Ordering::SeqCst);
                assert!(!pending());
                wait_until("the test", || !host_call.load(Ordering::SeqCst));
                thread::sleep(Duration::from_millis(60));
                assert!(!back.load(Ordering::SeqCst), "A ran guest code beside B");
                gone(0x7104);
            });
            wait_until("B runs", || b_runs.load(Ordering::SeqCst));
            host_call.store(false, Ordering::SeqCst);
        });
        assert!(back.load(Ordering::SeqCst) && !pending() && holder().is_none());
    }

    /// A lower-priority thread that took the core after waiting too long gets
    /// a turn before the one it took it from has it again.
    #[test]
    fn a_starved_thread_gets_a_turn() {
        let _s = alone();
        let done = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                let mut cpu = crate::cpu::Cpu::boxed();
                guest(0x7105, 20, &mut cpu);
                let t = Instant::now();
                while !done.load(Ordering::SeqCst) && in_time(&t) {
                    poll();
                }
                gone(0x7105);
            });
            wait_until("A runs", || runs(0x7105));
            let mut cpu = crate::cpu::Cpu::boxed();
            let t = Instant::now();
            guest(0x7106, 59, &mut cpu);
            assert!(t.elapsed() >= STARVE_AFTER);
            // (By the scheduler's own note: a busy PC may stop this thread for
            // longer than its turn.)
            let turn = SCHED.lock().threads[&0x7106].turn_until.expect("a turn");
            assert!(turn >= t + STARVE_AFTER + STARVED_TURN);
            let t = Instant::now();
            while !asked() {
                assert!(t.elapsed() < Duration::from_secs(5), "A never asked for its core back");
                thread::yield_now();
            }
            assert!(Instant::now() >= turn, "asked for before its turn was over");
            done.store(true, Ordering::SeqCst);
            gone(0x7106);
        });
        ON.with(|on| on.set(false));
        CURRENT.with(|c| c.set(0));
        assert!(!pending());
    }
}
