//! How this session runs, for the game stats of players who said yes (what
//! may be sent: `swrc_profiles::gamestats`; Homeport sends it, never the
//! game). Homeport starts the game with `SWRC_SESSION_STATS=<file>` then,
//! and only then: without it nothing here does anything.
//!
//! The figures are numbers and list entries (`Run`), written to that file
//! every ten seconds by a thread of its own; a crash writes `<file>.crash`
//! as it happens. The game's own threads only count: a frame costs one
//! uncontended lock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use swrc_profiles::gamestats::{Crash, CrashKind, Gpu, Mode, Part, Place, Run};

/// Longer without a frame than this is not a freeze: the computer slept.
const PAUSE: Duration = Duration::from_secs(30);
/// A freeze worth counting.
const FREEZE: Duration = Duration::from_millis(250);

static FILE: OnceLock<PathBuf> = OnceLock::new();
static STARTED: OnceLock<Instant> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
static FRAMES: Mutex<Frames> = Mutex::new(Frames::new());
/// 60 Hz refreshes a frame, as the game asks (0: not known).
static INTERVAL: AtomicU32 = AtomicU32::new(0);
static SHADERS: AtomicU32 = AtomicU32::new(0);

struct Card {
    instance: ash::Instance,
    physical: ash::vk::PhysicalDevice,
    gpu: Gpu,
    driver: Option<u16>,
    /// Heaps that count: the card's own, or all where it shares the memory.
    all_heaps: bool,
    /// VK_EXT_memory_budget.
    budget: bool,
}

static CARD: Mutex<Option<Card>> = Mutex::new(None);

/// Whole seconds of play by their frame rate, and the freezes.
struct Frames {
    /// When the current second began, and its frames.
    second: Option<(Instant, u32)>,
    last: Option<Instant>,
    /// Seconds spent at each rate.
    at_rate: [u32; 241],
    /// Seconds with a known normal rate, those below 90% of it, and by the
    /// game's interval (1..=4).
    judged: u32,
    below: u32,
    by_interval: [u32; 5],
    /// Seconds of freezes of a second or more: at a rate of 0, but not
    /// the lowest rate (loading screens that stop drawing, a shader that
    /// held up the frame). They are the freezes, said apart.
    frozen: u32,
    freezes: u32,
    longest: Duration,
}

impl Frames {
    const fn new() -> Frames {
        Frames { second: None, last: None, at_rate: [0; 241], judged: 0, below: 0, by_interval: [0; 5], frozen: 0, freezes: 0, longest: Duration::ZERO }
    }

    fn frame(&mut self, now: Instant, interval: u32) {
        let gap = self.last.map(|l| now.saturating_duration_since(l));
        self.last = Some(now);
        if gap.is_none_or(|g| g > PAUSE) {
            self.second = Some((now, 0));
            return;
        }
        if let Some(g) = gap.filter(|g| *g > FREEZE) {
            self.freezes += 1;
            self.longest = self.longest.max(g);
        }
        let Some((start, n)) = &mut self.second else { return };
        *n += 1;
        // A freeze of a second or more is its own seconds, at no rate; the
        // part of a second before it isn't counted.
        let (fps, took) = match gap.map(|g| g.as_secs_f64()).filter(|g| *g >= 1.0) {
            Some(frozen) => (0.0, frozen),
            None => {
                let took = now.saturating_duration_since(*start).as_secs_f64();
                (*n as f64 / took.max(0.001), took)
            }
        };
        if took < 1.0 {
            return;
        }
        let secs = took.round() as u32;
        self.at_rate[(fps.round() as usize).min(240)] += secs;
        if fps == 0.0 {
            self.frozen += secs;
        }
        if (1..=4).contains(&interval) {
            self.judged += secs;
            self.by_interval[interval as usize] += secs;
            if fps < 0.9 * 60.0 / interval as f64 {
                self.below += secs;
            }
        }
        self.second = Some((now, 0));
    }

    /// The rate that `part` of the seconds were at or below.
    fn rate(&self, part: f64) -> Option<u16> {
        Self::rate_of(&self.at_rate, part)
    }

    /// The lowest rate while the game drew: freezes of a second or more
    /// left out (counted in `freezes`). None when it only froze.
    fn lowest(&self) -> Option<u16> {
        let mut drawn = self.at_rate;
        drawn[0] = drawn[0].saturating_sub(self.frozen);
        Self::rate_of(&drawn, 0.0)
    }

    fn rate_of(at_rate: &[u32; 241], part: f64) -> Option<u16> {
        let all: u32 = at_rate.iter().sum();
        let mut left = (all as f64 * part).ceil().max(1.0) as u32;
        if all == 0 {
            return None;
        }
        for (fps, n) in at_rate.iter().enumerate() {
            if left <= *n {
                return Some(fps as u16);
            }
            left -= n;
        }
        None
    }

    fn put(&self, r: &mut Run) {
        r.fps_median = self.rate(0.5);
        r.fps_p10 = self.rate(0.1);
        r.fps_lowest = self.lowest();
        r.below_90_percent = (self.below * 100).checked_div(self.judged).map(|p| p as u16);
        let most = (1..=4).max_by_key(|i| self.by_interval[*i]).filter(|i| self.by_interval[*i] > 0);
        r.normal_fps = most.map(|i| (60 / i) as u16);
        r.freezes = self.freezes;
        r.longest_freeze_ms = self.longest.as_millis() as u32;
    }
}

/// Starts keeping figures, if Homeport asked for them.
pub fn start() {
    crate::startup::begin();
    let Some(file) = std::env::var_os("SWRC_SESSION_STATS").map(PathBuf::from) else { return };
    if FILE.set(file).is_err() {
        return;
    }
    let _ = STARTED.set(Instant::now());
    ON.store(true, Ordering::Relaxed);
    let _ = std::thread::Builder::new().name("swrc-session".into()).spawn(|| {
        // Every ten seconds, and at once when the first picture shows: a
        // session closed soon after it still says it got that far (without
        // one, Homeport reports "stopped before the first frame"). Before
        // it, every two seconds and at each stage of the start: a player who
        // closes the window then is noted with how far it got, and when.
        let (mut most, mut ticks, mut pictured, mut stage) = (0, 0u32, false, None);
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if !on() {
                return;
            }
            ticks += 1;
            let now_pictured = first().get().is_some();
            let now_stage = crate::startup::reached();
            let every = if now_pictured { 10 } else { 2 };
            if ticks % every != 0 && now_pictured == pictured && now_stage == stage {
                continue;
            }
            (pictured, stage) = (now_pictured, now_stage);
            most = most.max(gpu_memory().unwrap_or(0));
            write(most);
        }
    });
}

fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Another program of this title plays on (a collection's game), and keeps
/// its own figures in the same file.
pub fn stop() {
    ON.store(false, Ordering::Relaxed);
}

/// The game presented a frame. Without a window (tests) the first one is
/// the first picture; with one, the window says (`first_picture`).
pub fn frame(window: bool) {
    if !window {
        crate::startup::reach(swrc_profiles::gamestats::StartStage::FirstPicture);
    }
    if !on() {
        return;
    }
    // SWRC_TEST_CRASH_GAME=<frame>: a crash in the game's own code at that
    // frame, to test what game stats note (Homeport sends nothing while a
    // SWRC_ switch is set).
    static TEST_CRASH: OnceLock<Option<u32>> = OnceLock::new();
    static SHOWN: AtomicU32 = AtomicU32::new(0);
    if let Some(at) = *TEST_CRASH.get_or_init(|| std::env::var("SWRC_TEST_CRASH_GAME").ok().and_then(|v| v.parse().ok()))
        && SHOWN.fetch_add(1, Ordering::Relaxed) + 1 == at
    {
        crate::crash::crash_in_game();
    }
    if !window && let Some(t) = STARTED.get() {
        first_picture(t.elapsed());
    }
    if first().get().is_some() {
        FRAMES.lock().unwrap_or_else(|e| e.into_inner()).frame(Instant::now(), INTERVAL.load(Ordering::Relaxed));
    }
}

fn first() -> &'static OnceLock<u32> {
    static FIRST: OnceLock<u32> = OnceLock::new();
    &FIRST
}

/// The first picture that isn't black, this long after the start. Frames
/// count from here on (before it the game loads).
pub fn first_picture(after: Duration) {
    crate::startup::reach(swrc_profiles::gamestats::StartStage::FirstPicture);
    if on() {
        let _ = first().set(after.as_secs_f32().round() as u32);
    }
}

/// How many refreshes the game shows each frame for.
pub fn interval(n: u32) {
    INTERVAL.store(n, Ordering::Relaxed);
}

/// A shader was translated while the game played (or, before its first
/// picture, in its start's shader step).
pub fn shader_made() {
    crate::startup::translated();
    if on() && first().get().is_some() {
        SHADERS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The card the game draws with.
pub fn card(instance: &ash::Instance, physical: ash::vk::PhysicalDevice, budget: bool) {
    use ash::vk;
    if !on() {
        return;
    }
    let mut d = vk::PhysicalDeviceDriverProperties::default();
    let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut d);
    unsafe { instance.get_physical_device_properties2(physical, &mut p2) };
    let p = p2.properties;
    let name = unsafe { std::ffi::CStr::from_ptr(p.device_name.as_ptr()) }.to_string_lossy();
    *CARD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Card {
        instance: instance.clone(),
        physical,
        gpu: Gpu::of(p.vendor_id, &name),
        driver: driver(d.driver_id, p.driver_version),
        all_heaps: p.device_type != vk::PhysicalDeviceType::DISCRETE_GPU,
        budget,
    });
}

/// A driver's main version, as its makers number them.
fn driver(id: ash::vk::DriverId, v: u32) -> Option<u16> {
    use ash::vk::{self, DriverId as D};
    let n = match id {
        // 566.36: ten bits, then eight.
        D::NVIDIA_PROPRIETARY => v >> 22,
        D::MESA_RADV | D::MESA_NVK | D::INTEL_OPEN_SOURCE_MESA | D::MESA_LLVMPIPE => vk::api_version_major(v),
        // 2.0.317: only the last number says which.
        D::AMD_PROPRIETARY | D::AMD_OPEN_SOURCE => vk::api_version_patch(v),
        // 101.5768, in hundreds.
        D::INTEL_PROPRIETARY_WINDOWS => (v & 0x3fff) / 100 * 100,
        _ => return None,
    };
    u16::try_from(n).ok()
}

/// Graphics memory this program holds now, MB.
fn gpu_memory() -> Option<u32> {
    use ash::vk;
    let c = CARD.lock().unwrap_or_else(|e| e.into_inner());
    let c = c.as_ref().filter(|c| c.budget)?;
    let mut b = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    let mut m = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut b);
    unsafe { c.instance.get_physical_device_memory_properties2(c.physical, &mut m) };
    let heaps = m.memory_properties;
    let used: u64 = (0..heaps.memory_heap_count as usize)
        .filter(|i| c.all_heaps || heaps.memory_heaps[*i].flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
        .map(|i| b.heap_usage[i])
        .sum();
    Some((used >> 20) as u32).filter(|n| *n > 0)
}

fn write(memory_mb: u32) {
    let Some(file) = FILE.get() else { return };
    let mut r = Run {
        mode: Some(if crate::graphics::handheld() { Mode::Handheld } else { Mode::Docked }),
        scale_percent: Some((crate::graphics::resolution_scale() * 100.0).round() as u16),
        shaders_made: SHADERS.load(Ordering::Relaxed),
        gpu_memory_mb: (memory_mb > 0).then_some(memory_mb),
        first_picture_s: first().get().copied(),
        start: crate::startup::stats(),
        ..Default::default()
    };
    if let Some(c) = CARD.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        (r.gpu, r.driver) = (Some(c.gpu), c.driver);
    }
    FRAMES.lock().unwrap_or_else(|e| e.into_inner()).put(&mut r);
    if let Ok(t) = serde_json::to_vec(&r) {
        // Whole or not at all, without waiting for the disk (a figure lost
        // to a power cut is no loss).
        let tmp = file.with_extension("new");
        let _ = std::fs::write(&tmp, t).and_then(|_| std::fs::rename(&tmp, file));
    }
}

/// A crash, noted as it happens (the last one counts; Homeport only looks
/// when the game did end by one). An address in the game's code, or from
/// the start of Homeport's own program.
pub fn crash(kind: CrashKind, place: Place, address: Option<u64>) {
    crash_in(kind, place, address, None)
}

/// `crash`, naming the part of Homeport that failed (not the game's crash).
/// Before the first picture, a failure in no part named is "startup".
pub fn crash_in(kind: CrashKind, place: Place, address: Option<u64>, part: Option<Part>) {
    let Some(file) = FILE.get().filter(|_| on()) else { return };
    // In the game's code: the guest return addresses that led there.
    let trace = if place == Place::Game { crate::crash::guest_return_addresses() } else { Vec::new() };
    let part = match part {
        Some(Part::Other) | None if crate::startup::reached() != Some(swrc_profiles::gamestats::StartStage::FirstPicture) => Some(Part::Startup),
        p => p.or(Some(Part::Other)),
    };
    if let Ok(t) = serde_json::to_vec(&Crash::new(kind, place, address).with_trace(&trace).with_part(part)) {
        let _ = std::fs::write(file.with_extension("crash"), t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays `secs` seconds at `fps`, from `t` on.
    fn play(f: &mut Frames, t: &mut Instant, secs: u32, fps: u32, interval: u32) {
        for _ in 0..secs * fps {
            *t += Duration::from_nanos(1_000_000_000 / fps as u64 + 1);
            f.frame(*t, interval);
        }
    }

    #[test]
    fn frame_rates_and_freezes_are_counted() {
        let mut f = Frames::new();
        let mut t = Instant::now();
        f.frame(t, 2);
        play(&mut f, &mut t, 80, 30, 2);
        play(&mut f, &mut t, 20, 20, 2);
        let mut r = Run::default();
        f.put(&mut r);
        assert_eq!((r.normal_fps, r.fps_median, r.fps_p10, r.fps_lowest, r.below_90_percent), (Some(30), Some(30), Some(20), Some(20), Some(20)));
        assert_eq!(r.freezes, 0);
        // Two freezes; an hour asleep is none, and no slow second either.
        for ms in [600, 5000, 3_600_000] {
            t += Duration::from_millis(ms);
            f.frame(t, 2);
            play(&mut f, &mut t, 2, 30, 2);
        }
        f.put(&mut r);
        // The five seconds frozen are no rate of 0: the lowest is the
        // second with the 600 ms hitch in it (13 frames).
        assert_eq!((r.freezes, r.longest_freeze_ms, r.fps_lowest), (2, 5000, Some(13)));
        assert_eq!(f.frozen, 5);
        assert!(r.below_90_percent.unwrap() < 30);
    }

    #[test]
    fn nothing_played_has_no_rates() {
        let mut r = Run::default();
        Frames::new().put(&mut r);
        assert_eq!(r, Run::default());
    }

    #[test]
    fn driver_numbers() {
        use ash::vk::{self, DriverId as D};
        assert_eq!(driver(D::NVIDIA_PROPRIETARY, (566 << 22) | (36 << 14)), Some(566));
        assert_eq!(driver(D::MESA_RADV, vk::make_api_version(0, 25, 1, 3)), Some(25));
        assert_eq!(driver(D::AMD_PROPRIETARY, vk::make_api_version(0, 2, 0, 317)), Some(317));
        assert_eq!(driver(D::INTEL_PROPRIETARY_WINDOWS, (101 << 14) | 5768), Some(5700));
        assert_eq!(driver(D::MOLTENVK, 7), None);
    }
}
