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

/// What the compositor says of the screen: the refresh period in seconds
/// and how long ago a refresh was (DwmGetCompositionTimingInfo).
#[cfg(windows)]
fn compositor_timing() -> Option<(f64, f64)> {
    use windows_sys::Win32::Graphics::Dwm::{DWM_TIMING_INFO, DwmGetCompositionTimingInfo};
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let mut info: DWM_TIMING_INFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<DWM_TIMING_INFO>() as u32;
    let (mut freq, mut now) = (0i64, 0i64);
    unsafe {
        if DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut info) != 0 || QueryPerformanceFrequency(&mut freq) == 0 || QueryPerformanceCounter(&mut now) == 0 {
            return None;
        }
    }
    let (period, vblank) = (info.qpcRefreshPeriod, info.qpcVBlank);
    if freq <= 0 || period == 0 {
        return None;
    }
    let period = period as f64 / freq as f64;
    let age = (now as f64 - vblank as f64) / freq as f64;
    (0.002..0.06).contains(&period).then_some((period, age))
}

/// Starts the clock (once; windowed runs only).
///
/// The refreshes are counted by time: refresh n is at anchor + n periods,
/// with the period the compositor reports and the anchor drawn towards the
/// refresh times it reports. Counting DwmFlush's returns instead (as this
/// did before) ran fast and slow: on a 180 Hz screen, and with the desktop
/// streamed to another device, they came 160 to 220 times a second, and a
/// 60 fps title paced by them ran at 53 to 73 fps (Super Mario Odyssey's
/// cutscene sound, which follows the picture, skipped the whole time).
/// DwmFlush still says whether there is a compositor, and is the clock
/// when the compositor gives no timing at the start (SWRC_VSYNC_FLUSH=1
/// forces that).
pub fn start() {
    #[cfg(windows)]
    {
        if crate::env_flag!("SWRC_NO_VSYNC") || RUNNING.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::Builder::new()
            .name("vsync".into())
            .spawn(|| {
                let log = crate::env_flag!("SWRC_FRAMETIMES");
                let mut gaps: Vec<u64> = Vec::new();
                let mut note = |dt: f64, held: f64, how: &str| {
                    // SWRC_FRAMETIMES: how the clock itself ticks (a clock
                    // that runs fast or slow paces the game fast or slow).
                    if !log {
                        return;
                    }
                    gaps.push(dt as u64 / 1000);
                    if gaps.len() >= 1800 {
                        gaps.sort_unstable();
                        let total: u64 = gaps.iter().sum();
                        let q = |f: f64| gaps[((gaps.len() - 1) as f64 * f) as usize] as f64 / 1000.0;
                        eprintln!(
                            "[vsync] {how}: {} ticks at {:.1} a second: gaps p1 {:.2} ms, median {:.2}, p99 {:.2}, max {:.2}; period held {:.3} ms",
                            gaps.len(),
                            gaps.len() as f64 * 1e6 / total.max(1) as f64,
                            q(0.01),
                            q(0.5),
                            q(0.99),
                            q(1.0),
                            held / 1e6
                        );
                        gaps.clear();
                    }
                };
                // Fails without desktop composition: fall back to timers.
                let composed = || unsafe { windows_sys::Win32::Graphics::Dwm::DwmFlush() } == 0;
                let stop = || {
                    RUNNING.store(false, Ordering::SeqCst);
                    PERIOD_NS.store(0, Ordering::Relaxed);
                    TICK.notify_all();
                };
                if !composed() {
                    return stop();
                }
                let timing = if crate::env_flag!("SWRC_VSYNC_FLUSH") { None } else { compositor_timing() };
                if let Some((mut period, age)) = timing {
                    // Just after each refresh: frames shown then are composed
                    // on the next one.
                    const AFTER: f64 = 0.0005;
                    let start = std::time::Instant::now();
                    let secs = || start.elapsed().as_secs_f64();
                    // `anchor`: the time of refresh `n` (the count goes on
                    // from where an earlier clock stopped).
                    let mut anchor = secs() - if (0.0..1.0).contains(&age) { age } else { 0.0 };
                    let mut n = COUNT.load(Ordering::SeqCst);
                    let mut last = std::time::Instant::now();
                    let mut checked = secs();
                    loop {
                        let now = secs();
                        let due = anchor + period + AFTER;
                        if due > now {
                            std::thread::sleep(std::time::Duration::from_secs_f64((due - now).min(0.1)));
                        }
                        // Every refresh up to now, those slept through too:
                        // the count follows time.
                        let passed = ((secs() - AFTER - anchor) / period).floor().max(0.0);
                        if passed < 1.0 {
                            continue;
                        }
                        anchor += passed * period;
                        n += passed as u64;
                        let t = std::time::Instant::now();
                        note(t.duration_since(last).as_nanos() as f64, period * 1e9, "by time");
                        last = t;
                        PERIOD_NS.store((period * 1e9) as u64, Ordering::Relaxed);
                        {
                            let _g = LOCK.lock().unwrap();
                            COUNT.store(n, Ordering::SeqCst);
                            TICK.notify_all();
                        }
                        // Four times a second: the period again (the
                        // screen's mode can change), and the anchor a
                        // little towards the refresh the compositor
                        // reports. Without an answer the period stays.
                        if secs() - checked > 0.25 {
                            checked = secs();
                            match compositor_timing() {
                                Some((p, age)) => {
                                    period = p;
                                    if (0.0..1.0).contains(&age) {
                                        let off = (secs() - age - anchor).rem_euclid(period);
                                        let off = if off > period / 2.0 { off - period } else { off };
                                        anchor += off * 0.25;
                                    }
                                }
                                None if !composed() => return stop(),
                                None => {}
                            }
                        }
                    }
                }
                let mut last = std::time::Instant::now();
                let mut avg = 0f64;
                loop {
                    if !composed() {
                        return stop();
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
                    note(dt, avg, "by DwmFlush");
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

/// Whether the refresh clock runs (Windows with desktop composition).
pub fn running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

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

/// Waits until refresh `n` has happened, at most `limit`; true when it has
/// (or the clock stopped).
pub fn wait_until_for(n: u64, limit: std::time::Duration) -> bool {
    let end = std::time::Instant::now() + limit;
    let mut g = LOCK.lock().unwrap();
    loop {
        if COUNT.load(Ordering::SeqCst) >= n || !RUNNING.load(Ordering::SeqCst) {
            return true;
        }
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return false;
        }
        g = TICK.wait_timeout(g, left).unwrap().0;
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
