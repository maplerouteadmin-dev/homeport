//! Differential execution against a reference emulator (debugging):
//! SWRC_DIFF=<dir> names a directory holding `funcs.txt` (guest function
//! addresses, one per line, hex) that `tools/diff_exec.py` watches. While
//! armed (a `DIFF` line in the live press script, for the next frames), the
//! first entry of each listed function on the main thread is tested: every
//! other guest thread is frozen at its next function entry, the register
//! state is written to `req.bin`, the tool runs the function in Unicorn on
//! this process's memory and answers in `resp.bin` with the registers it
//! ended with and the memory it wrote; then the function runs natively (its
//! return address replaced so the return comes back here) and both results
//! are compared. Mismatches go to `diff.txt` in that directory.

use crate::cpu::Cpu;
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A return address no code lives at: the function under test returns here.
pub const MAGIC_RETURN: u64 = 0xD1FF_0000_0000;

static ARMED_FRAMES: AtomicU64 = AtomicU64::new(0);
static ON: AtomicBool = AtomicBool::new(false);
static FROZEN: AtomicBool = AtomicBool::new(false);
/// The thread running a test; the others freeze.
static TESTER: AtomicU64 = AtomicU64::new(0);
/// A test is in flight (claimed under the state lock, cleared by `thaw`).
static BUSY: AtomicBool = AtomicBool::new(false);
/// How many times each listed function is tested (SWRC_DIFF_TIMES, default 3).
fn times() -> u32 {
    static T: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::envs::var("SWRC_DIFF_TIMES").and_then(|v| v.parse().ok()).unwrap_or(3))
}
static FREEZE_CV: Condvar = Condvar::new();
static FREEZE_MX: Mutex<()> = Mutex::new(());

struct State {
    dir: PathBuf,
    funcs: BTreeSet<u64>,
    done: BTreeMap<u64, u32>,
    /// The test in flight: (function, real return address, expected state).
    pending: Option<(u64, u64, Expected)>,
    tested: u64,
    mismatched: u64,
}

struct Expected {
    x: [u64; 32],
    nzcv: u32,
    q: [[u64; 2]; 32],
    writes: Vec<(u64, Vec<u8>)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// (thread, stack pointer at entry) -> real return address of every test, so
/// a second return through the test address (a function that copied its
/// frame, or returns twice) still goes to the right place.
static RETURNS: Mutex<BTreeMap<(u64, u64), u64>> = Mutex::new(BTreeMap::new());

fn state() -> parking_lot::MutexGuard<'static, Option<State>> {
    let mut s = STATE.lock();
    if s.is_none() {
        let dir = PathBuf::from(crate::envs::var("SWRC_DIFF").unwrap_or_default());
        let funcs = std::fs::read_to_string(dir.join("funcs.txt"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| u64::from_str_radix(l.trim().trim_start_matches("0x"), 16).ok())
            .collect();
        *s = Some(State {
            dir,
            funcs,
            done: BTreeMap::new(),
            pending: None,
            tested: 0,
            mismatched: 0,
        });
    }
    s
}

/// Whether a test window is open (the module flag stays set).
pub fn active() -> bool {
    ON.load(Ordering::SeqCst)
}

pub fn enabled() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::envs::var("SWRC_DIFF").is_some())
}

/// Tells the tool where the process and its guest memory are.
pub fn write_info(host_base: u64) {
    if enabled() {
        let s = state();
        let dir = &s.as_ref().unwrap().dir;
        let _ = std::fs::write(
            dir.join("info.txt"),
            format!(
                "{} {:x}
",
                std::process::id(),
                host_base
            ),
        );
        eprintln!(
            "swrc: diff: run `python tools/diff_exec.py {} {} {:x} <symbols>`",
            dir.display(),
            std::process::id(),
            host_base
        );
    }
}

/// SWRC_DIFF_START=1: testing on from the start, before any frame
/// (start-up crashes); it stays on until frames arm and run out.
pub fn start_now() {
    if enabled() && crate::envs::var("SWRC_DIFF_START").is_some() && !ON.swap(true, Ordering::SeqCst) {
        eprintln!("swrc: diff testing on from the start");
    }
}

/// Arms the next `frames` presented frames (live script `DIFF`).
pub fn arm(frames: u64) {
    if enabled() {
        ARMED_FRAMES.store(frames, Ordering::SeqCst);
    }
}

/// Called with each presented frame; returns whether the module flag must be on.
pub fn frame(_n: u64) -> bool {
    if !enabled() {
        return false;
    }
    let left = ARMED_FRAMES.load(Ordering::SeqCst);
    if left > 0 {
        ARMED_FRAMES.store(left - 1, Ordering::SeqCst);
        if !ON.swap(true, Ordering::SeqCst) {
            eprintln!("swrc: diff testing on");
        }
        true
    } else if ON.swap(false, Ordering::SeqCst) {
        let s = state();
        let s = s.as_ref().unwrap();
        eprintln!(
            "swrc: diff testing off: {} functions tested, {} mismatched, {} listed",
            s.tested,
            s.mismatched,
            s.funcs.len()
        );
        false
    } else {
        false
    }
}

/// Other threads wait here while a test runs.
fn freeze_point() {
    if FROZEN.load(Ordering::SeqCst) {
        let mut g = FREEZE_MX.lock();
        while FROZEN.load(Ordering::SeqCst) {
            FREEZE_CV.wait_for(&mut g, Duration::from_millis(5));
        }
    }
}

fn thaw() {
    BUSY.store(false, Ordering::SeqCst);
    FROZEN.store(false, Ordering::SeqCst);
    let _g = FREEZE_MX.lock();
    FREEZE_CV.notify_all();
}

fn put(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

/// A function entry on some thread while the flag is set.
pub fn hook(cpu: &mut Cpu, pc: u64, _main: bool) {
    if !ON.load(Ordering::SeqCst) {
        return;
    }
    let me = crate::threads::current_id(cpu);
    if FROZEN.load(Ordering::SeqCst) && TESTER.load(Ordering::SeqCst) != me {
        freeze_point();
        return;
    }
    let (dir, ra) = {
        let mut s = state();
        let s = s.as_mut().unwrap();
        if BUSY.load(Ordering::SeqCst) || s.pending.is_some() || !s.funcs.contains(&pc) {
            return;
        }
        let n = s.done.entry(pc).or_insert(0);
        if *n >= times() {
            return;
        }
        *n += 1;
        BUSY.store(true, Ordering::SeqCst);
        (s.dir.clone(), cpu.x[30])
    };
    // Freeze the other threads (they stop at their next function entry).
    TESTER.store(me, Ordering::SeqCst);
    FROZEN.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(3));
    // The request: pc, ra, x0-x30, sp, nzcv, fpcr, tpidr, tpidrro, q0-q31.
    let mut req = Vec::with_capacity(1024);
    put(&mut req, pc);
    put(&mut req, MAGIC_RETURN);
    for (i, &v) in cpu.x.iter().enumerate() {
        put(&mut req, if i == 30 { MAGIC_RETURN } else { v });
    }
    let nzcv = ((cpu.n as u64 & 1) << 3) | ((cpu.z as u64 & 1) << 2) | ((cpu.c as u64 & 1) << 1) | (cpu.v as u64 & 1);
    put(&mut req, nzcv);
    put(&mut req, cpu.fpcr as u64);
    put(&mut req, cpu.tpidr_el0);
    put(&mut req, cpu.tpidrro_el0);
    for q in &cpu.q {
        let (lo, hi) = unsafe { (q.d[0], q.d[1]) };
        put(&mut req, lo);
        put(&mut req, hi);
    }
    let tmp = dir.join("req.tmp");
    let _ = std::fs::write(&tmp, &req);
    let _ = std::fs::rename(&tmp, dir.join("req.bin"));
    // Wait for the answer.
    let resp_path = dir.join("resp.bin");
    let start = Instant::now();
    let resp = loop {
        if let Ok(d) = std::fs::read(&resp_path) {
            let _ = std::fs::remove_file(&resp_path);
            break Some(d);
        }
        if start.elapsed() > Duration::from_secs(30) {
            break None;
        }
        std::thread::sleep(Duration::from_micros(200));
    };
    let Some(resp) = resp else {
        eprintln!("swrc: diff: no answer for 0x{pc:x}; is tools/diff_exec.py running?");
        thaw();
        return;
    };
    let rd = |o: usize| u64::from_le_bytes(resp[o..o + 8].try_into().unwrap());
    let status = rd(0);
    if status != 1 {
        // Skipped (system call, host function, unmapped, timer read...).
        thaw();
        return;
    }
    let mut x = [0u64; 32];
    for (i, v) in x.iter_mut().enumerate() {
        *v = rd(8 + 8 * i);
    }
    let nzcv = rd(8 + 256) as u32;
    let mut q = [[0u64; 2]; 32];
    for (i, v) in q.iter_mut().enumerate() {
        *v = [rd(8 + 264 + 16 * i), rd(8 + 264 + 16 * i + 8)];
    }
    let mut o = 8 + 264 + 512;
    let n = rd(o) as usize;
    o += 8;
    let mut writes = Vec::with_capacity(n);
    for _ in 0..n {
        let addr = rd(o);
        let len = rd(o + 8) as usize;
        o += 16;
        writes.push((addr, resp[o..o + len].to_vec()));
        o += len;
    }
    // A function that stores its return address somewhere other than the
    // stack (a fiber or job context) would resume at the test address on
    // another thread: not testable this way.
    let magic = MAGIC_RETURN.to_le_bytes();
    let stack = crate::kernel::layout::STACK_BASE..crate::kernel::layout::STACK_BASE + crate::kernel::layout::STACK_SIZE;
    let leaks = writes.iter().any(|(a, b)| !stack.contains(a) && b.windows(8).any(|w| w == magic));
    if leaks {
        if crate::env_flag!("SWRC_DIFF_LOG") {
            eprintln!("swrc: diff: skip 0x{pc:x}: it stores its return address outside the stack");
        }
        thaw();
        return;
    }
    {
        let mut s = state();
        let s = s.as_mut().unwrap();
        s.pending = Some((pc, ra, Expected { x, nzcv, q, writes }));
        s.tested += 1;
    }
    // Run it natively now, returning to MAGIC_RETURN.
    if crate::env_flag!("SWRC_DIFF_LOG") {
        eprintln!("swrc: diff: test 0x{pc:x} on thread {me:x} (ra 0x{ra:x}, sp 0x{:x})", cpu.x[31]);
    }
    RETURNS.lock().insert((me, cpu.x[31]), ra);
    cpu.x[30] = MAGIC_RETURN;
}

/// The function under test returned: compare, then resume at the real return.
pub fn on_magic_return(cpu: &mut Cpu, mem: &crate::memory::GuestMemory) -> bool {
    let (pc, ra, exp, dir) = {
        let mut s = state();
        let s = s.as_mut().unwrap();
        let Some((pc, ra, exp)) = s.pending.take() else {
            let me = crate::threads::current_id(cpu);
            if let Some(&ra) = RETURNS.lock().get(&(me, cpu.x[31])) {
                cpu.x[30] = ra;
                return true;
            }
            eprintln!(
                "swrc: diff: stray return to the test address on thread {:x} (sp 0x{:x}, x16 0x{:x}, x17 0x{:x})",
                me, cpu.x[31], cpu.x[16], cpu.x[17]
            );
            return false;
        };
        if crate::env_flag!("SWRC_DIFF_LOG") {
            eprintln!("swrc: diff: done 0x{pc:x} (sp 0x{:x})", cpu.x[31]);
        }
        (pc, ra, exp, s.dir.clone())
    };
    let mut diffs = Vec::new();
    for i in 0..32 {
        if cpu.x[i] != exp.x[i] {
            diffs.push(format!("x{i}: native 0x{:x} reference 0x{:x}", cpu.x[i], exp.x[i]));
        }
    }
    let nzcv = ((cpu.n as u32 & 1) << 3) | ((cpu.z as u32 & 1) << 2) | ((cpu.c as u32 & 1) << 1) | (cpu.v as u32 & 1);
    if nzcv != exp.nzcv {
        diffs.push(format!("nzcv: native {nzcv:x} reference {:x}", exp.nzcv));
    }
    for i in 0..32 {
        let (lo, hi) = unsafe { (cpu.q[i].d[0], cpu.q[i].d[1]) };
        if [lo, hi] != exp.q[i] {
            diffs.push(format!("q{i}: native {hi:016x}{lo:016x} reference {:016x}{:016x}", exp.q[i][1], exp.q[i][0]));
        }
    }
    let mut memdiffs = 0;
    for (addr, bytes) in &exp.writes {
        if let Ok(now) = mem.read_vec(*addr, bytes.len())
            && &now != bytes
        {
            {
                memdiffs += 1;
                if memdiffs <= 4 {
                    let i = now.iter().zip(bytes).position(|(a, b)| a != b).unwrap_or(0);
                    diffs.push(format!(
                        "mem 0x{:x} ({} bytes): first difference at +0x{i:x}: native {:02x?} reference {:02x?}",
                        addr,
                        bytes.len(),
                        &now[i..(i + 16).min(now.len())],
                        &bytes[i..(i + 16).min(bytes.len())]
                    ));
                }
            }
        }
    }
    let mut guard = state();
    let s = guard.as_mut().unwrap();
    if !diffs.is_empty() {
        s.mismatched += 1;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("diff.txt")) {
            let _ = writeln!(
                f,
                "== 0x{pc:x} (ra 0x{ra:x}, thread {:x}): {} differences, {} written ranges",
                TESTER.load(Ordering::SeqCst),
                diffs.len(),
                exp.writes.len()
            );
            for d in &diffs {
                let _ = writeln!(f, "   {d}");
            }
        }
    }
    drop(guard);
    cpu.x[30] = ra;
    thaw();
    true
}
