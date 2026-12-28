//! "Building shaders…": a slim strip at the top of the game's picture while
//! shaders are translated or pipelines compiled in play (the moments that
//! can hitch or pop in), so the player sees why. F1 > Graphics > Shader
//! building turns it off.
//!
//! What it costs the game: the shader and pipeline paths only bump a few
//! atomics per shader or pipeline made (never per draw, no locks, no waits).
//! Everything else is on the window thread: `view` once per frame shown, and
//! when the strip is up, drawing a patch the size of the strip.
//!
//! Only real work counts: a translation by swrc_xlate (one read from the
//! shader cache never gets here), and a pipeline compile that took at least
//! `REAL_US` (one the driver had in its cache is quicker). Work before the
//! game's first picture (the start-up picture says it) and the warm-up of
//! earlier plays' pipelines are not counted.
//!
//! SWRC_SHADER_BAR=0: never shown; =force: always shown (measuring what it
//! costs to draw), with made-up counts; =ab:<seconds>: forced and off in
//! turns of that length in one run (said in the log), to compare the two
//! under the same load.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

/// A pipeline compile at least this long was work, not a cache hit.
const REAL_US: u64 = 2_000;
/// Work in a burst this long before the strip shows (not for one shader).
pub const SHOW_AFTER_MS: u64 = 200;
/// Jobs in flight this long are work, even before they end.
const PENDING_REAL_MS: u64 = 30;
/// After the last work: shown this long, then fading for `FADE_MS`.
pub const HOLD_MS: u64 = 600;
pub const FADE_MS: u64 = 400;

/// Jobs in flight (asked for in play, queued or running, not finished).
static PENDING: AtomicU32 = AtomicU32::new(0);
/// Of those, being worked on (not waiting in a queue).
static RUNNING: AtomicU32 = AtomicU32::new(0);
/// When RUNNING last went from 0 to 1 (`now_ms`).
static RUNNING_SINCE: AtomicU64 = AtomicU64::new(0);
/// Real work finished in play.
static DONE: AtomicU32 = AtomicU32::new(0);
/// The setting (F1 > Graphics > Shader building).
static ENABLED: AtomicBool = AtomicBool::new(true);

fn base() -> Instant {
    static T: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *T.get_or_init(Instant::now)
}

/// Milliseconds on this module's clock (from 1).
fn now_ms() -> u64 {
    base().elapsed().as_millis() as u64 + 1
}

/// SWRC_SHADER_BAR: Some(false) never, Some(true) always, None as set.
fn env() -> Option<bool> {
    static E: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *E.get_or_init(|| match crate::envs::var("SWRC_SHADER_BAR").map(|v| v.to_ascii_lowercase()) {
        Some(v) if v == "0" || v == "off" => Some(false),
        Some(v) if v == "force" || v == "always" => Some(true),
        _ => None,
    })
}

/// The setting changed (or was read from the settings file).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Relaxed);
}

/// Whether the strip may show (setting and SWRC_SHADER_BAR).
pub fn enabled() -> bool {
    env().unwrap_or_else(|| ENABLED.load(Relaxed))
}

/// Whether the game is in play (its first picture was shown).
fn in_play() -> bool {
    crate::startup::reached() == Some(swrc_profiles::gamestats::StartStage::FirstPicture)
}

/// A shader or pipeline being made: counted while it lives, and as work when
/// it ends (always, or if it took `REAL_US`). Send: it can go with a job to
/// a worker thread.
pub struct Job {
    /// When work on it began (None: still queued).
    started: Option<Instant>,
    always: bool,
}

impl Job {
    /// A job asked for in play, or None (before the first picture: not
    /// counted).
    fn ask(always: bool) -> Option<Job> {
        if !in_play() {
            return None;
        }
        PENDING.fetch_add(1, Relaxed);
        Some(Job { started: None, always })
    }

    /// Work on it begins (a worker took it from its queue): the time it
    /// takes from here says whether it was real work.
    pub fn begin(&mut self) {
        if self.started.is_none() {
            if RUNNING.fetch_add(1, Relaxed) == 0 {
                RUNNING_SINCE.store(now_ms(), Relaxed);
            }
            self.started = Some(Instant::now());
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(t) = self.started {
            if self.always || t.elapsed().as_micros() as u64 >= REAL_US {
                DONE.fetch_add(1, Relaxed);
            }
            RUNNING.fetch_sub(1, Relaxed);
        }
        PENDING.fetch_sub(1, Relaxed);
    }
}

/// A queued job taken up by its worker (`Job::begin`), if counted.
pub fn begin(job: &mut Option<Job>) {
    if let Some(j) = job {
        j.begin();
    }
}

/// A shader for swrc_xlate to translate (always work), queued.
pub fn translation_queued() -> Option<Job> {
    Job::ask(true)
}

/// A shader translated by swrc_xlate now (always work).
pub fn translation() -> Option<Job> {
    let mut j = Job::ask(true);
    begin(&mut j);
    j
}

/// A pipeline (or a part of one) for a worker to compile, queued: work if
/// its compile is slow enough not to be from the driver's cache.
pub fn pipeline_queued() -> Option<Job> {
    Job::ask(false)
}

/// A pipeline (or a part of one) compiled by the driver now.
pub fn pipeline() -> Option<Job> {
    let mut j = Job::ask(false);
    begin(&mut j);
    j
}

/// What the strip shows now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// 1 shown, falling to 0 as it fades.
    pub alpha: f32,
    /// Shaders and pipelines made in this burst.
    pub done: u32,
    /// Still being made.
    pub pending: u32,
}

/// When to show: a burst of work starts with the first sign of it, the
/// strip shows once it has gone on for SHOW_AFTER_MS, and the burst ends
/// HOLD_MS + FADE_MS after the last sign.
#[derive(Default, Debug)]
pub struct Timing {
    /// The burst: its first and last sign of work, and DONE at its start.
    first: Option<u64>,
    last: u64,
    done_from: u32,
    done_seen: u32,
    shown: bool,
    /// DONE was read once (work before that is not this burst's).
    primed: bool,
}

impl Timing {
    /// One look at the counters at `now` (ms): `pending` jobs in flight,
    /// `running` of them worked on since `running_since`, `done` work
    /// finished in all.
    pub fn look(&mut self, now: u64, pending: u32, running: u32, running_since: u64, done: u32) -> Option<View> {
        if !self.primed {
            self.primed = true;
            self.done_seen = done;
        }
        let finished = done != self.done_seen;
        let working = running > 0 && now.saturating_sub(running_since) >= PENDING_REAL_MS;
        if finished || working {
            if self.first.is_none() {
                // (The work that just finished belongs to this burst.)
                self.first = Some(now);
                self.done_from = self.done_seen;
                self.shown = false;
            }
            self.last = now;
        }
        self.done_seen = done;
        let first = self.first?;
        let quiet = now.saturating_sub(self.last);
        if pending == 0 && quiet >= HOLD_MS + FADE_MS {
            self.first = None;
            self.shown = false;
            return None;
        }
        if !self.shown && self.last.saturating_sub(first) < SHOW_AFTER_MS {
            // Not long enough yet (one small shader never gets here).
            if pending == 0 && quiet >= HOLD_MS {
                self.first = None;
            }
            return None;
        }
        self.shown = true;
        let alpha = if pending > 0 || quiet <= HOLD_MS {
            1.0
        } else {
            1.0 - (quiet - HOLD_MS) as f32 / FADE_MS as f32
        };
        Some(View {
            alpha: alpha.clamp(0.0, 1.0),
            done: done.wrapping_sub(self.done_from),
            pending,
        })
    }
}

static TIMING: Mutex<Option<Timing>> = Mutex::new(None);
/// The same for SWRC_SHOT_EVERY's screenshots (looked at once a frame by
/// the game's present, only in such test runs).
static SHOT_TIMING: Mutex<Option<Timing>> = Mutex::new(None);

/// What to show now (None: nothing). Window thread only: the shader paths
/// never take this lock.
pub fn view() -> Option<View> {
    view_with(&TIMING)
}

/// `view` for the test screenshots (SWRC_SHOT_EVERY).
pub fn shot_view() -> Option<View> {
    if !in_play() {
        return None;
    }
    view_with(&SHOT_TIMING)
}

/// SWRC_SHADER_BAR=ab:<seconds>: the turn length.
fn ab() -> Option<u64> {
    static AB: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *AB.get_or_init(|| crate::envs::var("SWRC_SHADER_BAR")?.strip_prefix("ab:")?.parse().ok().filter(|s| *s > 0))
}

fn view_with(timing: &Mutex<Option<Timing>>) -> Option<View> {
    if let Some(secs) = ab() {
        static TURN: AtomicU64 = AtomicU64::new(u64::MAX);
        let turn = now_ms() / 1000 / secs;
        if TURN.swap(turn, Relaxed) != turn {
            eprintln!("[shaderbar] A/B: {} from now", if turn % 2 == 0 { "shown" } else { "off" });
        }
        if turn % 2 == 1 {
            return None;
        }
        let t = now_ms();
        return Some(View { alpha: 1.0, done: (t / 50 % 400) as u32, pending: (t / 700 % 6) as u32 });
    }
    match env() {
        Some(false) => return None,
        Some(true) => {
            let t = now_ms();
            return Some(View { alpha: 1.0, done: (t / 50 % 400) as u32, pending: (t / 700 % 6) as u32 });
        }
        None if !ENABLED.load(Relaxed) => return None,
        None => {}
    }
    let mut t = timing.lock().unwrap_or_else(|e| e.into_inner());
    t.get_or_insert_with(Timing::default)
        .look(now_ms(), PENDING.load(Relaxed), RUNNING.load(Relaxed), RUNNING_SINCE.load(Relaxed), DONE.load(Relaxed))
}

/// The strip's size and place on a `w` x `h` picture: (x, y, width, height).
pub fn area(w: usize, h: usize, v: &View) -> (usize, usize, usize, usize) {
    let s = scale(h);
    let f = crate::swkbd::font();
    let text = label(v);
    let tw = crate::swkbd::text_width(f, TEXT * s, &text);
    let bw = ((tw + 2.0 * PAD * s).ceil() as usize).min(w);
    let bh = ((HEIGHT * s).ceil() as usize).min(h);
    ((w - bw) / 2, ((TOP * s) as usize).min(h - bh), bw, bh)
}

const TEXT: f32 = 12.5;
const HEIGHT: f32 = 21.0;
const PAD: f32 = 11.0;
const TOP: f32 = 6.0;

fn scale(h: usize) -> f32 {
    (h as f32 / 720.0).clamp(0.75, 2.2)
}

fn label(v: &View) -> String {
    if v.done == 0 { "Building shaders…".to_string() } else { format!("Building shaders…  {}", v.done) }
}

/// Draws the strip into `patch` (`pw` x `ph`, the area of a `h`-row picture
/// that `area` gave, holding that part of the picture).
pub fn draw(patch: &mut [u32], pw: usize, ph: usize, h: usize, v: &View) {
    use crate::swkbd::{Canvas, font, rect, text_at};
    let s = scale(h);
    let mut c = Canvas { buf: patch, w: pw, h: ph };
    let (fw, fh) = (pw as f32, ph as f32);
    let a = v.alpha;
    rect(&mut c, 0.0, 0.0, fw, fh, 0x101418, 0.62 * a, fh / 2.0);
    // A thin line along the bottom: how much of this burst is done (moving
    // while work is still coming in).
    let total = v.done + v.pending;
    let done = if total == 0 { 1.0 } else { v.done as f32 / total as f32 };
    let lw = (fw - fh) * done.clamp(0.08, 1.0);
    rect(&mut c, fh / 2.0, fh - 2.5 * s, lw, (1.5 * s).max(1.0), 0x00c8e6, 0.9 * a, 0.0);
    if a > 0.15 {
        let text_color = mix(0x101418, 0xffffff, a);
        text_at(&mut c, font(), PAD * s, (fh - TEXT * s) / 2.0 - 2.0 * s, TEXT * s, &label(v), text_color);
    }
}

/// `a` of the way from colour `from` to `to`.
fn mix(from: u32, to: u32, a: f32) -> u32 {
    let ch = |sh: u32| {
        let (f, t) = (((from >> sh) & 0xff) as f32, ((to >> sh) & 0xff) as f32);
        ((f + (t - f) * a.clamp(0.0, 1.0)) as u32) << sh
    };
    ch(16) | ch(8) | ch(0)
}

/// Draws the strip onto a whole `w` x `h` picture of 0x00RRGGBB pixels.
pub fn draw_on(buf: &mut [u32], w: usize, h: usize, v: &View) {
    let (x, y, pw, ph) = area(w, h, v);
    let mut patch = Vec::with_capacity(pw * ph);
    for row in y..y + ph {
        patch.extend_from_slice(&buf[row * w + x..row * w + x + pw]);
    }
    draw(&mut patch, pw, ph, h, v);
    for (i, row) in (y..y + ph).enumerate() {
        buf[row * w + x..row * w + x + pw].copy_from_slice(&patch[i * pw..(i + 1) * pw]);
    }
}

/// The strip for a picture of R, G, B, A bytes, as a patch: (x, y, width,
/// height, 0x00RRGGBB pixels).
pub fn patch_for_rgba(rgba: &[u8], w: usize, h: usize, v: &View) -> (usize, usize, usize, usize, Vec<u32>) {
    let (x, y, pw, ph) = area(w, h, v);
    let mut patch = Vec::with_capacity(pw * ph);
    for row in y..y + ph {
        let at = (row * w + x) * 4;
        patch.extend(rgba[at..at + pw * 4].chunks_exact(4).map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])));
    }
    draw(&mut patch, pw, ph, h, v);
    (x, y, pw, ph, patch)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Looks every 16 ms from `from` to `to`, with these counters.
    fn run(t: &mut Timing, from: u64, to: u64, pending: u32, since: u64, done: u32) -> Vec<Option<View>> {
        (from..to).step_by(16).map(|now| t.look(now, pending, pending, since, done)).collect()
    }

    #[test]
    fn nothing_when_idle() {
        let mut t = Timing::default();
        assert!(run(&mut t, 1000, 5000, 0, 0, 0).iter().all(Option::is_none));
    }

    #[test]
    fn one_small_shader_never_shows() {
        let mut t = Timing::default();
        // In flight 20 ms (under PENDING_REAL_MS), then done.
        assert!(run(&mut t, 1000, 1020, 1, 1000, 0).iter().all(Option::is_none));
        assert!(run(&mut t, 1020, 4000, 0, 1000, 1).iter().all(Option::is_none));
        // A single long-ish one (80 ms) does not either.
        assert!(run(&mut t, 5000, 5080, 1, 5000, 1).iter().all(Option::is_none));
        assert!(run(&mut t, 5080, 8000, 0, 5000, 2).iter().all(Option::is_none));
    }

    #[test]
    fn a_burst_shows_after_the_delay_and_fades_after_a_second() {
        let mut t = Timing::default();
        let mut done = 0;
        let mut first_shown = None;
        // 600 ms of work: a shader finished every 40 ms, one always in flight.
        for now in (1000..1600).step_by(16) {
            if now % 40 < 16 {
                done += 1;
            }
            if t.look(now, 1, 1, 1000, done).is_some() && first_shown.is_none() {
                first_shown = Some(now);
            }
        }
        let at = first_shown.expect("shown during the burst");
        assert!((1000 + SHOW_AFTER_MS..1000 + SHOW_AFTER_MS + PENDING_REAL_MS + 40).contains(&at), "{at}");
        // Work stops at 1600: held, then fading, then gone.
        let v = t.look(1600 + HOLD_MS - 20, 0, 0, 1000, done).unwrap();
        assert_eq!((v.alpha, v.pending), (1.0, 0));
        assert!(v.done >= 14, "{}", v.done);
        let v = t.look(1600 + HOLD_MS + FADE_MS / 2, 0, 0, 1000, done).unwrap();
        assert!(v.alpha > 0.3 && v.alpha < 0.7, "{}", v.alpha);
        assert!(t.look(1600 + HOLD_MS + FADE_MS + 5, 0, 0, 1000, done).is_none());
        assert!(run(&mut t, 3100, 6000, 0, 1000, done).iter().all(Option::is_none));
    }

    #[test]
    fn jobs_waiting_in_a_queue_are_not_work_yet() {
        let mut t = Timing::default();
        assert!((1000..3000).step_by(16).all(|now| t.look(now, 40, 0, 0, 0).is_none()));
    }

    #[test]
    fn a_long_compile_shows_while_it_runs() {
        let mut t = Timing::default();
        let views = run(&mut t, 2000, 2600, 1, 2000, 0);
        assert!(views[..10].iter().all(Option::is_none));
        assert!(views.last().unwrap().is_some_and(|v| v.alpha == 1.0 && v.pending == 1));
    }

    #[test]
    fn counts_start_again_with_each_burst() {
        let mut t = Timing::default();
        let mut done = 100; // earlier work, before this view existed
        t.look(500, 0, 0, 0, done);
        for now in (1000..1400).step_by(16) {
            done += 1;
            t.look(now, 1, 1, 1000, done);
        }
        let v = t.look(1400, 0, 0, 1000, done).unwrap();
        assert_eq!(v.done, 25);
        run(&mut t, 1416, 3500, 0, 1000, done);
        for now in (4000..4300).step_by(16) {
            done += 1;
            t.look(now, 1, 1, 4000, done);
        }
        assert_eq!(t.look(4300, 0, 0, 4000, done).unwrap().done, 19);
    }

    #[test]
    fn the_strip_is_slim_and_at_the_top() {
        let v = View { alpha: 1.0, done: 123, pending: 4 };
        for (w, h) in [(2560, 1440), (1920, 1080), (1280, 720), (1280, 800)] {
            let (x, y, bw, bh) = area(w, h, &v);
            assert!(bh * 100 / h <= 4, "{w}x{h}: {bh} rows");
            assert!(bw * 100 / w <= 30, "{w}x{h}: {bw} wide");
            assert!(y + bh <= h / 20, "{w}x{h}: ends at row {}", y + bh);
            assert_eq!(x, (w - bw) / 2);
            let mut buf = vec![0x336699u32; w * h];
            draw_on(&mut buf, w, h, &v);
            // Only the strip's area changed.
            let changed = buf.iter().enumerate().filter(|(_, p)| **p != 0x336699).map(|(i, _)| (i % w, i / w));
            assert!(changed.clone().count() > 0);
            assert!(changed.clone().all(|(cx, cy)| cx >= x && cx < x + bw && cy >= y && cy < y + bh));
        }
    }

    #[test]
    fn rgba_patch_matches_drawing_on_the_picture() {
        let (w, h) = (1280, 720);
        let v = View { alpha: 0.8, done: 7, pending: 2 };
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i % 97) as u8, 40, 255]).collect();
        let mut xrgb: Vec<u32> = rgba.chunks_exact(4).map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])).collect();
        let (x, y, pw, ph, patch) = patch_for_rgba(&rgba, w, h, &v);
        draw_on(&mut xrgb, w, h, &v);
        for r in 0..ph {
            assert_eq!(&patch[r * pw..(r + 1) * pw], &xrgb[(y + r) * w + x..(y + r) * w + x + pw]);
        }
    }

    #[test]
    fn jobs_before_the_first_picture_are_not_counted() {
        // (Unless another test of this process reached it.)
        if !in_play() {
            assert!(translation().is_none() && pipeline().is_none());
        }
    }
}
