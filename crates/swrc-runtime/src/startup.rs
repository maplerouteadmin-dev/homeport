//! How far a game's start has got, from pressing Play to its first
//! picture: for the window's start-up picture (`line`: what it says under
//! the game's name), the log ("[start] ..." lines) and the game stats
//! (`swrc_profiles::gamestats::Start`: where players who closed the window
//! before the first picture gave up).
//!
//! Stages only go forward. The shader step is the graphics work a first
//! play does before the game can draw: reading the translated shaders,
//! translating the ones that aren't, and having the driver build the
//! pipelines. Its counts come from where that work is done.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use swrc_profiles::gamestats::StartStage;

/// The stages, in order (0: not started).
const STAGES: [StartStage; 6] = [
    StartStage::Loading,
    StartStage::Window,
    StartStage::Graphics,
    StartStage::GraphicsReady,
    StartStage::ShaderStep,
    StartStage::FirstPicture,
];

static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
/// The furthest stage: its index in STAGES plus one.
static REACHED: AtomicU8 = AtomicU8::new(0);
/// When each stage was reached, ms after the start (plus one; 0: not yet).
static AT_MS: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];

/// Counts of the shader step's work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Work {
    /// Translations read from the game's shader cache, of how many.
    pub read: u32,
    pub to_read: u32,
    /// Pipelines of earlier plays (and Prepare's list) built, of how many.
    pub warmed: u32,
    pub to_warm: u32,
    /// Shaders translated and pipelines built for the game's draws.
    pub translated: u32,
    pub built: u32,
}

impl Work {
    fn sum(&self) -> u64 {
        self.read as u64 + self.warmed as u64 + self.translated as u64 + self.built as u64
    }
}

struct Progress {
    work: Work,
    /// Bytes this program has read from files, and when that last grew.
    disk: Option<(u64, Instant)>,
    /// When the work last moved, and the first moment of it (with how much
    /// of the warm-up was done then: the rate is measured from there).
    moved: Option<Instant>,
    warm_from: Option<(Instant, u32)>,
    /// The reading and the warm-up as one bar (each filled it to its end
    /// in turn before 0.4.18), from when it began; the total it was last
    /// worked out of, and the time left it says (seconds).
    bar: Option<(swrc_profiles::onebar::OneBar, Instant)>,
    of: (u64, u64),
    left: Option<f64>,
}

static PROGRESS: Mutex<Progress> = Mutex::new(Progress {
    disk: None,
    work: Work { read: 0, to_read: 0, warmed: 0, to_warm: 0, translated: 0, built: 0 },
    moved: None,
    warm_from: None,
    bar: None,
    of: (0, 0),
    left: None,
});

/// About how many translations are read in the time a pipeline of the
/// warm-up is built (each one's share of the bar).
const WARM_WEIGHT: u64 = 8;

/// The one bar up to date with the counts: the reading, then the warm-up
/// (once it has begun, what is left of the reading counts as done). Until
/// the warm-up's list is known it is taken to be as long as the reading.
/// A total that changes (the single files after the pack, the warm-up's
/// list once it starts) shares out what is left of the bar again from
/// where it stands: it never goes back, and the pack read all at once
/// doesn't take it to its end.
fn advance(p: &mut Progress, now: Instant) {
    use swrc_profiles::onebar::OneBar;
    let w = p.work;
    if w.to_read == 0 && w.to_warm == 0 {
        return;
    }
    let read = if w.to_read > 0 { w.read.min(w.to_read) as f64 / w.to_read as f64 } else { 1.0 };
    let warm = if w.to_warm > 0 { w.warmed.min(w.to_warm) as f64 / w.to_warm as f64 } else { 0.0 };
    let wr = w.to_read as u64;
    let ww = if w.to_warm > 0 { WARM_WEIGHT * w.to_warm as u64 } else { wr.max(1) };
    let plan = [("read".to_string(), wr as f64), ("warm".to_string(), ww as f64)];
    let (bar, since) = p.bar.get_or_insert_with(|| (OneBar::new(&[("read", wr as f64), ("warm", ww as f64)]), now));
    if p.of != (wr, ww) {
        bar.plan(&plan);
        bar.rebase(if bar.at() == Some("warm") { warm } else { read });
        p.of = (wr, ww);
    }
    // (The reading first, also when the warm-up's list was known by the
    // first look: what was read counts, from 0.)
    bar.part("read", read);
    if w.to_warm > 0 {
        bar.part("warm", warm);
    }
    p.left = bar.left(now.saturating_duration_since(*since).as_secs_f64());
}

fn t0() -> Instant {
    *T0.get_or_init(Instant::now)
}

/// The start: Play was pressed (the program runs).
pub fn begin() {
    t0();
    reach(StartStage::Loading);
}

fn index(s: StartStage) -> usize {
    STAGES.iter().position(|x| *x == s).unwrap_or(0)
}

/// A stage was reached (an earlier one again changes nothing).
pub fn reach(s: StartStage) {
    // Only in a game's run (not Prepare's prebuild, say).
    if T0.get().is_none() {
        return;
    }
    let i = index(s);
    let before = REACHED.fetch_max(i as u8 + 1, Ordering::Relaxed);
    if before as usize >= i + 1 {
        return;
    }
    let ms = t0().elapsed().as_millis().min(u32::MAX as u128 - 1) as u32;
    // The stages skipped over were passed at the same time.
    for a in &AT_MS[before as usize..=i] {
        let _ = a.compare_exchange(0, ms + 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    if s != StartStage::Loading {
        eprintln!("[start] {}: {ms} ms", s.text());
    }
}

/// The furthest stage reached (None before `begin`).
pub fn reached() -> Option<StartStage> {
    (REACHED.load(Ordering::Relaxed) as usize).checked_sub(1).map(|i| STAGES[i])
}

/// When `s` was reached, after the start.
pub fn at(s: StartStage) -> Option<Duration> {
    let ms = AT_MS[index(s)].load(Ordering::Relaxed);
    (ms > 0).then(|| Duration::from_millis(ms as u64 - 1))
}

/// Time since the start.
pub fn elapsed() -> Duration {
    t0().elapsed()
}

fn pictured() -> bool {
    reached() == Some(StartStage::FirstPicture)
}

/// The shader step's work moved (`f` changes the counts). Only before the
/// first picture: what comes after is the game's play.
fn note(f: impl FnOnce(&mut Work)) {
    if pictured() || T0.get().is_none() {
        return;
    }
    let mut p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    let before = p.work;
    f(&mut p.work);
    if p.work.sum() > before.sum() {
        let now = Instant::now();
        p.moved = Some(now);
        if p.work.warmed > before.warmed && p.warm_from.is_none() {
            p.warm_from = Some((now, before.warmed));
        }
        drop(p);
        // Graphics work before the first picture is the shader step (once
        // the graphics are set up: preloading starts with them).
        if reached().is_some_and(|r| index(r) >= index(StartStage::GraphicsReady)) {
            reach(StartStage::ShaderStep);
        }
    }
}

/// Translations to read from the cache (the pack's and single files).
pub fn to_read(n: u32) {
    if !pictured() {
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).work.to_read = n;
    }
}

/// `n` more translations read.
pub fn read(n: u32) {
    note(|w| w.read = w.read.saturating_add(n));
}

/// The warm-up has `n` pipelines to build.
pub fn to_warm(n: u32) {
    if !pictured() {
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).work.to_warm = n;
    }
}

/// One of the warm-up's pipelines is done (built, or found in the
/// driver's cache).
pub fn warmed() {
    note(|w| w.warmed = w.warmed.saturating_add(1));
}

/// A shader was translated for a draw.
pub fn translated() {
    note(|w| w.translated = w.translated.saturating_add(1));
}

/// The driver built a pipeline.
pub fn built() {
    note(|w| w.built = w.built.saturating_add(1));
}

/// When the shader step's work last moved.
pub fn last_moved() -> Option<Instant> {
    PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).moved
}

/// When the start last did something that can be seen from here: the
/// shader step's work moved, or the game read more of its files.
pub fn last_active() -> Option<Instant> {
    let p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    p.moved.max(p.disk.map(|(_, t)| t))
}

pub fn work() -> Work {
    PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).work
}

/// Seconds spent in the shader step (to the first picture, or to now).
pub fn shader_step_secs() -> Option<u32> {
    let from = at(StartStage::ShaderStep)?;
    let to = at(StartStage::FirstPicture).unwrap_or_else(elapsed);
    Some(to.saturating_sub(from).as_secs_f32().round() as u32)
}

/// 1234 as "1,234".
fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// How long `left` more take at the rate of `done` in `took`: "about 2
/// min", "about 40 s", "less than a minute"... None while too little is
/// known to say.
#[cfg(test)]
fn time_left(done: u32, took: Duration, left: u32) -> Option<String> {
    if done < 20 || took < Duration::from_secs(3) {
        return None;
    }
    Some(secs_in_words(took.as_secs_f64() / done as f64 * left as f64))
}

/// Seconds left in words: "about 2 min", "about 40 s", "a few seconds".
fn secs_in_words(secs: f64) -> String {
    match secs {
        s if s < 10.0 => "a few seconds".to_string(),
        s if s < 50.0 => format!("about {} s", ((s / 10.0).round() as u32 * 10).max(10)),
        s if s < 90.0 => "about a minute".to_string(),
        s => format!("about {} min", (s / 60.0).round() as u32),
    }
}

/// Bytes this program has read from files so far (served from the system's
/// cache or not).
pub fn read_bytes() -> Option<u64> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
        let mut c: IO_COUNTERS = std::mem::zeroed();
        return (GetProcessIoCounters(GetCurrentProcess(), &mut c) != 0).then_some(c.ReadTransferCount);
    }
    #[cfg(target_os = "linux")]
    {
        let io = std::fs::read_to_string("/proc/self/io").ok()?;
        return io.lines().find_map(|l| l.strip_prefix("rchar:")).and_then(|v| v.trim().parse().ok());
    }
    #[allow(unreachable_code)]
    None
}

/// 25 as "25 s", 80 as "1 min 20 s".
fn seconds(s: u32) -> String {
    if s < 60 { format!("{s} s") } else { format!("{} min {:02} s", s / 60, s % 60) }
}

/// 1234567890 bytes as "1.1 GB", 350000000 as "330 MB".
fn size(b: u64) -> String {
    let mb = b >> 20;
    if mb >= 1024 { format!("{:.1} GB", mb as f64 / 1024.0) } else { format!("{mb} MB") }
}

/// What the start-up picture shows now: the line under the game's name,
/// how much of a step of known size is done, and whether to say that only
/// a first play takes this long.
/// `since`: when the start-up picture came up (the game's start; after
/// Choose a save, the moment it was chosen).
pub fn screen(since: Instant) -> (String, Option<f32>, bool) {
    let mut p = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if let Some(b) = read_bytes()
        && p.disk.is_none_or(|(had, _)| b > had)
    {
        p.disk = Some((b, now));
    }
    let r = reached();
    let long = shader_step_secs().is_some_and(|s| s >= 10);
    // A start that takes a while counts its seconds where nothing else
    // counts: a number that moves, so the window never looks stuck.
    let waited = Some(now.saturating_duration_since(since).as_secs() as u32).filter(|s| *s >= 15);
    advance(&mut p, now);
    let line = line_at(r, &p, now, long, waited);
    let busy = p.moved.is_some_and(|m| now.saturating_duration_since(m) < Duration::from_secs(4));
    let w = p.work;
    let shown = p.bar.as_ref().map(|(b, _)| b.fraction() as f32);
    drop(p);
    let stepping = r == Some(StartStage::ShaderStep) && busy;
    // One bar for the reading and the warm-up, while either goes on.
    let counting = (w.to_warm > 0 && w.warmed < w.to_warm) || (w.to_read > 0 && w.read < w.to_read);
    let fraction = shown.filter(|_| stepping && counting);
    (line, fraction, stepping && shader_step_secs().is_some_and(|s| s >= 5))
}

/// `long`: the shader step has taken a while (10 s or more): then it is a
/// first play's (later plays find the driver's cache and take a moment).
/// `waited`: the seconds since the start, once they are worth showing.
fn line_at(reached: Option<StartStage>, p: &Progress, now: Instant, long: bool, waited: Option<u32>) -> String {
    let w = &p.work;
    // Before the graphics' work, a start that takes a while is reading the
    // game's files (from a slow drive, or with nothing in memory yet).
    let reading = p.disk.filter(|(b, t)| *b >= 64 << 20 && now.saturating_duration_since(*t) < Duration::from_secs(4) && now.saturating_duration_since(t0()) >= Duration::from_secs(5));
    let loading = |or: &str| match (reading, waited) {
        (Some((b, _)), _) => format!("Loading the game: {} read…", size(b)),
        (None, Some(s)) => format!("{or}: {}…", seconds(s)),
        (None, None) => format!("{or}…"),
    };
    let what = if long { "Getting the game ready for its first play" } else { "Getting the graphics ready" };
    // Work that moved in the last few seconds is what the game waits for.
    let busy = p.moved.is_some_and(|m| now.saturating_duration_since(m) < Duration::from_secs(4));
    // The one bar's percent (reading and warm-up together), and the time
    // left of all of it.
    let percent = p.bar.as_ref().map_or(0, |(b, _)| b.percent());
    match reached {
        Some(StartStage::ShaderStep) if busy => {
            if w.to_warm > 0 && w.warmed < w.to_warm {
                return match p.left.filter(|_| p.warm_from.is_some()) {
                    Some(s) => format!("{what}: {percent}% ({})…", secs_in_words(s)),
                    None => format!("{what}: {percent}%…"),
                };
            }
            if w.to_read > 0 && w.read < w.to_read {
                return format!("Reading the game's graphics: {percent}%…");
            }
            let n = w.translated + w.built;
            if n > 0 {
                return format!("{what}: {}…", thousands(n));
            }
            format!("{what}…")
        }
        Some(StartStage::Graphics) => match waited {
            Some(s) => format!("Setting up the graphics: {}…", seconds(s)),
            None => "Setting up the graphics…".to_string(),
        },
        _ => loading("Starting"),
    }
}

/// What game stats note of the start: the furthest stage, and how long it
/// took to the first picture (or, without one, until now: the end).
pub fn stats() -> Option<swrc_profiles::gamestats::Start> {
    let stage = reached()?;
    let to = at(StartStage::FirstPicture).unwrap_or_else(elapsed);
    Some(swrc_profiles::gamestats::Start { stage, s: to.as_secs_f32().round() as u32, shader_step_s: shader_step_secs() })
}

/// A line for the log while there's no picture: the stage and the counts.
pub fn log_line() -> String {
    let w = work();
    format!(
        "stage {}; shader step: {} of {} read, {} of {} warmed, {} translated, {} built",
        reached().map_or("none", |s| s.text()),
        w.read,
        w.to_read,
        w.warmed,
        w.to_warm,
        w.translated,
        w.built
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(work: Work, moved_ago: Option<u64>, warm_from: Option<(u64, u32)>, now: Instant) -> Progress {
        let mut p = Progress {
            work,
            disk: None,
            moved: moved_ago.map(|s| now - Duration::from_secs(s)),
            warm_from: warm_from.map(|(s, n)| (now - Duration::from_secs(s), n)),
            bar: None,
            of: (0, 0),
            left: None,
        };
        // The bar began when the warm-up did.
        advance(&mut p, warm_from.map_or(now, |(s, _)| now - Duration::from_secs(s)));
        advance(&mut p, now);
        p
    }

    #[test]
    fn the_line_says_what_the_start_waits_for() {
        let now = Instant::now() + Duration::from_secs(600);
        let none = progress(Work::default(), None, None, now);
        assert_eq!(line_at(Some(StartStage::Loading), &none, now, false, None), "Starting…");
        assert_eq!(line_at(Some(StartStage::Window), &none, now, false, None), "Starting…");
        assert_eq!(line_at(Some(StartStage::Graphics), &none, now, false, None), "Setting up the graphics…");
        // The warm-up: 1,234 of 5,000 done (24%) in 60 s: about 3 min more.
        let w = Work { warmed: 1234, to_warm: 5000, ..Work::default() };
        let p = progress(w, Some(1), Some((60, 234)), now);
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, true, None), "Getting the game ready for its first play: 24% (about 3 min)…");
        // Just begun: no time yet.
        let p = progress(w, Some(1), Some((1, 1230)), now);
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, false, None), "Getting the graphics ready: 24%…");
        // Nothing moved for a while: the game waits for something else.
        let p = progress(w, Some(10), Some((60, 234)), now);
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, false, None), "Starting…");
        // A long start with nothing to count: its seconds.
        assert_eq!(line_at(Some(StartStage::Window), &none, now, false, Some(25)), "Starting: 25 s…");
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, true, Some(80)), "Starting: 1 min 20 s…");
        assert_eq!(line_at(Some(StartStage::Graphics), &none, now, false, Some(15)), "Setting up the graphics: 15 s…");
        // Translating for draws, without a total.
        let w = Work { translated: 40, built: 2, ..Work::default() };
        let p = progress(w, Some(0), None, now);
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, true, None), "Getting the game ready for its first play: 42…");
        let w = Work { read: 1191, to_read: 5956, ..Work::default() };
        let p = progress(w, Some(0), None, now);
        assert_eq!(line_at(Some(StartStage::ShaderStep), &p, now, false, None), "Reading the game's graphics: 9%…", "a fifth of the reading, before a warm-up as long");
    }

    /// Reading then the warm-up, their totals known one after the other:
    /// one bar that only goes up and never shows its end while either goes
    /// on (each count went to its end in turn before 0.4.18).
    #[test]
    fn reading_and_warm_up_are_one_bar() {
        let t = Instant::now();
        let mut p = progress(Work::default(), Some(0), None, t);
        let mut last = 0.0;
        let mut step = |p: &mut Progress, f: &dyn Fn(&mut Work)| -> f64 {
            f(&mut p.work);
            advance(p, t);
            let (b, _) = p.bar.as_ref().unwrap();
            assert!(b.fraction() >= last, "{} < {last} at {:?}", b.fraction(), p.work);
            assert!(b.percent() < 100);
            last = b.fraction();
            last
        };
        // The pack: all read at once, then the single files.
        step(&mut p, &|w| w.to_read = 3000);
        step(&mut p, &|w| w.read = 3000);
        step(&mut p, &|w| w.to_read = 3600);
        let mut read = 0.0;
        for _ in 0..600 {
            read = step(&mut p, &|w| w.read += 1);
        }
        assert!(read > 0.5 && read < 0.6, "all read: {read}");
        // Then the warm-up's list: on from there to the end.
        step(&mut p, &|w| w.to_warm = 2000);
        for i in 0..2000 {
            let at = step(&mut p, &|w| w.warmed += 1);
            if i == 999 {
                assert!(at > read && at < 0.99, "{at}");
            }
        }
        assert_eq!(p.bar.as_ref().unwrap().0.percent(), 99);
        // Both totals known at the first look, the pack read: its share of
        // the bar counts (Mario Tennis Aces: 16,286 read, 12,960 to warm).
        let w = Work { read: 16286, to_read: 16286, warmed: 11, to_warm: 12960, ..Work::default() };
        let p = progress(w, Some(0), None, t);
        assert_eq!(p.bar.as_ref().unwrap().0.percent(), 13);
    }

    #[test]
    fn time_left_in_words() {
        let s = Duration::from_secs;
        assert_eq!(time_left(10, s(10), 100), None, "too few done");
        assert_eq!(time_left(100, s(2), 100), None, "too short a time");
        assert_eq!(time_left(100, s(10), 50), Some("a few seconds".into()));
        assert_eq!(time_left(100, s(10), 300), Some("about 30 s".into()));
        assert_eq!(time_left(100, s(10), 700), Some("about a minute".into()));
        assert_eq!(time_left(100, s(10), 1200), Some("about 2 min".into()));
    }

    #[test]
    fn a_long_start_says_how_much_it_has_read() {
        begin();
        let now = Instant::now() + Duration::from_secs(30);
        let mut p = progress(Work::default(), None, None, now);
        p.disk = Some((1_234_567_890, now - Duration::from_secs(1)));
        assert_eq!(line_at(Some(StartStage::Window), &p, now, false, None), "Loading the game: 1.1 GB read…");
        p.disk = Some((350 << 20, now - Duration::from_secs(1)));
        assert_eq!(line_at(Some(StartStage::GraphicsReady), &p, now, false, None), "Loading the game: 350 MB read…");
        // Not reading any more: the game works on something else.
        p.disk = Some((350 << 20, now - Duration::from_secs(9)));
        assert_eq!(line_at(Some(StartStage::Window), &p, now, false, None), "Starting…");
        assert!(read_bytes().is_some());
    }

    #[test]
    fn numbers_with_commas() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1234), "1,234");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn stages_only_go_forward_and_skipped_ones_are_passed() {
        begin();
        reach(StartStage::GraphicsReady);
        reach(StartStage::Window);
        assert_eq!(reached(), Some(StartStage::GraphicsReady));
        assert!(at(StartStage::Window).is_some() && at(StartStage::Graphics).is_some());
        assert!(at(StartStage::ShaderStep).is_none());
        translated();
        assert_eq!(reached(), Some(StartStage::ShaderStep));
        assert!(shader_step_secs().is_some());
        reach(StartStage::FirstPicture);
        let before = work();
        translated();
        assert_eq!(work(), before, "nothing counts after the first picture");
        let s = stats().unwrap();
        assert_eq!(s.stage, StartStage::FirstPicture);
    }
}
