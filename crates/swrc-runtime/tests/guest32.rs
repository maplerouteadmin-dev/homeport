//! A hand-assembled 32-bit (A32) program, recompiled by the a32 path, built
//! with the host C compiler and run on the runtime as a 32-bit process:
//! process start registers, the address space below 4 GB, the SVC32
//! register shuffle, TPIDRURO and a second thread. Skips when no C compiler
//! is available.

use std::collections::HashMap;
use std::path::PathBuf;
use swrc_recomp::{Config, compile, write_output};
use swrc_runtime::{LaunchOptions, Runtime};

const BASE: u32 = 0x20_0000;
const CODE: u32 = BASE + 0x100;
const HEAP: u32 = 0x4000_0000;

struct Asm {
    words: Vec<u32>,
    labels: HashMap<&'static str, u32>,
}

impl Asm {
    fn pc(&self) -> u32 {
        CODE + 4 * self.words.len() as u32
    }
    fn e(&mut self, w: u32) {
        self.words.push(w);
    }
    fn label(&mut self, n: &'static str) {
        let pc = self.pc();
        self.labels.insert(n, pc);
    }
    fn at(&self, n: &str) -> u32 {
        self.labels.get(n).copied().unwrap_or(0)
    }
    /// movw + movt rd, #v
    fn li(&mut self, rd: u32, v: u32) {
        self.e(0xE300_0000 | (v & 0xF000) << 4 | rd << 12 | (v & 0xFFF));
        self.e(0xE340_0000 | (v >> 28) << 16 | rd << 12 | ((v >> 16) & 0xFFF));
    }
    fn svc(&mut self, imm: u32) {
        self.e(0xEF00_0000 | imm);
    }
    /// cmp rn, rm
    fn cmp(&mut self, cond: u32, rn: u32, rm: u32) {
        self.e(cond << 28 | 0x0150_0000 | rn << 16 | rm);
    }
    /// orreq r8, r8, #(1 << bit)
    fn pass_if_eq(&mut self, bit: u32) {
        // An ARM immediate: imm8 rotated right by 2 * rot.
        let (rot, imm) = match bit {
            0..8 => (0, 1 << bit),
            _ if bit % 2 == 0 => ((32 - bit) / 2, 1),
            _ => ((32 - (bit - 1)) / 2, 2),
        };
        self.e(0x0388_8000 | rot << 8 | imm);
    }
    /// ldr rt, [rn, #off]
    fn ldr(&mut self, rt: u32, rn: u32, off: u32) {
        self.e(0xE590_0000 | rn << 16 | rt << 12 | off);
    }
    /// str rt, [rn, #off]
    fn str(&mut self, rt: u32, rn: u32, off: u32) {
        self.e(0xE580_0000 | rn << 16 | rt << 12 | off);
    }
}

const AL: u32 = 0xE;
const EQ: u32 = 0x0;

fn program(a: &mut Asm) {
    // r10 = the main thread's handle (r1 at entry), r8 = pass bits.
    a.e(0xE1A0_A001); // mov r10, r1
    a.e(0xE3A0_8000); // mov r8, #0
    a.e(0xE3A0_5000 | 0x34); // mov r5, #0x34 (must survive the SVCs)
    a.e(0xE3A0_9000 | 0x56); // mov r9, #0x56

    // 1. SetHeapSize(r1 = 2 MB) -> r0 = 0, r1 = HEAP.
    a.li(1, 0x20_0000);
    a.svc(0x01);
    a.li(6, HEAP);
    a.e(0xE350_0000); // cmp r0, #0
    a.cmp(EQ, 1, 6);
    a.pass_if_eq(0);

    // 2. GetInfo(r1 = 14 stack region, r2 = handle 0, sub-id r0/r3 = 0)
    //    -> r0 = 0, r1:r2 = 0xC0000000:0, r5 unchanged.
    a.e(0xE3A0_0000); // mov r0, #0
    a.e(0xE3A0_100E); // mov r1, #14
    a.e(0xE3A0_2000); // mov r2, #0
    a.e(0xE3A0_3000); // mov r3, #0
    a.svc(0x29);
    a.li(6, 0xC000_0000);
    a.e(0xE350_0000); // cmp r0, #0
    a.cmp(EQ, 1, 6);
    a.pass_if_eq(1);
    a.e(0xE352_0000); // cmp r2, #0
    a.e(0x0355_0034); // cmpeq r5, #0x34
    a.e(0x0359_0056); // cmpeq r9, #0x56
    a.pass_if_eq(2);

    // 3. GetSystemTick -> r0:r1 (the high half is 0 this early).
    a.svc(0x1E);
    a.e(0xE351_0000); // cmp r1, #0
    a.pass_if_eq(3);

    // 4. QueryMemory(r0 = info at HEAP, r2 = our code) -> the module at BASE.
    a.li(7, HEAP);
    a.e(0xE1A0_0007); // mov r0, r7
    a.li(2, CODE);
    a.svc(0x06);
    a.ldr(6, 7, 0);
    a.li(11, BASE);
    a.e(0xE350_0000); // cmp r0, #0
    a.cmp(EQ, 6, 11);
    a.pass_if_eq(4);

    // 5. TPIDRURO = the main thread's TLS, the first slot at 0xE0000000.
    a.e(0xEE1D_6F70); // mrc p15, 0, r6, c13, c0, 3
    a.li(11, 0xE000_0000);
    a.cmp(AL, 6, 11);
    a.pass_if_eq(5);

    // 6. SP at the top of the main stack (0xC0000000 + 1 MB).
    a.li(11, 0xC010_0000);
    a.cmp(AL, 13, 11);
    a.pass_if_eq(6);

    // 7. A thread: CreateThread(priority r0, entry r1, arg r2, stack r3, core r4).
    a.e(0xE3A0_002C); // mov r0, #0x2c
    let entry = a.at("thread");
    a.li(1, entry);
    a.e(0xE3A0_2077); // mov r2, #0x77
    a.li(3, HEAP + 0x10_0000);
    a.e(0xE3E0_4001); // mvn r4, #1 (-2)
    a.svc(0x08);
    a.e(0xE1A0_B001); // mov r11, r1 (handle)
    a.str(11, 7, 0x100); // [HEAP + 0x100] = handle
    a.e(0xE1A0_000B); // mov r0, r11
    a.svc(0x09); // StartThread
    // WaitSynchronization(handles r1, count r2, timeout r0 / r3 = -1).
    a.e(0xE3E0_0000); // mvn r0, #0
    a.e(0xE287_1C01); // add r1, r7, #0x100
    a.e(0xE3A0_2001); // mov r2, #1
    a.e(0xE3E0_3000); // mvn r3, #0
    a.svc(0x18);
    a.e(0xE350_0000); // cmp r0, #0
    a.e(0x0351_0000); // cmpeq r1, #0 (index)
    a.pass_if_eq(7);
    // What the thread saw: r0 = arg, TPIDRURO = the next TLS slot, SP.
    a.ldr(6, 7, 0x200);
    a.e(0xE356_0077); // cmp r6, #0x77
    a.ldr(6, 7, 0x204);
    a.li(11, 0xE000_0200);
    a.cmp(EQ, 6, 11);
    a.ldr(6, 7, 0x208);
    a.li(11, HEAP + 0x10_0000);
    a.cmp(EQ, 6, 11);
    a.pass_if_eq(8);
    // 8. SleepThread(r0:r1 = 1000 ns) returns with registers kept.
    a.e(0xE3A0_0FFA); // mov r0, #1000
    a.e(0xE3A0_1000); // mov r1, #0
    a.svc(0x0B);
    a.e(0xE350_0FFA); // cmp r0, #1000
    a.e(0x0355_0034); // cmpeq r5, #0x34
    a.pass_if_eq(9);

    // Return the bits: main's return ends the process with r0.
    a.e(0xE1A0_0008); // mov r0, r8
    a.e(0xE12F_FF1E); // bx lr

    // The thread: store r0, TPIDRURO and SP at HEAP + 0x200.., return.
    a.label("thread");
    a.li(7, HEAP);
    a.str(0, 7, 0x200);
    a.e(0xEE1D_6F70); // mrc p15, 0, r6, c13, c0, 3
    a.str(6, 7, 0x204);
    a.str(13, 7, 0x208);
    a.e(0xE12F_FF1E); // bx lr (LR = the host return: the thread ends)
}

fn assemble() -> (Vec<u32>, u32) {
    let mut a = Asm { words: vec![], labels: HashMap::new() };
    program(&mut a);
    let labels = a.labels;
    let mut b = Asm { words: vec![], labels };
    program(&mut b);
    let t = b.at("thread");
    (b.words, t)
}

#[test]
fn aarch32_process_start_svcs_and_threads() {
    let (words, thread) = assemble();
    let mut text = vec![0u8; 0x100];
    // b CODE (from BASE: offset (0x100 - 8) / 4)
    text[..4].copy_from_slice(&0xEA00_003Eu32.to_le_bytes());
    for w in &words {
        text.extend_from_slice(&w.to_le_bytes());
    }
    let nro = swrc_formats::nro::build(&text, b"", &[0u8; 16], 0x1000);
    let cfg = Config::parse(&format!("functions = [0x{CODE:x}, 0x{thread:x}]\n")).unwrap();
    let out = swrc_recomp::a32::recomp::recompile_set_with(&[("main".to_string(), &nro[..])], &cfg, &mut |_, _, _| {}).unwrap();
    assert_eq!(out.report.unimplemented_total, 0, "{:#?}", out.report.unimplemented_by_class);
    let dir: PathBuf = std::env::temp_dir().join(format!("swrc-rt-a32-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_output(&out, &dir).unwrap();
    let modules = std::fs::read_to_string(dir.join("swrc_modules.json")).unwrap();
    assert!(modules.contains("nso32"), "{modules}");
    let module = dir.join(compile::module_file_name("guest32"));
    let sources = compile::module_sources(&dir).unwrap();
    if let Err(e) = compile::build(&dir, &sources, &module, compile::Kind::SharedLibrary, 1) {
        let msg = e.to_string();
        if msg.contains("no C compiler found") {
            eprintln!("SKIPPED: {msg}");
            return;
        }
        panic!("{msg}");
    }
    let rt = Runtime::load(&module, &dir.join("swrc_image.bin")).unwrap();
    let outcome = rt.run(&LaunchOptions::default()).unwrap();
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(outcome.fatal.is_none(), "{:?}\n{}", outcome.fatal, outcome.log.join("\n"));
    let bits = outcome.exit_code.unwrap_or(0);
    assert_eq!(bits, 0x3FF, "pass bits {bits:#x} (missing {:#x})\n{}", !bits & 0x3FF, outcome.log.join("\n"));
}
