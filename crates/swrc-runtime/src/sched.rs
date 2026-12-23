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
//! A holder that ignores the request for a while (a loop with no calls) has
//! the core taken from it, so nothing deadlocks; it waits for the core again
//! at its next call.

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
    /// The core was taken from this thread while it ran.
    stolen: bool,
    waiting_since: Option<Instant>,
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
static SHUTDOWN: AtomicBool = AtomicBool::new(false);
/// Preemption requests outstanding; while nonzero the module's trace flag
/// is set so function entries poll.
static PENDING: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static CURRENT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn enabled() -> bool {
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
            waiting_since: None,
        },
    );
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
    match (t.preempt_since.is_some(), on) {
        (false, true) => {
            t.preempt_since = Some(Instant::now());
            PENDING.fetch_add(1, Ordering::SeqCst);
            crate::calltrace::refresh_flag();
        }
        (true, false) => {
            t.preempt_since = None;
            PENDING.fetch_sub(1, Ordering::SeqCst);
            crate::calltrace::refresh_flag();
        }
        _ => {}
    }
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
            t.cv.notify_one();
        }
    }
}

fn take(s: &mut Sched, id: u64, core: usize) {
    s.cores[core].waiters.retain(|&x| x != id);
    s.cores[core].holder = Some(id);
    if let Some(t) = s.threads.get_mut(&id) {
        t.holds = Some(core);
        t.queued = None;
        t.waiting_since = None;
    }
}

fn release_locked(s: &mut Sched, id: u64) {
    let Some(core) = s.threads.get(&id).and_then(|t| t.holds) else { return };
    if let Some(t) = s.threads.get_mut(&id) {
        t.holds = None;
        t.stolen = false;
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
    if !s.threads.contains_key(&id) {
        return;
    }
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
        if mine < theirs {
            set_pending(&mut s, h, true);
        }
        let ignored = s
            .threads
            .get(&h)
            .and_then(|t| t.preempt_since)
            .is_some_and(|p| now.duration_since(p) > STEAL_AFTER);
        let starved = waiting.is_some_and(|w| now.duration_since(w) > STARVE_AFTER);
        if ignored || starved {
            if starved && !s.starved_logged {
                s.starved_logged = true;
                eprintln!(
                    "[swrc] sched: thread {h:x} (priority {theirs}) held core {core} for {STARVE_AFTER:?} without blocking; thread {id:x} (priority {mine}) takes it"
                );
            }
            if let Some(ht) = s.threads.get_mut(&h) {
                ht.holds = None;
                ht.stolen = true;
            }
            set_pending(&mut s, h, false);
            take(&mut s, id, core);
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

/// Called at a function entry while the trace flag is set: a thread asked to
/// give up its core does so, and a thread whose core was taken waits for it.
pub fn poll() {
    if !enabled() {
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
                s.threads.get_mut(&id).unwrap().stolen = false;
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
    let mut s = SCHED.lock();
    release_locked(&mut s, id);
    if let Some(t) = s.threads.remove(&id)
        && let Some(q) = t.queued
    {
        s.cores[q].waiters.retain(|&x| x != id);
    }
}
