//! The context switches of the GameCube emulator in Super Mario 3D All-Stars'
//! Super Mario Sunshine (program ...002 of the title).
//!
//! The emulator has its own setjmp and longjmp (no symbols; the recompile
//! settings name them with `hle_at`) and switches between the emulated
//! console's code and its own loop with them: `switch_out(obj)` saves the
//! running context in obj+0xa8 and jumps to the one *(obj+0x160) points
//! at, `switch_in(obj)` does the reverse. Each side's C frames have to stay
//! where they are while the other runs, which recompiled code can't do on
//! one stack (a longjmp unwinds the C frames between). So, as for nn::os
//! fibers (fiber.rs), every context that is jumped to from somewhere else
//! runs on a host fiber of its own: a jump buffer belongs to the host fiber
//! that filled it, and a longjmp to a buffer of another host fiber is a
//! switch to it. A longjmp within one host fiber unwinds as before (the
//! `setjmp` setting makes the call sites places to resume).
//!
//! Jump buffer (0xb0 bytes): sp, FPCR, x19-x28, x29, x30, d8-d15.
//!
//! SWRC_HAGILOG=1 reports every switch.

use crate::cpu::Cpu;
use crate::hle::{GuestCall, Hle};
use std::collections::HashMap;
use std::sync::Mutex;

pub const SETJMP: &str = "hagi_setjmp";
pub const LONGJMP: &str = "hagi_longjmp";
pub const SWITCH_OUT: &str = "hagi_switch_out";
pub const SWITCH_IN: &str = "hagi_switch_in";

/// The host fiber that filled each jump buffer, by its guest address, with
/// the stack pointer and return address it stored there: a buffer the
/// emulator has filled again since (it starts its CPU's context over) is a
/// new context, and the host fiber of the old one is dropped.
#[derive(Clone, Copy)]
struct Owner {
    host: usize,
    sp: u64,
    lr: u64,
}
static OWNER: Mutex<Option<HashMap<u64, Owner>>> = Mutex::new(None);

/// A suspended host fiber: its Cpu, and the buffer it is woken with.
#[derive(Clone, Copy)]
struct Parked {
    cpu: usize,
    wake: u64,
}
static PARKED: Mutex<Option<HashMap<usize, Parked>>> = Mutex::new(None);

fn log() -> bool {
    static L: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *L.get_or_init(|| crate::env_flag!("SWRC_HAGILOG"))
}

fn note(s: String) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if log() && N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 5_000 {
        eprintln!("[hagi] {s}");
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest(SETJMP, |c: &mut GuestCall| {
        let (buf, lr) = (c.cpu.x[0], c.cpu.x[30]);
        save(c.m, c.cpu, buf, lr);
        own(c.m, buf);
        note(format!("setjmp {buf:x} lr {lr:x} sp {:x} host {:x}", c.cpu.x[31], crate::fiber::current_host()));
        c.cpu.x[0] = 0;
    });
    h.register_guest(LONGJMP, |c: &mut GuestCall| {
        let buf = c.cpu.x[0];
        note(format!("longjmp {buf:x} from lr {:x}", c.cpu.x[30]));
        go(c, buf);
    });
    h.register_guest(SWITCH_OUT, |c: &mut GuestCall| {
        let obj = c.cpu.x[0];
        let to = rd64(c.m, obj + 0x160);
        note(format!("switch out {obj:x}: save {:x}, to {to:x}", obj + 0xa8));
        let lr = c.cpu.x[30];
        save(c.m, c.cpu, obj + 0xa8, lr);
        own(c.m, obj + 0xa8);
        go(c, to);
    });
    h.register_guest(SWITCH_IN, |c: &mut GuestCall| {
        let obj = c.cpu.x[0];
        let save_at = rd64(c.m, obj + 0x160);
        note(format!("switch in {obj:x}: save {save_at:x}, to {:x}", obj + 0xa8));
        let lr = c.cpu.x[30];
        save(c.m, c.cpu, save_at, lr);
        own(c.m, save_at);
        go(c, obj + 0xa8);
    });
}

fn rd64(m: *mut u8, a: u64) -> u64 {
    unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u64) }
}
fn wr64(m: *mut u8, a: u64, v: u64) {
    unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u64, v) }
}

fn own(m: *mut u8, buf: u64) {
    own_by(m, buf, crate::fiber::current_host());
}

fn own_by(m: *mut u8, buf: u64, host: usize) {
    let o = Owner { host, sp: rd64(m, buf), lr: rd64(m, buf + 0x68) };
    OWNER.lock().unwrap().get_or_insert_with(HashMap::new).insert(buf, o);
}

/// The live owner of `buf`: none if never filled by a host fiber, or filled
/// again by the emulator since (that host fiber is dropped).
fn owner_of(m: *mut u8, buf: u64, me: usize) -> Option<usize> {
    let o = OWNER.lock().unwrap().get_or_insert_with(HashMap::new).get(&buf).copied()?;
    if o.sp == rd64(m, buf) && o.lr == rd64(m, buf + 0x68) {
        return Some(o.host);
    }
    OWNER.lock().unwrap().get_or_insert_with(HashMap::new).remove(&buf);
    if o.host != me && PARKED.lock().unwrap().get_or_insert_with(HashMap::new).remove(&o.host).is_some() {
        note(format!("buffer {buf:x} filled again: host {:x} dropped", o.host));
        crate::fiber::delete_host(o.host);
    }
    None
}

/// What the emulator's setjmp stores, with `lr` as the return address.
fn save(m: *mut u8, cpu: &Cpu, buf: u64, lr: u64) {
    wr64(m, buf, cpu.x[31]);
    wr64(m, buf + 8, cpu.fpcr as u64);
    for i in 0..10 {
        wr64(m, buf + 0x10 + 8 * i as u64, cpu.x[19 + i]);
    }
    wr64(m, buf + 0x60, cpu.x[29]);
    wr64(m, buf + 0x68, lr);
    for i in 0..8 {
        wr64(m, buf + 0x70 + 8 * i as u64, unsafe { cpu.q[8 + i].d[0] });
    }
}

/// What its longjmp loads (x0 = 1); returns the return address.
fn load(m: *mut u8, cpu: &mut Cpu, buf: u64) -> u64 {
    cpu.x[31] = rd64(m, buf);
    cpu.fpcr = rd64(m, buf + 8) as u32;
    for i in 0..10 {
        cpu.x[19 + i] = rd64(m, buf + 0x10 + 8 * i as u64);
    }
    cpu.x[29] = rd64(m, buf + 0x60);
    let lr = rd64(m, buf + 0x68);
    cpu.x[30] = lr;
    for i in 0..8 {
        cpu.q[8 + i].d = [rd64(m, buf + 0x70 + 8 * i as u64), 0];
    }
    cpu.x[0] = 1;
    cpu.match_host_fp();
    lr
}

fn take_identity(to: &mut Cpu, from: &Cpu) {
    to.user = from.user;
    to.tpidr_el0 = from.tpidr_el0;
    to.tpidrro_el0 = from.tpidrro_el0;
    to.fpsr = from.fpsr;
    to.excl_valid = 0;
    to.halt = from.halt;
}

/// The longjmp to `buf`, from a handler called with return address `ra`
/// (c.cpu.x[30] on entry, which `save` may have stored).
fn go(c: &mut GuestCall, buf: u64) {
    let ra = c.cpu.x[30];
    let me = crate::fiber::current_host();
    let owner = owner_of(c.m, buf, me);
    match owner {
        Some(h) if h != me => {
            let target = {
                let mut g = PARKED.lock().unwrap();
                let map = g.get_or_insert_with(HashMap::new);
                let Some(p) = map.get_mut(&h) else {
                    drop(g);
                    note(format!("longjmp to {buf:x}: its host {h:x} isn't parked"));
                    return land(c, buf, ra);
                };
                p.wake = buf;
                let cpu = p.cpu;
                map.insert(me, Parked { cpu: c.cpu as *mut Cpu as usize, wake: 0 });
                cpu
            };
            note(format!("host {me:x} -> {h:x} for {buf:x}"));
            take_identity(unsafe { &mut *(target as *mut Cpu) }, c.cpu);
            crate::fiber::switch_host(h);
            woken(c, ra);
        }
        Some(_) => land(c, buf, ra),
        None => {
            // A context the emulator made itself: started on a host fiber
            // of its own at its return address, with its stack pointer.
            let mut cpu = Box::new(unsafe { std::ptr::read(&*c.cpu as *const Cpu) });
            let entry = load(c.m, &mut cpu, buf);
            cpu.unwind = 0;
            cpu.jmp = std::ptr::null_mut();
            note(format!("new context {buf:x}: entry {entry:x} sp {:x} x19 {:x} x20 {:x} x21 {:x}", cpu.x[31], cpu.x[19], cpu.x[20], cpu.x[21]));
            let run = c.env.raw_runner();
            PARKED.lock().unwrap().get_or_insert_with(HashMap::new).insert(me, Parked { cpu: c.cpu as *mut Cpu as usize, wake: 0 });
            let body: crate::fiber::HostBody = Box::new(move || {
                let mut cpu = cpu;
                // (The buffer's owner is whoever fills it next.)
                crate::crash::set_current(&*cpu);
                let code = run.run(&mut cpu, entry);
                eprintln!(
                    "swrc: the emulator's context at {entry:x} returned (halt {code}, x30 {:x}, unwind {:x}, x0 {:x}): the program stops",
                    cpu.x[30], cpu.unwind, cpu.x[0]
                );
                std::process::exit(101);
            });
            let f = crate::fiber::spawn_host(body);
            crate::fiber::switch_host(f);
            woken(c, ra);
        }
    }
}

/// A longjmp within this host fiber: the registers of `buf`, then back to
/// its return address as `ret` would (an unwind if it isn't `ra`).
fn land(c: &mut GuestCall, buf: u64, ra: u64) {
    let lr = load(c.m, c.cpu, buf);
    c.cpu.unwind = if lr == ra { 0 } else { lr };
    note(format!("land {buf:x}: lr {lr:x} ra {ra:x} sp {:x}", c.cpu.x[31]));
}

/// Back on this host fiber: someone jumped to one of its buffers.
fn woken(c: &mut GuestCall, ra: u64) {
    let me = crate::fiber::current_host();
    let wake = PARKED.lock().unwrap().get_or_insert_with(HashMap::new).remove(&me).map(|p| p.wake).unwrap_or(0);
    crate::crash::set_current(c.cpu);
    if wake == 0 {
        eprintln!("[hagi] BUG: host {me:x} woken without a buffer");
        return;
    }
    land(c, wake, ra);
}
