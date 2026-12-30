//! Room for graphics memory where running out of it doesn't fail but stops
//! the whole machine: AMD's driver on Linux (a Steam Deck).
//!
//! There the kernel lets every program's graphics memory together take half
//! of the RAM (8 GB on a Deck). Above that it swaps some out, from whichever
//! thread asked for more, and two threads doing so can wait for each other
//! for good: a game's touching its memory (a page fault) and mangoapp's or
//! Xwayland's submitting a frame. Picture, input and every program that looks
//! at the game's process then hang until the Deck is restarted (seen twice on
//! 23 December 2026: `ttm_global_swapout` in both, kernel 7.2.7-valve2).
//!
//! So the runtime stays under it: from 70% on `Backend::make_room` lets go of
//! textures unused for long and of kept staging buffers, above 80% it asks
//! for no more textures or copies (one is then missing from the picture, and
//! a guest memory pool is imported where it is instead of moved), above 88%
//! not for the pictures drawn into or the buffers of the draws either, and at
//! 92% the game is closed with a message, a save under way finished first. Below 70% nothing is any different, and
//! other systems and drivers don't come here at all.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What the kernel allows, in bytes (0: no such limit here).
static LIMIT: AtomicU64 = AtomicU64::new(0);
/// Memory asked for since `used` was last read.
static ASKED: AtomicU64 = AtomicU64::new(0);
/// `used` as last read, and when (ms since `clock`'s start, plus 1).
static USED: AtomicU64 = AtomicU64::new(0);
static READ_AT: AtomicU64 = AtomicU64::new(0);
/// How often more was refused.
static REFUSED: AtomicU64 = AtomicU64::new(0);

const START: u64 = 70;
const GOAL: u64 = 60;
const FULL: u64 = 80;
/// ... for what nothing is drawn without.
const FULL_NEEDED: u64 = 88;
const STOP: u64 = 92;

fn share(limit: u64, percent: u64) -> u64 {
    limit / 100 * percent
}

/// Whether `size` more may be asked for (`needed`: without it the picture is
/// black, not just short of a texture).
fn fits(used: u64, size: u64, limit: u64, needed: bool) -> bool {
    limit == 0 || used.saturating_add(size) <= share(limit, if needed { FULL_NEEDED } else { FULL })
}

fn number(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Where the driver says how much of the RAM the GPU has (all programs).
fn used_file() -> Option<&'static std::path::Path> {
    static FILE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        let mut cards: Vec<_> = std::fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.path().join("device/mem_info_gtt_used")).collect();
        cards.sort();
        cards.into_iter().find(|p| p.exists())
    })
    .as_deref()
}

/// Looks for the limit; called once, with AMD's driver on Linux, before the
/// device is made. SWRC_NO_ROOM=1: off. SWRC_ROOM_TEST_MB=N (any system): as
/// if the limit were N MB, held against what the driver says the game uses.
/// SWRC_ROOM_LIMIT_MB=N (AMD on Linux): a lower limit, against the real use.
pub fn init(amd_linux: bool) {
    let test = crate::envs::var("SWRC_ROOM_TEST_MB").and_then(|v| v.parse::<u64>().ok());
    let limit = match test {
        Some(mb) => mb << 20,
        None if amd_linux && !crate::env_flag!("SWRC_NO_ROOM") => {
            // SWRC_ROOM_LIMIT_MB=N: the kernel's limit taken as N MB, what is
            // in use read as always (tests on a Deck under its 6 GB guard).
            let kernel = crate::envs::var("SWRC_ROOM_LIMIT_MB")
                .and_then(|v| v.parse::<u64>().ok())
                .map(|mb| mb << 20)
                .or_else(|| number(std::path::Path::new("/sys/module/ttm/parameters/pages_limit")).map(|pages| pages * 4096));
            let total = used_file().and_then(|f| number(&f.with_file_name("mem_info_gtt_total")));
            match (kernel, total) {
                (Some(a), Some(b)) => a.min(b),
                _ => 0,
            }
        }
        None => 0,
    };
    LIMIT.store(limit, Relaxed);
    if limit == 0 || test.is_some() {
        return;
    }
    // A game that has just ended gives its memory back over some seconds;
    // starting into that, the two together can be too much.
    let started = std::time::Instant::now();
    let mut told = false;
    while read() > limit / 2 && started.elapsed().as_secs() < 15 {
        if !std::mem::replace(&mut told, true) {
            eprintln!("[vk] {} MB of graphics memory still taken by other programs: waiting for some of it", read() >> 20);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

fn read() -> u64 {
    used_file().and_then(number).unwrap_or(0)
}

/// What is in use now, read at most once a millisecond, plus what was asked
/// for since.
fn used() -> u64 {
    static CLOCK: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    if crate::envs::var("SWRC_ROOM_TEST_MB").is_none() {
        let now = CLOCK.elapsed().as_millis() as u64 + 1;
        if READ_AT.swap(now, Relaxed) != now {
            ASKED.store(0, Relaxed);
            USED.store(read(), Relaxed);
        }
    }
    USED.load(Relaxed) + ASKED.load(Relaxed)
}

/// For SWRC_ROOM_TEST_MB: what the driver says the game uses.
pub fn test_used(bytes: u64) {
    if LIMIT.load(Relaxed) != 0 && crate::envs::var("SWRC_ROOM_TEST_MB").is_some() {
        ASKED.store(0, Relaxed);
        USED.store(bytes, Relaxed);
    }
}

/// Before `size` bytes of graphics memory are asked for: an error when they
/// would bring the machine too near the limit.
pub fn check(size: u64) -> Result<(), String> {
    ask(size, false)
}

/// The same for a picture drawn into or a draw's buffers: nearer still.
pub fn check_needed(size: u64) -> Result<(), String> {
    ask(size, true)
}

fn ask(size: u64, needed: bool) -> Result<(), String> {
    let limit = LIMIT.load(Relaxed);
    if limit == 0 {
        return Ok(());
    }
    let used = used();
    if fits(used, size, limit, needed) && !STOPPING.load(Relaxed) {
        ASKED.fetch_add(size, Relaxed);
        return Ok(());
    }
    let n = REFUSED.fetch_add(1, Relaxed);
    if n < 5 || n.is_multiple_of(1000) {
        eprintln!("[vk] {} MB more graphics memory refused: {} of {} MB in use (time {})", size.div_ceil(1 << 20), used >> 20, limit >> 20, n + 1);
    }
    Err(format!("graphics memory: {} of {} MB in use, no room for {} MB more", used >> 20, limit >> 20, size.div_ceil(1 << 20)))
}

/// Whether more was refused since the last call.
pub fn refused() -> bool {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    LIMIT.load(Relaxed) != 0 && {
        let n = REFUSED.load(Relaxed);
        SEEN.swap(n, Relaxed) != n
    }
}

/// (in use, where making room starts, where it stops), with a limit here.
pub fn levels() -> Option<(u64, u64, u64)> {
    let limit = LIMIT.load(Relaxed);
    (limit != 0).then(|| (used(), share(limit, START), share(limit, GOAL)))
}

/// The game is about to be closed: nothing more is given out.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the player reads when the game had to be closed (Homeport shows the
/// line after "error: " and explains it, errors.rs there).
pub const CLOSED: &str = "graphics memory was nearly full, so the game was closed before the whole device could freeze. \
A save being written was finished first; what was played since the last save is lost. \
To help: close other games and programs, set Resolution on the Graphics page of the in-game menu lower, \
or restart the device, then start the game again.";

/// Ends the game when, all the same, the limit is about to be reached:
/// better than a Deck that needs a restart. A save under way is finished
/// first; meanwhile the game gets no more memory.
pub fn stop_in_time() {
    let limit = LIMIT.load(Relaxed);
    // SWRC_ROOM_TEST_STOP=1 (with SWRC_ROOM_TEST_MB): as if past the
    // limit, to test the close (the refusals before it keep a game under it).
    let test = || crate::envs::var("SWRC_ROOM_TEST_MB").is_some() && crate::env_flag!("SWRC_ROOM_TEST_STOP");
    if limit == 0 || (used() <= share(limit, STOP) && !test()) || STOPPING.swap(true, Relaxed) {
        return;
    }
    eprintln!("[vk] {} of {} MB of graphics memory in use: closing the game", used() >> 20, limit >> 20);
    // Game stats (when the player said yes): why it ended.
    crate::session::crash_in(swrc_profiles::gamestats::CrashKind::GraphicsMemory, swrc_profiles::gamestats::Place::Homeport, None, Some(swrc_profiles::gamestats::Part::Graphics));
    let end = || close_after_save(std::time::Duration::from_secs(10), || crate::host::exit_process(1));
    // (Not on this thread: the game may need its picture to finish the save.)
    if std::thread::Builder::new().name("close-game".into()).spawn(end).is_err() {
        end();
    }
}

/// Waits for a save under way to be committed (at most `limit`), tells
/// why, and ends the game with `exit`.
fn close_after_save(limit: std::time::Duration, exit: impl FnOnce()) {
    crate::saveinfo::finish(limit);
    eprintln!("error: {CLOSED}");
    exit();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_under_way_is_finished_before_the_close() {
        let root = std::path::PathBuf::from("room-test-save");
        // The game starts writing its save; the commit comes 300 ms later.
        assert_eq!(crate::saveinfo::write(&root, || 1), Some(1));
        let writer = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            crate::saveinfo::committed(None);
            std::time::Instant::now()
        });
        let closed = std::sync::Mutex::new(None);
        close_after_save(std::time::Duration::from_secs(10), || *closed.lock().unwrap() = Some(std::time::Instant::now()));
        let committed = writer.join().unwrap();
        assert!(closed.lock().unwrap().unwrap() >= committed, "closed before the save was committed");
        // And nothing more is written once it closes.
        assert_eq!(crate::saveinfo::write(&root, || 2), None);
        crate::saveinfo::reset_for_tests();
    }

    #[test]
    fn the_player_is_told_why() {
        // (Homeport looks for these words: errors.rs, GRAPHICS_MEMORY.)
        assert!(CLOSED.starts_with("graphics memory was nearly full") && !CLOSED.contains('\n'));
    }

    #[test]
    fn nothing_is_refused_without_a_limit() {
        assert!(fits(u64::MAX, u64::MAX, 0, false));
        assert_eq!(check(1 << 40), Ok(()));
        assert!(levels().is_none());
        assert!(!refused());
        stop_in_time();
    }

    #[test]
    fn a_deck_keeps_a_fifth_free() {
        let gb = 1u64 << 30;
        // 8 GB: up to 6.4.
        assert!(fits(5 * gb, gb, 8 * gb, false));
        assert!(!fits(6 * gb, gb, 8 * gb, false) && fits(6 * gb, gb, 8 * gb, true));
        assert!(!fits(0, 8 * gb, 8 * gb, true));
        assert!(share(8 * gb, GOAL) < share(8 * gb, START) && share(8 * gb, START) < share(8 * gb, FULL) && share(8 * gb, FULL) < share(8 * gb, FULL_NEEDED) && share(8 * gb, FULL_NEEDED) < share(8 * gb, STOP));
    }
}
