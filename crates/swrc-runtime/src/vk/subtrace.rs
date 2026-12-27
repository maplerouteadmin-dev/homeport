//! SWRC_SUBTRACE=<frame>[:<frames>] (diagnostic): a timeline of the GPU
//! queue around that frame, printed once the frames have passed: when each
//! job starts on the queue thread, each vkQueueSubmit (how long it took),
//! when the GPU began and ended the submission (with SWRC_GPUPROF and
//! VK_EXT_calibrated_timestamps), when the completion thread saw it done,
//! and the title's waits (nvnQueueFinish and the like). For finding where a
//! submission's time from submit to done goes (a Steam Deck: 3-4 ms for
//! under half a millisecond of GPU work).

use std::sync::Mutex;

/// Nanoseconds on the clock calibrated timestamps use (CLOCK_MONOTONIC on
/// Linux; elsewhere a process-local clock, without GPU times).
pub fn now_ns() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
        t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
    }
    #[cfg(not(target_os = "linux"))]
    {
        static BASE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        BASE.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

fn window() -> Option<(u64, u64)> {
    static W: std::sync::LazyLock<Option<(u64, u64)>> = std::sync::LazyLock::new(|| {
        let v = crate::envs::var("SWRC_SUBTRACE")?;
        let mut it = v.split(':');
        let from = it.next()?.parse().ok()?;
        let n = it.next().and_then(|n| n.parse().ok()).unwrap_or(4);
        Some((from, n))
    });
    *W
}

/// Whether events are being taken now.
pub fn on() -> bool {
    let Some((from, n)) = window() else { return false };
    let f = crate::nvn::presents();
    if f >= from + n {
        dump();
        return false;
    }
    f >= from
}

struct State {
    events: Vec<(u64, String)>,
    dumped: bool,
    /// (GPU tick, CLOCK_MONOTONIC ns) at one moment, and ns a tick.
    calib: Option<(u64, u64, f64)>,
}

static S: Mutex<State> = Mutex::new(State { events: Vec::new(), dumped: false, calib: None });

/// A point on the timeline.
pub fn event(what: impl FnOnce() -> String) {
    if !on() {
        return;
    }
    let t = now_ns();
    let s = what();
    S.lock().unwrap().events.push((t, s));
}

/// An event at a time taken earlier.
pub fn event_at(t: u64, what: impl FnOnce() -> String) {
    if !on() {
        return;
    }
    let s = what();
    S.lock().unwrap().events.push((t, s));
}

/// The GPU clock against CLOCK_MONOTONIC (VK_EXT_calibrated_timestamps).
pub fn calibrate(gpu_tick: u64, mono_ns: u64, period: f64) {
    S.lock().unwrap().calib = Some((gpu_tick, mono_ns, period));
}

pub fn wanted() -> bool {
    window().is_some()
}

/// The submission with timeline value `value` ran from GPU tick `begin` to
/// `end`.
pub fn gpu(value: u64, begin: u64, end: u64) {
    if !on() {
        return;
    }
    let mut s = S.lock().unwrap();
    let Some((g0, m0, p)) = s.calib else {
        let us = end.saturating_sub(begin) as f64 * 1.0 / 1000.0;
        let now = now_ns();
        s.events.push((now, format!("gpu v{value}: {us:.0} ticks/1000 (no calibration)")));
        return;
    };
    let at = |tick: u64| (m0 as i128 + ((tick as i128 - g0 as i128) as f64 * p) as i128) as u64;
    let (b, e) = (at(begin), at(end));
    s.events.push((b, format!("GPU begins v{value}")));
    s.events.push((e, format!("GPU ends v{value} ({:.2} ms on the GPU)", (e.saturating_sub(b)) as f64 / 1e6)));
}

fn dump() {
    let mut s = S.lock().unwrap();
    if s.dumped {
        return;
    }
    s.dumped = true;
    let mut ev = std::mem::take(&mut s.events);
    ev.sort_by_key(|e| e.0);
    let Some(t0) = ev.first().map(|e| e.0) else { return };
    let mut out = String::new();
    for (t, e) in ev {
        out.push_str(&format!("[subtrace] {:9.3} ms  {e}\n", (t - t0) as f64 / 1e6));
    }
    eprint!("{out}");
}
