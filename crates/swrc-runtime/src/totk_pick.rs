//! The Legend of Zelda: Tears of the Kingdom 1.5.0: Ultrahand and Recall
//! crashes (a use-after-free in the game's own screen picking).
//!
//! The finding and the fix are nxnative's (github.com/seedds/nxnative,
//! dm/games/0100F2C0115B6000/patches.py, "screen-pick model finalization
//! lifetime", and its README, issues #2155 and #4232; MIT License,
//! Copyright (c) 2026 seedds). They patch the game's code; we hook the same
//! seven sites (swrc-recomp hooks.rs, checked against our dump) and do the
//! same work here, except the fifth, an instruction patch there too.
//!
//! The picker draws, for each pickable model, a pointer (the model's
//! GameModelController +0x20, or for a pre-actor &wrapper+0x40) into a
//! target the GPU copies to a ring of CPU-visible slots; the game reads it
//! back two frames later and uses it a frame after that. The models are
//! freed one frame after their last draw, so a pointer read back can point
//! at freed memory:
//! 1-3. ModelComponent::tryFinalize, ModelUnit::isRenderFinished and
//!    InstancedModel::isRenderFinished wait until last drawn frame + 3 <
//!    current frame (when the model was drawn at all).
//! 4. ScreenPicker::read clears a slot's pointer once read, so a skipped
//!    pass can't hand it out again.
//! 5. ScreenPicker::registerCallback starts a callback 3 frames out, not 2
//!    (the slot it would read first is not written yet).
//! 6-7. GameModelController::tryFinalize and PreActorModelHandle::freeWrapper
//!    clear the pointer and, under picker #0's lock, every callback and
//!    readback slot still holding it.
//!
//! SWRC_TOTK_PICK=0 turns the hooks off (debugging).

use crate::hle::{GuestCall, Hle};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

fn off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| crate::envs::var("SWRC_TOTK_PICK").is_some_and(|v| v == "0"))
}

fn log_some(counter: &AtomicU32, msg: impl FnOnce() -> String) {
    if counter.fetch_add(1, Ordering::Relaxed) < 8 {
        eprintln!("[totk] {}", msg());
    }
}

/// Sites 1-3, before `cmp wM, wF` (last drawn frame, current frame) whose
/// "lower" result means "finished": the comparison is made to give the
/// patched answer by setting wM (dead after the flags are taken; checked in
/// each function).
fn finished_with_margin(c: &mut GuestCall, m: usize, f: usize) {
    c.decline();
    if off() {
        return;
    }
    let (last, now) = (c.cpu.x[m] as u32, c.cpu.x[f] as u32);
    let finished = if last == 0 { now > 0 } else { last.checked_add(3).is_some_and(|l| l < now) };
    // Finished implies now > 0, so 0 compares lower; now itself never does.
    c.cpu.x[m] = if finished { 0 } else { now as u64 };
}

/// Site 4, after `ldr x1, [x21, #0x10]` took the slot's pointer.
fn read_consumed(c: &mut GuestCall) {
    c.decline();
    if off() {
        return;
    }
    let slot = c.cpu.x[21];
    if slot != 0 {
        c.w64(slot + 0x10, 0);
    }
}

/// The addresses the scrub needs (from swrc_hle.json).
struct Data {
    scene_mgr_got: u64,
    lock: u64,
    unlock: u64,
}

fn data(c: &GuestCall) -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| {
        let mut d = Data { scene_mgr_got: 0, lock: 0, unlock: 0 };
        c.env.with_kernel(&mut |k| {
            d.scene_mgr_got = k.hle.hle_address("data:totk:scene_mgr_got").unwrap_or(0);
            d.lock = k.hle.hle_address("data:totk:lock_mutex").unwrap_or(0);
            d.unlock = k.hle.hle_address("data:totk:unlock_mutex").unwrap_or(0);
        });
        d
    })
}

// The picker's layout in 1.5.0 (nxnative's, checked by their locator; the
// same in 1.4.3).
const RENDERER: u64 = 0x128; // SceneMgr -> SceneRenderer
const PICKER_MGR: u64 = 0xb00; // SceneRenderer -> ScreenPickerMgr
const MUTEX: u64 = 0x28;
const VIEW_COUNT: u64 = 0x08;
const VIEWS: u64 = 0x10;
const SLOT_COUNT: u64 = 0x24;
const VIEW_STRIDE: u64 = 0x158;
const LIST: u64 = 0x120;
const HEAD: u64 = 0x128;
const NODE_OFF: u64 = 0x134;
const READBACK: u64 = 0x98;
const UB: u64 = 0x80;
const STRIDE: u64 = 0xc0;
const ALIGN_VT: u64 = 0x28;
const TABLE: u64 = 0x10;
const FIELD0: u64 = 0x04;
const PTR: u64 = 0x10;

/// Clears *p and, under picker #0's lock, every active callback whose
/// pointer is p and every readback slot holding p (nxnative's scrub_sp0).
/// The registers of the hooked code are kept.
fn scrub(c: &mut GuestCall, p: u64) {
    if p == 0 {
        return;
    }
    c.w64(p, 0);
    let d = data(c);
    if d.scene_mgr_got == 0 || d.lock == 0 || d.unlock == 0 {
        return;
    }
    let mgr = c.r64(d.scene_mgr_got);
    let mgr = if mgr != 0 { c.r64(mgr) } else { 0 };
    let ren = if mgr != 0 { c.r64(mgr + RENDERER) } else { 0 };
    let spm = if ren != 0 { c.r64(ren + PICKER_MGR) } else { 0 };
    let sp = if spm != 0 { c.r64(spm + 8) } else { 0 };
    if sp == 0 {
        return;
    }
    let (x, q, flags, fp) = (c.cpu.x, c.cpu.q, (c.cpu.n, c.cpu.z, c.cpu.c, c.cpu.v), (c.cpu.fpcr, c.cpu.fpsr));
    let (mut callbacks, mut slots) = (0, 0);
    c.call(d.lock, &[sp + MUTEX]);
    let views = c.r64(sp + VIEWS);
    let count = c.r32(sp + VIEW_COUNT) as i32;
    if views != 0 {
        for v in 0..count.max(0) as u64 {
            let view = views + v * VIEW_STRIDE;
            // Active callbacks in the view's list.
            let sentinel = view + LIST;
            let noff = c.r32(view + NODE_OFF) as i32 as i64 as u64;
            let mut node = c.r64(view + HEAD);
            while node != 0 && node != sentinel {
                let cb = node.wrapping_sub(noff);
                let next = c.r64(node + 8);
                if c.read(cb + 8, 1)[0] & 2 != 0 {
                    let vt = c.r64(cb);
                    if c.call(c.r64(vt + 0x10), &[cb]) == p {
                        c.call(c.r64(vt + 0x18), &[cb, 0]);
                        callbacks += 1;
                    }
                }
                node = next;
            }
            // Its readback slots.
            let n = c.r32(sp + SLOT_COUNT) as i32;
            let rb = c.r64(view + READBACK);
            if n <= 0 || rb == 0 {
                continue;
            }
            let stride = c.r32(view + STRIDE);
            let ub = view + UB;
            let vt = c.r64(ub);
            let align_fn = if vt != 0 { c.r64(vt + ALIGN_VT) } else { 0 };
            if align_fn == 0 {
                continue;
            }
            let align = c.call(align_fn, &[ub]) as u32;
            if align == 0 {
                continue;
            }
            let step = (stride.wrapping_add(align).wrapping_sub(1) & align.wrapping_neg()) as u64;
            let table = c.r64(ub + TABLE);
            let table = if table != 0 { c.r64(table) } else { 0 };
            if step == 0 || table == 0 {
                continue;
            }
            let mut at = rb + c.r32(table + FIELD0) as u64;
            for _ in 0..n {
                if c.r64(at + PTR) == p {
                    c.w64(at + PTR, 0);
                    slots += 1;
                }
                at += step;
            }
        }
    }
    c.call(d.unlock, &[sp + MUTEX]);
    (c.cpu.x, c.cpu.q) = (x, q);
    (c.cpu.n, c.cpu.z, c.cpu.c, c.cpu.v) = flags;
    (c.cpu.fpcr, c.cpu.fpsr) = fp;
    if callbacks + slots > 0 {
        static N: AtomicU32 = AtomicU32::new(0);
        log_some(&N, || format!("screen pick: cleared a freed model's pointer from {callbacks} callback(s), {slots} readback slot(s)"));
    }
}

/// Site 6, at `ldr x8, [x0, #0x18]` in GameModelController::tryFinalize.
fn controller_finalize(c: &mut GuestCall) {
    c.decline();
    if off() {
        return;
    }
    let p = c.r64(c.cpu.x[0] + 0x20);
    scrub(c, p);
}

/// Site 7, at `mov x0, x20` (the wrapper) before it is freed.
fn wrapper_free(c: &mut GuestCall) {
    c.decline();
    if off() {
        return;
    }
    let w = c.cpu.x[20];
    if w != 0 {
        scrub(c, w + 0x40);
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest("totk:pick_model_component", |c| finished_with_margin(c, 9, 8));
    h.register_guest("totk:pick_model_unit", |c| finished_with_margin(c, 8, 9));
    h.register_guest("totk:pick_instanced_model", |c| finished_with_margin(c, 8, 9));
    h.register_guest("totk:pick_read", read_consumed);
    h.register_guest("totk:pick_controller_finalize", controller_finalize);
    h.register_guest("totk:pick_wrapper_free", wrapper_free);
}
