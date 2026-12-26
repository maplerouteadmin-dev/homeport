//! End-to-end for the 32-bit path: hand-assembled A32 -> a32::image ->
//! a32::analyze -> a32::emit -> host C compiler -> run, checked against
//! expected results. Skips (with a message) when no C compiler is available.

use std::collections::HashMap;
use std::process::Command;
use swrc_formats::nso::{Nso, Segment};
use swrc_recomp::Config;
use swrc_recomp::a32::{analyze, emit, image};

const BASE: u32 = 0x10000;

/// A tiny two-pass assembler: words with label fixups for branches and
/// `adr`, and literal words holding label addresses.
#[derive(Default)]
struct Asm {
    words: Vec<u32>,
    labels: HashMap<&'static str, u32>,
    fixups: Vec<(usize, &'static str, Fix)>,
}

#[derive(Clone, Copy)]
enum Fix {
    /// B/BL (the word's top byte is kept).
    Branch,
    /// add/sub rd, pc, #|label - pc - 8|
    Adr,
    /// The label's address.
    Abs,
    /// The label's offset from another label (for relative tables).
    Rel(&'static str),
}

impl Asm {
    fn pc(&self) -> u32 {
        BASE + 4 * self.words.len() as u32
    }
    fn e(&mut self, w: u32) {
        self.words.push(w);
    }
    fn label(&mut self, n: &'static str) {
        let pc = self.pc();
        self.labels.insert(n, pc);
    }
    fn fix(&mut self, w: u32, n: &'static str, f: Fix) {
        self.fixups.push((self.words.len(), n, f));
        self.words.push(w);
    }
    fn b(&mut self, cond: u32, n: &'static str) {
        self.fix(cond << 28 | 0x0A00_0000, n, Fix::Branch);
    }
    fn bl(&mut self, cond: u32, n: &'static str) {
        self.fix(cond << 28 | 0x0B00_0000, n, Fix::Branch);
    }
    fn adr(&mut self, rd: u32, n: &'static str) {
        self.fix(0xE28F_0000 | rd << 12, n, Fix::Adr);
    }
    fn finish(mut self) -> (Vec<u32>, HashMap<&'static str, u32>) {
        for (i, n, f) in std::mem::take(&mut self.fixups) {
            let t = self.labels[n];
            let pc = BASE + 4 * i as u32;
            let w = &mut self.words[i];
            match f {
                Fix::Branch => *w |= (t.wrapping_sub(pc + 8) >> 2) & 0x00FF_FFFF,
                Fix::Adr => {
                    // add rd, pc, #off, or sub for a label behind.
                    let (off, sub) = if t >= pc + 8 { (t - (pc + 8), false) } else { (pc + 8 - t, true) };
                    assert!(off < 256, "adr too far");
                    if sub {
                        *w = (*w & !0x01E0_0000) | 0x0040_0000;
                    }
                    *w |= off;
                }
                Fix::Abs => *w = t,
                Fix::Rel(base) => *w = t.wrapping_sub(self.labels[base]),
            }
        }
        (self.words, self.labels)
    }
}

const AL: u32 = 0xE;
const EQ: u32 = 0x0;
const NE: u32 = 0x1;
const GE: u32 = 0xA;
const HI: u32 = 0x8;
const LS: u32 = 0x9;

fn c(cond: u32, w: u32) -> u32 {
    (w & 0x0FFF_FFFF) | cond << 28
}
fn mov_i(rd: u32, imm: u32) -> u32 {
    0xE3A0_0000 | rd << 12 | imm
}
fn mov_r(rd: u32, rm: u32) -> u32 {
    0xE1A0_0000 | rd << 12 | rm
}
fn cmp_i(rn: u32, imm: u32) -> u32 {
    0xE350_0000 | rn << 16 | imm
}
fn add_i(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE280_0000 | rn << 16 | rd << 12 | imm
}
fn sub_i(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE240_0000 | rn << 16 | rd << 12 | imm
}
fn add_r(rd: u32, rn: u32, rm: u32) -> u32 {
    0xE080_0000 | rn << 16 | rd << 12 | rm
}
fn push(regs: u32) -> u32 {
    0xE92D_0000 | regs
}
fn pop(regs: u32) -> u32 {
    0xE8BD_0000 | regs
}
const BX_LR: u32 = 0xE12F_FF1E;
const LR: u32 = 1 << 14;
const PC: u32 = 1 << 15;

fn program(a: &mut Asm) {
    // fib(n), iterative, with a conditional return.
    a.label("fib");
    a.e(mov_i(1, 0));
    a.e(mov_i(2, 1));
    a.label("fib_loop");
    a.e(cmp_i(0, 0));
    a.e(c(EQ, mov_r(0, 1)));
    a.e(c(EQ, BX_LR));
    a.e(add_r(3, 1, 2));
    a.e(mov_r(1, 2));
    a.e(mov_r(2, 3));
    a.e(sub_i(0, 0, 1));
    a.b(AL, "fib_loop");

    a.label("inc");
    a.e(add_i(0, 0, 1));
    a.e(BX_LR);

    // A switch as TMS's compiler emits it: adr + ldr + add pc (relative
    // offsets), a call in one case, a default.
    a.label("sw");
    a.e(push(1 << 4 | LR));
    a.e(cmp_i(0, 3));
    a.b(HI, "sw_default");
    a.adr(1, "sw_table");
    a.e(0xE791_2100); // ldr r2, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 2)); // add pc, r1, r2
    a.label("sw_table");
    for n in ["sw0", "sw1", "sw2", "sw3"] {
        a.fix(0, n, Fix::Rel("sw_table"));
    }
    a.label("sw0");
    a.e(mov_i(0, 10));
    a.e(pop(1 << 4 | PC));
    a.label("sw1");
    a.e(mov_i(0, 20));
    a.bl(AL, "inc");
    a.e(pop(1 << 4 | PC));
    a.label("sw2");
    a.e(mov_i(0, 30));
    a.e(pop(1 << 4 | PC));
    a.label("sw3");
    a.e(mov_i(0, 40));
    a.e(pop(1 << 4 | PC));
    a.label("sw_default");
    a.e(mov_i(0, 99));
    a.e(pop(1 << 4 | PC));

    // The classic form: ldrls pc, [pc, r0, lsl #2] with absolute addresses.
    a.label("sw_abs");
    a.e(cmp_i(0, 2));
    a.e(c(LS, 0xE79F_F100)); // ldrls pc, [pc, r0, lsl #2]
    a.b(AL, "swa_default");
    for n in ["swa0", "swa1", "swa2"] {
        a.fix(0, n, Fix::Abs);
    }
    a.label("swa0");
    a.e(mov_i(0, 7));
    a.e(BX_LR);
    a.label("swa1");
    a.e(mov_i(0, 8));
    a.e(BX_LR);
    a.label("swa2");
    a.e(mov_i(0, 9));
    a.e(BX_LR);
    a.label("swa_default");
    a.e(mov_i(0, 0));
    a.e(BX_LR);

    // 64-bit add with carry: r1:r0 += r3:r2.
    a.label("add64");
    a.e(0xE090_0002); // adds r0, r0, r2
    a.e(0xE0A1_1003); // adc r1, r1, r3
    a.e(BX_LR);

    // Sum of r1 pairs of words at r0 (LDM with writeback, subs/bne).
    a.label("sum");
    a.e(push(1 << 4 | 1 << 5 | LR));
    a.e(mov_i(2, 0));
    a.label("sum_loop");
    a.e(0xE8B0_0018); // ldmia r0!, {r3, r4}
    a.e(add_r(2, 2, 3));
    a.e(add_r(2, 2, 4));
    a.e(0xE251_1001); // subs r1, r1, #1
    a.b(NE, "sum_loop");
    a.e(mov_r(0, 2));
    a.e(pop(1 << 4 | 1 << 5 | PC));

    // VFP: (int)sqrtf((float)n * (float)n) = |n|.
    a.label("vfp");
    a.e(0xEE00_0A10); // vmov s0, r0
    a.e(0xEEB8_0AC0); // vcvt.f32.s32 s0, s0
    a.e(0xEE60_0A00); // vmul.f32 s1, s0, s0
    a.e(0xEEB1_1AE0); // vsqrt.f32 s2, s1
    a.e(0xEEBD_1AC1); // vcvt.s32.f32 s2, s2
    a.e(0xEE11_0A10); // vmov r0, s2
    a.e(BX_LR);

    // NEON: vdup.32 q0, r0; vadd.i32 q0, q0, q0; vmov.32 r0, d1[1] = 2n.
    a.label("neon");
    a.e(0xEEA0_0B10);
    a.e(0xF220_0840);
    a.e(0xEE31_0B10);
    a.e(BX_LR);

    // Indirect call through a register, and a conditional call.
    a.label("icall");
    a.e(push(1 << 4 | LR));
    a.adr(1, "inc");
    a.e(0xE12F_FF31); // blx r1
    a.e(cmp_i(0, 5));
    a.bl(GE, "inc");
    a.e(pop(1 << 4 | PC));

    // Literal-pool loads (folded into constants by the emitter).
    a.label("lit_word");
    a.e(0xE59F_0000); // ldr r0, [pc, #0]
    a.e(BX_LR);
    a.e(0x1234_5678);
    a.label("lit_sh");
    a.e(0xE1DF_00F0); // ldrsh r0, [pc, #0]
    a.e(BX_LR);
    a.e(0x0000_8001);
    a.label("lit_b");
    a.e(0xE5DF_0001); // ldrb r0, [pc, #1]
    a.e(BX_LR);
    a.e(0x0000_AB00);
    a.label("lit_d");
    a.e(0xE1CF_00D0); // ldrd r0, r1, [pc, #0]
    a.e(BX_LR);
    a.e(0x1111_1111);
    a.e(0x2222_2222);
    a.label("lit_v");
    a.e(0xED9F_0B01); // vldr d0, [pc, #4]
    a.e(0xEC51_0B10); // vmov r0, r1, d0
    a.e(BX_LR);
    a.e(0x0000_0000);
    a.e(0x3FF0_0000);
    // A conditional literal load.
    a.label("lit_cond");
    a.e(cmp_i(0, 0));
    a.e(c(NE, 0xE59F_0000)); // ldrne r0, [pc, #0]
    a.e(BX_LR);
    a.e(0x0BAD_F00D);

    // An unsupported conditional instruction (mrceq p15, 0, r0, c1, c0, 0)
    // that doesn't run: the code after it does.
    a.label("cond_unimpl");
    a.e(cmp_i(0, 0));
    a.e(0x0E11_0F10);
    a.e(mov_i(0, 1));
    a.e(BX_LR);

    // Switches whose bound the straight-line scan can't see (found through
    // the predecessor blocks after the walk; see a32::switches).
    // The bound is in the block that branches to the switch: cmp; bls.
    a.label("sw_pred");
    a.e(cmp_i(0, 2));
    a.b(LS, "swp_go");
    a.e(mov_i(0, 99));
    a.e(BX_LR);
    a.label("swp_go");
    a.adr(1, "swp_table");
    a.e(0xE791_0100); // ldr r0, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 0)); // add pc, r1, r0
    a.label("swp_table");
    for n in ["swp0", "swp1", "swp2"] {
        a.fix(0, n, Fix::Rel("swp_table"));
    }
    for (n, v) in [("swp0", 11), ("swp1", 12), ("swp2", 13)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }

    // The compare is on a shifted copy: lsr r3, r0, #1; cmp r3, #1; bhi
    // (4 cases).
    a.label("sw_lsr");
    a.e(0xE1A0_30A0); // mov r3, r0, lsr #1
    a.e(cmp_i(3, 1));
    a.b(HI, "swl_default");
    a.adr(1, "swl_table");
    a.e(0xE791_2100); // ldr r2, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 2));
    a.label("swl_table");
    for n in ["swl0", "swl1", "swl2", "swl3"] {
        a.fix(0, n, Fix::Rel("swl_table"));
    }
    for (n, v) in [("swl0", 21), ("swl1", 22), ("swl2", 23), ("swl3", 24), ("swl_default", 98)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }

    // Against a register constant: movw r7, #2; cmp r0, r7; bhi (3 cases).
    a.label("sw_reg");
    a.e(0xE300_7002); // movw r7, #2
    a.e(0xE150_0007); // cmp r0, r7
    a.b(HI, "swr_default");
    a.adr(1, "swr_table");
    a.e(0xE791_2100); // ldr r2, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 2));
    a.label("swr_table");
    for n in ["swr0", "swr1", "swr2"] {
        a.fix(0, n, Fix::Rel("swr_table"));
    }
    for (n, v) in [("swr0", 31), ("swr1", 32), ("swr2", 33), ("swr_default", 97)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }

    // A masked index with a sign check: sbfx r1, r0, #0, #2; cmp r1, #0;
    // blt default; and r0, r0, #3 -- the mask allows 4 cases, the table
    // holds the 2 the sign check lets through.
    a.label("sw_mask");
    a.e(0xE7A1_1050); // sbfx r1, r0, #0, #2
    a.e(cmp_i(1, 0));
    a.b(0xB, "swm_default");
    a.e(0xE200_0003); // and r0, r0, #3
    a.adr(1, "swm_table");
    a.e(0xE791_0100); // ldr r0, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 0));
    a.label("swm_table");
    for n in ["swm0", "swm1"] {
        a.fix(0, n, Fix::Rel("swm_table"));
    }
    for (n, v) in [("swm0", 41), ("swm1", 42), ("swm_default", 96)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }

    // A 64-bit index r1:r0: rsbs r2, r0, #2; rscs r3, r1, #0; blo default.
    a.label("sw_64");
    a.e(0xE270_2002); // rsbs r2, r0, #2
    a.e(0xE2F1_3000); // rscs r3, r1, #0
    a.b(0x3, "sw64_default");
    a.adr(1, "sw64_table");
    a.e(0xE791_0100); // ldr r0, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 0));
    a.label("sw64_table");
    for n in ["sw64_0", "sw64_1", "sw64_2"] {
        a.fix(0, n, Fix::Rel("sw64_table"));
    }
    for (n, v) in [("sw64_0", 51), ("sw64_1", 52), ("sw64_2", 53), ("sw64_default", 95)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }

    // No bound at all (the index comes from memory): the table is taken
    // by its shape, up to its first case.
    a.label("sw_shape");
    a.e(0xE590_0000); // ldr r0, [r0]
    a.adr(1, "sws_table");
    a.e(0xE791_0100); // ldr r0, [r1, r0, lsl #2]
    a.e(add_r(15, 1, 0));
    a.label("sws_table");
    for n in ["sws0", "sws1", "sws2"] {
        a.fix(0, n, Fix::Rel("sws_table"));
    }
    for (n, v) in [("sws0", 61), ("sws1", 62), ("sws2", 63)] {
        a.label(n);
        a.e(mov_i(0, v));
        a.e(BX_LR);
    }
}

#[test]
fn recompiled_a32_matches_reference() {
    let mut a = Asm::default();
    program(&mut a);
    let (words, labels) = a.finish();
    let mut text = Vec::new();
    for w in &words {
        text.extend_from_slice(&w.to_le_bytes());
    }
    let nso = Nso {
        text: Segment { memory_offset: 0, bytes: text },
        rodata: Segment { memory_offset: 4 * words.len() as u32, bytes: Vec::new() },
        data: Segment { memory_offset: 4 * words.len() as u32, bytes: Vec::new() },
        bss_size: 0,
        module_id: [0; 32],
    };
    let img = image::from_module(&nso, BASE).unwrap();
    let names = ["fib", "sw", "sw_abs", "add64", "sum", "vfp", "neon", "icall", "sw_pred", "sw_lsr", "sw_reg", "sw_mask", "sw_64", "sw_shape", "lit_word", "lit_sh", "lit_b", "lit_d", "lit_v", "lit_cond", "cond_unimpl"];
    let entries: Vec<String> = names.iter().map(|n| format!("0x{:x}", labels[n])).collect();
    let cfg = Config::parse(&format!("functions = [{}]\n", entries.join(", "))).unwrap();
    let prog = analyze::analyze(&img, &cfg);
    // Only the mrceq of cond_unimpl is unsupported.
    let unimpl: Vec<u64> = prog.functions.values().flat_map(|f| f.insns.iter().filter(|(_, l)| l.unimpl.is_some()).map(|(a, _)| *a)).collect();
    assert_eq!(unimpl, vec![labels["cond_unimpl"] as u64 + 4], "{:?}", prog.unimpl_counts());
    assert!(prog.unresolved_indirect_jumps.is_empty(), "{:x?}", prog.unresolved_indirect_jumps);

    let dir = std::env::temp_dir().join(format!("swrc-a32-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (files, _) = emit::generate(&prog, &img, 20_000, None).unwrap();
    for f in &files {
        emit::write_file(&dir, f);
    }
    // The literal loads became constants (no memory read).
    let c_text: String = files.iter().filter(|f| f.path.starts_with("swrc_funcs_")).map(|f| String::from_utf8_lossy(&f.contents).into_owned()).collect();
    for k in ["c->x[0] = (uint32_t)(0x12345678u);", "c->x[0] = (uint32_t)(0xffff8001u);", "c->x[0] = (uint32_t)(0xabu);", "c->x[1] = (uint32_t)(0x22222222u);", "= 0x3ff0000000000000ull;", "if (swrc_cond(c, 1)) { c->x[0] = (uint32_t)(0xbadf00du); }"] {
        assert!(c_text.contains(k), "missing folded literal {k}");
    }

    // (function, r0, r1, expected r0, or r1:r0 when `wide`)
    let cases: Vec<(&str, u32, u32, u64, bool)> = vec![
        ("fib", 0, 0, 0, false),
        ("fib", 10, 0, 55, false),
        ("fib", 40, 0, 102_334_155, false),
        ("sw", 0, 0, 10, false),
        ("sw", 1, 0, 21, false),
        ("sw", 2, 0, 30, false),
        ("sw", 3, 0, 40, false),
        ("sw", 9, 0, 99, false),
        ("sw_abs", 1, 0, 8, false),
        ("sw_abs", 2, 0, 9, false),
        ("sw_abs", 3, 0, 0, false),
        ("add64", 0xFFFF_FFFF, 1, 0x3_0000_0001, true),
        ("sum", 0x8_0000, 4, (1..=8).sum::<u64>(), false),
        ("vfp", (-12i32) as u32, 0, 12, false),
        ("neon", 21, 0, 42, false),
        ("icall", 1, 0, 2, false),
        ("icall", 4, 0, 6, false),
        ("sw_pred", 0, 0, 11, false),
        ("sw_pred", 2, 0, 13, false),
        ("sw_pred", 3, 0, 99, false),
        ("sw_lsr", 0, 0, 21, false),
        ("sw_lsr", 3, 0, 24, false),
        ("sw_lsr", 4, 0, 98, false),
        ("sw_reg", 1, 0, 32, false),
        ("sw_reg", 2, 0, 33, false),
        ("sw_reg", 3, 0, 97, false),
        ("sw_mask", 0, 0, 41, false),
        ("sw_mask", 5, 0, 42, false),
        ("sw_mask", 2, 0, 96, false),
        ("sw_64", 0, 0, 51, false),
        ("sw_64", 2, 0, 53, false),
        ("sw_64", 1, 1, 95, false),
        ("sw_64", 3, 0, 95, false),
        // r0 points at the words 1, 2 (at 0x80000, 0x80004).
        ("sw_shape", 0x8_0000, 0, 62, false),
        ("sw_shape", 0x8_0004, 0, 63, false),
        ("lit_word", 0, 0, 0x1234_5678, false),
        ("lit_sh", 0, 0, 0xFFFF_8001, false),
        ("lit_b", 0, 0, 0xAB, false),
        ("lit_d", 0, 0, 0x2222_2222_1111_1111, true),
        ("lit_v", 0, 0, 0x3FF0_0000_0000_0000, true),
        ("lit_cond", 0, 0, 0, false),
        ("lit_cond", 5, 0, 0x0BAD_F00D, false),
        ("cond_unimpl", 5, 0, 1, false),
    ];
    let mut main = String::from(
        "#include \"swrc_funcs.h\"\n#include <stdio.h>\n#include <stdlib.h>\n\
         static uint8_t *m;\n\
         static uint64_t run(uint64_t fn, uint32_t a0, uint32_t a1, uint32_t a3, int wide) {\n\
           static SwrcCpu c; memset(&c, 0, sizeof c);\n\
           c.x[0] = a0; c.x[1] = a1; c.x[2] = 2; c.x[3] = a3; c.x[13] = 0xF0000; c.x[14] = 0xDEAD0;\n\
           SwrcFn f = swrc_lookup(fn);\n\
           if (!f) { printf(\"missing %llx\\n\", (unsigned long long)fn); exit(2); }\n\
           f(&c, m);\n\
           if ((uint32_t)c.x[15] != 0xDEAD0u || c.unwind) { printf(\"bad return %llx\\n\", (unsigned long long)c.x[15]); exit(4); }\n\
           return wide ? ((uint32_t)c.x[0] | ((uint64_t)(uint32_t)c.x[1] << 32)) : (uint32_t)c.x[0];\n}\n\
         int main(void) {\n\
           FILE *fp; m = calloc(0x100000, 1);\n\
           fp = fopen(\"swrc_image.bin\", \"rb\");\n\
           if (!fp || fread(m + SWRC_IMAGE_BASE, 1, SWRC_IMAGE_SIZE, fp) != SWRC_IMAGE_SIZE) return 3;\n\
           fclose(fp);\n\
           for (uint32_t i = 0; i < 8; i++) swrc_st32(m, 0x80000 + 4 * i, i + 1);\n",
    );
    for (name, a0, a1, _, wide) in &cases {
        // add64: r3:r2 = 1:2 (r2 = 2 is set for every case).
        main += &format!(
            "  printf(\"%llu\\n\", (unsigned long long)run(0x{:x}ull, 0x{a0:x}u, 0x{a1:x}u, {}, {}));\n",
            labels[name],
            if *name == "add64" { 1 } else { 0 },
            *wide as u8
        );
    }
    main += "  return 0;\n}\n";
    std::fs::write(dir.join("test_main.c"), main).unwrap();

    let mut sources: Vec<String> = files.iter().filter(|f| f.path.ends_with(".c")).map(|f| f.path.clone()).collect();
    sources.push("test_main.c".into());
    let exe = dir.join(if cfg!(windows) { "a32e2e.exe" } else { "a32e2e" });
    if let Err(e) = swrc_recomp::compile::build(&dir, &sources, &exe, swrc_recomp::compile::Kind::Executable, 2) {
        let msg = e.to_string();
        if msg.contains("no C compiler found") {
            eprintln!("SKIPPED: {msg}");
            return;
        }
        panic!("{msg}");
    }
    let run = Command::new(&exe).current_dir(&dir).output().unwrap();
    assert!(run.status.success(), "exit {:?}\n{}", run.status, String::from_utf8_lossy(&run.stdout));
    let got: Vec<u64> = String::from_utf8_lossy(&run.stdout).lines().map(|l| l.trim().parse().unwrap()).collect();
    let want: Vec<u64> = cases.iter().map(|c| c.3).collect();
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        assert_eq!(g, w, "case {i} ({} {:#x})", cases[i].0, cases[i].1);
    }
    assert_eq!(got.len(), want.len());
    let _ = std::fs::remove_dir_all(&dir);
}
