//! SWRC_LATENCY=1 (measuring): a timestamp trail from a controller press to
//! the screen, one `[lat]` line on stderr per step, times in microseconds of
//! the machine's performance counter (QueryPerformanceCounter on Windows, as
//! Python's time.perf_counter, so a script pressing a virtual pad can be
//! lined up with it):
//!
//! - `pad <button> <t> age <us>`: the window thread took a press from gilrs
//!   (age: how long ago gilrs's own thread saw it)
//! - `in <buttons> <t>`: player 1's buttons changed in the input state
//! - `hid <buttons> <t>`: they were written into the game's hid memory
//! - `present <n> <t> last submit <us> before`: the game presented frame n
//!   (and had submitted its last commands that long before)
//! - `qpresent <n> <t>`: the GPU queue thread came to that present
//! - `acquire <n> <t>`: after presenting frame n, the game took a window
//!   texture to draw the next one into
//! - `go <n> <t>`: its pacing wait after frame n ended
//! - `gpu <n> <t>`: frame n's pixels were back from the GPU
//! - `conv <n> <t> diff <d> <m>`: frame n was made a display frame (how much
//!   it differs from the frame before, all of it and its middle: `diff`)
//! - `pick <n> <t> vb <count>` / `shown <n> <t> vb <count>`: the window took
//!   it / handed it to the swapchain (vb: refreshes so far; waits: for the
//!   frame before's copy, for a swapchain image, copying the pixels, in us)
//!
//! Off by default; nothing is computed without it.

use std::sync::Mutex;

pub fn on() -> bool {
    crate::env_flag!("SWRC_LATENCY")
}

/// Microseconds of the performance counter.
pub fn now_us() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
        static FREQ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
        let f = *FREQ.get_or_init(|| {
            let mut f = 0i64;
            unsafe { QueryPerformanceFrequency(&mut f) };
            f.max(1)
        });
        let mut c = 0i64;
        unsafe { QueryPerformanceCounter(&mut c) };
        (c as i128 * 1_000_000 / f as i128) as u64
    }
    #[cfg(not(windows))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
    }
}

/// One step of the trail.
pub fn mark(what: &str, n: u64, extra: std::fmt::Arguments) {
    if on() {
        eprintln!("[lat] {what} {n} {} {extra}", now_us());
    }
}

/// Player 1's buttons as last seen by `buttons_in` / `buttons_hid`.
static LAST_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_HID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Buttons and where the left stick is pushed (bits 60-63: left, right,
/// down, up past half way), as the trail compares them.
pub fn key(buttons: u64, (x, y): (i32, i32)) -> u64 {
    let t = crate::input::STICK_MAX / 2;
    let d = |on: bool, bit: u32| if on { 1u64 << bit } else { 0 };
    buttons | d(x < -t, 60) | d(x > t, 61) | d(y < -t, 62) | d(y > t, 63)
}

pub fn buttons_in(b: u64) {
    if on() && LAST_IN.swap(b, std::sync::atomic::Ordering::Relaxed) != b {
        mark("in", b, format_args!(""));
    }
}

pub fn buttons_hid(b: u64) {
    if on() && LAST_HID.swap(b, std::sync::atomic::Ordering::Relaxed) != b {
        mark("hid", b, format_args!(""));
    }
}

/// Presents the game made (the queue thread numbers them the same way).
static GAME_PRESENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn game_present() {
    let n = GAME_PRESENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if on() {
        let last = LAST_SUBMIT.load(std::sync::atomic::Ordering::Relaxed);
        mark("present", n, format_args!("last submit {} us before", now_us().saturating_sub(last)));
    }
}

/// When the game last submitted commands.
static LAST_SUBMIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn submitted() {
    if on() {
        LAST_SUBMIT.store(now_us(), std::sync::atomic::Ordering::Relaxed);
    }
}

/// The window's last swapchain present: microseconds waiting for the frame
/// before's copy (fence), for a swapchain image, and copying the pixels.
pub static PRESENT_WAITS: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 0));

/// The game acquired a window texture (to draw its next frame into).
pub fn acquired() {
    mark("acquire", GAME_PRESENTS.load(std::sync::atomic::Ordering::Relaxed), format_args!(""));
}

/// The game's pacing wait ended.
pub fn paced() {
    mark("go", GAME_PRESENTS.load(std::sync::atomic::Ordering::Relaxed), format_args!(""));
}

/// Display frames by address and number (the window looks its frame up).
static TAGS: Mutex<[(usize, u64); 8]> = Mutex::new([(0, 0); 8]);

pub fn tag(ptr: usize, n: u64) {
    if !on() {
        return;
    }
    let mut t = TAGS.lock().unwrap();
    t.rotate_right(1);
    t[0] = (ptr, n);
}

pub fn frame_of(ptr: usize) -> u64 {
    if !on() {
        return 0;
    }
    TAGS.lock().unwrap().iter().find(|(p, _)| *p == ptr).map(|(_, n)| *n).unwrap_or(0)
}

/// The small grey pictures of the frame before (whole, middle).
static THUMB: Mutex<[Vec<u8>; 2]> = Mutex::new([Vec::new(), Vec::new()]);

/// How much an RGBA frame differs from the one before: the mean absolute
/// difference of a 64x36 grey picture of all of it, and of a 64x64 one of
/// its middle (a fifth of its width, a third of its height: where a game's
/// character usually stands), in hundredths (0-25500).
pub fn diff(rgba: &[u8], w: usize, h: usize) -> (u32, u32) {
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return (0, 0);
    }
    let grey = |x0: usize, y0: usize, rw: usize, rh: usize, tw: usize, th: usize| {
        let mut v = Vec::with_capacity(tw * th);
        for ty in 0..th {
            let y = y0 + (ty * 2 + 1) * rh / (th * 2);
            for tx in 0..tw {
                let x = x0 + (tx * 2 + 1) * rw / (tw * 2);
                let p = &rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
                v.push(((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8);
            }
        }
        v
    };
    let now = [grey(0, 0, w, h, 64, 36), grey(w * 2 / 5, h / 3, w / 5, h / 3, 64, 64)];
    let mut prev = THUMB.lock().unwrap();
    let d = |a: &Vec<u8>, b: &Vec<u8>| {
        if a.len() == b.len() && !a.is_empty() { a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as u32).sum::<u32>() * 100 / a.len() as u32 } else { 0 }
    };
    let out = (d(&prev[0], &now[0]), d(&prev[1], &now[1]));
    *prev = now;
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn diff_of_equal_and_inverted_frames() {
        let (w, h) = (128, 72);
        let black = vec![0u8; w * h * 4];
        let white = vec![255u8; w * h * 4];
        super::diff(&black, w, h);
        assert_eq!(super::diff(&black, w, h), (0, 0));
        let (all, middle) = super::diff(&white, w, h);
        assert!(all >= 25400 && middle >= 25400);
    }
}
