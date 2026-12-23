//! Guest call tracing (SWRC_CALLTRACE=from-to, presented frames): between
//! those frames every recompiled function entry is recorded (thread, guest
//! address, x0, x1) and written to calltrace.txt when the window closes.
//! The generated code checks the module's `swrc_trace_enabled` flag.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

static FLAG: AtomicPtr<i32> = AtomicPtr::new(std::ptr::null_mut());
/// The flag of the second module (game_late): set while tracing, or while a
/// paused thread hasn't been seen stopped.
static LATE_FLAG: AtomicPtr<i32> = AtomicPtr::new(std::ptr::null_mut());
static ON: AtomicBool = AtomicBool::new(false);
static LOG: Mutex<Vec<(u64, u64, u64, u64)>> = Mutex::new(Vec::new());
/// Live-script tracing ("CALLTRACE <frames> <file>"): frames left, output file.
static LIVE: Mutex<Option<(u64, String)>> = Mutex::new(None);

/// Traces the next `frames` presented frames into `file` (live script).
pub fn arm(frames: u64, file: String) {
    *LIVE.lock().unwrap() = Some((frames, file));
}

fn write_out(file: &str, n: u64) {
    let log = std::mem::take(&mut *LOG.lock().unwrap());
    let mut out = String::with_capacity(log.len() * 40);
    for (t, a, x0, x1) in &log {
        out.push_str(&format!(
            "{t:x} {a:x} {x0:x} {x1:x}
"
        ));
    }
    let _ = std::fs::write(file, out);
    eprintln!("swrc: call trace off at frame {n}: {} entries written to {file}", log.len());
}

/// The second module's flag.
pub fn set_late_flag_ptr(p: *mut i32) {
    LATE_FLAG.store(p, Ordering::Relaxed);
    refresh_flag();
}

pub fn set_flag_ptr(p: *mut i32) {
    FLAG.store(p, Ordering::Relaxed);
    crate::diff::start_now();
    refresh_flag();
    // SWRC_CALLTRACE=0-N: from the start, before the first frame (start-up
    // crashes).
    if crate::envs::var("SWRC_CALLTRACE").is_some_and(|s| s.starts_with("0-")) {
        set(true);
        eprintln!("swrc: call trace on from the start");
    }
    // SWRC_CALLTRACE_SECS=N: write what was traced after N seconds (hangs,
    // which never reach the end frame or crash).
    if let Some(secs) = crate::envs::var("SWRC_CALLTRACE_SECS").and_then(|v| v.parse::<u64>().ok()) {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            flush("time limit");
            set(false);
        });
    }
}

/// Writes what has been traced so far to calltrace.txt (the process is
/// about to stop: a crash or a fatal error). Keeps the last 2 million calls.
pub fn flush(why: &str) {
    if !ON.load(Ordering::Relaxed) {
        return;
    }
    let log = std::mem::take(&mut *LOG.lock().unwrap());
    let tail = &log[log.len().saturating_sub(2_000_000)..];
    let mut out = String::with_capacity(tail.len() * 40);
    for (t, a, x0, x1) in tail {
        out.push_str(&format!(
            "{t:x} {a:x} {x0:x} {x1:x}
"
        ));
    }
    let _ = std::fs::write("calltrace.txt", out);
    eprintln!("swrc: call trace written ({why}): {} calls in calltrace.txt", tail.len());
}

fn set(on: bool) {
    ON.store(on, Ordering::Relaxed);
    refresh_flag();
}

/// Writes the module's flag: set while tracing or while the scheduler has
/// preemption requests outstanding (function entries then call the host).
pub fn refresh_flag() {
    let p = FLAG.load(Ordering::Relaxed);
    if !p.is_null() {
        let on = ON.load(Ordering::Relaxed) || crate::sched::pending() || crate::suspend::pending() || crate::diff::active();
        unsafe { std::ptr::write_volatile(p, on as i32) };
    }
    let late = LATE_FLAG.load(Ordering::Relaxed);
    if !late.is_null() {
        // A paused thread may be looping through the late module's code.
        let on = ON.load(Ordering::Relaxed) || crate::suspend::pending();
        unsafe { std::ptr::write_volatile(late, on as i32) };
    }
}

/// A marker line in the trace (SWRC_POLL's changes): `fffe addr old new`.
pub fn mark(addr: u64, old: u64, new: u64) {
    if ON.load(Ordering::Relaxed) {
        LOG.lock().unwrap().push((0xFFFE, addr, old, new));
    }
}

/// Whether call tracing is on.
pub fn tracing() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Called with each presented frame number.
pub fn frame(n: u64) {
    if crate::diff::enabled() {
        crate::diff::frame(n);
        refresh_flag();
    }
    {
        let mut live = LIVE.lock().unwrap();
        if let Some((left, file)) = live.as_mut() {
            if ON.load(Ordering::Relaxed) {
                LOG.lock().unwrap().push((0xFFFF, n, 0, 0));
            }
            if *left == 0 {
                let file = file.clone();
                *live = None;
                drop(live);
                set(false);
                write_out(&file, n);
            } else {
                if !ON.load(Ordering::Relaxed) {
                    set(true);
                    eprintln!("swrc: call trace on at frame {n}");
                }
                *left -= 1;
            }
            return;
        }
    }
    let Some(spec) = crate::envs::var("SWRC_CALLTRACE") else { return };
    let Some((from, to)) = spec.split_once('-') else { return };
    let (from, to): (u64, u64) = match (from.parse(), to.parse()) {
        (Ok(a), Ok(b)) => (a, b),
        _ => return,
    };
    if ON.load(Ordering::Relaxed) {
        // A frame marker (thread 0xFFFF) for the analysis.
        LOG.lock().unwrap().push((0xFFFF, n, 0, 0));
    }
    if n == from && !ON.load(Ordering::Relaxed) {
        set(true);
        eprintln!("swrc: call trace on at frame {n}");
    } else if n >= to && ON.load(Ordering::Relaxed) {
        set(false);
        let log = std::mem::take(&mut *LOG.lock().unwrap());
        let mut out = String::with_capacity(log.len() * 40);
        for (t, a, x0, x1) in &log {
            out.push_str(&format!("{t:x} {a:x} {x0:x} {x1:x}\n"));
        }
        let _ = std::fs::write("calltrace.txt", out);
        eprintln!("swrc: call trace off at frame {n}: {} entries written to calltrace.txt", log.len());
    }
}

/// SWRC_PEEK_AT=<hex function>:<len>: while tracing, each call of that
/// function appends `len` bytes at its x0 and at its x1 to peekat.txt
/// (debugging: what a compare function was given).
fn peek_at() -> Option<(u64, u64)> {
    static AT: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();
    *AT.get_or_init(|| {
        let v = crate::envs::var("SWRC_PEEK_AT")?;
        let (f, n) = v.split_once(':')?;
        Some((u64::from_str_radix(f.trim_start_matches("0x"), 16).ok()?, n.parse().ok()?))
    })
}

pub fn record(thread: u64, addr: u64, x0: u64, x1: u64) {
    if ON.load(Ordering::Relaxed) {
        if let Some((f, n)) = peek_at()
            && f == addr
        {
            let len = n.to_string();
            crate::input::peek(Some(&format!("{x0:x}")), Some(&len), "peekat.txt");
            crate::input::peek(Some(&format!("{x1:x}")), Some(&len), "peekat.txt");
        }
        let mut l = LOG.lock().unwrap();
        if l.len() < 50_000_000 {
            l.push((thread, addr, x0, x1));
        }
    }
}
