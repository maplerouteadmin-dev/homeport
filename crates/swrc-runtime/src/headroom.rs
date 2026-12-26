//! While a game that has a 60 fps setting plays at 30 (Kirby and the
//! Forgotten Land, Echoes of Wisdom: quirks.rs), how much room this computer has: would its
//! frames fit in 16.7 ms? Homeport reads the result and asks the player once,
//! between sessions, whether to play at 60 from the next start (swrc-gui
//! sixty.rs). Nothing here changes the game or its rate.
//!
//! Each frame's figure is the longest of
//! - its work: for each game thread, the time between two presents less
//!   its longest wait in that time (a sleep, a wait on an object or a
//!   condition, or our pacing's wait); the most of those. A thread's longest
//!   wait in a frame is its wait for the next frame's turn, however the game
//!   paces itself (Kirby waits on its own timer and presents with an
//!   interval of 1). Shorter waits, for other threads or the GPU, count as
//!   work. When a frame has no time to spare, its longest wait is one of
//!   those, so a heavy frame looks only a little lighter than it is. For a
//!   thread that waits in many short pieces (job workers, polling loops) it
//!   is its time between waits;
//! - our GPU queue thread's time running jobs a frame, and the busiest of
//!   our other GPU threads' CPU time a frame (they run up to two frames
//!   ahead, so at 30 fps their time doesn't show in the work);
//! - the GPU's busy time a frame (Windows: this process's busiest engine;
//!   Linux: amdgpu's gpu_busy_percent; without either nothing is offered).
//!
//! Only real play counts: frames at the stages' rate (25 ms or more apart;
//! menus that run at 60 are excluded), with a button pressed or a stick
//! moved in the last 10 s, and not within 2 s of a frame over 100 ms
//! (loading).
//! Results collect across sessions in the settings folder
//! (swrc_profiles::headroom), and start over with another Homeport version,
//! processor, graphics card or resolution scale.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use swrc_profiles::headroom::{Headroom, WINDOW_SECS};

/// The run may measure (a played game, or a test naming its own file).
static ALLOWED: AtomicBool = AtomicBool::new(false);
static ON: AtomicBool = AtomicBool::new(false);
/// The title's present interval at its latest frame.
static INTERVAL: AtomicU32 = AtomicU32::new(0);
static GPU_NAME: Mutex<String> = Mutex::new(String::new());
/// The interval the title itself last asked for (nvn/objects.rs), and
/// whether only frames it asked 2 or more for are play (a title whose
/// interval Homeport holds at 2: Echoes of Wisdom asks 1 in its menus).
static ASKED: AtomicU32 = AtomicU32::new(0);
static PLAY_BY_ASKED: AtomicBool = AtomicBool::new(false);
thread_local! {
    /// This host thread's guest thread (set at its first timed wait).
    static TID: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// Per game thread: when its current wait began, its longest wait in this
/// frame, and whether it waited at all in it.
#[derive(Default)]
struct Waits {
    since: Option<Instant>,
    longest: Duration,
    /// All its waits in this frame, and how many.
    total: Duration,
    count: u32,
    seen: bool,
}

static WAITS: Mutex<Option<std::collections::HashMap<u64, Waits>>> = Mutex::new(None);
/// When the current frame began (the last present).
static FRAME_START: Mutex<Option<Instant>> = Mutex::new(None);

/// A game thread begins a wait (threads.rs: sleeps and waits).
pub fn wait_begin(tid: u64) {
    TID.with(|t| t.set(tid));
    let mut w = WAITS.lock().unwrap();
    w.get_or_insert_with(Default::default).entry(tid).or_default().since = Some(Instant::now());
}

/// SWRC_HEADROOM_LOG: (thread, svc) -> (waits, microseconds); svc 0 counts
/// yields.
static SVCS: Mutex<std::collections::BTreeMap<(u64, u32), (u64, u64)>> = Mutex::new(std::collections::BTreeMap::new());

pub fn yielded(tid: u64) {
    if crate::env_flag!("SWRC_HEADROOM_LOG") {
        SVCS.lock().unwrap().entry((tid, 0)).or_default().0 += 1;
    }
}

/// The wait `wait_begin` began ends.
pub fn wait_end(tid: u64, imm: u32) {
    if crate::env_flag!("SWRC_HEADROOM_LOG") {
        let since = WAITS.lock().unwrap().as_ref().and_then(|m| m.get(&tid)).and_then(|e| e.since);
        if let Some(since) = since {
            let e = &mut *SVCS.lock().unwrap();
            let x = e.entry((tid, imm)).or_default();
            x.0 += 1;
            x.1 += since.elapsed().as_micros() as u64;
        }
    }
    let start = *FRAME_START.lock().unwrap();
    let mut w = WAITS.lock().unwrap();
    if let Some(e) = w.as_mut().and_then(|m| m.get_mut(&tid))
        && let Some(since) = e.since.take()
    {
        let from = start.map_or(since, |s| since.max(s));
        let d = Instant::now().saturating_duration_since(from);
        e.longest = e.longest.max(d);
        e.total += d;
        e.count += 1;
        e.seen = true;
    }
}

/// The GPU queue thread's time running jobs (nvn/cmd.rs), microseconds.
static GPU_JOBS_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The GPU queue thread ran a job from `start` until now. (Its CPU time
/// counts its polling while idle too.)
pub fn gpu_job(start: Instant) {
    if ON.load(Relaxed) {
        GPU_JOBS_US.fetch_add(start.elapsed().as_micros() as u64, Relaxed);
    }
}

/// A frame ended at `now`, `period` after the last: its work is the most,
/// over the game threads that waited in it, of `period` less their longest
/// wait. Starts the next frame.
fn frame_work(period: Duration, now: Instant) -> Duration {
    let start = FRAME_START.lock().unwrap().replace(now);
    let mut w = WAITS.lock().unwrap();
    let mut work = Duration::ZERO;
    let mut who = u64::MAX;
    for (tid, e) in w.get_or_insert_with(Default::default).iter_mut() {
        if let Some(since) = e.since {
            // Still waiting: up to now counts here, the rest in the next frame.
            let from = start.map_or(since, |s| since.max(s));
            let d = now.saturating_duration_since(from);
            e.longest = e.longest.max(d);
            e.total += d;
            e.seen = true;
        }
        // A thread with a few waits in a frame: all but the longest (its
        // wait for the next frame) are work, as waits for other threads or
        // the GPU. One that waits in many short pieces (a job pool's worker,
        // a polling loop): its time between waits.
        let span = period.saturating_sub(e.longest);
        let busy = period.saturating_sub(e.total);
        let t = if e.count <= 4 { span } else { busy };
        if e.seen && busy >= Duration::from_micros(1500) && t > work {
            (work, who) = (t, *tid);
        }
        e.longest = Duration::ZERO;
        e.total = Duration::ZERO;
        e.count = 0;
        e.seen = false;
    }
    *WHO.lock().unwrap().entry(who).or_default() += 1;
    work
}

/// SWRC_HEADROOM_LOG: which thread set each frame's work.
static WHO: Mutex<std::collections::BTreeMap<u64, u32>> = Mutex::new(std::collections::BTreeMap::new());

struct Frames {
    /// (work in microseconds, in play) since the sampler's last look.
    list: Vec<(u32, bool)>,
    last_end: Option<Instant>,
    /// No frame counts before this (after a load).
    calm_from: Option<Instant>,
}

static FRAMES: Mutex<Frames> = Mutex::new(Frames { list: Vec::new(), last_end: None, calm_from: None });

/// Whether this run measures.
pub fn on() -> bool {
    ON.load(Relaxed)
}

/// Whether this run may measure: windowed play, or SWRC_HEADROOM_FILE (a
/// test's own file). Headless test runs don't write the player's settings.
pub fn allow(on: bool) {
    ALLOWED.store(on || std::env::var_os("SWRC_HEADROOM_FILE").is_some(), Relaxed);
}

/// The Vulkan device's name (vk/mod.rs).
pub fn set_gpu(name: &str) {
    *GPU_NAME.lock().unwrap() = name.to_owned();
}

/// The title's present interval for the frame being presented (called on
/// the presenting thread).
pub fn interval(i: u32) {
    INTERVAL.store(i, Relaxed);
}

/// The title set its present interval to `i` (before Homeport's own
/// choice).
pub fn asked(i: u32) {
    ASKED.store(i, Relaxed);
}

/// Play is only where the title asks for 30 fps or less (its menus ask 60,
/// but Homeport presents them at 30 too).
pub fn set_play_by_asked(on: bool) {
    PLAY_BY_ASKED.store(on, Relaxed);
}

/// The presenting thread waited for its frame's turn from `from` to `to`
/// (our pacing, nvn/cmd.rs): a wait of its game thread; then the frame ends.
pub fn paced(from: Instant, to: Instant) {
    if !ON.load(Relaxed) {
        return;
    }
    let tid = TID.with(|t| t.get());
    if tid != u64::MAX {
        let start = *FRAME_START.lock().unwrap();
        let mut w = WAITS.lock().unwrap();
        let e = w.get_or_insert_with(Default::default).entry(tid).or_default();
        let from = start.map_or(from, |s| from.max(s));
        let d = to.saturating_duration_since(from);
        e.longest = e.longest.max(d);
        e.total += d;
        e.count += 1;
        e.seen = true;
    }
    let mut f = FRAMES.lock().unwrap();
    let period = f.last_end.map_or(Duration::ZERO, |last| to.saturating_duration_since(last));
    let work = frame_work(period, to);
    if f.last_end.is_some() {
        if period > Duration::from_millis(100) {
            f.calm_from = Some(to + Duration::from_secs(2));
        }
        let rate = period >= Duration::from_millis(25) && (!PLAY_BY_ASKED.load(Relaxed) || ASKED.load(Relaxed) >= 2);
        let play = rate && f.calm_from.is_none_or(|t| to >= t) && crate::input::active_within(Duration::from_secs(10));
        // (Bounded: the sampler takes them every second.)
        if f.list.len() < 4096 {
            f.list.push((work.as_micros().min(u32::MAX as u128) as u32, play));
        }
    }
    f.last_end = Some(to);
}

/// Starts measuring, if this run may and the game plays at 30 (`sixty`: its
/// 60 fps setting is on).
pub fn start(title: u64, sixty: bool) -> bool {
    if !ALLOWED.load(Relaxed) || sixty || ON.swap(true, Relaxed) {
        return false;
    }
    let path = std::env::var_os("SWRC_HEADROOM_FILE")
        .map(std::path::PathBuf::from)
        .or_else(|| swrc_profiles::headroom::path(title));
    let Some(path) = path else {
        ON.store(false, Relaxed);
        return false;
    };
    std::thread::Builder::new()
        .name("swrc-headroom".into())
        .spawn(move || sampler(path))
        .is_ok()
}

/// The processor's name and thread count.
fn cpu_name() -> String {
    let threads = std::thread::available_parallelism().map_or(0, |n| n.get());
    #[cfg(target_arch = "x86_64")]
    let name = {
        let mut b = Vec::new();
        // (Safe to call in newer Rust; older toolchains want the block.)
        #[allow(unused_unsafe)]
        unsafe {
            if std::arch::x86_64::__cpuid(0x8000_0000).eax >= 0x8000_0004 {
                for leaf in 0x8000_0002u32..=0x8000_0004 {
                    let r = std::arch::x86_64::__cpuid(leaf);
                    for v in [r.eax, r.ebx, r.ecx, r.edx] {
                        b.extend_from_slice(&v.to_le_bytes());
                    }
                }
            }
        }
        String::from_utf8_lossy(&b).trim_matches(char::from(0)).trim().to_owned()
    };
    #[cfg(not(target_arch = "x86_64"))]
    let name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| t.lines().find(|l| l.starts_with("model name")).and_then(|l| l.split(':').nth(1)).map(|s| s.trim().to_owned()))
        .unwrap_or_default();
    format!("{} ({threads} threads)", if name.is_empty() { "unknown processor" } else { &name })
}

/// amdgpu's busy percent (Linux), from the first card that has it.
fn linux_gpu_busy() -> Option<f64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let f = FILE.get_or_init(|| {
        let mut cards: Vec<_> = std::fs::read_dir("/sys/class/drm")
            .ok()?
            .flatten()
            .map(|e| e.path().join("device/gpu_busy_percent"))
            .filter(|p| p.is_file())
            .collect();
        cards.sort();
        cards.into_iter().next()
    });
    std::fs::read_to_string(f.as_ref()?).ok()?.trim().parse().ok()
}

/// Our threads whose work every frame waits for, sooner or later.
fn gates_frames(name: &str) -> bool {
    // (The GPU queue thread polls while idle: its time running jobs counts
    // instead, gpu_job.)
    name == "gpu record" || name.starts_with("swrc-present") || name.starts_with("swrc-unpack")
}

fn sampler(path: std::path::PathBuf) {
    let version = env!("CARGO_PKG_VERSION");
    // The GPU's name comes with the Vulkan device.
    let started = Instant::now();
    while GPU_NAME.lock().unwrap().is_empty() && started.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let hardware = format!("{} | {}", cpu_name(), GPU_NAME.lock().unwrap());
    let scale = || format!("{:.2}", crate::graphics::resolution_scale());
    let gpu_known = cfg!(windows) || linux_gpu_busy().is_some();
    let fresh = |scale: &str| Headroom::new(version, &hardware, scale, gpu_known);
    let mut h = Headroom::load(&path).filter(|h| h.same(version, &hardware, &scale())).unwrap_or_else(|| fresh(&scale()));
    eprintln!("[headroom] measuring at 30 fps for the 60 fps offer ({hardware}, scale {}); so far: {}", h.scale, h.summary());
    let detail = crate::env_flag!("SWRC_HEADROOM_LOG");
    let mut threads: std::collections::HashMap<u32, u64> = Default::default();
    let mut window: Vec<u32> = Vec::new();
    let mut window_secs = 0;
    let (mut last, mut saved, mut logged) = (Instant::now(), Instant::now(), Instant::now());
    let mut gpu_samples: Vec<f64> = Vec::new();
    // Frames before this sample are dropped (the first second's are partial).
    std::mem::take(&mut FRAMES.lock().unwrap().list);
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(b) = linux_gpu_busy() {
            gpu_samples.push(b);
        }
        let secs = last.elapsed().as_secs_f64();
        if secs < 1.0 {
            continue;
        }
        last = Instant::now();
        let frames = std::mem::take(&mut FRAMES.lock().unwrap().list);
        let gpu = if cfg!(windows) {
            crate::stats::latest_gpu()
        } else {
            (!gpu_samples.is_empty()).then(|| gpu_samples.iter().sum::<f64>() / gpu_samples.len() as f64)
        };
        gpu_samples.clear();
        // Our GPU threads' CPU time since the last look (100 ns units).
        let mut busiest = (0u64, String::new());
        let mut top = (0u64, String::new());
        let mut seen = std::collections::HashMap::new();
        for (id, name, t) in crate::stats::thread_times() {
            let used = t.saturating_sub(threads.get(&id).copied().unwrap_or(t));
            seen.insert(id, t);
            if gates_frames(&name) && used > busiest.0 {
                busiest = (used, name.clone());
            }
            if detail && used > top.0 && name != "swrc-headroom" {
                top = (used, name);
            }
        }
        let first = threads.is_empty();
        threads = seen;
        if frames.is_empty() || first {
            continue;
        }
        if scale() != h.scale {
            let _ = h.save(&path);
            h = Headroom::load(&path).filter(|h| h.same(version, &hardware, &scale())).unwrap_or_else(|| fresh(&scale()));
            (window, window_secs) = (Vec::new(), 0);
        }
        let n = frames.len() as f64;
        let gpu_us = gpu.map_or(0.0, |g| g / 100.0 * secs * 1e6 / n) as u32;
        let jobs_us = (GPU_JOBS_US.swap(0, Relaxed) as f64 / n) as u32;
        let thread_us = ((busiest.0 as f64 / 10.0 / n) as u32).max(jobs_us);
        let played = frames.iter().filter(|f| f.1).count();
        if detail {
            let mut w: Vec<u32> = frames.iter().map(|f| f.0).collect();
            w.sort_unstable();
            eprintln!(
                "[headroom] {} frames ({played} in play, interval {}): work p50 {:.1} max {:.1} ms; GPU {:.1} ms ({:.0}%); {} {:.1} ms; busiest thread {} {:.1} ms",
                frames.len(),
                INTERVAL.load(Relaxed),
                w[w.len() / 2] as f64 / 1000.0,
                w[w.len() - 1] as f64 / 1000.0,
                gpu_us as f64 / 1000.0,
                gpu.unwrap_or(-1.0),
                busiest.1,
                thread_us as f64 / 1000.0,
                top.1,
                top.0 as f64 / 10.0 / n / 1000.0
            );
        }
        if detail {
            let who = std::mem::take(&mut *WHO.lock().unwrap());
            let mut v: Vec<_> = who.into_iter().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1));
            let t: Vec<String> = v.iter().take(3).map(|(t, n)| if *t == u64::MAX { format!("none {n}") } else { format!("t{t:x} {n}") }).collect();
            eprintln!("[headroom] work set by: {}", t.join(", "));
            let svcs = std::mem::take(&mut *SVCS.lock().unwrap());
            if let Some((top, _)) = v.first().filter(|x| x.0 != u64::MAX) {
                let t: Vec<String> = svcs.iter().filter(|((t, _), _)| t == top).map(|((_, s), (n, us))| format!("svc {s:x} {n}x {:.1} ms", *us as f64 / 1000.0)).collect();
                eprintln!("[headroom] t{top:x} this second: {}", t.join(", "));
            }
        }
        // A second counts when most of its frames were play.
        if played * 5 >= frames.len() * 4 {
            for (work, _) in frames.iter().filter(|f| f.1) {
                let us = (*work).max(gpu_us).max(thread_us);
                h.add_frame(us);
                window.push(us);
            }
            window_secs += 1;
            if window_secs >= WINDOW_SECS {
                window.sort_unstable();
                let p95 = window[((window.len() - 1) as f64 * 0.95) as usize];
                h.add_window(p95);
                (window, window_secs) = (Vec::new(), 0);
            }
        }
        if saved.elapsed() >= Duration::from_secs(30) {
            saved = Instant::now();
            if let Err(e) = h.save(&path) {
                eprintln!("[headroom] couldn't save {}: {e}", path.display());
            }
        }
        if logged.elapsed() >= Duration::from_secs(60) {
            logged = Instant::now();
            eprintln!("[headroom] {}", h.summary());
        }
    }
}
