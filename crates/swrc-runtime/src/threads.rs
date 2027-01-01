//! Threads and blocking synchronisation SVCs. Each blocking call waits on the
//! kernel condition variable, which releases the kernel lock while it sleeps.

use crate::cpu::{Cpu, halt};
use crate::kernel::{GuestThread, Kernel, Object, Waiter, WakeFlag};
use crate::result;
use crate::svc::MAIN_THREAD_ID;
use parking_lot::{Condvar, MutexGuard};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Mutex tag bit meaning "other threads are waiting" (libnx / Horizon).
pub const HAS_WAITERS: u32 = 0x4000_0000;
const SLICE: Duration = Duration::from_millis(10);

pub type Guard<'a> = MutexGuard<'a, Kernel>;

pub fn current_id(cpu: &Cpu) -> u64 {
    cpu.user as usize as u64
}

enum Wake {
    Ready,
    TimedOut,
    Exiting,
}

/// SWRC_NO_LOOK_FIRST=1: a blocked thread takes its emulated core back at
/// every look (`block`), as before 0.4.2.
fn looks_first() -> bool {
    !crate::env_flag!("SWRC_NO_LOOK_FIRST")
}

/// Blocks until `ready` holds, the deadline passes, or the process exits.
/// What it waits for is looked at under the kernel lock alone, and the
/// emulated core taken only once the wait is over: a waiting thread that took
/// its core every 10 ms just to look took it from the one running.
/// Re-checks at least every 10 ms, so state changed outside the kernel lock
/// (events signalled by the host) is noticed.
/// SWRC_LEGACY_WAKE: every blocked thread waits on one condition variable
/// that every wake-up notifies (the behaviour before targeted wake-ups).
pub static LEGACY_CV: Condvar = Condvar::new();

fn block(g: &mut Guard, cv: &Condvar, deadline: Option<Instant>, mut ready: impl FnMut(&mut Kernel) -> bool) -> Wake {
    let cv = if crate::env_flag!("SWRC_LEGACY_WAKE") { &LEGACY_CV } else { cv };
    let mut waits = false;
    let wake = loop {
        if ready(g) {
            break Wake::Ready;
        }
        if g.exiting {
            break Wake::Exiting;
        }
        let slice = match deadline {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    break Wake::TimedOut;
                }
                (d - now).min(SLICE)
            }
            None => SLICE,
        };
        // Blocking: the emulated core goes to another thread meanwhile.
        if !waits {
            crate::sched::release();
        }
        cv.wait_for(g, slice);
        waits = looks_first();
        if !waits {
            MutexGuard::unlocked(g, || crate::sched::acquire(false));
        }
    };
    if waits {
        MutexGuard::unlocked(g, || crate::sched::acquire(false));
        // Woken while it waited for its core after giving up: the wake-up is
        // used up (it is off the queue, the mutex may be its own), so it
        // counts.
        if matches!(wake, Wake::TimedOut) && ready(g) {
            return Wake::Ready;
        }
    }
    wake
}

/// Waiting threads are woken by the events they wait on (`Event::signal`).
/// SWRC_NO_EVENT_WAKE=1: only the vsync clock and movies wake them, and other
/// host signals (the audio frame, a played sound buffer) are seen at the next
/// look, up to 10 ms later, as before 0.4.2.
fn event_wakes() -> bool {
    !crate::env_flag!("SWRC_NO_EVENT_WAKE")
}

thread_local! {
    /// What the calling thread sleeps on in WaitSynchronization.
    static SYNC_CV: Arc<Condvar> = Arc::default();
}
/// The threads in WaitSynchronization, for what isn't an event: a thread's
/// end, a cancelled wait, the process exiting.
static SYNC_WAITERS: parking_lot::Mutex<Vec<Arc<Condvar>>> = parking_lot::const_mutex(Vec::new());

/// Has every thread in WaitSynchronization look again.
pub fn wake_sync_waiters() {
    for cv in SYNC_WAITERS.lock().iter() {
        cv.notify_one();
    }
}

fn deadline(timeout_ns: i64) -> Option<Instant> {
    (timeout_ns >= 0).then(|| Instant::now() + Duration::from_nanos(timeout_ns as u64))
}

fn stop(cpu: &mut Cpu) {
    cpu.halt = if current_id(cpu) == MAIN_THREAD_ID {
        halt::EXIT_PROCESS
    } else {
        halt::EXIT_THREAD
    };
}

/// SWRC_WAITLOG: time each thread spends in blocking SVCs, by the guest
/// call site (a few frames up the frame-pointer chain, past the SDK's
/// wrappers), printed every 300 frames.
fn wait_log(g: &Guard, cpu: &Cpu, imm: u32, us: u64) {
    use std::collections::HashMap;
    /// Per wait site (caller, imm, callers above): (count, total microseconds).
    type Sites = HashMap<(u64, u32, [u64; 4]), (u64, u64)>;
    static LOG: std::sync::Mutex<Option<(u64, Sites)>> = std::sync::Mutex::new(None);
    let mut site = [cpu.x[30], 0, 0, 0];
    let mut fp = cpu.x[29];
    if crate::abi32::is_32bit() {
        for (s, a) in site.iter_mut().zip(crate::abi32::backtrace(&g.mem, cpu, 3)) {
            *s = a;
        }
        fp = 0;
    }
    for s in site.iter_mut().skip(1) {
        if fp == 0 {
            break;
        }
        *s = g.mem.read_u64(fp + 8).unwrap_or(0);
        fp = g.mem.read_u64(fp).unwrap_or(0);
    }
    let frame = crate::nvn::presents();
    let mut l = LOG.lock().unwrap();
    let (start, map) = l.get_or_insert_with(|| (frame, HashMap::new()));
    let e = map.entry((current_id(cpu), imm, site)).or_default();
    e.0 += 1;
    e.1 += us;
    if frame >= *start + 300 {
        let frames = (frame - *start).max(1) as f64;
        let mut v: Vec<_> = map.iter().collect();
        v.sort_by_key(|(_, (_, t))| std::cmp::Reverse(*t));
        eprintln!("[waits] frames {}-{}:", *start, frame);
        let top = crate::envs::var("SWRC_WAITLOG_TOP").and_then(|v| v.parse().ok()).unwrap_or(14);
        for ((t, imm, site), (n, total)) in v.iter().take(top) {
            eprintln!(
                "  thread {t:x} svc 0x{imm:x}: {:.2} ms/frame in {:.1} waits/frame, from {:x} < {:x} < {:x} < {:x}",
                *total as f64 / 1000.0 / frames,
                *n as f64 / frames,
                site[0],
                site[1],
                site[2],
                site[3]
            );
        }
        *start = frame;
        map.clear();
    }
}

/// SWRC_SLOWFRAMES: blocked time this frame per guest thread: (total us,
/// longest wait us, its svc, its caller). Taken and cleared each frame.
type FrameWaits = std::collections::HashMap<u64, (u64, u64, u32, u64)>;
static FRAME_WAITS: std::sync::Mutex<Option<FrameWaits>> = std::sync::Mutex::new(None);

/// The worst sleep overshoot and kernel-lock reacquire this frame (us).
pub static SLEEP_OVER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static SLEEP_RELOCK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The longest call holding the kernel lock this frame: (us, what), and the
/// total held by IPC and host functions.
pub static LOCKED: std::sync::Mutex<(u64, String, u64)> = std::sync::Mutex::new((0, String::new(), 0));

/// As `note_locked`, naming the holder only when the name is wanted: made
/// for every host call (SWRC_SLOWFRAMES), it lengthened each hold of the
/// kernel lock by a formatted string, and the title's recording threads
/// waited for each other the longer.
pub fn note_locked_by(us: u64, what: impl FnOnce() -> String) {
    if us >= 50_000 && crate::env_flag!("SWRC_SLOW_READS") {
        return note_locked(us, what());
    }
    let mut l = LOCKED.lock().unwrap();
    l.2 += us;
    if us > l.0 {
        (l.0, l.1) = (us, what());
    }
}

pub fn note_locked(us: u64, what: String) {
    if us >= 50_000 && crate::env_flag!("SWRC_SLOW_READS") {
        eprintln!("[kernel] held {} ms by {what}", us / 1000);
    }
    let mut l = LOCKED.lock().unwrap();
    l.2 += us;
    if us > l.0 {
        (l.0, l.1) = (us, what);
    }
}

/// This frame's blocked time per thread, longest first (and clears it).
pub fn take_frame_waits() -> Vec<(u64, (u64, u64, u32, u64))> {
    let m = FRAME_WAITS.lock().unwrap().take().unwrap_or_default();
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by_key(|(_, (t, ..))| std::cmp::Reverse(*t));
    v
}

/// Handles the thread and synchronisation SVCs; returns false for others.
pub fn dispatch(g: &mut Guard, cv: &Condvar, cpu: &mut Cpu, imm: u32) -> bool {
    if matches!(imm, 0x0B | 0x18 | 0x1A | 0x1C | 0x34) && crate::vk::subtrace::on() {
        // (SWRC_SUBTRACE: a thread's blocking system calls over 1 ms.)
        let t = Instant::now();
        let (lr, x0, x1) = (cpu.x[30], cpu.x[0], cpu.x[1]);
        let id = current_id(cpu);
        let r = dispatch_inner(g, cv, cpu, imm);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        if ms > 1.0 {
            crate::vk::subtrace::event(|| format!("thread {id} was {ms:.1} ms in svc 0x{imm:x} (x0 0x{x0:x}, x1 0x{x1:x}) called from 0x{lr:x}"));
        }
        return r;
    }
    if matches!(imm, 0x0B | 0x18 | 0x1A | 0x1C | 0x34) && crate::env_flag!("SWRC_SLOWFRAMES") {
        // For a sleep, the caller field carries the requested time (us) in
        // its top bits: (requested us << 40) | caller.
        let asked = if imm == 0x0B { (cpu.x[0] / 1000).min(0xFF_FFFF) } else { 0 };
        let (t, caller, id) = (Instant::now(), cpu.x[30] | (asked << 40), current_id(cpu));
        let r = dispatch_inner(g, cv, cpu, imm);
        let us = t.elapsed().as_micros() as u64;
        let mut m = FRAME_WAITS.lock().unwrap();
        let e = m.get_or_insert_with(Default::default).entry(id).or_default();
        e.0 += us;
        if us > e.1 {
            (e.1, e.2, e.3) = (us, imm, caller);
        }
        return r;
    }
    if matches!(imm, 0x0B | 0x18 | 0x1A | 0x1C | 0x34) && crate::headroom::on() && !(imm == 0x0B && (cpu.x[0] as i64) <= 0) {
        // Sleeps and waits, for the 60 fps measurement (headroom.rs).
        let id = current_id(cpu);
        crate::headroom::wait_begin(id);
        let r = dispatch_inner(g, cv, cpu, imm);
        crate::headroom::wait_end(id, imm);
        return r;
    }
    if imm == 0x0B && crate::headroom::on() {
        // (A yield: counted for SWRC_HEADROOM_LOG only.)
        crate::headroom::yielded(current_id(cpu));
    }
    if matches!(imm, 0x0B | 0x18 | 0x1A | 0x1C | 0x34) && crate::env_flag!("SWRC_WAITLOG") {
        let t = Instant::now();
        let r = dispatch_inner(g, cv, cpu, imm);
        wait_log(g, cpu, imm, t.elapsed().as_micros() as u64);
        return r;
    }
    dispatch_inner(g, cv, cpu, imm)
}

fn dispatch_inner(g: &mut Guard, cv: &Condvar, cpu: &mut Cpu, imm: u32) -> bool {
    let x = cpu.x;
    let me = current_id(cpu);
    match imm {
        // CreateThread(_, entry, arg, stack_top, priority, core) -> handle
        0x08 => {
            let r = g.alloc_tls().map(|tls| {
                let id = g.new_thread_id();
                let core = if (x[5] as i32) < 0 { 0 } else { x[5] as i32 };
                if crate::env_flag!("SWRC_THREADLOG") {
                    eprintln!(
                        "[swrc] thread {id:x}: entry 0x{:x} priority {} ideal core {} (by thread {me:x})",
                        x[1], x[4], x[5] as i32
                    );
                }
                let t = Arc::new(GuestThread::new(id, x[1], x[2], x[3], tls, x[4] as u32, core));
                g.threads.insert(id, t.clone());
                g.add_handle(Object::Thread(t)) as u64
            });
            set(cpu, r);
        }
        // StartThread(handle)
        0x09 => {
            let r = match (g.thread_by_handle(x[0] as u32, me), g.spawner.clone()) {
                (Some(t), Some(spawn)) if !t.started.swap(true, Ordering::SeqCst) => {
                    crate::suspend::prepare(t.id);
                    if crate::aarch32::active() {
                        crate::sched::started(&t);
                    }
                    spawn(t);
                    0
                }
                (Some(_), Some(_)) => result::INVALID_STATE,
                (None, _) => result::INVALID_HANDLE,
                (_, None) => result::OUT_OF_RESOURCE,
            };
            cpu.x[0] = r as u64;
        }
        // SleepThread(ns): 0/-1/-2 yield.
        0x0B => {
            let ns = crate::quirks::sleep_ns(cpu.x[30], x[0] as i64);
            let t_all = Instant::now();
            let mut slept = Duration::ZERO;
            MutexGuard::unlocked(g, || {
                crate::sched::release();
                if ns > 0 {
                    let t = Instant::now();
                    std::thread::sleep(Duration::from_nanos(ns as u64));
                    slept = t.elapsed();
                } else if let Some(us) = crate::envs::var("SWRC_YIELD_US").and_then(|v| v.parse::<u64>().ok()) {
                    // Experiment: a yield gives other threads real time.
                    std::thread::sleep(Duration::from_micros(us))
                } else if !crate::sched::enabled() {
                    std::thread::yield_now()
                }
                // A yield goes behind the other threads of its priority.
                crate::sched::acquire(ns <= 0);
            });
            // SWRC_SLOWFRAMES: the worst oversleep (host sleep past the asked
            // time) and the worst wait to take the kernel lock back.
            if ns > 0 && crate::env_flag!("SWRC_SLOWFRAMES") {
                let over = slept.as_micros() as u64 - (ns as u64 / 1000).min(slept.as_micros() as u64);
                let relock = (t_all.elapsed() - slept).as_micros() as u64;
                SLEEP_OVER.fetch_max(over, Ordering::Relaxed);
                SLEEP_RELOCK.fetch_max(relock, Ordering::Relaxed);
            }
        }
        // GetThreadPriority(_, handle)
        0x0C => {
            let r = g.thread_by_handle(x[1] as u32, me).map(|t| t.priority.load(Ordering::Relaxed) as u64);
            set(cpu, r.ok_or(result::INVALID_HANDLE));
        }
        // SetThreadPriority(handle, priority)
        0x0D => {
            cpu.x[0] = match g.thread_by_handle(x[0] as u32, me) {
                Some(t) => {
                    t.priority.store(x[1] as u32, Ordering::Relaxed);
                    0
                }
                None => result::INVALID_HANDLE as u64,
            };
        }
        // GetThreadCoreMask(_, _, handle) -> (core, mask)
        0x0E => match g.thread_by_handle(x[2] as u32, me) {
            Some(t) => {
                cpu.x[0] = 0;
                let core = t.core.load(Ordering::Relaxed);
                cpu.x[1] = core as u64;
                cpu.x[2] = 1 << core;
            }
            None => cpu.x[0] = result::INVALID_HANDLE as u64,
        },
        // GetCurrentProcessorNumber
        0x10 => cpu.x[0] = g.threads.get(&me).map(|t| t.core.load(Ordering::Relaxed) as u64).unwrap_or(0),
        0x18 => wait_synchronization(g, cv, cpu),
        // CancelSynchronization(thread handle)
        0x19 => {
            cpu.x[0] = match g.thread_by_handle(x[0] as u32, me) {
                Some(t) => {
                    t.cancel.store(true, Ordering::SeqCst);
                    cv.notify_all();
                    wake_sync_waiters();
                    0
                }
                None => result::INVALID_HANDLE as u64,
            };
        }
        0x1A => arbitrate_lock(g, cpu, x[0] as u32, x[1], x[2] as u32),
        0x1B => cpu.x[0] = unlock(g, x[0]).err().unwrap_or(0) as u64,
        0x1C => wait_process_wide_key(g, cpu, x[0], x[1], x[2] as u32, x[3] as i64),
        // SignalProcessWideKey(key, count)
        0x1D => {
            let count = x[1] as i32;
            if let Some(q) = g.cv_waiters.get_mut(&x[0]) {
                // As Horizon: a count of 0 or less wakes them all.
                let n = if count <= 0 { q.len() } else { (count as usize).min(q.len()) };
                let woken: Vec<Waiter> = q.drain(..n).collect();
                if q.is_empty() {
                    g.cv_waiters.remove(&x[0]);
                    let _ = g.mem.store_u32(x[0], 0);
                }
                // Queued on a held mutex: first in line, in the order they
                // waited, ahead of threads already queued there. Horizon
                // queues them by priority, after their equals; here that
                // left a thread already queued to free a second session
                // first, see one free and not signal (lost 1 burst in 3 in
                // the test below, more than only waking them).
                let mut placed: Vec<(u64, usize)> = Vec::new();
                for w in woken {
                    if let Some(w) = hand_mutex(g, w) {
                        let at = match placed.iter_mut().find(|(a, _)| *a == w.lock) {
                            Some((_, n)) => {
                                *n += 1;
                                *n - 1
                            }
                            None => {
                                placed.push((w.lock, 1));
                                0
                            }
                        };
                        g.mutex_waiters.entry(w.lock).or_default().insert(at, w);
                    }
                }
            }
            cpu.x[0] = 0;
        }
        // WaitForAddress(addr, type, value, timeout)
        0x34 => wait_for_address(g, cpu, x[0], x[1] as u32, x[2] as u32, x[3] as i64),
        // SignalToAddress(addr, type, value, count)
        0x35 => {
            let r = signal_to_address(g, x[0], x[1] as u32, x[2] as u32, x[3] as i32);
            cpu.x[0] = r.err().unwrap_or(0) as u64;
        }
        // SetThreadActivity(handle, 0 runnable / 1 paused): a stop-the-world
        // garbage collector's pause (suspend.rs).
        0x32 => {
            cpu.x[0] = match g.thread_by_handle(x[0] as u32, me) {
                Some(t) if t.id == me => result::BUSY,
                Some(t) if x[1] <= 1 => match crate::suspend::set_activity(t.id, x[1] == 1) {
                    Ok(()) => 0,
                    Err(_) => result::INVALID_STATE,
                },
                Some(_) => result::INVALID_ENUM_VALUE,
                None => result::INVALID_HANDLE,
            } as u64;
        }
        // GetThreadContext3(out, handle): a paused thread's registers, once it
        // has stopped (waited for without the kernel lock).
        0x33 => {
            cpu.x[0] = match g.thread_by_handle(x[1] as u32, me) {
                Some(t) if t.id != me => match MutexGuard::unlocked(g, || crate::suspend::context(t.id)) {
                    Ok(ctx) => g.mem.write(x[0], &ctx).err().unwrap_or(0),
                    Err(_) => result::INVALID_STATE,
                },
                Some(_) => result::BUSY,
                None => result::INVALID_HANDLE,
            } as u64;
        }
        // GetThreadId(_, handle)
        0x25 => {
            let r = g.thread_by_handle(x[1] as u32, me).map(|t| t.id);
            set(cpu, r.ok_or(result::INVALID_HANDLE));
        }
        _ => return false,
    }
    true
}

fn set(cpu: &mut Cpu, r: result::KResult<u64>) {
    match r {
        Ok(v) => {
            cpu.x[0] = 0;
            cpu.x[1] = v;
        }
        Err(e) => cpu.x[0] = e as u64,
    }
}

fn wait_synchronization(g: &mut Guard, cv: &Condvar, cpu: &mut Cpu) {
    let (ptr, count, timeout) = (cpu.x[1], cpu.x[2] as u32 as usize, cpu.x[3] as i64);
    if count > 0x40 {
        cpu.x[0] = result::OUT_OF_RANGE as u64;
        return;
    }
    let me = current_id(cpu);
    enum Waitable {
        Event(Arc<crate::kernel::Event>),
        Thread(Arc<GuestThread>),
        Never,
    }
    let mut objs = Vec::with_capacity(count);
    for i in 0..count {
        let h = match g.mem.read_u32(ptr + 4 * i as u64) {
            Ok(h) => h,
            Err(e) => {
                cpu.x[0] = e as u64;
                return;
            }
        };
        let w = match g.get(h) {
            Some(Object::Event(e)) => Waitable::Event(e.clone()),
            Some(Object::Thread(t)) => Waitable::Thread(t.clone()),
            Some(o) => {
                let kind = o.kind();
                if g.trace_svc || std::env::var_os("SWRC_SAMPLE").is_some() {
                    g.log_line(format!("[svc] wait on {kind} handle 0x{h:x}: never signalled here"));
                }
                Waitable::Never
            }
            None => match g.thread_by_handle(h, me) {
                Some(t) => Waitable::Thread(t),
                None => {
                    let (live, next, free) = g.handle_stats();
                    eprintln!(
                        "[svc] t{me:x} waits on unknown handle 0x{h:x} (closed recently: {}; {live} live, next slot {next}, {free} free)",
                        g.recently_closed(h)
                    );
                    cpu.x[0] = result::INVALID_HANDLE as u64;
                    return;
                }
            },
        };
        objs.push(w);
    }
    if g.trace_svc {
        let hs: Vec<String> = (0..count).map(|i| format!("{:x}", g.mem.read_u32(ptr + 4 * i as u64).unwrap_or(0))).collect();
        g.log_line(format!("[svc] t{me:x} waits on handles [{}]", hs.join(", ")));
    }
    let me_thread = g.threads.get(&me).cloned();
    let mut index = None;
    let mut cancelled = false;
    let signalled = objs.iter().any(|o| matches!(o, Waitable::Event(e) if e.is_signaled()));
    // It has to wait: known to its events before it looks at them.
    let own = (timeout != 0 && !signalled && event_wakes()).then(|| SYNC_CV.with(|c| c.clone()));
    if let Some(own) = &own {
        SYNC_WAITERS.lock().push(own.clone());
        for o in &objs {
            if let Waitable::Event(e) = o {
                e.add_waiter(own);
            }
        }
    }
    // The kernel's order (KSynchronizationObject::Wait): a signalled object
    // first, then a zero timeout, then a pending CancelSynchronization. A
    // poll (timeout 0) leaves the cancel for the next real wait: taking it
    // there lost the wakeup that nn::os::MultiWait relies on when an event
    // is signalled while it is about to wait (Animal Crossing's movie
    // player stalled; found by Project Dodo).
    let wake = block(g, own.as_deref().unwrap_or(cv), deadline(timeout), |_| {
        index = objs.iter().position(|o| match o {
            Waitable::Event(e) => e.is_signaled(),
            Waitable::Thread(t) => t.exited.load(Ordering::SeqCst),
            Waitable::Never => false,
        });
        if index.is_some() {
            return true;
        }
        if timeout == 0 {
            return false;
        }
        if me_thread.as_ref().is_some_and(|t| t.cancel.swap(false, Ordering::SeqCst)) {
            cancelled = true;
            return true;
        }
        false
    });
    if let Some(own) = &own {
        SYNC_WAITERS.lock().retain(|c| !Arc::ptr_eq(c, own));
        for o in &objs {
            if let Waitable::Event(e) = o {
                e.remove_waiter(own);
            }
        }
    }
    match wake {
        Wake::Ready if cancelled => cpu.x[0] = result::CANCELLED as u64,
        Wake::Ready => {
            cpu.x[0] = 0;
            cpu.x[1] = index.unwrap_or(0) as u64;
        }
        Wake::TimedOut => cpu.x[0] = result::TIMED_OUT as u64,
        Wake::Exiting => stop(cpu),
    }
}

/// ArbitrateUnlock: hands the mutex to the first waiter, or releases it.
fn unlock(g: &mut Guard, addr: u64) -> result::KResult<()> {
    let next = g.mutex_waiters.get_mut(&addr).and_then(|q| q.pop_front());
    match next {
        Some(w) => {
            let more = g.mutex_waiters.get(&addr).is_some_and(|q| !q.is_empty());
            if !more {
                g.mutex_waiters.remove(&addr);
            }
            g.mem.store_u32(addr, w.tag | if more { HAS_WAITERS } else { 0 })?;
            w.woken.wake();
        }
        None => g.mem.store_u32(addr, 0)?,
    }
    Ok(())
}

/// SWRC_OLD_CV_SIGNAL=1: a signalled condition-variable waiter is only woken
/// and takes its mutex back itself, as before 0.4.26.
fn old_cv_signal() -> bool {
    crate::env_flag!("SWRC_OLD_CV_SIGNAL")
}

/// Wakes a condition-variable waiter as Horizon does (KConditionVariable::
/// Signal, mesosphere): in the same step it gets its mutex, or is queued on
/// it with "has waiters" set, so the holder's unlock hands it over. Only
/// woken, it had to come back and queue for the mutex itself; meanwhile the
/// holder unlocked without a system call and other threads took the mutex
/// first. Guest code that signals only when a list goes from empty to
/// non-empty then lost wakeups: nn::sf's HipcSimpleClientSessionManager
/// (Deallocate signals one waiter only when no session was free) left a
/// second waiter in Allocate with a free session (Xenoblade 2 stood on
/// "Loading"). Gives the waiter back when it is to be queued on the held
/// mutex (the caller puts it first in line).
fn hand_mutex(g: &mut Guard, w: Waiter) -> Option<Waiter> {
    if old_cv_signal() {
        w.woken.wake();
        return None;
    }
    let addr = w.lock;
    loop {
        let cur = match g.mem.load_u32(addr) {
            Ok(v) => v,
            // The waiter takes it itself (and sees the error) after waking.
            Err(_) => break,
        };
        if cur == 0 {
            if g.mem.cas_u32(addr, 0, w.tag) == Ok(0) {
                break;
            }
            continue;
        }
        if cur & HAS_WAITERS == 0 && g.mem.cas_u32(addr, cur, cur | HAS_WAITERS) != Ok(cur) {
            continue;
        }
        return Some(w);
    }
    w.woken.wake();
    None
}

/// Queues the caller on `addr` and blocks until `unlock` hands it the mutex.
fn wait_for_ownership(g: &mut Guard, cpu: &mut Cpu, addr: u64, tag: u32) -> bool {
    let woken = Arc::new(WakeFlag::default());
    g.mutex_waiters.entry(addr).or_default().push_back(Waiter { tag, woken: woken.clone(), lock: 0 });
    match block(g, &woken.cv, None, |_| woken.is_set()) {
        Wake::Ready => true,
        _ => {
            stop(cpu);
            false
        }
    }
}

/// ArbitrateLock(owner, addr, tag): wait for `owner` to hand over the mutex.
fn arbitrate_lock(g: &mut Guard, cpu: &mut Cpu, owner: u32, addr: u64, tag: u32) {
    match g.mem.load_u32(addr) {
        Ok(v) if v == (owner | HAS_WAITERS) => {
            if wait_for_ownership(g, cpu, addr, tag) {
                cpu.x[0] = 0;
            }
        }
        // The mutex changed hands already: the caller retries.
        Ok(_) => cpu.x[0] = 0,
        Err(e) => cpu.x[0] = e as u64,
    }
}

/// WaitProcessWideKeyAtomic(mutex, key, tag, timeout): release the mutex,
/// wait on the condition variable, then re-acquire the mutex.
/// svcWaitForAddress. Types: 0 wait if *addr < value; 1 the same, also
/// decrementing *addr; 2 wait if *addr == value.
fn wait_for_address(g: &mut Guard, cpu: &mut Cpu, addr: u64, ty: u32, value: u32, timeout: i64) {
    let cur = match g.mem.load_u32(addr) {
        Ok(v) => v as i32,
        Err(e) => {
            cpu.x[0] = e as u64;
            return;
        }
    };
    let wait = match ty {
        0 => cur < value as i32,
        1 => {
            let wait = cur < value as i32;
            if wait {
                let _ = g.mem.store_u32(addr, (cur - 1) as u32);
            }
            wait
        }
        2 => cur == value as i32,
        _ => {
            cpu.x[0] = result::INVALID_ENUM_VALUE as u64;
            return;
        }
    };
    if !wait {
        cpu.x[0] = result::INVALID_STATE as u64;
        return;
    }
    if timeout == 0 {
        cpu.x[0] = result::TIMED_OUT as u64;
        return;
    }
    let woken = Arc::new(WakeFlag::default());
    g.arb_waiters.entry(addr).or_default().push_back(Waiter { tag: 0, woken: woken.clone(), lock: 0 });
    let rc = match block(g, &woken.cv, deadline(timeout), |_| woken.is_set()) {
        Wake::Ready => 0,
        Wake::TimedOut => {
            if let Some(q) = g.arb_waiters.get_mut(&addr) {
                q.retain(|w| !Arc::ptr_eq(&w.woken, &woken));
                if q.is_empty() {
                    g.arb_waiters.remove(&addr);
                }
            }
            result::TIMED_OUT
        }
        Wake::Exiting => {
            stop(cpu);
            return;
        }
    };
    cpu.x[0] = rc as u64;
}

/// svcSignalToAddress. Types: 0 signal; 1 signal if *addr == value, after
/// incrementing it; 2 signal if *addr == value, after adjusting it by the
/// number of waiters (as Horizon does for its light semaphores). Wakes
/// `count` waiters (all when count <= 0).
fn signal_to_address(g: &mut Guard, addr: u64, ty: u32, value: u32, count: i32) -> result::KResult<()> {
    let waiting = g.arb_waiters.get(&addr).map_or(0, |q| q.len()) as i32;
    match ty {
        0 => {}
        1 | 2 => {
            let cur = g.mem.load_u32(addr)?;
            if cur != value {
                return Err(result::INVALID_STATE);
            }
            let v = value as i32;
            // As mesosphere's KAddressArbiter: with waiters, the value drops by
            // one unless more than `count` would remain queued after the first.
            // Signalling all of them (count <= 0) drops it by two (mesosphere
            // KAddressArbiter::SignalAndModifyByWaitingCountIfEqual; newer
            // SDKs' light events depend on it).
            let new = if ty == 1 || waiting == 0 {
                v.wrapping_add(1)
            } else if count <= 0 {
                v.wrapping_sub(2)
            } else if waiting - 1 < count {
                v.wrapping_sub(1)
            } else {
                v
            };
            if g.mem.cas_u32(addr, value, new as u32)? != value {
                return Err(result::INVALID_STATE);
            }
        }
        _ => return Err(result::INVALID_ENUM_VALUE),
    }
    if let Some(q) = g.arb_waiters.get_mut(&addr) {
        let n = if count <= 0 { q.len() } else { (count as usize).min(q.len()) };
        for w in q.drain(..n) {
            w.woken.wake();
        }
        if q.is_empty() {
            g.arb_waiters.remove(&addr);
        }
    }
    Ok(())
}

fn wait_process_wide_key(g: &mut Guard, cpu: &mut Cpu, mutex: u64, key: u64, tag: u32, timeout: i64) {
    // Queued and "has waiters" written before the mutex is let go: the
    // game reads that word without a system call, so in the other order a
    // thread could take the freed mutex, post, see no waiter and never
    // signal, and this one would sleep forever (Animal Crossing 3.0.3's
    // loader threads hung at start this way; Project Dodo, MIT, kernel.cpp).
    let woken = Arc::new(WakeFlag::default());
    g.cv_waiters.entry(key).or_default().push_back(Waiter { tag, woken: woken.clone(), lock: mutex });
    let _ = g.mem.store_u32(key, 1);
    if let Err(e) = unlock(g, mutex) {
        if let Some(q) = g.cv_waiters.get_mut(&key) {
            q.retain(|w| !Arc::ptr_eq(&w.woken, &woken));
            if q.is_empty() {
                g.cv_waiters.remove(&key);
                let _ = g.mem.store_u32(key, 0);
            }
        }
        cpu.x[0] = e as u64;
        return;
    }
    let rc = match block(g, &woken.cv, deadline(timeout), |_| woken.is_set()) {
        Wake::Ready => 0,
        Wake::TimedOut => {
            if let Some(q) = g.cv_waiters.get_mut(&key) {
                q.retain(|w| !Arc::ptr_eq(&w.woken, &woken));
                if q.is_empty() {
                    g.cv_waiters.remove(&key);
                    let _ = g.mem.store_u32(key, 0);
                }
            }
            // Signalled and queued on the mutex, but out of time first: off
            // that queue too (an unlock then finds no one and frees it).
            if let Some(q) = g.mutex_waiters.get_mut(&mutex) {
                q.retain(|w| !Arc::ptr_eq(&w.woken, &woken));
                if q.is_empty() {
                    g.mutex_waiters.remove(&mutex);
                }
            }
            // As on Horizon, a timed-out wait does not re-acquire the mutex:
            // the caller locks it itself (nn::os and libnx both do).
            cpu.x[0] = result::TIMED_OUT as u64;
            return;
        }
        Wake::Exiting => {
            stop(cpu);
            return;
        }
    };
    // Signalled: the mutex is its own already (`hand_mutex`). Otherwise
    // (SWRC_OLD_CV_SIGNAL, a mutex it couldn't read) it takes it back here.
    if g.mem.load_u32(mutex).is_ok_and(|v| v & !HAS_WAITERS == tag) {
        cpu.x[0] = rc as u64;
        return;
    }
    loop {
        let cur = match g.mem.load_u32(mutex) {
            Ok(v) => v,
            Err(e) => {
                cpu.x[0] = e as u64;
                return;
            }
        };
        if cur == 0 {
            if g.mem.cas_u32(mutex, 0, tag) == Ok(0) {
                break;
            }
            continue;
        }
        if cur & HAS_WAITERS == 0 && g.mem.cas_u32(mutex, cur, cur | HAS_WAITERS) != Ok(cur) {
            continue;
        }
        if !wait_for_ownership(g, cpu, mutex, tag) {
            return;
        }
        break;
    }
    cpu.x[0] = rc as u64;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{GuestMemory, perm, state};
    use crate::sched::tests::{alone, asked, gone, guest, holder, queued};
    use parking_lot::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    const MEM: u64 = 0x1000_0000;

    fn kernel() -> Mutex<Kernel> {
        let mut m = GuestMemory::new().unwrap();
        m.map(MEM, 0x1000, state::HEAP, perm::RW).unwrap();
        Mutex::new(Kernel::new(m))
    }

    fn cpu(id: u64, x: [u64; 4]) -> Box<Cpu> {
        let mut c = Cpu::boxed();
        c.user = id as usize as *mut std::ffi::c_void;
        c.x[..4].copy_from_slice(&x);
        c
    }

    fn wait_until(what: &str, f: impl Fn() -> bool) {
        let t = Instant::now();
        while !f() {
            assert!(t.elapsed() < Duration::from_secs(10), "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// An event signalled by a host thread (the sound clock) wakes the thread
    /// waiting on it at once, not at its next look; so does a thread's end.
    #[test]
    fn a_host_signal_wakes_the_waiting_thread() {
        let k = kernel();
        let cv = Condvar::new();
        let events: Vec<_> = (0..2).map(|_| Arc::new(crate::kernel::Event::default())).collect();
        let ended = Arc::new(GuestThread::new(0x7110, 0, 0, 0, 0, 44, 0));
        {
            let mut g = k.lock();
            let objects = [Object::Event(events[0].clone()), Object::Event(events[1].clone()), Object::Thread(ended.clone())];
            for (i, o) in objects.into_iter().enumerate() {
                let h = g.add_handle(o);
                g.mem.write_u32(MEM + 4 * i as u64, h).unwrap();
            }
        }
        let mut late = Vec::new();
        for round in 0..31 {
            let which = round % 3;
            let woken = thread::scope(|s| {
                let waiter = s.spawn(|| {
                    let mut c = cpu(0x7111, [0, MEM, 3, -1i64 as u64]);
                    assert!(dispatch(&mut k.lock(), &cv, &mut c, 0x18));
                    let at = Instant::now();
                    assert_eq!((c.x[0], c.x[1]), (0, which));
                    at
                });
                wait_until("waiting", || events[1].is_waited_on());
                thread::sleep(Duration::from_millis(2));
                let at = Instant::now();
                if which == 2 {
                    ended.exited.store(true, Ordering::SeqCst);
                    wake_sync_waiters();
                } else {
                    events[which as usize].signal();
                }
                waiter.join().unwrap().duration_since(at)
            });
            late.push(woken);
            events.iter().for_each(|e| e.clear());
            ended.exited.store(false, Ordering::SeqCst);
            assert!(events.iter().all(|e| !e.is_waited_on()));
        }
        late.sort();
        assert!(late[15] < Duration::from_millis(4), "median {:?}", late[15]);
    }

    /// A blocked higher-priority thread doesn't ask for its core while it
    /// waits (it did, every 10 ms, only to look).
    #[test]
    fn a_blocked_thread_leaves_its_core_alone() {
        let _s = alone();
        let k = kernel();
        let cv = Condvar::new();
        let waiting = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                let mut c = cpu(0x7112, [MEM, 2, 0, 400_000_000]);
                guest(0x7112, 20, &mut c);
                let mut g = k.lock();
                waiting.store(true, Ordering::SeqCst);
                let t = Instant::now();
                assert!(dispatch(&mut g, &cv, &mut c, 0x34));
                drop(g);
                assert_eq!(c.x[0], result::TIMED_OUT as u64);
                assert!(t.elapsed() >= Duration::from_millis(400));
                assert_eq!(holder(), Some(0x7112), "back with its core");
                gone(0x7112);
            });
            wait_until("it waits", || waiting.load(Ordering::SeqCst));
            let t = Instant::now();
            let mut c = cpu(0x7113, [0; 4]);
            guest(0x7113, 50, &mut c);
            while !asked() {
                assert!(t.elapsed() < Duration::from_secs(10));
                thread::yield_now();
            }
            assert!(t.elapsed() > Duration::from_millis(150), "asked after {:?}", t.elapsed());
            crate::sched::poll();
            gone(0x7113);
        });
    }

    /// A wait that gave up, signalled while it waits for its core: the signal
    /// took it off the queue, so the wait must not say it timed out.
    #[test]
    fn a_signal_after_the_timeout_is_not_lost() {
        let _s = alone();
        let k = kernel();
        let cv = Condvar::new();
        let signalled = AtomicBool::new(false);
        thread::scope(|s| {
            s.spawn(|| {
                let mut c = cpu(0x7114, [MEM, 2, 0, 5_000_000]);
                guest(0x7114, 44, &mut c);
                assert!(dispatch(&mut k.lock(), &cv, &mut c, 0x34));
                assert!(signalled.load(Ordering::SeqCst));
                assert_eq!(c.x[0], 0, "woken, not timed out");
                gone(0x7114);
            });
            wait_until("it waits", || !k.lock().arb_waiters.is_empty());
            let mut c = cpu(0x7115, [MEM, 0, 0, 1]);
            // Of equal priority: it isn't asked for the core.
            guest(0x7115, 44, &mut c);
            wait_until("it gave up and waits for its core", || queued(0x7114));
            assert!(dispatch(&mut k.lock(), &cv, &mut c, 0x35));
            signalled.store(true, Ordering::SeqCst);
            assert_eq!(c.x[0], 0);
            gone(0x7115);
        });
    }
    /// SignalProcessWideKey gives the woken thread its mutex as Horizon does:
    /// queued on it when held (so the holder's unlock must hand it over and
    /// nobody can take the mutex first), or its own at once when free.
    /// Only woken, it lost the race for the mutex to a thread that then saw
    /// nothing to signal (Xenoblade 2's fs session pool, stuck on "Loading").
    #[test]
    fn a_signalled_waiter_is_handed_its_mutex() {
        const LOCK: u64 = MEM + 0x100;
        const KEY: u64 = MEM + 0x104;
        const W: u32 = 0x1111;
        const S: u32 = 0x2222;
        let k = kernel();
        let cv = Condvar::new();
        for held in [true, false] {
            k.lock().mem.store_u32(LOCK, W).unwrap();
            thread::scope(|s| {
                let waiter = s.spawn(|| {
                    let mut c = cpu(0x7116, [LOCK, KEY, W as u64, -1i64 as u64]);
                    assert!(dispatch(&mut k.lock(), &cv, &mut c, 0x1C));
                    assert_eq!(c.x[0], 0);
                    let v = k.lock().mem.load_u32(LOCK).unwrap();
                    assert_eq!(v & !HAS_WAITERS, W, "back with its mutex");
                });
                wait_until("it waits", || !k.lock().cv_waiters.is_empty());
                let mut g = k.lock();
                assert_eq!(g.mem.load_u32(LOCK).unwrap(), 0, "the wait let the mutex go");
                if held {
                    g.mem.store_u32(LOCK, S).unwrap();
                }
                let mut c = cpu(0x7117, [KEY, 1, 0, 0]);
                assert!(dispatch(&mut g, &cv, &mut c, 0x1D));
                let signalled = g.mem.load_u32(LOCK).unwrap();
                if held {
                    // The holder can't unlock without the kernel: its unlock
                    // hands the mutex over.
                    let mut c = cpu(0x7117, [LOCK, 0, 0, 0]);
                    assert!(dispatch(&mut g, &cv, &mut c, 0x1B));
                }
                let unlocked = g.mem.load_u32(LOCK).unwrap();
                drop(g);
                if held {
                    assert_eq!(signalled, S | HAS_WAITERS, "queued on the held mutex");
                } else {
                    assert_eq!(signalled, W, "the free mutex is its own at once");
                }
                assert_eq!(unlocked, W, "the waiter owns the mutex");
                waiter.join().unwrap();
            });
        }
    }
    /// nn::sf's client session pool, as Xenoblade 2 runs it: Allocate waits
    /// on a condition variable while no session is free; Deallocate signals
    /// one waiter, and only when none was free before. Mutexes are taken and
    /// let go without the kernel where the word allows (as nn::os does). With
    /// only a wake-up (SWRC_OLD_CV_SIGNAL) the woken thread could lose the
    /// mutex to a second Deallocate, which then saw a free session and didn't
    /// signal: a waiter slept with a session free, and once the others had
    /// nothing more to load, nobody woke it (the game stood on "Loading").
    /// Counts the bursts of work that ended with a thread left asleep so.
    fn lost_wakeups(threads: u64, bursts: u64, rounds: u64, sessions: u32, hold_us: u64) -> u64 {
        const LOCK: u64 = MEM + 0x200;
        const KEY: u64 = MEM + 0x204;
        const FREE: u64 = MEM + 0x208;
        let k = kernel();
        let cv = Condvar::new();
        let base = k.lock().mem.host_base() as usize;
        let word = |a: u64| unsafe { std::sync::atomic::AtomicU32::from_ptr((base + a as usize) as *mut u32) };
        word(FREE).store(sessions, Ordering::SeqCst);
        let (arrived, burst) = (std::sync::atomic::AtomicU64::new(0), std::sync::atomic::AtomicU64::new(0));
        let svc = |c: &mut Cpu, imm: u32, x: [u64; 4]| {
            c.x[..4].copy_from_slice(&x);
            assert!(dispatch(&mut k.lock(), &cv, c, imm));
        };
        let lock = |c: &mut Cpu, tag: u32| loop {
            let v = match word(LOCK).compare_exchange(0, tag, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return,
                Err(v) => v,
            };
            if v & HAS_WAITERS == 0 && word(LOCK).compare_exchange(v, v | HAS_WAITERS, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                continue;
            }
            svc(c, 0x1A, [(v & !HAS_WAITERS) as u64, LOCK, tag as u64, 0]);
            if word(LOCK).load(Ordering::SeqCst) & !HAS_WAITERS == tag {
                return;
            }
        };
        let unlock = |c: &mut Cpu, tag: u32| {
            if word(LOCK).compare_exchange(tag, 0, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                svc(c, 0x1B, [LOCK, 0, 0, 0]);
            }
        };
        let spin = |us: u64| {
            let t = Instant::now();
            while t.elapsed() < Duration::from_micros(us) {
                std::hint::spin_loop();
            }
        };
        thread::scope(|s| {
            for t in 0..threads {
                let (lock, unlock, svc, spin, arrived, burst) = (&lock, &unlock, &svc, &spin, &arrived, &burst);
                s.spawn(move || {
                    let tag = 0x100 + t as u32;
                    let mut c = cpu(0x7200 + t, [0; 4]);
                    for b in 0..bursts {
                        for r in 0..rounds {
                            // Allocate
                            lock(&mut c, tag);
                            while word(FREE).load(Ordering::SeqCst) == 0 {
                                svc(&mut c, 0x1C, [LOCK, KEY, tag as u64, -1i64 as u64]);
                                if word(LOCK).load(Ordering::SeqCst) & !HAS_WAITERS != tag {
                                    lock(&mut c, tag);
                                }
                            }
                            word(FREE).fetch_sub(1, Ordering::SeqCst);
                            unlock(&mut c, tag);
                            spin(hold_us * ((r + t) % 3));
                            // Deallocate
                            lock(&mut c, tag);
                            if word(FREE).fetch_add(1, Ordering::SeqCst) == 0 {
                                svc(&mut c, 0x1D, [KEY, 1, 0, 0]);
                            }
                            unlock(&mut c, tag);
                        }
                        arrived.fetch_add(1, Ordering::SeqCst);
                        while burst.load(Ordering::SeqCst) == b {
                            thread::yield_now();
                        }
                    }
                });
            }
            let mut lost = 0;
            let mut c = cpu(0x72ff, [0; 4]);
            for b in 1..=bursts {
                let mut last = (0, Instant::now());
                while arrived.load(Ordering::SeqCst) < threads * b {
                    thread::sleep(Duration::from_micros(200));
                    let n = arrived.load(Ordering::SeqCst);
                    if n != last.0 {
                        last = (n, Instant::now());
                    } else if last.1.elapsed() > Duration::from_millis(300) {
                        // Stuck with sessions free: wake every waiter.
                        lost += 1;
                        svc(&mut c, 0x1D, [KEY, 0, 0, 0]);
                        last = (n, Instant::now());
                    }
                }
                burst.store(b, Ordering::SeqCst);
            }
            lost
        })
    }

    #[test]
    fn a_session_pool_loses_no_wakeup() {
        let lost = lost_wakeups(8, 200, 30, 2, 5);
        assert_eq!(lost, 0, "bursts that left a waiter asleep with a session free");
    }

    /// SWRC_POOL_STRESS=threads,bursts,rounds,sessions,hold_us: the lost
    /// wake-ups of a longer run (cargo test -- --ignored; with
    /// SWRC_OLD_CV_SIGNAL=1 for the behaviour before 0.4.26).
    #[test]
    #[ignore]
    fn session_pool_stress() {
        let v: Vec<u64> = std::env::var("SWRC_POOL_STRESS")
            .unwrap_or("12,1000,30,3,5".into())
            .split(',')
            .map(|x| x.parse().unwrap())
            .collect();
        let lost = lost_wakeups(v[0], v[1], v[2], v[3] as u32, v[4]);
        eprintln!("lost wake-ups: {lost} of {} bursts", v[1]);
        assert_eq!(lost, 0);
    }
}
