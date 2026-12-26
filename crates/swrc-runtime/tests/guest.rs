//! Hand-assembled guest programs, recompiled to a module, built with the host C
//! compiler and run on the runtime. Reports NOT RUN (see swrc_runtime::not_run)
//! when no C compiler or homebrew program is available.

use std::collections::HashMap;
use std::path::PathBuf;
use swrc_recomp::{Config, compile, recompile, write_output};
use swrc_runtime::not_run::{Missing, not_run};
use swrc_runtime::{LaunchOptions, Outcome, Runtime};

const BASE: u64 = 0x800_0000;
const CODE: u64 = BASE + 0x100;

struct Asm {
    words: Vec<u32>,
    labels: HashMap<String, u64>,
    uniq: usize,
}

impl Asm {
    fn pc(&self) -> u64 {
        CODE + 4 * self.words.len() as u64
    }
    fn e(&mut self, w: u32) {
        self.words.push(w);
    }
    fn label(&mut self, n: &str) {
        let pc = self.pc();
        self.labels.insert(n.to_string(), pc);
    }
    fn fresh(&mut self) -> String {
        self.uniq += 1;
        format!("_l{}", self.uniq)
    }
    fn off(&self, n: &str) -> i64 {
        (*self.labels.get(n).unwrap_or(&self.pc()) as i64 - self.pc() as i64) / 4
    }
    fn bcond(&mut self, cond: u32, n: &str) {
        let o = self.off(n) as u32 & 0x7ffff;
        self.e(0x5400_0000 | (o << 5) | cond)
    }
    fn cbnz(&mut self, rt: u32, n: &str) {
        let o = self.off(n) as u32 & 0x7ffff;
        self.e(0xB500_0000 | (o << 5) | rt)
    }
    fn adr(&mut self, rd: u32, n: &str) {
        let d = (*self.labels.get(n).unwrap_or(&self.pc()) as i64 - self.pc() as i64) as u32;
        self.e(0x1000_0000 | ((d & 3) << 29) | (((d >> 2) & 0x7ffff) << 5) | rd)
    }
    fn svc(&mut self, imm: u32) {
        self.e(0xD400_0001 | (imm << 5))
    }
    fn movz(&mut self, rd: u32, imm: u32, hw: u32) {
        self.e(0xD280_0000 | (hw << 21) | (imm << 5) | rd)
    }
    /// After a compare: set bit `b` of x19 when the flags say "equal".
    fn pass_if_eq(&mut self, b: u32) {
        let skip = self.fresh();
        self.bcond(1, &skip); // b.ne
        self.e(orr_bit(19, 19, b));
        self.label(&skip);
    }
    /// Copies `len` bytes (multiple of 8) from label `src` to the TLS IPC buffer (x23).
    fn copy_to_tls(&mut self, src: &str, len: u32) {
        let l = self.fresh();
        self.adr(9, src);
        self.e(mov(10, 23));
        self.movz(11, len / 8, 0);
        self.label(&l);
        self.e(0xF840_852C); // ldr x12, [x9], #8
        self.e(0xF800_854C); // str x12, [x10], #8
        self.e(0xD100_056B); // sub x11, x11, #1
        self.cbnz(11, &l);
    }
    fn data(&mut self, bytes: &[u8]) {
        assert_eq!(bytes.len() % 4, 0);
        for c in bytes.chunks(4) {
            self.e(u32::from_le_bytes(c.try_into().unwrap()));
        }
    }
}

fn assemble(f: impl Fn(&mut Asm)) -> Vec<u32> {
    let mut a = Asm {
        words: vec![],
        labels: HashMap::new(),
        uniq: 0,
    };
    f(&mut a);
    let mut b = Asm {
        words: vec![],
        labels: a.labels,
        uniq: 0,
    };
    f(&mut b);
    b.words
}

fn orr_bit(rd: u32, rn: u32, bit: u32) -> u32 {
    0xB240_0000 | (((64 - bit) % 64) << 16) | (rn << 5) | rd
}
fn mov(rd: u32, rm: u32) -> u32 {
    0xAA00_03E0 | (rm << 16) | rd
}
fn ldr_w(rt: u32, rn: u32, off: u32) -> u32 {
    0xB940_0000 | ((off / 4) << 10) | (rn << 5) | rt
}
fn ldr_x(rt: u32, rn: u32, off: u32) -> u32 {
    0xF940_0000 | ((off / 8) << 10) | (rn << 5) | rt
}
fn str_w(rt: u32, rn: u32, off: u32) -> u32 {
    0xB900_0000 | ((off / 4) << 10) | (rn << 5) | rt
}
fn cmp_w_imm(rn: u32, imm: u32) -> u32 {
    0x7100_001F | (imm << 10) | (rn << 5)
}
fn cmp_x_imm(rn: u32, imm: u32) -> u32 {
    0xF100_001F | (imm << 10) | (rn << 5)
}
fn cmp_w(rn: u32, rm: u32) -> u32 {
    0x6B00_001F | (rm << 16) | (rn << 5)
}
fn cmp_x(rn: u32, rm: u32) -> u32 {
    0xEB00_001F | (rm << 16) | (rn << 5)
}

const SFCI: u32 = 0x4943_4653;

fn words(ws: &[u32], len: usize) -> Vec<u8> {
    let mut v: Vec<u8> = ws.iter().flat_map(|w| w.to_le_bytes()).collect();
    v.resize(len, 0);
    v
}
fn cmif(cmd: u32, raw_words: u32, extra_w1: u32, args: &[u8], len: usize) -> Vec<u8> {
    let mut v = words(&[4, raw_words | extra_w1, 0, 0, SFCI, 0, cmd, 0], 32);
    v.extend_from_slice(args);
    v.resize(len, 0);
    v
}

/// Main flow; each passing check sets one bit of the exit code.
fn libnx_like(a: &mut Asm) {
    a.e(mov(20, 0)); // x20 = loader config
    a.movz(19, 0, 0); // x19 = result bits
    a.e(0xD53B_D077); // mrs x23, tpidrro_el0
    // 1. debug output
    a.adr(0, "hello");
    a.movz(1, 16, 0);
    a.svc(0x27);
    // bit 0: first config entry is MainThreadHandle
    a.e(ldr_w(1, 20, 0));
    a.e(cmp_w_imm(1, 1));
    a.pass_if_eq(0);
    // bit 1: GetInfo(HeapRegionAddress) == 0x1_0000_0000
    a.movz(1, 4, 0);
    a.movz(2, 0, 0);
    a.movz(3, 0, 0);
    a.svc(0x29);
    a.movz(2, 1, 2);
    a.e(cmp_x(1, 2));
    a.pass_if_eq(1);
    // bit 2: SetHeapSize(4 MiB) grows the heap and the new part is usable
    a.movz(1, 0x40, 1);
    a.svc(0x01);
    a.e(mov(24, 1));
    a.e(0x9140_0C23); // add x3, x1, #0x300, lsl #12
    a.movz(2, 0x1234, 0);
    a.e(0xF900_0062); // str x2, [x3]
    a.e(0xF940_0064); // ldr x4, [x3]
    a.e(cmp_x(4, 2));
    a.pass_if_eq(2);
    // bits 3-4: QueryMemory(heap) reports Heap state and 4 MiB
    a.e(0xD101_03FF); // sub sp, sp, #0x40
    a.e(0x9100_03E0); // mov x0, sp
    a.e(mov(2, 24));
    a.svc(0x06);
    a.e(ldr_w(1, 31, 16));
    a.e(cmp_w_imm(1, 5));
    a.pass_if_eq(3);
    a.e(ldr_x(1, 31, 8));
    a.movz(2, 0x40, 1);
    a.e(cmp_x(1, 2));
    a.pass_if_eq(4);
    a.e(0x9101_03FF); // add sp, sp, #0x40
    // bit 5: ConnectToNamedPort("sm:")
    a.adr(1, "smname");
    a.svc(0x1F);
    a.e(0x2A01_03F5); // mov w21, w1
    a.e(cmp_x_imm(0, 0));
    a.pass_if_eq(5);
    // bit 6: sm RegisterClient (CMIF, with PID)
    a.copy_to_tls("msg_register", 64);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.e(ldr_w(1, 23, 24));
    a.e(cmp_w_imm(1, 0));
    a.pass_if_eq(6);
    // bit 7: GetServiceHandle("set:sys") -> handle in x22
    a.copy_to_tls("msg_setsys", 48);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.e(ldr_w(22, 23, 12));
    a.e(ldr_w(1, 23, 24));
    a.e(cmp_w_imm(1, 0));
    a.pass_if_eq(7);
    // bits 8-9: set:sys GetFirmwareVersion into a stack buffer through a C descriptor
    a.e(0xD104_03FF); // sub sp, sp, #0x100
    a.copy_to_tls("msg_fw", 48);
    a.e(0x9100_03E1); // mov x1, sp
    a.e(str_w(1, 23, 40));
    a.e(0xD360_FC22); // lsr x2, x1, #32
    a.e(orr_bit(2, 2, 24)); // size 0x100 << 16
    a.e(str_w(2, 23, 44));
    a.e(mov(0, 22));
    a.svc(0x21);
    a.e(ldr_w(1, 23, 24));
    a.e(cmp_w_imm(1, 0));
    a.pass_if_eq(8);
    a.e(0x3940_03E1); // ldrb w1, [sp]
    a.e(cmp_w_imm(1, 15));
    a.pass_if_eq(9);
    a.e(0x9104_03FF); // add sp, sp, #0x100
    // bit 10: TIPC GetServiceHandle("set")
    a.copy_to_tls("msg_tipc_set", 16);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.e(ldr_w(25, 23, 12));
    a.e(ldr_w(1, 23, 16));
    a.e(cmp_w_imm(1, 0));
    a.pass_if_eq(10);
    // bit 11: set GetLanguageCode -> "en-US"
    a.copy_to_tls("msg_lang", 32);
    a.e(mov(0, 25));
    a.svc(0x21);
    a.e(ldr_w(1, 23, 32));
    a.movz(2, 0x6E65, 0); // "en"
    a.e(0x7280_0000 | (1 << 21) | (0x552D << 5) | 2); // movk w2, #0x552d, lsl #16 ("-U")
    a.e(cmp_w(1, 2));
    a.pass_if_eq(11);
    // bit 12: a service that is not emulated is refused with sm NotRegistered
    a.copy_to_tls("msg_missing", 48);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.e(ldr_w(1, 23, 24));
    a.movz(2, 0xE15, 0);
    a.e(cmp_w(1, 2));
    a.pass_if_eq(12);
    // bits 13-14: CloseHandle succeeds once, then reports an invalid handle
    a.e(mov(0, 22));
    a.svc(0x16);
    a.e(cmp_x_imm(0, 0));
    a.pass_if_eq(13);
    a.e(mov(0, 22));
    a.svc(0x16);
    a.movz(2, 0xE401, 0);
    a.e(cmp_x(0, 2));
    a.pass_if_eq(14);
    a.e(mov(0, 19));
    a.e(0xD65F_03C0); // ret -> process exit with x0

    a.label("hello");
    a.data(b"hello from guest");
    a.label("smname");
    a.data(b"sm:\0");
    a.e(0);
    a.label("msg_register");
    let mut reg = words(&[4, 10 | (1 << 31), 1, 0, 0, 0, 0, 0, SFCI, 0, 0, 0], 64);
    reg[48..56].copy_from_slice(&0u64.to_le_bytes());
    a.data(&reg);
    a.label("msg_setsys");
    a.data(&cmif(1, 10, 0, b"set:sys\0", 48));
    a.label("msg_fw");
    a.data(&cmif(3, 8, 2 << 10, &[], 48));
    a.label("msg_tipc_set");
    a.data(&words(&[17, 2, u32::from_le_bytes(*b"set\0"), 0], 16));
    a.label("msg_lang");
    a.data(&cmif(0, 8, 0, &[], 32));
    a.label("msg_missing");
    a.data(&cmif(1, 10, 0, b"xyz:u\0\0\0", 48));
}

fn break_flow(a: &mut Asm) {
    a.movz(0, 0, 0);
    a.svc(0x26);
    a.e(0xD65F_03C0);
}

fn exit_flow(a: &mut Asm) {
    a.adr(0, "msg");
    a.movz(1, 4, 0);
    a.svc(0x27);
    a.svc(0x07);
    a.e(0xD420_0000 | (0x99 << 5)); // brk: must never be reached
    a.label("msg");
    a.data(b"bye\n");
}

/// Builds and runs a guest program; None when no C compiler is available.
/// One runtime at a time in this test process: with several running at once
/// (the default parallel test threads) the process ended without a result
/// (exit 1) once the homebrew programs were built. The C builds before it
/// still run in parallel.
fn one_runtime() -> std::sync::MutexGuard<'static, ()> {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn run_guest(name: &str, prog: impl Fn(&mut Asm)) -> Option<Outcome> {
    run_guest_with(name, prog, Config::default(), |_| {})
}

/// [`run_guest`] with a recompiler configuration and a hook that sees the
/// runtime before the program starts (to register test services).
fn run_guest_with(name: &str, prog: impl Fn(&mut Asm), config: Config, before: impl FnOnce(&Runtime)) -> Option<Outcome> {
    let words = assemble(prog);
    let mut text = vec![0u8; 0x100];
    text[..4].copy_from_slice(&0x1400_0040u32.to_le_bytes()); // b 0x100
    for w in &words {
        text.extend_from_slice(&w.to_le_bytes());
    }
    let nro = swrc_formats::nro::build(&text, b"", &[0u8; 16], 0x100);
    let out = recompile(&nro, &config).unwrap();
    assert_eq!(out.report.unimplemented_total, 0, "{:#?}", out.report.unimplemented_by_class);
    let dir: PathBuf = std::env::temp_dir().join(format!("swrc-rt-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_output(&out, &dir).unwrap();
    let module = dir.join(compile::module_file_name("guest"));
    let sources = compile::module_sources(&dir).unwrap();
    if let Err(e) = compile::build(&dir, &sources, &module, compile::Kind::SharedLibrary, 1) {
        let msg = e.to_string();
        if msg.contains("no C compiler found") {
            not_run(Missing::CCompiler, &msg);
            return None;
        }
        panic!("{msg}");
    }
    let _one = one_runtime();
    let rt = Runtime::load(&module, &dir.join("swrc_image.bin")).unwrap();
    before(&rt);
    let outcome = rt
        .run(&LaunchOptions {
            heap_size: 0x20_0000,
            ..Default::default()
        })
        .unwrap();
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
    Some(outcome)
}

#[test]
fn libnx_style_startup_and_ipc() {
    let Some(o) = run_guest("main", libnx_like) else { return };
    assert!(o.fatal.is_none(), "fatal: {:?}\nlog: {:#?}", o.fatal, o.log);
    let code = o.exit_code.unwrap();
    let missing: Vec<u32> = (0..15).filter(|b| code & (1 << b) == 0).collect();
    assert!(missing.is_empty(), "failed checks {missing:?}\nlog: {:#?}", o.log);
    assert_eq!(code, 0x7FFF);
    assert!(o.log.iter().any(|l| l == "hello from guest"), "{:#?}", o.log);
    assert!(o.log.iter().any(|l| l.contains("sm: opened set:sys")));
    assert!(o.log.iter().any(|l| l.contains("xyz:u is not emulated")));
}

/// A service whose command 0 waits outside the kernel lock (B1 blocking
/// replies) until command 1 has been called from another thread; command 2
/// waits until the process exits.
struct BlockingToy {
    called: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl swrc_runtime::services::Service for BlockingToy {
    fn name(&self) -> &str {
        "blk:t"
    }
    fn call(&mut self, _ctx: &mut swrc_runtime::services::Ctx, req: &swrc_runtime::ipc::Request) -> swrc_runtime::services::Reply {
        use std::sync::atomic::Ordering;
        use swrc_runtime::services::Reply;
        let called = self.called.clone();
        match req.cmd {
            0 => Reply::block(
                move |exit| {
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while !called.load(Ordering::SeqCst) && !exit.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    called.load(Ordering::SeqCst)
                },
                |_ctx, seen: bool, _req| Reply::ok().u32(seen as u32 + 0x40),
            ),
            1 => {
                called.store(true, Ordering::SeqCst);
                Reply::ok()
            }
            2 => Reply::block(
                |exit| {
                    while !exit.load(Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                },
                |ctx, (), _req| {
                    ctx.log.push("blk:t: the waiting thread saw the exit".to_string());
                    Reply::ok()
                },
            ),
            _ => Reply::err(1),
        }
    }
}

/// Main thread: calls blk:t command 0, which blocks until a second thread
/// (started just before) gets its own call through: possible only when the
/// waiting call does not hold the kernel lock. The second thread then waits
/// in command 2 until the process exits. Exit code: the reply word (0x41 =
/// the other call came through meanwhile).
fn blocking_flow(a: &mut Asm) {
    let over = a.off("main") as u32 & 0x3FF_FFFF;
    a.e(0x1400_0000 | over); // b main: over the second thread's code
    // Second thread (CODE + 4): x0 = the blk:t session handle.
    a.e(mov(22, 0));
    a.e(0xD53B_D077); // mrs x23, tpidrro_el0
    a.copy_to_tls("msg_cmd1", 32);
    a.e(mov(0, 22));
    a.svc(0x21);
    a.copy_to_tls("msg_cmd2", 32);
    a.e(mov(0, 22));
    a.svc(0x21);
    a.svc(0x0A);
    // Main thread.
    a.label("main");
    a.e(0xD53B_D077); // mrs x23, tpidrro_el0
    a.adr(1, "smname");
    a.svc(0x1F);
    a.e(0x2A01_03F5); // mov w21, w1
    a.copy_to_tls("msg_register", 64);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.copy_to_tls("msg_blk", 48);
    a.e(mov(0, 21));
    a.svc(0x21);
    a.e(ldr_w(22, 23, 12));
    // Heap for the second thread's stack.
    a.movz(1, 0x40, 1);
    a.svc(0x01);
    a.e(mov(24, 1));
    // CreateThread(_, entry, arg, stack top, priority, core) -> w1
    a.movz(1, (CODE + 4) as u32 & 0xFFFF, 0);
    a.e(0xF2A0_0001 | ((((CODE + 4) >> 16) as u32 & 0xFFFF) << 5)); // movk x1, #hi, lsl #16
    a.e(mov(2, 22));
    a.e(0x9140_0000 | (0x10 << 10) | (24 << 5) | 3); // add x3, x24, #0x10, lsl #12
    a.movz(4, 0x2C, 0);
    a.movz(5, 0, 0);
    a.svc(0x08);
    a.e(0x2A01_03F9); // mov w25, w1
    a.e(mov(0, 25));
    a.svc(0x09);
    // The waiting call.
    a.copy_to_tls("msg_cmd0", 32);
    a.e(mov(0, 22));
    a.svc(0x21);
    a.e(ldr_w(0, 23, 32));
    a.e(0xD65F_03C0); // ret -> process exit with x0

    a.label("smname");
    a.data(b"sm:\0");
    a.e(0);
    a.label("msg_register");
    a.data(&words(&[4, 10 | (1 << 31), 1, 0, 0, 0, 0, 0, SFCI, 0, 0, 0], 64));
    a.label("msg_blk");
    a.data(&cmif(1, 10, 0, b"blk:t\0\0\0", 48));
    a.label("msg_cmd0");
    a.data(&cmif(0, 8, 0, &[], 32));
    a.label("msg_cmd1");
    a.data(&cmif(1, 8, 0, &[], 32));
    a.label("msg_cmd2");
    a.data(&cmif(2, 8, 0, &[], 32));
}

#[test]
fn blocking_service_call_lets_other_threads_run() {
    let config = Config {
        functions: vec![CODE + 4],
        ..Config::default()
    };
    let start = std::time::Instant::now();
    let Some(o) = run_guest_with("blocking", blocking_flow, config, |rt| {
        let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        rt.kernel().registry.register("blk:t", move || Box::new(BlockingToy { called: called.clone() }));
    }) else {
        return;
    };
    assert!(
        o.fatal.is_none(),
        "fatal: {:?}
log: {:#?}",
        o.fatal,
        o.log
    );
    assert_eq!(o.exit_code, Some(0x41), "log: {:#?}", o.log);
    assert!(o.log.iter().any(|l| l.contains("the waiting thread saw the exit")), "{:#?}", o.log);
    assert!(start.elapsed() < std::time::Duration::from_secs(60));
}

#[test]
fn svc_break_stops_the_program() {
    let Some(o) = run_guest("break", break_flow) else { return };
    assert!(o.fatal.as_deref().unwrap_or("").contains("svcBreak"), "{o:?}");
    assert_eq!(o.exit_code, None);
}

#[test]
fn svc_exit_process_unwinds() {
    let Some(o) = run_guest("exit", exit_flow) else { return };
    assert!(o.fatal.is_none(), "{o:?}");
    assert_eq!(o.exit_code, Some(0));
    assert!(o.log.iter().any(|l| l == "bye"), "{:#?}", o.log);
}

struct HbRun {
    outcome: Outcome,
    /// Guest output lines (runtime diagnostics removed).
    lines: Vec<String>,
    frames: u64,
    last_frame: Option<swrc_runtime::display::Frame>,
    /// Samples played through audout (with the capture sink).
    audio: Vec<i16>,
}

/// Recompiles, builds and runs tests/homebrew/<name>/<name>.nro when it has
/// been built with devkitPro (`make -C tests/homebrew/<name>`). `before` runs
/// just before the program starts. Returns None when the program or a C
/// compiler is unavailable.
fn run_homebrew_with(name: &str, args: &[&str], sdmc: Option<&std::path::Path>, before: impl FnOnce(&swrc_runtime::services::System)) -> Option<HbRun> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/homebrew").join(name);
    let Ok(nro) = std::fs::read(root.join(format!("{name}.nro"))) else {
        not_run(Missing::Homebrew, &format!("tests/homebrew/{name}/{name}.nro not built (tools/build_homebrew.sh)"));
        return None;
    };
    let out = recompile(&nro, &Config::default()).unwrap();
    static RUN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("swrc-hb-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_output(&out, &dir).unwrap();
    let module = dir.join(compile::module_file_name(name));
    let sources = compile::module_sources(&dir).unwrap();
    if let Err(e) = compile::build(&dir, &sources, &module, compile::Kind::SharedLibrary, 1) {
        if e.to_string().contains("no C compiler found") {
            not_run(Missing::CCompiler, &e.to_string());
            return None;
        }
        panic!("{e}");
    }
    let _one = one_runtime();
    let rt = Runtime::load(&module, &dir.join("swrc_image.bin")).unwrap();
    // Like `swrc run`: the program's own NRO at its argv[0] path (for RomFS).
    rt.kernel().configure(&swrc_runtime::HostConfig {
        sdmc_root: sdmc.map(|p| p.to_path_buf()).unwrap_or_else(|| dir.join("sdmc")),
        sd_overlays: vec![(format!("/switch/{name}.nro"), root.join(format!("{name}.nro")))],
        save_root: dir.join("save"),
        romfs: Some(root.join(format!("{name}.romfs"))).filter(|p| p.is_file()),
        mods: Vec::new(),
        shared_fonts: Some(root.join("shared_font")).filter(|p| p.is_dir()),
    });
    let system = rt.kernel().registry.system.clone();
    system.display.pace.store(false, std::sync::atomic::Ordering::Relaxed);
    // Tests never play sound; they record what would have been played.
    system.set_audio_sink(swrc_runtime::audio::Sink::Capture);
    before(&system);
    let mut argv = vec![format!("sdmc:/switch/{name}.nro")];
    argv.extend(args.iter().map(|s| s.to_string()));
    let o = rt
        .run(&LaunchOptions {
            args: argv,
            ..Default::default()
        })
        .unwrap();
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.fatal.is_none(), "{o:#?}");
    assert_eq!(out.report.unimplemented_total, 0, "{:#?}", out.report.unimplemented_by_class);
    let lines = o.log.iter().filter(|l| !l.starts_with('[')).cloned().collect();
    Some(HbRun {
        outcome: o,
        lines,
        frames: system.display.frames.load(std::sync::atomic::Ordering::Relaxed),
        last_frame: system.display.last_frame(),
        audio: system.audio_out.lock().unwrap().as_ref().map(|a| a.captured()).unwrap_or_default(),
    })
}

/// Recompiles tests/homebrew/<name>/exefs (NSO modules and main.npdm, as
/// `swrc extract` writes a title's ExeFS) into one program, builds and runs
/// it as a Horizon process. `before` sees the runtime just before it starts.
fn run_exefs(name: &str, before: impl FnOnce(&Runtime)) -> Option<(Outcome, Vec<String>, u64)> {
    let exefs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/homebrew")
        .join(name)
        .join("exefs");
    let Ok(modules) = swrc_recomp::read_exefs(&exefs) else {
        not_run(Missing::Homebrew, &format!("tests/homebrew/{name}/exefs not built (tools/build_homebrew.sh)"));
        return None;
    };
    let refs: Vec<(String, &[u8])> = modules.iter().map(|(n, b)| (n.clone(), b.as_slice())).collect();
    let out = swrc_recomp::recompile_set(&refs, &Config::default()).unwrap();
    let dir = std::env::temp_dir().join(format!("swrc-exefs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_output(&out, &dir).unwrap();
    std::fs::copy(exefs.join("main.npdm"), dir.join("main.npdm")).unwrap();
    let module = dir.join(compile::module_file_name(name));
    let sources = compile::module_sources(&dir).unwrap();
    if let Err(e) = compile::build(&dir, &sources, &module, compile::Kind::SharedLibrary, 1) {
        if e.to_string().contains("no C compiler found") {
            not_run(Missing::CCompiler, &e.to_string());
            return None;
        }
        panic!("{e}");
    }
    let _one = one_runtime();
    let rt = Runtime::load(&module, &dir.join("swrc_image.bin")).unwrap();
    rt.kernel().configure(&swrc_runtime::HostConfig {
        sdmc_root: dir.join("sdmc"),
        save_root: dir.join("save"),
        ..Default::default()
    });
    before(&rt);
    let o = rt.run(&LaunchOptions::default()).unwrap();
    let program_id = rt.kernel().program_id;
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.fatal.is_none(), "{o:#?}");
    assert_eq!(out.report.unimplemented_total, 0, "{:#?}", out.report.unimplemented_by_class);
    assert!(out.report.imports.is_empty(), "unresolved imports: {:?}", out.report.imports);
    let lines = o.log.iter().filter(|l| !l.starts_with('[')).cloned().collect();
    Some((o, lines, program_id))
}

/// The services a retail title's SDK uses at startup, through libnx:
/// accounts and the preselected user, nifm (offline), pctl, the shared font
/// (a synthetic font file standing in for a console's), psm, csrng, the
/// program's RomFS via OpenDataStorageByCurrentProcess, and save data.
#[test]
fn real_libnx_sdk_services() {
    let Some((o, lines)) = run_homebrew("sdksvc", &[], None) else { return };
    assert_eq!(
        lines,
        [
            "acc: 1 user(s), preselected yes, nickname Player",
            "nifm: offline",
            "pctl: restricted 0",
            "pl: standard font 8 bytes, starts SW",
            "psm: battery 100%",
            "csrng: random bytes",
            "romfs: Hello from the RomFS image",
            "save: chapter 2",
        ]
    );
    assert_eq!(o.exit_code, Some(0));
}

/// fatal:u stops the program and reports the error code as the console shows it.
#[test]
fn real_libnx_fatal_error() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/homebrew/sdksvc/sdksvc.nro");
    if !root.is_file() {
        not_run(Missing::Homebrew, "tests/homebrew/sdksvc not built (tools/build_homebrew.sh)");
        return;
    }
    let r = std::panic::catch_unwind(|| run_homebrew("sdksvc", &["fatal"], None));
    let msg = match r {
        Err(e) => e.downcast_ref::<String>().cloned().unwrap_or_default(),
        Ok(_) => panic!("the program did not stop with a fatal error"),
    };
    assert!(msg.contains("fatal error 2162-0005"), "{msg}");
}

/// A retail-style program of three NSO modules (rtld, main, sdk): started as
/// a Horizon process, our test rtld finds the modules by walking memory with
/// svcQueryMemory, links them (PLT calls, data imports, relative relocations)
/// and calls nnMain, which exercises every kind of link.
#[test]
fn retail_style_modules_link_and_run() {
    let Some((o, lines, program_id)) = run_exefs("retail", |_| {}) else { return };
    assert_eq!(
        lines,
        [
            "rtld: found 3 modules",
            "main: hello from the main module",
            "main: sdk_magic = 1493",
            "main: sdk_call(triple, 13) = 40",
            "main: sdk_apply(1, 7) = 49",
            "main: sdk_next() = 2",
        ]
    );
    assert_eq!(o.exit_code, Some(0));
    assert_eq!(program_id, 0x0100_0000_0053_4c00, "program ID from main.npdm");
}

fn run_homebrew(name: &str, args: &[&str], sdmc: Option<&std::path::Path>) -> Option<(Outcome, Vec<String>)> {
    run_homebrew_with(name, args, sdmc, |_| {}).map(|r| (r.outcome, r.lines))
}

/// newlib startup, heap, printf and argv through the loader.
#[test]
fn real_libnx_hello() {
    let Some((o, lines)) = run_homebrew("hello", &["one", "two"], None) else {
        return;
    };
    assert_eq!(
        lines,
        ["hello from libnx", "argc=3 argv0=sdmc:/switch/hello.nro", "heap ok, sum=6048, pi~3.142"]
    );
    assert_eq!(o.exit_code, Some(0));
}

/// libnx's default __appInit as an application: sm, apm, appletOE, hid, time, fsp-srv.
#[test]
fn real_libnx_default_init() {
    let sd = std::env::temp_dir().join(format!("swrc-hb-appinit-sd-{}", std::process::id()));
    let Some((o, lines)) = run_homebrew("appinit", &[], Some(&sd)) else { return };
    let _ = std::fs::remove_dir_all(&sd);
    assert_eq!(lines.len(), 2, "{lines:#?}");
    assert_eq!(lines[0], "appinit: services initialised");
    assert!(lines[1].starts_with("appinit: tick=") && lines[1].ends_with("hos=15.0.1"), "{lines:#?}");
    assert_eq!(o.exit_code, Some(0));
}

/// time, SD card files and directories, and the pad API through hid.
#[test]
fn real_libnx_services() {
    let sd = std::env::temp_dir().join(format!("swrc-hb-services-sd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sd);
    std::fs::create_dir_all(sd.join("swrc")).unwrap();
    std::fs::write(
        sd.join("swrc/in.txt"),
        "hello from the host
",
    )
    .unwrap();
    let Some((o, lines)) = run_homebrew("services", &[], Some(&sd)) else {
        let _ = std::fs::remove_dir_all(&sd);
        return;
    };
    let written = std::fs::read_to_string(sd.join("swrc/out.txt")).unwrap_or_default();
    let tmp_gone = !sd.join("swrc/tmp.bin").exists();
    let _ = std::fs::remove_dir_all(&sd);
    assert_eq!(
        lines,
        [
            "time: rc=0 recent=1 agree=1",
            "fs: read 'hello from the host'",
            "fs: wrote out.txt size=21",
            "fs: remove tmp=0",
            "fs: dir has 3: in.txt out.txt sub",
            "hid: buttons=0",
        ]
    );
    assert_eq!(
        written,
        "written by the guest
"
    );
    assert!(tmp_gone);
    assert_eq!(o.exit_code, Some(0));
}

/// libnx framebuffer through vi, the binder buffer queue and nvmap; every
/// pixel encodes its coordinates, so this checks block-linear decoding exactly.
#[test]
fn real_libnx_framebuffer() {
    let Some(r) = run_homebrew_with("fbtest", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.frames, 2);
    let f = r.last_frame.unwrap();
    assert_eq!((f.width, f.height), (1280, 720));
    let mut bad = 0;
    for y in 0..720u32 {
        for x in 0..1280u32 {
            let want = [x as u8, y as u8, (((x >> 8) & 0xf) | (((y >> 8) & 0xf) << 4)) as u8, 255];
            if f.pixel(x, y) != want {
                bad += 1;
            }
        }
    }
    assert_eq!(bad, 0, "pixels differ from the drawn pattern");
}

fn count(f: &swrc_runtime::display::Frame, y0: u32, y1: u32, pred: impl Fn([u8; 4]) -> bool) -> usize {
    (y0..y1)
        .flat_map(|y| (0..f.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pred(f.pixel(x, y)))
        .count()
}

/// The libnx console: text rendered into the framebuffer (RGB565).
#[test]
fn real_libnx_console() {
    let Some(r) = run_homebrew_with("console", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.frames, 3);
    let f = r.last_frame.unwrap();
    // Row 0: "Hello, Switch!" in light grey; row 2: the green line.
    let white = count(&f, 0, 16, |p| p[0] > 150 && p[1] > 150 && p[2] > 150);
    let green = count(&f, 32, 48, |p| p[1] > 100 && p[0] < 50 && p[2] < 50);
    assert!(white > 150, "white text pixels: {white}");
    assert!(green > 300, "green text pixels: {green}");
    assert_eq!(count(&f, 100, 720, |p| p != [0, 0, 0, 255]), 0, "rest of the screen is black");
}

/// Closing the window sends an exit request; appletMainLoop() then returns
/// false and the program exits on its own.
#[test]
fn exit_request_ends_main_loop() {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let d = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60));
        if !d.load(std::sync::atomic::Ordering::SeqCst) {
            eprintln!("exit request was not honoured: the guest is still running");
            std::process::exit(1);
        }
    });
    let r = run_homebrew_with("console", &["--loop"], None, |sys| sys.request_exit());
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let Some(r) = r else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert!(r.frames <= 1, "{} frames", r.frames);
}

/// Guest threads: a contended libnx Mutex, a CondVar ping-pong, joins, sleep.
#[test]
fn real_libnx_threads() {
    let Some(r) = run_homebrew_with("threads", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.lines, ["threads: counter=4000", "threads: ping-pong done, turn=0", "threads: sleep ok=1"]);
}

/// Host controller state reaches libnx's pad API through hid shared memory.
#[test]
fn real_libnx_input() {
    use swrc_runtime::input::{STICK_MAX, button};
    let Some(r) = run_homebrew_with("input", &[], None, |sys| sys.input.set(button::A | button::RIGHT, (STICK_MAX, 0), (0, 0))) else {
        return;
    };
    assert_eq!(r.outcome.exit_code, Some(0));
    // A | Right | the left stick's "right" pseudo button.
    assert_eq!(r.lines, ["input: connected=1 buttons=44001 stick=32767,0"]);
}

/// The NRO's embedded RomFS, mounted by libnx from the program's own file.
#[test]
fn real_libnx_romfs() {
    let Some(r) = run_homebrew_with("romfs", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(
        r.lines,
        [
            "romfs: init rc=0",
            "romfs: hello.txt='hello from romfs'",
            "romfs: numbers.bin size=1024 sum=130560",
            "romfs: root: . .. data hello.txt",
        ]
    );
}

/// audout: three buffers of a 440 Hz sine are played in order and released.
#[test]
fn real_libnx_audio() {
    let Some(r) = run_homebrew_with("audio", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.lines, ["audio: rate=48000 channels=2 released=3 in_order=1 played=14400"]);
    assert_eq!(r.audio.len(), 14400 * 2);
    let left: Vec<i16> = r.audio.iter().step_by(2).copied().collect();
    let right: Vec<i16> = r.audio.iter().skip(1).step_by(2).copied().collect();
    assert_eq!(left, right);
    let peak = left.iter().map(|v| v.unsigned_abs()).max().unwrap();
    assert!((9900..=10000).contains(&peak), "peak {peak}");
    // 440 Hz for 0.3 s: 264 sign changes.
    let crossings = left.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
    assert!((262..=266).contains(&crossings), "{crossings} zero crossings");
}

/// deko3d without shaders: macros run by the MME interpreter clear the
/// swapchain images on the emulated 3D engine; every pixel is checked.
#[test]
fn real_deko3d_clear() {
    let Some(r) = run_homebrew_with("dekoclear", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.lines, ["dekoclear: presented 3 frames"]);
    assert_eq!(r.frames, 3);
    let f = r.last_frame.unwrap();
    assert_eq!((f.width, f.height), (1280, 720));
    let wrong = f.rgba.chunks(4).filter(|p| *p != [191, 64, 128, 255]).count();
    assert_eq!(wrong, 0, "pixels differ from the clear colour");
}

/// deko3d draws through the software rasteriser: vertex buffers (float and
/// unorm attributes), an index buffer, push constants into a uniform buffer,
/// perspective-correct varyings and back-face culling. The frame is compared
/// with an independent reference; pixels whose centre lies on an edge are
/// skipped (fill-rule ties).
#[test]
fn real_deko3d_triangles() {
    let Some(r) = run_homebrew_with("dekotri", &[], None, |_| {}) else { return };
    assert_eq!(r.outcome.exit_code, Some(0));
    assert_eq!(r.lines, ["dekotri: presented 3 frames"]);
    let f = r.last_frame.unwrap();
    assert_eq!((f.width, f.height), (1280, 720));
    // (x, y, w) and colour per vertex, as in tests/homebrew/dekotri/source/main.c.
    type V = ([f32; 3], [f32; 3]);
    let (r_, g_, b_, w_) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 1.0]);
    let quad: [V; 4] = [([-0.9, -0.6, 1.0], r_), ([-0.1, -0.6, 3.0], g_), ([-0.1, 0.6, 1.0], b_), ([-0.9, 0.6, 3.0], w_)];
    let tinted: [V; 3] = [([0.1, -0.6, 1.0], w_), ([0.9, -0.6, 1.0], w_), ([0.5, 0.2, 1.0], w_)];
    let tris: [([V; 3], [f32; 3]); 3] = [
        ([quad[0], quad[1], quad[2]], [1.0; 3]),
        ([quad[0], quad[2], quad[3]], [1.0; 3]),
        (tinted, [0.5, 1.0, 0.25]),
    ];
    let screen = |p: [f32; 3]| ((p[0] + 1.0) * 640.0, (1.0 - p[1]) * 360.0);
    let mut checked = 0;
    let mut wrong = Vec::new();
    for y in 0..720u32 {
        'px: for x in 0..1280u32 {
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let mut expect = [0u8, 0, 0];
            for (t, tint) in &tris {
                let s = t.map(|v| screen(v.0));
                let e = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (cy - a.1) - (b.1 - a.1) * (cx - a.0);
                let area = (s[1].0 - s[0].0) * (s[2].1 - s[0].1) - (s[1].1 - s[0].1) * (s[2].0 - s[0].0);
                let l = [e(s[1], s[2]) / area, e(s[2], s[0]) / area, e(s[0], s[1]) / area];
                if l.iter().any(|v| v.abs() < 2e-3) {
                    continue 'px;
                }
                if l.iter().all(|v| *v > 0.0) {
                    let lw: Vec<f32> = (0..3).map(|i| l[i] / t[i].0[2]).collect();
                    let sum: f32 = lw.iter().sum();
                    expect = std::array::from_fn(|c| {
                        let v = (0..3).map(|i| lw[i] * t[i].1[c]).sum::<f32>() / sum * tint[c];
                        (v.clamp(0.0, 1.0) * 255.0).round() as u8
                    });
                }
            }
            checked += 1;
            let got = f.pixel(x, y);
            if (0..3).any(|c| got[c].abs_diff(expect[c]) > 1) || got[3] != 255 {
                wrong.push((x, y, got, expect));
            }
        }
    }
    assert!(checked > 900_000, "only {checked} pixels checked");
    assert!(wrong.is_empty(), "{} pixels differ, first: {:?}", wrong.len(), &wrong[..wrong.len().min(5)]);
    // The clockwise triangle was culled and the tinted one drawn.
    assert_eq!(f.pixel(960, 100), [0, 0, 0, 255]);
    assert_eq!(f.pixel(960, 400), [128, 255, 64, 255]);
}
