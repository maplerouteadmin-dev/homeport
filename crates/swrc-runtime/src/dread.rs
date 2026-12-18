//! Metroid Dread: its movie player's threads do their work in the order the
//! console gives it.
//!
//! A thread of the player (main+0x222ab4) waits on every decoder's events at
//! once (nn::os::WaitAny). Decoders join and leave through a queue: the main
//! thread adds an entry and signals the thread's "queue" event
//! (main+0x222cc8), and the thread links the decoder's four events to its
//! wait, or unlinks and finalises them. When the last decoder leaves, the
//! main thread signals the thread's "pause" event right after, and the
//! thread parks until the next decoder comes.
//!
//! The thread has priority 2 on the main thread's core: on the console it
//! runs as soon as "queue" is signalled, so it always takes the removal
//! first and parks after. With each thread on a host thread of its own it may
//! find both signalled, and WaitAny returns "pause" (linked first): it
//! parked with the removal still queued and the dead decoder's events still
//! linked. The next clip's decoder was then often built at the same address,
//! over the linked entries, and the thread's list of events was broken: the
//! thread hung in it, or nn::os::SignalEvent walked into an entry without a
//! wait (a crash when a clip started). And a decoder added before the thread
//! had quite parked did not wake it.
//!
//! So: the thread empties its queue before it parks, and the main thread goes
//! on from the queue call when the thread has done its part, as on the
//! console (sites in swrc-recomp hooks.rs).
//!
//! A second thread (main+0x223b8c) feeds the decoders. For every free input
//! the first one sends it the decoder's address. The player's stop
//! (main+0x21ea60) destroys the decoders with the player locked, so messages
//! for them can be left. On the console the feeder, of priority 2 on this
//! core too, takes them the moment the player is unlocked: they find the
//! player stopped, in memory just freed and still whole. Taken later they read
//! whatever lies there by then (a crash in LockMutex). So the stop waits, the
//! player unlocked, until every message sent was dealt with.
//!
//! SWRC_DREAD_MOVIE=0 turns this off (to see the fault); SWRC_DREAD_LOG=1
//! logs each step.

use crate::hle::{GuestCall, Hle};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// In the thread's object: its state, the entries queued, and the decoders
/// it serves.
const STATE: u64 = 0x1e4;
const QUEUED: u64 = 0x370;
const DECODERS: u64 = 0x778;
const RUNNING: u32 = 2;
const STOPPED: u32 = 3;
/// In the main module: returns of the queue call, the function that empties
/// the queue, and the game's mutex lock and unlock.
const ADDED_AT: u64 = 0x2247a4;
const REMOVED_AT: u64 = 0x2248e4;
const EMPTY_QUEUE: u64 = 0x222d94;
const LOCK: u64 = 0x6691c;
const UNLOCK: u64 = 0x66920;
/// No wait was seen to take 1 ms; a thread held up by the main thread itself
/// must not stop the game.
const LONGEST: Duration = Duration::from_millis(500);

/// Where the main module is in guest memory (known from the first decoder on).
static MAIN: AtomicU64 = AtomicU64::new(0);
/// Messages sent to the feeder, taken by it, and dealt with.
static SENT: AtomicU64 = AtomicU64::new(0);
static TAKEN: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicU64 = AtomicU64::new(0);

fn off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| crate::envs::var("SWRC_DREAD_MOVIE").is_some_and(|v| v == "0"))
}

/// Waits while `busy`, LONGEST at most; whether it ended.
fn wait_while(busy: impl Fn() -> bool) -> bool {
    let t0 = Instant::now();
    crate::sched::blocking(|| {
        while busy() {
            if t0.elapsed() >= LONGEST {
                return false;
            }
            std::thread::yield_now();
        }
        true
    })
}

/// The main thread queued a decoder; x19 = the thread's object, x30 = `site`.
fn queued(c: &mut GuestCall, site: u64, what: &str) {
    c.decline();
    let thread = c.arg(19);
    MAIN.store(c.arg(30) - site, Ordering::Relaxed);
    let busy = |c: &GuestCall| c.r64(thread + QUEUED) != 0 || (c.r32(thread + DECODERS) == 0 && c.r32(thread + STATE) == RUNNING);
    let (t0, left) = (Instant::now(), c.r64(thread + QUEUED));
    if !off() {
        if !wait_while(|| busy(c)) {
            eprintln!("[dread] the movie thread did not take a decoder {what} in {LONGEST:?}");
        }
    }
    if crate::env_flag!("SWRC_DREAD_LOG") {
        eprintln!("[dread] decoder {what}: {left} queued, {} after {} us", c.r64(thread + QUEUED), t0.elapsed().as_micros());
    }
}

/// The thread leaves its loop to park (or to end); x20 = its object.
fn parking(c: &mut GuestCall) {
    c.decline();
    let thread = c.arg(20);
    let left = c.r64(thread + QUEUED);
    if left == 0 || c.r32(thread + STATE) == STOPPED {
        return;
    }
    if crate::env_flag!("SWRC_DREAD_LOG") {
        eprintln!("[dread] the movie thread parks with {left} decoders queued");
    }
    if !off() {
        c.call(MAIN.load(Ordering::Relaxed) + EMPTY_QUEUE, &[thread]);
        c.decline();
    }
}

/// The player's stop is about to unlock it (x0 = x19 = its mutex) and return.
fn stopped(c: &mut GuestCall) {
    c.decline();
    let (main, mutex) = (MAIN.load(Ordering::Relaxed), c.arg(19));
    let left = || SENT.load(Ordering::SeqCst).saturating_sub(DONE.load(Ordering::SeqCst));
    let before = left();
    if before == 0 || main == 0 || off() {
        return;
    }
    c.call(main + UNLOCK, &[mutex]);
    let t0 = Instant::now();
    if !wait_while(|| left() != 0) {
        eprintln!("[dread] {} messages to the movie feeder were not dealt with in {LONGEST:?}", left());
        // Not waited for again.
        DONE.store(SENT.load(Ordering::SeqCst), Ordering::SeqCst);
    }
    c.call(main + LOCK, &[mutex]);
    c.ret(mutex);
    c.decline();
    if crate::env_flag!("SWRC_DREAD_LOG") {
        eprintln!("[dread] player stopped: {before} messages left, dealt with after {} us", t0.elapsed().as_micros());
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest("dread:decoder_added", |c| queued(c, ADDED_AT, "added"));
    h.register_guest("dread:decoder_removed", |c| queued(c, REMOVED_AT, "removed"));
    h.register_guest("dread:movie_thread_parks", parking);
    h.register_guest("dread:feeder_sent", |c| {
        c.decline();
        SENT.fetch_add(1, Ordering::SeqCst);
    });
    h.register_guest("dread:feeder_took", |c| {
        c.decline();
        TAKEN.fetch_add(1, Ordering::SeqCst);
    });
    // The feeder's loop, after a message or none.
    h.register_guest("dread:feeder_done", |c| {
        c.decline();
        DONE.fetch_max(TAKEN.load(Ordering::SeqCst), Ordering::SeqCst);
    });
    h.register_guest("dread:player_stopped", stopped);
}
