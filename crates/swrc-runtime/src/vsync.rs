//! A vertical-blank clock from the desktop compositor (DwmFlush returns once
//! per screen refresh). Frames paced by it and shown right after a refresh
//! each stay on screen for the same number of refreshes; paced by a free
//! timer and blitted whenever they arrive, a 30 fps frame was shown for one
//! refresh, the next for three (judder). SWRC_NO_VSYNC: off.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

static COUNT: AtomicU64 = AtomicU64::new(0);
/// Measured refresh period in nanoseconds (0: unknown).
static PERIOD_NS: AtomicU64 = AtomicU64::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);
static LOCK: Mutex<()> = Mutex::new(());
static TICK: Condvar = Condvar::new();

/// Starts the clock (once; windowed runs only).
pub fn start() {
    #[cfg(windows)]
    {
        if crate::env_flag!("SWRC_NO_VSYNC") || RUNNING.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::Builder::new()
            .name("vsync".into())
            .spawn(|| {
                let mut last = std::time::Instant::now();
                let mut avg = 0f64;
                loop {
                    // Fails without desktop composition: fall back to timers.
                    if unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } != 0 {
                        RUNNING.store(false, Ordering::SeqCst);
                        PERIOD_NS.store(0, Ordering::Relaxed);
                        TICK.notify_all();
                        return;
                    }
                    let now = std::time::Instant::now();
                    let dt = now.duration_since(last).as_nanos() as f64;
                    last = now;
                    // Refreshes that were missed (a busy machine) are not
                    // periods; plausible ones refine the average.
                    if (2_000_000.0..60_000_000.0).contains(&dt) && (avg == 0.0 || dt < avg * 1.5) {
                        avg = if avg == 0.0 { dt } else { avg * 0.95 + dt * 0.05 };
                        PERIOD_NS.store(avg as u64, Ordering::Relaxed);
                    }
                    let _g = LOCK.lock().unwrap();
                    COUNT.fetch_add(1, Ordering::SeqCst);
                    TICK.notify_all();
                }
            })
            .ok();
    }
}

/// The refresh period, once the clock runs and has measured it.
pub fn period() -> Option<f64> {
    let p = PERIOD_NS.load(Ordering::Relaxed);
    (RUNNING.load(Ordering::Relaxed) && p > 0 && COUNT.load(Ordering::Relaxed) > 30).then(|| p as f64 / 1e9)
}

/// Refreshes per frame the title is paced to (0: not paced by refreshes);
/// the window shows frames on the same cadence.
pub static FRAME_REFRESHES: AtomicU64 = AtomicU64::new(0);

/// Refreshes so far.
pub fn count() -> u64 {
    COUNT.load(Ordering::SeqCst)
}

/// Waits until refresh `n` has happened (returns at once if the clock stopped).
pub fn wait_until(n: u64) {
    let mut g = LOCK.lock().unwrap();
    while COUNT.load(Ordering::SeqCst) < n && RUNNING.load(Ordering::SeqCst) {
        g = TICK.wait_timeout(g, std::time::Duration::from_millis(100)).unwrap().0;
    }
}

/// Waits for the next refresh (or `fallback` if there is no clock).
pub fn wait_next(fallback: std::time::Duration) {
    if RUNNING.load(Ordering::SeqCst) {
        wait_until(count() + 1);
    } else {
        std::thread::sleep(fallback);
    }
}

/// Refreshes per frame for a frame time of `frame` seconds, when it is a
/// whole number of them (30 fps on 60 or 120 Hz; not on 144 Hz).
pub fn refreshes_per_frame(frame: f64) -> Option<u64> {
    let p = period()?;
    let r = frame / p;
    let n = r.round();
    (n >= 1.0 && (r - n).abs() < 0.08).then_some(n as u64)
}
