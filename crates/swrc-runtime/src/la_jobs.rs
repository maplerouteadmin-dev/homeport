//! The Legend of Zelda: Link's Awakening: its frame jobs on host threads.
//!
//! Worked out by LAS Recomp (github.com/peiikai/LASRecomp, runtime/hle/
//! delegate_null.c, issue #19; MIT License, Copyright (c) 2026 Peiikai) and
//! ported here. The recompiler hooks the sites (swrc-recomp hooks.rs, for
//! the 1.0.0 and the 1.0.1/1.1.0 main programs).
//!
//! A frame job J lives at X+0xc8 inside its owner X. The job worker
//! (0x93c62b0 in 1.1.0 here) runs J (slot +0x10: sets X's done flag at
//! X+0x1d8, wakes the main thread, unlocks X) and only then calls J's finish
//! (slot +0x38 -> slot +0x00: the base vtable back, the delegate at J+0x10
//! cleared). On the Switch that is a few instructions; a host thread
//! preempted in between lets the main thread end its frame and rebuild J
//! for the next one (the kick-off, four inlined copies), and the late finish
//! wipes the new J: its delegate is null, and the forwarder that reads it
//! (0x90d0f20 here: x0 = [this+0x10]; jump [[x0] + 0xa0]) crashed - the
//! long-session crash. Two hooks:
//! - the kick-off waits (up to 1 s) for the previous run's finish before it
//!   rebuilds J, the order the game relies on;
//! - the two forwarders, given a null delegate: a live frame job waits (up
//!   to 1 s) for its delegate and for X's lock to be let go, then forwards;
//!   anything else is skipped (returns 0, as slot +0x38 does for a missing
//!   delegate). Skipping alone would drop a live job's release and hang the
//!   main thread on X's done flag (LAS Recomp found that the hard way).
//!
//! A third hook fixes a startup hang seen on Windows with few cores: a
//! loader thread posts a task to the main thread and waits on a condition
//! variable once, with no predicate, and the task notifies without taking
//! the object's mutex; a loader preempted between its post and its wait
//! missed the notify. Before the notify, the hook takes and lets go of the
//! mutex the loader holds until its wait has begun.
//!
//! SWRC_LA_JOBS=0 turns the hooks off (to see the crash come back).

use crate::hle::{GuestCall, Hle};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn r64(c: &GuestCall, a: u64) -> u64 {
    if a == 0 || !crate::memory::mapped_now(a, 8) {
        return 0;
    }
    unsafe { std::ptr::read_volatile(c.m.add(a as usize) as *const u64) }
}

fn r32(c: &GuestCall, a: u64) -> u32 {
    if a == 0 || !crate::memory::mapped_now(a, 4) {
        return 0;
    }
    unsafe { std::ptr::read_volatile(c.m.add(a as usize) as *const u32) }
}

fn r8(c: &GuestCall, a: u64) -> u8 {
    if a == 0 || !crate::memory::mapped_now(a, 1) {
        return 0;
    }
    unsafe { std::ptr::read_volatile(c.m.add(a as usize)) }
}

fn off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| crate::envs::var("SWRC_LA_JOBS").is_some_and(|v| v == "0"))
}

/// The frame job's live vtable (from swrc_hle.json, `data:la:frame_job_vtable`).
fn live_vtable(c: &GuestCall) -> u64 {
    static VT: OnceLock<u64> = OnceLock::new();
    *VT.get_or_init(|| {
        let mut at = 0;
        c.env.with_kernel(&mut |k| at = k.hle.hle_address("data:la:frame_job_vtable").unwrap_or(0));
        at
    })
}

fn log_some(counter: &std::sync::atomic::AtomicU32, msg: impl FnOnce() -> String) {
    if counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
        eprintln!("{}", msg());
    }
}

/// A forwarder of a recycled job object: x0 = the job; its delegate at +0x10.
fn forwarder(c: &mut GuestCall, slot: u32) {
    let obj = c.arg(0);
    if off() || (obj != 0 && r64(c, obj + 0x10) != 0) {
        return c.decline(); // the usual case: forward as the original does
    }
    if obj == 0 {
        return c.ret(0);
    }
    let vt = r64(c, obj);
    let owner = r64(c, obj + 0x28);
    let in_owner = owner != 0 && owner + 0xc8 == obj;
    let live = live_vtable(c);
    let t0 = Instant::now();
    let mut forwarded = false;
    if live != 0 && vt == live && in_owner {
        while t0.elapsed() < Duration::from_secs(1) {
            if r64(c, obj + 0x10) != 0 && r32(c, owner + 0x1f8) == 0 {
                forwarded = true;
                break;
            }
            if r64(c, obj) != live {
                break; // torn down meanwhile: it ran
            }
            std::thread::sleep(Duration::from_micros(50));
        }
    }
    static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    log_some(&LOGGED, || {
        format!(
            "[la-jobs] job {obj:#x} slot +{slot:#x}: no delegate (vtable {vt:#x}, owner {owner:#x}) - {} after {} us",
            if forwarded { "forwarded" } else { "skipped" },
            t0.elapsed().as_micros()
        )
    });
    if forwarded {
        c.decline();
    } else {
        c.ret(0);
    }
}

/// The kick-off of owner X's frame job J = X+0xc8, before it takes X's lock.
fn kickoff(c: &mut GuestCall, owner: u64) {
    c.decline(); // the kick-off itself always runs
    if off() || owner == 0 || r8(c, owner + 0x1d8) & 1 == 0 {
        return; // the usual case: no run of J is still finishing
    }
    let job = owner + 0xc8;
    let live = live_vtable(c);
    if live == 0 || r64(c, job) != live || r64(c, job + 0x28) != owner {
        return;
    }
    // The finish is two stores: the base vtable, then [J+0x10] = 0. Wait for
    // both (a worker preempted between them would clear the new delegate).
    let t0 = Instant::now();
    let finished = loop {
        if r64(c, job) != live && r64(c, job + 0x10) == 0 {
            break true;
        }
        if t0.elapsed() >= Duration::from_secs(1) {
            break false;
        }
        std::thread::sleep(Duration::from_micros(20));
    };
    static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    log_some(&LOGGED, || {
        format!(
            "[la-jobs] frame job {job:#x}: rebuild waited {} us for its last run's finish{}",
            t0.elapsed().as_micros(),
            if finished { "" } else { " - gave up" }
        )
    });
}

/// Just before a task's notify_one for object O (x21): O's mutex at O+0x18,
/// its lock word at O+0x30 (0: the caller already waits).
fn owner_call_notify(c: &mut GuestCall) {
    c.decline();
    let obj = c.arg(21);
    if off() || obj == 0 || r32(c, obj + 0x30) == 0 {
        return;
    }
    let lock = c.symbol("_ZNSt3__15mutex4lockEv");
    let unlock = c.symbol("_ZNSt3__15mutex6unlockEv");
    if lock == 0 || unlock == 0 {
        return;
    }
    let t0 = Instant::now();
    c.call(lock, &[obj + 0x18]);
    c.call(unlock, &[obj + 0x18]);
    static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    log_some(&LOGGED, || {
        format!(
            "[la-jobs] owner call {obj:#x}: notify held until the caller waits ({} us)",
            t0.elapsed().as_micros()
        )
    });
}

/// Registers the hooks' handlers (by the names hooks.rs gives the sites).
pub fn install(h: &mut Hle) {
    h.register_guest("la:delegate_forwarder_28", |c| forwarder(c, 0x28));
    h.register_guest("la:delegate_forwarder_30", |c| forwarder(c, 0x30));
    h.register_guest("la:frame_job_kickoff_x22", |c| {
        let owner = c.arg(22);
        kickoff(c, owner)
    });
    h.register_guest("la:frame_job_kickoff_x21", |c| {
        let owner = c.arg(21);
        kickoff(c, owner)
    });
    h.register_guest("la:owner_call_notify", owner_call_notify);
}
