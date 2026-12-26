//! End-to-end: hand-assembled AArch64 -> synthetic NRO -> C -> host compiler -> run.
//! Skips (with a message) when no C compiler is available.

use std::collections::HashMap;
use std::process::Command;
use swrc_recomp::{Config, recompile, write_output};

const BASE: u64 = 0x10000;
const CODE: u64 = BASE + 0x100;

struct Asm {
    words: Vec<u32>,
    labels: HashMap<&'static str, u64>,
}

impl Asm {
    fn pc(&self) -> u64 {
        CODE + 4 * self.words.len() as u64
    }
    fn e(&mut self, w: u32) {
        self.words.push(w);
    }
    fn label(&mut self, n: &'static str) {
        let pc = self.pc();
        self.labels.insert(n, pc);
    }
    fn at(&self, n: &str) -> u64 {
        *self.labels.get(n).unwrap_or(&self.pc())
    }
    fn off(&self, n: &str) -> i64 {
        (self.at(n) as i64 - self.pc() as i64) / 4
    }
    fn b(&mut self, n: &str) {
        let o = self.off(n) as u32 & 0x03ff_ffff;
        self.e(0x1400_0000 | o)
    }
    fn bl(&mut self, n: &str) {
        let o = self.off(n) as u32 & 0x03ff_ffff;
        self.e(0x9400_0000 | o)
    }
    fn cb(&mut self, base: u32, rt: u32, n: &str) {
        let o = self.off(n) as u32 & 0x7ffff;
        self.e(base | (o << 5) | rt)
    }
    fn adr(&mut self, rd: u32, n: &str) {
        let d = self.at(n) as i64 - self.pc() as i64;
        let d = d as u32;
        self.e(0x1000_0000 | ((d & 3) << 29) | (((d >> 2) & 0x7ffff) << 5) | rd)
    }
}

fn assemble(f: impl Fn(&mut Asm)) -> (Vec<u32>, HashMap<&'static str, u64>) {
    let mut a = Asm {
        words: vec![],
        labels: HashMap::new(),
    };
    f(&mut a);
    let mut b = Asm {
        words: vec![],
        labels: a.labels,
    };
    f(&mut b);
    (b.words, b.labels)
}

// Encoders for non-branch instructions.
const RET: u32 = 0xD65F_03C0;
fn movz(sf: u32, rd: u32, imm: u32, hw: u32) -> u32 {
    (sf << 31) | 0x5280_0000 | (hw << 21) | (imm << 5) | rd
}
fn movk(sf: u32, rd: u32, imm: u32, hw: u32) -> u32 {
    (sf << 31) | 0x7280_0000 | (hw << 21) | (imm << 5) | rd
}
fn add_i(rd: u32, rn: u32, imm: u32) -> u32 {
    0x9100_0000 | (imm << 10) | (rn << 5) | rd
}
fn sub_i(rd: u32, rn: u32, imm: u32) -> u32 {
    0xD100_0000 | (imm << 10) | (rn << 5) | rd
}
fn add_r(sf: u32, rd: u32, rn: u32, rm: u32, lsl: u32) -> u32 {
    (sf << 31) | 0x0B00_0000 | (rm << 16) | (lsl << 10) | (rn << 5) | rd
}
fn mov(rd: u32, rm: u32) -> u32 {
    0xAA00_03E0 | (rm << 16) | rd
}
fn ld1_q(rt: u32, rn: u32) -> u32 {
    0x4C40_7000 | (rn << 5) | rt
}
fn str_q(rt: u32, rn: u32, offset: u32) -> u32 {
    0x3D80_0000 | ((offset / 16) << 10) | (rn << 5) | rt
}

fn program(a: &mut Asm) {
    // fib(n): iterative
    a.label("fib");
    a.e(movz(1, 1, 0, 0));
    a.e(movz(1, 2, 1, 0));
    a.cb(0xB400_0000, 0, "fib_done");
    a.label("fib_loop");
    a.e(add_r(1, 3, 1, 2, 0));
    a.e(mov(1, 2));
    a.e(mov(2, 3));
    a.e(sub_i(0, 0, 1));
    a.cb(0xB500_0000, 0, "fib_loop");
    a.label("fib_done");
    a.e(mov(0, 1));
    a.e(RET);

    // sumsq(n) = sum of square(i) for i in 1..=n, with a frame and callee-saved regs
    a.label("sumsq");
    a.e(0xA9BE_7BFD); // stp x29, x30, [sp, #-32]!
    a.e(0x9100_03FD); // mov x29, sp
    a.e(0xA901_53F3); // stp x19, x20, [sp, #16]
    a.e(mov(19, 0));
    a.e(movz(1, 20, 0, 0));
    a.label("sq_loop");
    a.cb(0xB400_0000, 19, "sq_done");
    a.e(mov(0, 19));
    a.bl("square");
    a.e(add_r(1, 20, 20, 0, 0));
    a.e(sub_i(19, 19, 1));
    a.b("sq_loop");
    a.label("sq_done");
    a.e(mov(0, 20));
    a.e(0xA941_53F3); // ldp x19, x20, [sp, #16]
    a.e(0xA8C2_7BFD); // ldp x29, x30, [sp], #32
    a.e(RET);
    a.label("square");
    a.e(0x9B00_7C00); // mul x0, x0, x0
    a.e(RET);

    // memtest(seed): fill 8 qwords on the stack, then sum them as signed bytes
    a.label("memtest");
    a.e(sub_i(31, 31, 64));
    a.e(add_i(1, 31, 0));
    a.e(movz(1, 2, 8, 0));
    a.label("fill");
    a.e(0xF800_8420); // str x0, [x1], #8
    a.e(add_r(1, 0, 0, 0, 0));
    a.e(sub_i(2, 2, 1));
    a.cb(0xB500_0000, 2, "fill");
    a.e(add_i(1, 31, 0));
    a.e(movz(1, 2, 64, 0));
    a.e(movz(1, 3, 0, 0));
    a.label("sum");
    a.e(0x3880_1424); // ldrsb x4, [x1], #1
    a.e(add_r(1, 3, 3, 4, 0));
    a.e(sub_i(2, 2, 1));
    a.cb(0xB500_0000, 2, "sum");
    a.e(add_i(31, 31, 64));
    a.e(mov(0, 3));
    a.e(RET);

    // bitmix(a, b)
    a.label("bitmix");
    a.e(0xD379_E002); // lsl x2, x0, #7  (ubfm x2, x0, #57, #56)
    a.e(0xD343_FC23); // lsr x3, x1, #3  (ubfm x3, x1, #3, #63)
    a.e(0xCA03_0042); // eor x2, x2, x3
    a.e(0x9208_9C44); // and x4, x2, #0xff00ff00ff00ff00
    a.e(0xDAC0_1085); // clz x5, x4
    a.e(0xDAC0_0C46); // rev x6, x2
    a.e(0x9BC1_7C07); // umulh x7, x0, x1
    a.e(0x9AC1_0808); // udiv x8, x0, x1
    a.e(0xEB01_001F); // cmp x0, x1
    a.e(0x9A81_8009); // csel x9, x0, x1, hi
    a.e(0x9345_FC2A); // asr x10, x1, #5
    for r in 4..=10 {
        a.e(add_r(1, 2, 2, r, 0));
    }
    a.e(mov(0, 2));
    a.e(RET);

    // fpcalc(n) = (int64)(sqrt((double)n) * 1.5 + 2.0)
    a.label("fpcalc");
    a.e(0x9E62_0000); // scvtf d0, x0
    a.e(0x1E61_C000); // fsqrt d0, d0
    a.e(0x1E6F_1001); // fmov d1, #1.5
    a.e(0x1E61_0800); // fmul d0, d0, d1
    a.e(0x1E60_1002); // fmov d2, #2.0
    a.e(0x1E62_2800); // fadd d0, d0, d2
    a.e(0x9E78_0000); // fcvtzs x0, d0
    a.e(RET);

    // icall(): square(12) through blr
    a.label("icall");
    a.e(0xA9BF_7BFD); // stp x29, x30, [sp, #-16]!
    a.adr(8, "square");
    a.e(movz(1, 0, 12, 0));
    a.e(0xD63F_0100); // blr x8
    a.e(0xA8C1_7BFD); // ldp x29, x30, [sp], #16
    a.e(RET);

    // jt(idx): computed branch into a table of 2-instruction cases
    a.label("jt");
    a.adr(1, "cases");
    a.e(add_r(1, 1, 1, 0, 3)); // add x1, x1, x0, lsl #3
    a.label("jt_br");
    a.e(0xD61F_0020); // br x1
    a.label("cases");
    for v in [10, 20, 30] {
        a.e(movz(1, 0, v, 0));
        a.e(RET);
    }

    // atomic_add(addr, v): LDXR/STXR loop, returns new value
    a.label("atomic_add");
    a.label("retry");
    a.e(0xC85F_7C02); // ldxr x2, [x0]
    a.e(add_r(1, 2, 2, 1, 0));
    a.e(0xC803_7C02); // stxr w3, x2, [x0]
    a.cb(0x3500_0000, 3, "retry");
    a.e(mov(0, 2));
    a.e(RET);

    // simd(w): dup v0.4s, w0; add v1.4s, v0.4s, v0.4s; umov w0, v1.s[2]
    a.label("simd");
    a.e(0x4E04_0C00);
    a.e(0x4EA0_8401);
    a.e(0x0E14_3C20);
    a.e(RET);

    // interleave(seed): fill 8 qwords on the stack (doubling), ld4 {v0-v3}.4s with
    // post-increment, st3 {v1-v3}.4s back, xtn/xtn2 of v1/v2; returns
    // (qword [sp+8] ^ high qword of the narrowed vector) + (bytes advanced).
    a.label("interleave");
    a.e(sub_i(31, 31, 64));
    a.e(add_i(1, 31, 0));
    a.e(add_i(5, 31, 0));
    a.e(movz(1, 2, 8, 0));
    a.label("ifill");
    a.e(0xF800_8420); // str x0, [x1], #8
    a.e(add_r(1, 0, 0, 0, 0));
    a.e(sub_i(2, 2, 1));
    a.cb(0xB500_0000, 2, "ifill");
    a.e(add_i(1, 31, 0));
    a.e(0x4CDF_0820); // ld4 {v0.4s-v3.4s}, [x1], #64
    a.e(0x4C00_4BE1); // st3 {v1.4s-v3.4s}, [sp]
    a.e(0xF940_07E0); // ldr x0, [sp, #8]
    a.e(0x4E00_0025); // tbl v5.16b, {v1.16b}, v0.16b (indices >= 16 give 0)
    a.e(0x4E18_3CA7); // umov x7, v5.d[1]
    a.e(0xCA07_0000); // eor x0, x0, x7
    a.e(0x0E61_2824); // xtn v4.4h, v1.4s
    a.e(0x4E61_2844); // xtn2 v4.8h, v2.4s
    a.e(0x4E18_3C86); // umov x6, v4.d[1]
    a.e(0xCA06_0000); // eor x0, x0, x6
    a.e(0xCB05_0021); // sub x1, x1, x5
    a.e(add_r(1, 0, 0, 1, 0));
    a.e(add_i(31, 31, 64));
    a.e(RET);

    // jt2(idx): Clang's jump table, as in Nintendo's rtld: the table address set
    // up early, a bounds check, then ldrsw offsets added to the table itself.
    // No config entry: the recompiler must find the table on its own.
    a.label("jt2");
    a.adr(17, "jt2_table");
    a.e(movz(1, 9, 0, 0));
    a.e(0xF100_081F); // cmp x0, #2
    a.cb(0x5400_0000, 8, "jt2_default"); // b.hi
    a.e(0x2A00_03E8); // mov w8, w0 (the index copied after the check)
    a.e(0xB8A8_7A32); // ldrsw x18, [x17, x8, lsl #2]
    a.e(0x8B11_0252); // add x18, x18, x17
    a.e(0xD61F_0240); // br x18
    a.label("jt2_c0");
    a.e(movz(1, 0, 11, 0));
    a.e(RET);
    a.label("jt2_c1");
    a.e(movz(1, 0, 22, 0));
    a.e(RET);
    a.label("jt2_c2");
    a.e(movz(1, 0, 33, 0));
    a.e(RET);
    a.label("jt2_default");
    a.e(movz(1, 0, 99, 0));
    a.e(RET);
    a.label("jt2_table");
    for c in ["jt2_c0", "jt2_c1", "jt2_c2"] {
        let d = a.at(c) as i64 - a.at("jt2_table") as i64;
        a.e(d as i32 as u32);
    }

    // vmath(w): dup v0.4s, w0; scvtf v1.4s, v0.4s; fmul v2.4s, v1.4s, v1.s[1];
    // rev64 v3.4s, v2.4s; fcvtzs w0, s3, #4 (fixed point: 4 fraction bits)
    a.label("vmath");
    a.e(0x4E04_0C00);
    a.e(0x4E21_D801);
    a.e(0x4FA1_9022);
    a.e(0x4EA0_0843);
    a.e(0x1E18_F060);
    a.e(RET);

    // unw(): rtld's pattern. A thunk saves its return address and calls a
    // helper that returns straight to the thunk's caller (x30 = saved).
    a.label("unw");
    a.e(0xA9BF_7BFD); // stp x29, x30, [sp, #-16]!
    a.bl("unw_thunk");
    a.e(add_i(0, 0, 1));
    a.e(0xA8C1_7BFD); // ldp x29, x30, [sp], #16
    a.e(RET);
    a.label("unw_thunk");
    a.e(0xAA1E_03E9); // mov x9, x30
    a.bl("unw_helper");
    a.e(0x0000_0000); // never reached
    a.label("unw_helper");
    a.e(movz(1, 0, 41, 0));
    a.e(0xAA09_03FE); // mov x30, x9
    a.e(RET);

    // flags32(w): adds w2, w0, #-1 (via register); cset x3, cs; x0 = x2 + (x3 << 32)
    a.label("flags32");
    a.e(movz(0, 1, 0xffff, 0));
    a.e(movk(0, 1, 0xffff, 1));
    a.e(0x2B01_0002); // adds w2, w0, w1
    a.e(0x9A9F_37E3); // cset x3, cs
    a.e(add_r(1, 0, 2, 3, 32));
    a.e(RET);

    ext_program(a);
}

/// CRC32, single-structure LDn/STn, crypto (AES, SHA-1, SHA-256, PMULL) and
/// misc SIMD forms. Assembled with devkitA64 `as -march=armv8-a+crc+crypto`;
/// the data after the code is addressed with ADR, so the block is position
/// independent. Each function but `crc` takes `sel` in x0, stores its results
/// to the stack and returns qword `sel` of them (see `ext_cases`).
#[rustfmt::skip]
fn ext_program(a: &mut Asm) {
    a.label("crc");
    a.e(0x1280_0002); // mov w2, #0xffffffff
    a.e(0x1AC0_4842); // crc32w w2, w2, w0
    a.e(0xD360_FC03); // lsr x3, x0, #32
    a.e(0x1AC3_4442); // crc32h w2, w2, w3
    a.e(0xD370_FC03); // lsr x3, x0, #48
    a.e(0x1AC3_4442); // crc32h w2, w2, w3
    a.e(0x1AC1_4042); // crc32b w2, w2, w1
    a.e(0x2A22_03E2); // mvn w2, w2
    a.e(0x1280_0004); // mov w4, #0xffffffff
    a.e(0x9AC0_5C84); // crc32cx w4, w4, x0
    a.e(0x1AC1_5084); // crc32cb w4, w4, w1
    a.e(0x2A24_03E4); // mvn w4, w4
    a.e(0xAA04_8040); // orr x0, x2, x4, lsl #32
    a.e(0xD65F_03C0); // ret
    a.label("lanes");
    a.e(0xD108_03FF); // sub sp, sp, #0x200
    a.e(0x6F00_E414); // movi v20.2d, #0x0
    a.e(0xAD00_53F4); // stp q20, q20, [sp]
    a.e(0xAD01_53F4); // stp q20, q20, [sp, #32]
    a.e(0x4F07_E5DE); // movi v30.16b, #0xee
    a.e(0x4F07_E5DF); // movi v31.16b, #0xee
    a.e(0x4F07_E5D6); // movi v22.16b, #0xee
    a.e(0x4F07_E5D7); // movi v23.16b, #0xee
    a.e(0x4F07_E5C0); // movi v0.16b, #0xee
    a.e(0x4F07_E5C1); // movi v1.16b, #0xee
    a.e(0x4F07_E5C2); // movi v2.16b, #0xee
    a.e(0x4F07_E5C3); // movi v3.16b, #0xee
    a.e(0x4F07_E5C4); // movi v4.16b, #0xee
    a.e(0x4F07_E5C5); // movi v5.16b, #0xee
    a.e(0x4F07_E5C6); // movi v6.16b, #0xee
    a.e(0x4F07_E5C7); // movi v7.16b, #0xee
    a.e(0x4F07_E5C8); // movi v8.16b, #0xee
    a.e(0x4F07_E5C9); // movi v9.16b, #0xee
    a.e(0x4F07_E5CA); // movi v10.16b, #0xee
    a.e(0x4F07_E5CB); // movi v11.16b, #0xee
    a.e(0x4F07_E5CC); // movi v12.16b, #0xee
    a.e(0x4F07_E5CD); // movi v13.16b, #0xee
    a.e(0x4F07_E5CE); // movi v14.16b, #0xee
    a.e(0x4F07_E5CF); // movi v15.16b, #0xee
    a.e(0x4F07_E5D0); // movi v16.16b, #0xee
    a.e(0x4F07_E5D8); // movi v24.16b, #0xee
    a.e(0x4F07_E5D9); // movi v25.16b, #0xee
    a.e(0x4F07_E5DA); // movi v26.16b, #0xee
    a.e(0x4F07_E5DB); // movi v27.16b, #0xee
    a.e(0x1000_3D21); // adr x1, 850 <lane_data>
    a.e(0x0DFF_403E); // ld2 {v30.h-v31.h}[0], [x1], #4
    a.e(0x4DFF_9036); // ld2 {v22.s-v23.s}[3], [x1], #8
    a.e(0xD280_010E); // mov x14, #0x8
    a.e(0x0DEE_B020); // ld4 {v0.s-v3.s}[1], [x1], x14
    a.e(0x0DFF_6038); // ld4 {v24.h-v27.h}[0], [x1], #8
    a.e(0x0DDF_3424); // ld3 {v4.b-v6.b}[5], [x1], #3
    a.e(0x4DDF_8427); // ld1 {v7.d}[1], [x1], #8
    a.e(0x4D60_C828); // ld2r {v8.4s-v9.4s}, [x1]
    a.e(0x0DFF_E02A); // ld4r {v10.8b-v13.8b}, [x1], #4
    a.e(0x4D40_EC2E); // ld3r {v14.2d-v16.2d}, [x1]
    a.e(0x9100_03E2); // mov x2, sp
    a.e(0x0DBF_405E); // st2 {v30.h-v31.h}[0], [x2], #4
    a.e(0x0DBF_B040); // st4 {v0.s-v3.s}[1], [x2], #16
    a.e(0x0D9F_3444); // st3 {v4.b-v6.b}[5], [x2], #3
    a.e(0x4DAE_9056); // st2 {v22.s-v23.s}[3], [x2], x14
    a.e(0x0DBF_6058); // st4 {v24.h-v27.h}[0], [x2], #8
    a.e(0x1000_3B03); // adr x3, 850 <lane_data>
    a.e(0xCB03_0021); // sub x1, x1, x3
    a.e(0x9100_03E3); // mov x3, sp
    a.e(0xCB03_0042); // sub x2, x2, x3
    a.e(0xA903_0BE1); // stp x1, x2, [sp, #48]
    a.e(0x3D80_13FE); // str q30, [sp, #64]
    a.e(0x3D80_17FF); // str q31, [sp, #80]
    a.e(0x3D80_1BF6); // str q22, [sp, #96]
    a.e(0x3D80_1FF7); // str q23, [sp, #112]
    a.e(0x3D80_23E0); // str q0, [sp, #128]
    a.e(0x3D80_27E1); // str q1, [sp, #144]
    a.e(0x3D80_2BE2); // str q2, [sp, #160]
    a.e(0x3D80_2FE3); // str q3, [sp, #176]
    a.e(0x3D80_33E4); // str q4, [sp, #192]
    a.e(0x3D80_37E5); // str q5, [sp, #208]
    a.e(0x3D80_3BE6); // str q6, [sp, #224]
    a.e(0x3D80_3FE7); // str q7, [sp, #240]
    a.e(0x3D80_43E8); // str q8, [sp, #256]
    a.e(0x3D80_47E9); // str q9, [sp, #272]
    a.e(0x3D80_4BEA); // str q10, [sp, #288]
    a.e(0x3D80_4FEB); // str q11, [sp, #304]
    a.e(0x3D80_53EC); // str q12, [sp, #320]
    a.e(0x3D80_57ED); // str q13, [sp, #336]
    a.e(0x3D80_5BEE); // str q14, [sp, #352]
    a.e(0x3D80_5FEF); // str q15, [sp, #368]
    a.e(0x3D80_63F0); // str q16, [sp, #384]
    a.e(0x3D80_67F8); // str q24, [sp, #400]
    a.e(0x3D80_6BF9); // str q25, [sp, #416]
    a.e(0x3D80_6FFA); // str q26, [sp, #432]
    a.e(0x3D80_73FB); // str q27, [sp, #448]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9108_03FF); // add sp, sp, #0x200
    a.e(0xD65F_03C0); // ret
    a.label("aes");
    a.e(0xD100_83FF); // sub sp, sp, #0x20
    a.e(0x1000_3941); // adr x1, 8a0 <aes_rk>
    a.e(0x4CDF_2030); // ld1 {v16.16b-v19.16b}, [x1], #64
    a.e(0x4CDF_2034); // ld1 {v20.16b-v23.16b}, [x1], #64
    a.e(0x4C40_6038); // ld1 {v24.16b-v26.16b}, [x1]
    a.e(0x1000_3E42); // adr x2, 950 <aes_pt>
    a.e(0x4C40_7040); // ld1 {v0.16b}, [x2]
    a.e(0x4E28_4A00); // aese v0.16b, v16.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4A20); // aese v0.16b, v17.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4A40); // aese v0.16b, v18.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4A60); // aese v0.16b, v19.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4A80); // aese v0.16b, v20.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4AA0); // aese v0.16b, v21.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4AC0); // aese v0.16b, v22.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4AE0); // aese v0.16b, v23.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4B00); // aese v0.16b, v24.16b
    a.e(0x4E28_6800); // aesmc v0.16b, v0.16b
    a.e(0x4E28_4B20); // aese v0.16b, v25.16b
    a.e(0x6E3A_1C00); // eor v0.16b, v0.16b, v26.16b
    a.e(0x4EA0_1C01); // mov v1.16b, v0.16b
    a.e(0x4E28_5B40); // aesd v0.16b, v26.16b
    a.e(0x4E28_7B22); // aesimc v2.16b, v25.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7B02); // aesimc v2.16b, v24.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7AE2); // aesimc v2.16b, v23.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7AC2); // aesimc v2.16b, v22.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7AA2); // aesimc v2.16b, v21.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7A82); // aesimc v2.16b, v20.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7A62); // aesimc v2.16b, v19.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7A42); // aesimc v2.16b, v18.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x4E28_7A22); // aesimc v2.16b, v17.16b
    a.e(0x4E28_7800); // aesimc v0.16b, v0.16b
    a.e(0x4E28_5840); // aesd v0.16b, v2.16b
    a.e(0x6E30_1C00); // eor v0.16b, v0.16b, v16.16b
    a.e(0xAD00_03E1); // stp q1, q0, [sp]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9100_83FF); // add sp, sp, #0x20
    a.e(0xD65F_03C0); // ret
    a.label("sha256");
    a.e(0xD100_83FF); // sub sp, sp, #0x20
    a.e(0x1000_37A1); // adr x1, 960 <sha256_h0>
    a.e(0x4C40_A820); // ld1 {v0.4s-v1.4s}, [x1]
    a.e(0x1000_3862); // adr x2, 980 <sha256_msg>
    a.e(0x4C40_2844); // ld1 {v4.4s-v7.4s}, [x2]
    a.e(0x1000_3A23); // adr x3, 9c0 <sha256_k>
    a.e(0x4EA0_1C02); // mov v2.16b, v0.16b
    a.e(0x4EA1_1C23); // mov v3.16b, v1.16b
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA4_8610); // add v16.4s, v16.4s, v4.4s
    a.e(0x5E28_28A4); // sha256su0 v4.4s, v5.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E07_60C4); // sha256su1 v4.4s, v6.4s, v7.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA5_8610); // add v16.4s, v16.4s, v5.4s
    a.e(0x5E28_28C5); // sha256su0 v5.4s, v6.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E04_60E5); // sha256su1 v5.4s, v7.4s, v4.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA6_8610); // add v16.4s, v16.4s, v6.4s
    a.e(0x5E28_28E6); // sha256su0 v6.4s, v7.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E05_6086); // sha256su1 v6.4s, v4.4s, v5.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA7_8610); // add v16.4s, v16.4s, v7.4s
    a.e(0x5E28_2887); // sha256su0 v7.4s, v4.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E06_60A7); // sha256su1 v7.4s, v5.4s, v6.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA4_8610); // add v16.4s, v16.4s, v4.4s
    a.e(0x5E28_28A4); // sha256su0 v4.4s, v5.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E07_60C4); // sha256su1 v4.4s, v6.4s, v7.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA5_8610); // add v16.4s, v16.4s, v5.4s
    a.e(0x5E28_28C5); // sha256su0 v5.4s, v6.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E04_60E5); // sha256su1 v5.4s, v7.4s, v4.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA6_8610); // add v16.4s, v16.4s, v6.4s
    a.e(0x5E28_28E6); // sha256su0 v6.4s, v7.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E05_6086); // sha256su1 v6.4s, v4.4s, v5.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA7_8610); // add v16.4s, v16.4s, v7.4s
    a.e(0x5E28_2887); // sha256su0 v7.4s, v4.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E06_60A7); // sha256su1 v7.4s, v5.4s, v6.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA4_8610); // add v16.4s, v16.4s, v4.4s
    a.e(0x5E28_28A4); // sha256su0 v4.4s, v5.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E07_60C4); // sha256su1 v4.4s, v6.4s, v7.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA5_8610); // add v16.4s, v16.4s, v5.4s
    a.e(0x5E28_28C5); // sha256su0 v5.4s, v6.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E04_60E5); // sha256su1 v5.4s, v7.4s, v4.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA6_8610); // add v16.4s, v16.4s, v6.4s
    a.e(0x5E28_28E6); // sha256su0 v6.4s, v7.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E05_6086); // sha256su1 v6.4s, v4.4s, v5.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA7_8610); // add v16.4s, v16.4s, v7.4s
    a.e(0x5E28_2887); // sha256su0 v7.4s, v4.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x5E06_60A7); // sha256su1 v7.4s, v5.4s, v6.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA4_8610); // add v16.4s, v16.4s, v4.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA5_8610); // add v16.4s, v16.4s, v5.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA6_8610); // add v16.4s, v16.4s, v6.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x4CDF_7870); // ld1 {v16.4s}, [x3], #16
    a.e(0x4EA7_8610); // add v16.4s, v16.4s, v7.4s
    a.e(0x4EA0_1C11); // mov v17.16b, v0.16b
    a.e(0x5E10_4020); // sha256h q0, q1, v16.4s
    a.e(0x5E10_5221); // sha256h2 q1, q17, v16.4s
    a.e(0x4EA2_8400); // add v0.4s, v0.4s, v2.4s
    a.e(0x4EA3_8421); // add v1.4s, v1.4s, v3.4s
    a.e(0xAD00_07E0); // stp q0, q1, [sp]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9100_83FF); // add sp, sp, #0x20
    a.e(0xD65F_03C0); // ret
    a.label("sha1");
    a.e(0xD100_83FF); // sub sp, sp, #0x20
    a.e(0x1000_33E1); // adr x1, ac0 <sha1_h0>
    a.e(0x4CDF_7820); // ld1 {v0.4s}, [x1], #16
    a.e(0x4C40_7823); // ld1 {v3.4s}, [x1]
    a.e(0x4EA3_1C71); // mov v17.16b, v3.16b
    a.e(0x4EA0_1C02); // mov v2.16b, v0.16b
    a.e(0x1000_3442); // adr x2, ae0 <sha1_msg>
    a.e(0x4C40_2848); // ld1 {v8.4s-v11.4s}, [x2]
    a.e(0x528F_3329); // mov w9, #0x7999
    a.e(0x72AB_5049); // movk w9, #0x5a82, lsl #16
    a.e(0x4E04_0D34); // dup v20.4s, w9
    a.e(0x529D_7429); // mov w9, #0xeba1
    a.e(0x72AD_DB29); // movk w9, #0x6ed9, lsl #16
    a.e(0x4E04_0D35); // dup v21.4s, w9
    a.e(0x5297_9B89); // mov w9, #0xbcdc
    a.e(0x72B1_E369); // movk w9, #0x8f1b, lsl #16
    a.e(0x4E04_0D36); // dup v22.4s, w9
    a.e(0x5298_3AC9); // mov w9, #0xc1d6
    a.e(0x72B9_4C49); // movk w9, #0xca62, lsl #16
    a.e(0x4E04_0D37); // dup v23.4s, w9
    a.e(0x4EB4_8510); // add v16.4s, v8.4s, v20.4s
    a.e(0x5E0A_3128); // sha1su0 v8.4s, v9.4s, v10.4s
    a.e(0x5E28_1968); // sha1su1 v8.4s, v11.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_0220); // sha1c q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB4_8530); // add v16.4s, v9.4s, v20.4s
    a.e(0x5E0B_3149); // sha1su0 v9.4s, v10.4s, v11.4s
    a.e(0x5E28_1909); // sha1su1 v9.4s, v8.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_0220); // sha1c q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB4_8550); // add v16.4s, v10.4s, v20.4s
    a.e(0x5E08_316A); // sha1su0 v10.4s, v11.4s, v8.4s
    a.e(0x5E28_192A); // sha1su1 v10.4s, v9.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_0220); // sha1c q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB4_8570); // add v16.4s, v11.4s, v20.4s
    a.e(0x5E09_310B); // sha1su0 v11.4s, v8.4s, v9.4s
    a.e(0x5E28_194B); // sha1su1 v11.4s, v10.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_0220); // sha1c q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB4_8510); // add v16.4s, v8.4s, v20.4s
    a.e(0x5E0A_3128); // sha1su0 v8.4s, v9.4s, v10.4s
    a.e(0x5E28_1968); // sha1su1 v8.4s, v11.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_0220); // sha1c q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB5_8530); // add v16.4s, v9.4s, v21.4s
    a.e(0x5E0B_3149); // sha1su0 v9.4s, v10.4s, v11.4s
    a.e(0x5E28_1909); // sha1su1 v9.4s, v8.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB5_8550); // add v16.4s, v10.4s, v21.4s
    a.e(0x5E08_316A); // sha1su0 v10.4s, v11.4s, v8.4s
    a.e(0x5E28_192A); // sha1su1 v10.4s, v9.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB5_8570); // add v16.4s, v11.4s, v21.4s
    a.e(0x5E09_310B); // sha1su0 v11.4s, v8.4s, v9.4s
    a.e(0x5E28_194B); // sha1su1 v11.4s, v10.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB5_8510); // add v16.4s, v8.4s, v21.4s
    a.e(0x5E0A_3128); // sha1su0 v8.4s, v9.4s, v10.4s
    a.e(0x5E28_1968); // sha1su1 v8.4s, v11.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB5_8530); // add v16.4s, v9.4s, v21.4s
    a.e(0x5E0B_3149); // sha1su0 v9.4s, v10.4s, v11.4s
    a.e(0x5E28_1909); // sha1su1 v9.4s, v8.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB6_8550); // add v16.4s, v10.4s, v22.4s
    a.e(0x5E08_316A); // sha1su0 v10.4s, v11.4s, v8.4s
    a.e(0x5E28_192A); // sha1su1 v10.4s, v9.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_2220); // sha1m q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB6_8570); // add v16.4s, v11.4s, v22.4s
    a.e(0x5E09_310B); // sha1su0 v11.4s, v8.4s, v9.4s
    a.e(0x5E28_194B); // sha1su1 v11.4s, v10.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_2220); // sha1m q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB6_8510); // add v16.4s, v8.4s, v22.4s
    a.e(0x5E0A_3128); // sha1su0 v8.4s, v9.4s, v10.4s
    a.e(0x5E28_1968); // sha1su1 v8.4s, v11.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_2220); // sha1m q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB6_8530); // add v16.4s, v9.4s, v22.4s
    a.e(0x5E0B_3149); // sha1su0 v9.4s, v10.4s, v11.4s
    a.e(0x5E28_1909); // sha1su1 v9.4s, v8.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_2220); // sha1m q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB6_8550); // add v16.4s, v10.4s, v22.4s
    a.e(0x5E08_316A); // sha1su0 v10.4s, v11.4s, v8.4s
    a.e(0x5E28_192A); // sha1su1 v10.4s, v9.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_2220); // sha1m q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB7_8570); // add v16.4s, v11.4s, v23.4s
    a.e(0x5E09_310B); // sha1su0 v11.4s, v8.4s, v9.4s
    a.e(0x5E28_194B); // sha1su1 v11.4s, v10.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB7_8510); // add v16.4s, v8.4s, v23.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB7_8530); // add v16.4s, v9.4s, v23.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB7_8550); // add v16.4s, v10.4s, v23.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EB7_8570); // add v16.4s, v11.4s, v23.4s
    a.e(0x5E28_0812); // sha1h s18, s0
    a.e(0x5E10_1220); // sha1p q0, s17, v16.4s
    a.e(0x4EB2_1E51); // mov v17.16b, v18.16b
    a.e(0x4EA2_8400); // add v0.4s, v0.4s, v2.4s
    a.e(0x4EA3_8631); // add v17.4s, v17.4s, v3.4s
    a.e(0xAD00_47E0); // stp q0, q17, [sp]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9100_83FF); // add sp, sp, #0x20
    a.e(0xD65F_03C0); // ret
    a.label("pmull");
    a.e(0xD101_03FF); // sub sp, sp, #0x40
    a.e(0x1000_25A1); // adr x1, b20 <pm_data>
    a.e(0x4C40_AC21); // ld1 {v1.2d-v2.2d}, [x1]
    a.e(0x0EE2_E023); // pmull v3.1q, v1.1d, v2.1d
    a.e(0x4EE2_E024); // pmull2 v4.1q, v1.2d, v2.2d
    a.e(0x0E22_E025); // pmull v5.8h, v1.8b, v2.8b
    a.e(0x4E22_E026); // pmull2 v6.8h, v1.16b, v2.16b
    a.e(0xAD00_13E3); // stp q3, q4, [sp]
    a.e(0xAD01_1BE5); // stp q5, q6, [sp, #32]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9101_03FF); // add sp, sp, #0x40
    a.e(0xD65F_03C0); // ret
    a.label("misc");
    a.e(0xD110_03FF); // sub sp, sp, #0x400
    a.e(0x1000_2521); // adr x1, b40 <md_h>
    a.e(0x4C40_7021); // ld1 {v1.16b}, [x1]
    a.e(0x1000_2561); // adr x1, b50 <md_f>
    a.e(0x4C40_7022); // ld1 {v2.16b}, [x1]
    a.e(0x1000_25A1); // adr x1, b60 <md_f2>
    a.e(0x4C40_7023); // ld1 {v3.16b}, [x1]
    a.e(0x1000_25E1); // adr x1, b70 <md_d>
    a.e(0x4C40_7024); // ld1 {v4.16b}, [x1]
    a.e(0x1000_2621); // adr x1, b80 <md_d2>
    a.e(0x4C40_7025); // ld1 {v5.16b}, [x1]
    a.e(0x1000_2661); // adr x1, b90 <md_w32>
    a.e(0x4C40_7026); // ld1 {v6.16b}, [x1]
    a.e(0x1000_26A1); // adr x1, ba0 <md_h16>
    a.e(0x4C40_7027); // ld1 {v7.16b}, [x1]
    a.e(0x1000_26E1); // adr x1, bb0 <md_i64>
    a.e(0x4C40_7028); // ld1 {v8.16b}, [x1]
    a.e(0x1000_2721); // adr x1, bc0 <md_b>
    a.e(0x4C40_7029); // ld1 {v9.16b}, [x1]
    a.e(0x1000_2761); // adr x1, bd0 <md_acc>
    a.e(0x4C40_702A); // ld1 {v10.16b}, [x1]
    a.e(0x1000_27A1); // adr x1, be0 <md_sh>
    a.e(0x4C40_702C); // ld1 {v12.16b}, [x1]
    a.e(0x1000_27E1); // adr x1, bf0 <md_s>
    a.e(0x4C40_702D); // ld1 {v13.16b}, [x1]
    a.e(0x0E21_7830); // fcvtl v16.4s, v1.4h
    a.e(0x3D80_03F0); // str q16, [sp]
    a.e(0x4E21_7830); // fcvtl2 v16.4s, v1.8h
    a.e(0x3D80_07F0); // str q16, [sp, #16]
    a.e(0x0E21_6850); // fcvtn v16.4h, v2.4s
    a.e(0x4E21_6870); // fcvtn2 v16.8h, v3.4s
    a.e(0x3D80_0BF0); // str q16, [sp, #32]
    a.e(0x0E61_7850); // fcvtl v16.2d, v2.2s
    a.e(0x3D80_0FF0); // str q16, [sp, #48]
    a.e(0x4E61_7850); // fcvtl2 v16.2d, v2.4s
    a.e(0x3D80_13F0); // str q16, [sp, #64]
    a.e(0x0E61_6890); // fcvtn v16.2s, v4.2d
    a.e(0x4E61_68B0); // fcvtn2 v16.4s, v5.2d
    a.e(0x3D80_17F0); // str q16, [sp, #80]
    a.e(0x4F31_FC50); // fcvtzs v16.4s, v2.4s, #15
    a.e(0x3D80_FFF0); // str q16, [sp, #1008]
    a.e(0x3D80_1BF0); // str q16, [sp, #96]
    a.e(0x3DC0_FFF1); // ldr q17, [sp, #1008]
    a.e(0x4F31_E630); // scvtf v16.4s, v17.4s, #15
    a.e(0x3D80_1FF0); // str q16, [sp, #112]
    a.e(0x6F7D_FC90); // fcvtzu v16.2d, v4.2d, #3
    a.e(0x3D80_23F0); // str q16, [sp, #128]
    a.e(0x5F7F_E510); // scvtf d16, d8, #1
    a.e(0x3D80_27F0); // str q16, [sp, #144]
    a.e(0x2F3F_E4D0); // ucvtf v16.2s, v6.2s, #1
    a.e(0x3D80_2BF0); // str q16, [sp, #160]
    a.e(0x2E67_10D0); // uaddw v16.4s, v6.4s, v7.4h
    a.e(0x3D80_2FF0); // str q16, [sp, #176]
    a.e(0x4EA6_1110); // saddw2 v16.2d, v8.2d, v6.4s
    a.e(0x3D80_33F0); // str q16, [sp, #192]
    a.e(0x2E29_30F0); // usubw v16.8h, v7.8h, v9.8b
    a.e(0x3D80_37F0); // str q16, [sp, #208]
    a.e(0x4E67_30D0); // ssubw2 v16.4s, v6.4s, v7.8h
    a.e(0x3D80_3BF0); // str q16, [sp, #224]
    a.e(0x4EA0_78D0); // sqabs v16.4s, v6.4s
    a.e(0x3D80_3FF0); // str q16, [sp, #240]
    a.e(0x6E60_78F0); // sqneg v16.8h, v7.8h
    a.e(0x3D80_43F0); // str q16, [sp, #256]
    a.e(0x2E21_3930); // shll v16.8h, v9.8b, #8
    a.e(0x3D80_47F0); // str q16, [sp, #272]
    a.e(0x6E61_38F0); // shll2 v16.4s, v7.8h, #16
    a.e(0x3D80_4BF0); // str q16, [sp, #288]
    a.e(0x4EAA_1D50); // mov v16.16b, v10.16b
    a.e(0x0F86_28D0); // smlal v16.2d, v6.2s, v6.s[2]
    a.e(0x3D80_4FF0); // str q16, [sp, #304]
    a.e(0x4EAA_1D50); // mov v16.16b, v10.16b
    a.e(0x6F77_60F0); // umlsl2 v16.4s, v7.8h, v7.h[3]
    a.e(0x3D80_53F0); // str q16, [sp, #320]
    a.e(0x0F67_A0F0); // smull v16.4s, v7.4h, v7.h[2]
    a.e(0x3D80_57F0); // str q16, [sp, #336]
    a.e(0x5EAC_4CD0); // sqshl s16, s6, s12
    a.e(0x3D80_5BF0); // str q16, [sp, #352]
    a.e(0x5EAC_4DB0); // sqshl s16, s13, s12
    a.e(0x3D80_5FF0); // str q16, [sp, #368]
    a.e(0x0EA1_4910); // sqxtn v16.2s, v8.2d
    a.e(0x4EA1_4950); // sqxtn2 v16.4s, v10.2d
    a.e(0x3D80_63F0); // str q16, [sp, #384]
    a.e(0x5EA1_4910); // sqxtn s16, d8
    a.e(0x3D80_67F0); // str q16, [sp, #400]
    a.e(0x7E61_48D0); // uqxtn h16, s6
    a.e(0x3D80_6BF0); // str q16, [sp, #416]
    a.e(0x7E21_28F0); // sqxtun b16, h7
    a.e(0x3D80_6FF0); // str q16, [sp, #432]
    a.e(0x5EAD_B5B0); // sqdmulh s16, s13, s13
    a.e(0x3D80_73F0); // str q16, [sp, #448]
    a.e(0x7E67_B4F0); // sqrdmulh h16, h7, h7
    a.e(0x3D80_77F0); // str q16, [sp, #464]
    a.e(0x5EAD_0DB0); // sqadd s16, s13, s13
    a.e(0x3D80_7BF0); // str q16, [sp, #480]
    a.e(0x7EE8_2D50); // uqsub d16, d10, d8
    a.e(0x3D80_7FF0); // str q16, [sp, #496]
    a.e(0x5EA0_78D0); // sqabs s16, s6
    a.e(0x3D80_83F0); // str q16, [sp, #512]
    a.e(0x7EE0_7910); // sqneg d16, d8
    a.e(0x3D80_87F0); // str q16, [sp, #528]
    a.e(0x6F07_E7F0); // movi v16.2d, #0xffffffffffffffff
    a.e(0x2E21_28F0); // sqxtun v16.8b, v7.8h
    a.e(0x3D80_8BF0); // str q16, [sp, #544]
    a.e(0x2E61_48D0); // uqxtn v16.4h, v6.4s
    a.e(0x3D80_8FF0); // str q16, [sp, #560]
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9110_03FF); // add sp, sp, #0x400
    a.e(0xD65F_03C0); // ret
    a.e(0xD503_201F); // nop
    a.e(0xD503_201F); // nop
    a.label("lane_data"); // data
    a.e(0x4342_4140); a.e(0x4746_4544); a.e(0x4B4A_4948); a.e(0x4F4E_4D4C);
    a.e(0x5352_5150); a.e(0x5756_5554); a.e(0x5B5A_5958); a.e(0x5F5E_5D5C);
    a.e(0x6362_6160); a.e(0x6766_6564); a.e(0x6B6A_6968); a.e(0x6F6E_6D6C);
    a.e(0x7372_7170); a.e(0x7776_7574); a.e(0x7B7A_7978); a.e(0x7F7E_7D7C);
    a.e(0x8382_8180); a.e(0x8786_8584); a.e(0x8B8A_8988); a.e(0x8F8E_8D8C);
    a.label("aes_rk"); // data
    a.e(0x0302_0100); a.e(0x0706_0504); a.e(0x0B0A_0908); a.e(0x0F0E_0D0C);
    a.e(0xFD74_AAD6); a.e(0xFA72_AFD2); a.e(0xF178_A6DA); a.e(0xFE76_ABD6);
    a.e(0x0BCF_92B6); a.e(0xF1BD_3D64); a.e(0x00C5_9BBE); a.e(0xFEB3_3068);
    a.e(0x4E74_FFB6); a.e(0xBFC9_C2D2); a.e(0xBF0C_596C); a.e(0x41BF_6904);
    a.e(0xBCF7_F747); a.e(0x033E_3595); a.e(0xBC32_6CF9); a.e(0xFD8D_05FD);
    a.e(0xE8A3_AA3C); a.e(0xEB9D_9FA9); a.e(0x57AF_F350); a.e(0xAA22_F6AD);
    a.e(0x7D0F_395E); a.e(0x9692_A6F7); a.e(0xC13D_55A7); a.e(0x6B1F_A30A);
    a.e(0x1A70_F914); a.e(0x8CE2_5FE3); a.e(0x4DDF_0A44); a.e(0x26C0_A94E);
    a.e(0x3587_4347); a.e(0xB965_1CA4); a.e(0xF4BA_16E0); a.e(0xD27A_BFAE);
    a.e(0xD132_9954); a.e(0x6857_85F0); a.e(0x9CED_9310); a.e(0x4E97_2CBE);
    a.e(0x7F1D_1113); a.e(0x174A_94E3); a.e(0x8BA7_07F3); a.e(0xC530_2B4D);
    a.label("aes_pt"); // data
    a.e(0x3322_1100); a.e(0x7766_5544); a.e(0xBBAA_9988); a.e(0xFFEE_DDCC);
    a.label("sha256_h0"); // data
    a.e(0x6A09_E667); a.e(0xBB67_AE85); a.e(0x3C6E_F372); a.e(0xA54F_F53A);
    a.e(0x510E_527F); a.e(0x9B05_688C); a.e(0x1F83_D9AB); a.e(0x5BE0_CD19);
    a.label("sha256_msg"); // data
    a.e(0x6162_6380); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0018);
    a.label("sha256_k"); // data
    a.e(0x428A_2F98); a.e(0x7137_4491); a.e(0xB5C0_FBCF); a.e(0xE9B5_DBA5);
    a.e(0x3956_C25B); a.e(0x59F1_11F1); a.e(0x923F_82A4); a.e(0xAB1C_5ED5);
    a.e(0xD807_AA98); a.e(0x1283_5B01); a.e(0x2431_85BE); a.e(0x550C_7DC3);
    a.e(0x72BE_5D74); a.e(0x80DE_B1FE); a.e(0x9BDC_06A7); a.e(0xC19B_F174);
    a.e(0xE49B_69C1); a.e(0xEFBE_4786); a.e(0x0FC1_9DC6); a.e(0x240C_A1CC);
    a.e(0x2DE9_2C6F); a.e(0x4A74_84AA); a.e(0x5CB0_A9DC); a.e(0x76F9_88DA);
    a.e(0x983E_5152); a.e(0xA831_C66D); a.e(0xB003_27C8); a.e(0xBF59_7FC7);
    a.e(0xC6E0_0BF3); a.e(0xD5A7_9147); a.e(0x06CA_6351); a.e(0x1429_2967);
    a.e(0x27B7_0A85); a.e(0x2E1B_2138); a.e(0x4D2C_6DFC); a.e(0x5338_0D13);
    a.e(0x650A_7354); a.e(0x766A_0ABB); a.e(0x81C2_C92E); a.e(0x9272_2C85);
    a.e(0xA2BF_E8A1); a.e(0xA81A_664B); a.e(0xC24B_8B70); a.e(0xC76C_51A3);
    a.e(0xD192_E819); a.e(0xD699_0624); a.e(0xF40E_3585); a.e(0x106A_A070);
    a.e(0x19A4_C116); a.e(0x1E37_6C08); a.e(0x2748_774C); a.e(0x34B0_BCB5);
    a.e(0x391C_0CB3); a.e(0x4ED8_AA4A); a.e(0x5B9C_CA4F); a.e(0x682E_6FF3);
    a.e(0x748F_82EE); a.e(0x78A5_636F); a.e(0x84C8_7814); a.e(0x8CC7_0208);
    a.e(0x90BE_FFFA); a.e(0xA450_6CEB); a.e(0xBEF9_A3F7); a.e(0xC671_78F2);
    a.label("sha1_h0"); // data
    a.e(0x6745_2301); a.e(0xEFCD_AB89); a.e(0x98BA_DCFE); a.e(0x1032_5476);
    a.e(0xC3D2_E1F0); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.label("sha1_msg"); // data
    a.e(0x6162_6380); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000);
    a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0000); a.e(0x0000_0018);
    a.label("pm_data"); // data
    a.e(0x0000_0001); a.e(0x8000_0000); a.e(0x7654_3210); a.e(0xFEDC_BA98);
    a.e(0x89AB_CDEF); a.e(0x0123_4567); a.e(0xFFFF_FFFF); a.e(0xFFFF_FFFF);
    a.label("md_h"); // data
    a.e(0xC000_3C00); a.e(0x0001_7BFF); a.e(0x3555_7C00); a.e(0x0400_8000);
    a.label("md_f"); // data
    a.e(0x3FC0_0000); a.e(0xC010_0000); a.e(0x477F_E000); a.e(0x3727_C5AC);
    a.label("md_f2"); // data
    a.e(0x477F_F000); a.e(0x4500_1000); a.e(0x8000_0000); a.e(0x3300_D959);
    a.label("md_d"); // data
    a.e(0x428C_58FC); a.e(0x3FF3_C0CA); a.e(0xF1C3_5CA5); a.e(0xC83D_6329);
    a.label("md_d2"); // data
    a.e(0x4AD4_B81F); a.e(0x358D_EE7A); a.e(0x9999_999A); a.e(0x3FB9_9999);
    a.label("md_w32"); // data
    a.e(0xFFFF_FFFF); a.e(0x0000_0064); a.e(0x8000_0000); a.e(0x0000_0007);
    a.label("md_h16"); // data
    a.e(0xFFFF_8000); a.e(0x012C_0001); a.e(0x7FFF_0005); a.e(0x0002_FFFE);
    a.label("md_i64"); // data
    a.e(0xFFFF_FFFB); a.e(0xFFFF_FFFF); a.e(0xFFFF_FFFF); a.e(0x7FFF_FFFF);
    a.label("md_b"); // data
    a.e(0x01FF_7F80); a.e(0x10FE_0302); a.e(0x0607_0809); a.e(0x0203_0405);
    a.label("md_acc"); // data
    a.e(0x0000_03E8); a.e(0x0000_0000); a.e(0xFFFF_FC18); a.e(0xFFFF_FFFF);
    a.label("md_sh"); // data
    a.e(0x0000_0004); a.e(0xFFFF_FFFC); a.e(0x0000_001F); a.e(0x0000_0000);
    a.label("md_s"); // data
    a.e(0x4000_0000); a.e(0x0000_0003); a.e(0x7FFF_FFFF); a.e(0xFFFF_FFFE);
    a.label("new_simd");
    a.e(0xD108_03FF); // sub sp, sp, #0x200
    // SLI/SRI: both preserve selected destination bits.
    a.adr(1, "ns_sli_src"); a.e(ld1_q(1, 1));
    a.adr(1, "ns_sli_dst"); a.e(ld1_q(3, 1));
    a.e(0x2F0B_5423); // sli v3.8b, v1.8b, #3
    a.e(str_q(3, 31, 0));
    a.adr(1, "ns_sri_src"); a.e(ld1_q(17, 1));
    a.adr(1, "ns_sri_dst"); a.e(ld1_q(21, 1));
    a.e(0x6F18_4635); // sri v21.8h, v17.8h, #8
    a.e(str_q(21, 31, 16));
    // SQDMULH/SQRDMULH by element: INT_MIN * INT_MIN saturates to INT_MAX.
    a.adr(1, "ns_mul_min"); a.e(ld1_q(0, 1)); a.e(ld1_q(2, 1)); a.e(ld1_q(20, 1)); a.e(ld1_q(22, 1));
    a.e(0x4F80_C042); // sqdmulh v2.4s, v2.4s, v0.s[0]
    a.e(str_q(2, 31, 32));
    a.e(0x4F96_D299); // sqrdmulh v25.4s, v20.4s, v22.s[0]
    a.e(str_q(25, 31, 48));
    // All vector FRINT modes. FRINTN/X/I exercise nearest-even ties.
    a.adr(1, "ns_frint"); a.e(ld1_q(1, 1));
    a.e(0x4E21_8830); a.e(str_q(16, 31, 64));  // frintn v16.4s, v1.4s
    a.e(0x4E21_9831); a.e(str_q(17, 31, 80));  // frintm v17.4s, v1.4s
    a.e(0x4EA1_8832); a.e(str_q(18, 31, 96));  // frintp v18.4s, v1.4s
    a.e(0x4EA1_9833); a.e(str_q(19, 31, 112)); // frintz v19.4s, v1.4s
    a.e(0x6E21_8834); a.e(str_q(20, 31, 128)); // frinta v20.4s, v1.4s
    a.e(0x6E21_9835); a.e(str_q(21, 31, 144)); // frintx v21.4s, v1.4s
    a.e(0x6EA1_9836); a.e(str_q(22, 31, 160)); // frinti v22.4s, v1.4s
    // Floating-point across-lane min/max; the NM input contains a quiet NaN.
    a.adr(1, "ns_across_nm"); a.e(ld1_q(1, 1)); a.e(ld1_q(2, 1));
    a.e(0x6E30_C821); a.e(str_q(1, 31, 176));  // fmaxnmv s1, v1.4s
    a.e(0x6EB0_C842); a.e(str_q(2, 31, 192));  // fminnmv s2, v2.4s
    a.adr(1, "ns_across"); a.e(ld1_q(3, 1)); a.e(ld1_q(4, 1));
    a.e(0x6E30_F863); a.e(str_q(3, 31, 208));  // fmaxv s3, v3.4s
    a.e(0x6EB0_F884); a.e(str_q(4, 31, 224));  // fminv s4, v4.4s
    // Pairwise add-long, including both accumulating forms.
    a.adr(1, "ns_pair_s"); a.e(ld1_q(0, 1));
    a.e(0x4EA0_2800); a.e(str_q(0, 31, 240));  // saddlp v0.2d, v0.4s
    a.adr(1, "ns_pair_b"); a.e(ld1_q(16, 1));
    a.e(0x2E20_2A07); a.e(str_q(7, 31, 256));  // uaddlp v7.4h, v16.8b
    a.adr(1, "ns_pair_acc"); a.e(ld1_q(6, 1)); a.e(ld1_q(8, 1));
    a.e(0x0E20_6A08); a.e(str_q(8, 31, 272));  // sadalp v8.4h, v16.8b
    a.e(0x2E20_6A06); a.e(str_q(6, 31, 288));  // uadalp v6.4h, v16.8b
    // Absolute floating compares, with equality and NaN lanes.
    a.adr(1, "ns_fac_a"); a.e(ld1_q(0, 1));
    a.adr(1, "ns_fac_b"); a.e(ld1_q(17, 1));
    a.e(0x6E31_EC0B); a.e(str_q(11, 31, 304)); // facge v11.4s, v0.4s, v17.4s
    a.e(0x6EB1_EC0C); a.e(str_q(12, 31, 320)); // facgt v12.4s, v0.4s, v17.4s
    // FMINNM/FMAXNM: a quiet NaN loses to a number; two NaNs stay NaN.
    a.adr(1, "ns_nm_a"); a.e(ld1_q(4, 1));
    a.adr(1, "ns_nm_b"); a.e(ld1_q(0, 1));
    a.e(0x4EA0_C485); a.e(str_q(5, 31, 336));  // fminnm v5.4s, v4.4s, v0.4s
    a.e(0x4E20_C486); a.e(str_q(6, 31, 352));  // fmaxnm v6.4s, v4.4s, v0.4s
    a.adr(1, "ns_frint_d"); a.e(ld1_q(0, 1));
    a.e(0x4E61_9800); a.e(str_q(0, 31, 368));  // frintm v0.2d, v0.2d
    a.e(0xF860_7BE0); // ldr x0, [sp, x0, lsl #3]
    a.e(0x9108_03FF); // add sp, sp, #0x200
    a.e(0xD65F_03C0); // ret
    a.label("ns_sli_src");
    a.e(0x4433_2211); a.e(0x8877_6655); a.e(0); a.e(0);
    a.label("ns_sli_dst");
    a.e(0xFC03_5AA5); a.e(0xFF00_7E81); a.e(0xDEAD_BEEF); a.e(0xCAFE_BABE);
    a.label("ns_sri_src");
    a.e(0x3344_1122); a.e(0x7788_5566); a.e(0xBBCC_99AA); a.e(0xFF00_DDEE);
    a.label("ns_sri_dst");
    a.e(0xC7D8_A5B6); a.e(0x0B1C_E9FA); a.e(0x4F50_2D3E); a.e(0x8394_6172);
    a.label("ns_mul_min");
    a.e(0x8000_0000); a.e(0x8000_0000); a.e(0x8000_0000); a.e(0x8000_0000);
    a.label("ns_frint");
    a.e(0x3FC0_0000); a.e(0x4020_0000); a.e(0xBFC0_0000); a.e(0xC020_0000);
    a.label("ns_frint_d");
    a.e(0x6666_6666); a.e(0x3FFE_6666); a.e(0x9999_999A); a.e(0xBFF1_9999);
    a.label("ns_across_nm");
    a.e(0x7FC1_2345); a.e(0xC040_0000); a.e(0x40A0_0000); a.e(0x4000_0000);
    a.label("ns_across");
    a.e(0x8000_0000); a.e(0x0000_0000); a.e(0xC0A0_0000); a.e(0x4000_0000);
    a.label("ns_pair_s");
    a.e(0x7FFF_FFFF); a.e(0x0000_0001); a.e(0xFFFF_FFFE); a.e(0xFFFF_FFFD);
    a.label("ns_pair_b");
    a.e(0x0403_0201); a.e(0x0807_0605); a.e(0); a.e(0);
    a.label("ns_pair_acc");
    a.e(0x00C8_0064); a.e(0x0190_012C); a.e(0); a.e(0);
    a.label("ns_fac_a");
    a.e(0xC040_0000); a.e(0x4000_0000); a.e(0x7FC1_2345); a.e(0x8000_0000);
    a.label("ns_fac_b");
    a.e(0x4000_0000); a.e(0xC040_0000); a.e(0x3F80_0000); a.e(0x0000_0000);
    a.label("ns_nm_a");
    a.e(0x7FC1_2345); a.e(0x4040_0000); a.e(0x7FC1_2345); a.e(0x8000_0000);
    a.label("ns_nm_b");
    a.e(0x40A0_0000); a.e(0x7FC2_3456); a.e(0x7FC2_3456); a.e(0x0000_0000);
}

/// Expected results for the extension functions of `ext_program`, as
/// (function, x0, x1, expected x0). The `sel` functions return qword `sel` of
/// a dump of their results.
fn ext_cases() -> Vec<(&'static str, u64, u64, u64)> {
    let mut cases = vec![
        // CRC-32 / CRC-32C check values of "123456789" (with the usual pre/post inversion).
        ("crc", u64::from_le_bytes(*b"12345678"), b'9' as u64, 0xE306_9283_CBF4_3926),
    ];
    let mut dump = |name: &'static str, vals: Vec<u64>| {
        for (i, v) in vals.into_iter().enumerate() {
            cases.push((name, i as u64, 0, v));
        }
    };

    // lanes: lane_data byte i is 0x40 + i; untouched lanes keep the 0xee fill.
    let ld = |s: usize, n: usize| (0..n).fold(0u64, |acc, k| acc | (((0x40 + s + k) as u64) << (8 * k)));
    let ee = 0xeeee_eeee_eeee_eeeeu64;
    let mut stored: Vec<u8> = Vec::new();
    for (s, n) in [(0, 4), (12, 16), (28, 3), (4, 8), (20, 8)] {
        stored.extend((s..s + n).map(|i| 0x40 + i as u8));
    }
    stored.resize(48, 0);
    let mut v: Vec<u64> = stored.chunks(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
    v.extend([43, 39]); // bytes advanced by the post-indexed loads and stores
    let h0 = |s| ((ee & !0xffff) | ld(s, 2), ee);
    let mut regs = vec![h0(0), h0(2)];
    regs.push((ee, (ee & 0xffff_ffff) | (ld(4, 4) << 32)));
    regs.push((ee, (ee & 0xffff_ffff) | (ld(8, 4) << 32)));
    for r in 0..4 {
        regs.push(((ee & 0xffff_ffff) | (ld(12 + 4 * r, 4) << 32), ee));
    }
    for r in 0..3 {
        regs.push(((ee & !(0xff << 40)) | (ld(28 + r, 1) << 40), ee));
    }
    regs.push((ee, ld(31, 8)));
    for s in [39, 43] {
        let x = ld(s, 4) | (ld(s, 4) << 32);
        regs.push((x, x));
    }
    for r in 0..4 {
        regs.push((ld(39 + r, 1) * 0x0101_0101_0101_0101, 0));
    }
    for r in 0..3 {
        regs.push((ld(43 + 8 * r, 8), ld(43 + 8 * r, 8)));
    }
    for r in 0..4 {
        regs.push(h0(20 + 2 * r));
    }
    v.extend(regs.into_iter().flat_map(|(lo, hi)| [lo, hi]));
    dump("lanes", v);

    // AES-128, FIPS-197 C.1: ciphertext 69c4e0d86a7b0430d8cdb78070b4c55a, then decrypted back.
    dump(
        "aes",
        vec![0x3004_7B6A_D8E0_C469, 0x5AC5_B470_80B7_CDD8, 0x7766_5544_3322_1100, 0xFFEE_DDCC_BBAA_9988],
    );
    // SHA-256("abc") = ba7816bf 8f01cfea 414140de 5dae2223 b00361a3 96177a9c b410ff61 f20015ad
    dump(
        "sha256",
        vec![0x8F01_CFEA_BA78_16BF, 0x5DAE_2223_4141_40DE, 0x9617_7A9C_B003_61A3, 0xF200_15AD_B410_FF61],
    );
    // SHA-1("abc") = a9993e36 4706816a ba3e2571 7850c26c 9cd0d89d
    dump("sha1", vec![0x4706_816A_A999_3E36, 0x7850_C26C_BA3E_2571, 0x9CD0_D89D, 0]);

    // PMULL / PMULL2, 64-bit and 8-bit.
    let clmul = |a: u64, b: u64| (0..64).fold(0u128, |acc, i| if (b >> i) & 1 == 1 { acc ^ ((a as u128) << i) } else { acc });
    let (n, m) = ([0x8000_0000_0000_0001u64, 0xfedc_ba98_7654_3210], [0x0123_4567_89ab_cdefu64, u64::MAX]);
    let mut v = vec![];
    for h in 0..2 {
        let p = clmul(n[h], m[h]);
        v.extend([p as u64, (p >> 64) as u64]);
    }
    for h in 0..2 {
        let lanes: Vec<u64> = (0..8).map(|i| clmul((n[h] >> (8 * i)) & 0xff, (m[h] >> (8 * i)) & 0xff) as u64).collect();
        let pack = |l: &[u64]| l.iter().enumerate().fold(0u64, |acc, (i, x)| acc | (x << (16 * i)));
        v.extend([pack(&lanes[..4]), pack(&lanes[4..])]);
    }
    dump("pmull", v);

    // misc: see md_* in ext_program for the inputs.
    let pack = |l: &[u64], bits: u32| {
        l.iter()
            .enumerate()
            .fold(0u64, |acc, (i, x)| acc | ((x & (u64::MAX >> (64 - bits))) << (bits * i as u32)))
    };
    let f = |x: f32| x.to_bits() as u64;
    let w32 = [0xFFFF_FFFFu64, 100, 0x8000_0000, 7];
    let h16 = [0x8000u64, 0xffff, 1, 300, 5, 0x7fff, 0xfffe, 2];
    let sh16 = |x: u64| x as u16 as i16 as i64;
    let sh32 = |x: u64| x as u32 as i32 as i64;
    let b8 = [0x80u64, 0x7f, 0xff, 1, 2, 3, 0xfe, 0x10];
    let acc32 = [1000u64, 0, 0xFFFF_FC18, 0xFFFF_FFFF];
    let q = |l: &[u64], bits: u32| {
        let per = (64 / bits) as usize;
        [pack(&l[..per.min(l.len())], bits), if l.len() > per { pack(&l[per..], bits) } else { 0 }]
    };
    let mut v: Vec<u64> = vec![];
    // fcvtl / fcvtl2 (half -> single)
    v.extend([0xC000_0000_3F80_0000, 0x3380_0000_477F_E000, 0x3EAA_A000_7F80_0000, 0x3880_0000_8000_0000]);
    // fcvtn / fcvtn2 (single -> half; 65520 rounds to infinity, 2049 to even, 3e-8 to the smallest subnormal)
    v.extend([0x00A8_7BFF_C080_3E00, 0x0001_8000_6800_7C00]);
    // fcvtl / fcvtl2 (single -> double)
    v.extend([1.5f64.to_bits(), (-2.25f64).to_bits(), 65504f64.to_bits(), (1e-5f32 as f64).to_bits()]);
    // fcvtn / fcvtn2 (double -> single)
    v.extend([
        f(1.234_567_890_123_4f64 as f32) | (f(f32::NEG_INFINITY) << 32),
        f(1e-50f64 as f32) | (f(0.1f64 as f32) << 32),
    ]);
    // fcvtzs #15, then scvtf #15 back
    v.extend(q(&[49152, (-73728i64) as u64, 2_146_435_072, 0], 32));
    v.extend(q(&[f(1.5), f(-2.25), f(65504.0), f(0.0)], 32));
    v.extend([9, 0]); // fcvtzu .2d #3 (negative saturates to 0)
    v.extend([(-2.5f64).to_bits(), 0]); // scalar scvtf d, #1
    v.extend([f(2_147_483_648.0) | (f(50.0) << 32), 0]); // ucvtf .2s #1
    // uaddw, saddw2, usubw, ssubw2
    v.extend(q(&(0..4).map(|i| w32[i] + h16[i]).collect::<Vec<_>>(), 32));
    v.extend([(-5i64 - (1 << 31)) as u64, 0x7fff_ffff_ffff_ffffu64.wrapping_add(7)]);
    v.extend(q(&(0..8).map(|i| h16[i].wrapping_sub(b8[i])).collect::<Vec<_>>(), 16));
    v.extend(q(&(0..4).map(|i| (sh32(w32[i]) - sh16(h16[4 + i])) as u64).collect::<Vec<_>>(), 32));
    // sqabs .4s, sqneg .8h
    v.extend(q(&[1, 100, 0x7FFF_FFFF, 7], 32));
    v.extend(q(
        &h16.iter().map(|&x| if x == 0x8000 { 0x7fff } else { (-sh16(x)) as u64 }).collect::<Vec<_>>(),
        16,
    ));
    // shll #8, shll2 #16
    v.extend(q(&b8.iter().map(|x| x << 8).collect::<Vec<_>>(), 16));
    v.extend(q(&h16[4..].iter().map(|x| x << 16).collect::<Vec<_>>(), 32));
    // smlal .2d by element, umlsl2 .4s by element, smull .4s by element
    v.extend([1000 + (1u64 << 31), (-1000i64 - 100 * (1i64 << 31)) as u64]);
    v.extend(q(&(0..4).map(|i| acc32[i].wrapping_sub(h16[4 + i] * 300)).collect::<Vec<_>>(), 32));
    v.extend(q(&(0..4).map(|i| sh16(h16[i]) as u64).collect::<Vec<_>>(), 32));
    // scalar sqshl (register): -1 << 4, then 0x40000000 << 4 saturates
    v.extend([0xFFFF_FFF0, 0, 0x7FFF_FFFF, 0]);
    // sqxtn .2s / sqxtn2, scalar sqxtn s, uqxtn h, sqxtun b
    v.extend([0x7FFF_FFFF_FFFF_FFFB, 0xFFFF_FC18_0000_03E8, 0xFFFF_FFFB, 0, 0xFFFF, 0, 0, 0]);
    // scalar sqdmulh s, sqrdmulh h (saturates), sqadd s (saturates), uqsub d, sqabs s, sqneg d
    v.extend([0x2000_0000, 0, 0x7FFF, 0, 0x7FFF_FFFF, 0, 0, 0, 1, 0, 5, 0]);
    // sqxtun .8b (upper half cleared), uqxtn .4h
    v.extend([pack(&[0, 0, 1, 255, 5, 255, 0, 2], 8), 0, pack(&[0xFFFF, 100, 0xFFFF, 7], 16), 0]);
    dump("misc", v);

    // New SIMD families. Values are literal lane-by-lane results so the test
    // does not duplicate the runtime implementation in Rust.
    dump(
        "new_simd",
        vec![
            // SLI .8b #3 (upper half clears), SRI .8h #8.
            0x47B8_36A9_249B_128D,
            0,
            0x0B77_E955_C733_A511,
            0x83FF_61DD_4FBB_2D99,
            // SQDMULH and SQRDMULH by element, both saturating.
            0x7FFF_FFFF_7FFF_FFFF,
            0x7FFF_FFFF_7FFF_FFFF,
            0x7FFF_FFFF_7FFF_FFFF,
            0x7FFF_FFFF_7FFF_FFFF,
            // FRINTN, M, P, Z, A, X, I on [1.5, 2.5, -1.5, -2.5].
            0x4000_0000_4000_0000,
            0xC000_0000_C000_0000,
            0x4000_0000_3F80_0000,
            0xC040_0000_C000_0000,
            0x4040_0000_4000_0000,
            0xC000_0000_BF80_0000,
            0x4000_0000_3F80_0000,
            0xC000_0000_BF80_0000,
            0x4040_0000_4000_0000,
            0xC040_0000_C000_0000,
            0x4000_0000_4000_0000,
            0xC000_0000_C000_0000,
            0x4000_0000_4000_0000,
            0xC000_0000_C000_0000,
            // FMAXNMV, FMINNMV (quiet NaN ignored), FMAXV, FMINV.
            0x40A0_0000,
            0,
            0xC040_0000,
            0,
            0x4000_0000,
            0,
            0xC0A0_0000,
            0,
            // SADDLP, UADDLP, SADALP, UADALP (the latter two accumulate).
            0x0000_0000_8000_0000,
            0xFFFF_FFFF_FFFF_FFFB,
            0x000F_000B_0007_0003,
            0,
            0x019F_0137_00CF_0067,
            0,
            0x019F_0137_00CF_0067,
            0,
            // FACGE and FACGT, including equality and NaN lanes.
            0x0000_0000_FFFF_FFFF,
            0xFFFF_FFFF_0000_0000,
            0x0000_0000_FFFF_FFFF,
            0,
            // FMINNM and FMAXNM, including one-NaN and two-NaN lanes.
            0x4040_0000_40A0_0000,
            0x8000_0000_7FC1_2345,
            0x4040_0000_40A0_0000,
            0x0000_0000_7FC1_2345,
            // Double-precision FRINTM on [1.9, -1.1].
            0x3FF0_0000_0000_0000,
            0xC000_0000_0000_0000,
        ],
    );
    cases
}

#[test]
fn recompiled_programs_match_reference() {
    let (words, labels) = assemble(program);
    let mut text = vec![0u8; 0x100];
    text[..4].copy_from_slice(&RET.to_le_bytes());
    for w in &words {
        text.extend_from_slice(&w.to_le_bytes());
    }
    let nro = swrc_formats::nro::build(&text, b"", &[0u8; 16], 0x100);

    let cases_at = labels["cases"];
    // These are called only from the host, so they must be declared as entry points.
    let entries: Vec<String> = [
        "fib",
        "sumsq",
        "memtest",
        "bitmix",
        "fpcalc",
        "icall",
        "jt",
        "atomic_add",
        "simd",
        "flags32",
        "interleave",
        "jt2",
        "vmath",
        "unw",
        "crc",
        "lanes",
        "aes",
        "sha256",
        "sha1",
        "pmull",
        "misc",
        "new_simd",
    ]
    .iter()
    .map(|n| format!("0x{:x}", labels[n]))
    .collect();
    let cfg = Config::parse(&format!(
        "load_base = 0x{BASE:x}\nfunctions = [{}]\n[[jump_tables]]\nbranch = 0x{:x}\ntargets = [0x{:x}, 0x{:x}, 0x{:x}]\n",
        entries.join(", "),
        labels["jt_br"],
        cases_at,
        cases_at + 8,
        cases_at + 16
    ))
    .unwrap();
    let out = recompile(&nro, &cfg).unwrap();
    assert_eq!(out.report.unimplemented_total, 0, "{:#?}", out.report);
    assert!(out.report.unresolved_indirect_jumps.is_empty());

    let dir = std::env::temp_dir().join(format!("swrc-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    write_output(&out, &dir).unwrap();

    // Each case: (function, x0, x1, expected x0). x1 doubles as a guest address for atomic_add.
    let atom_addr = 0x8_0000u64;
    let a_val = 0x0123_4567_89ab_cdefu64;
    let b_val = 0x0fed_cba9_8765_4321u64;
    let bitmix = {
        let x2 = (a_val << 7) ^ (b_val >> 3);
        let x4 = x2 & 0xff00_ff00_ff00_ff00;
        let parts = [
            x4,
            x4.leading_zeros() as u64,
            x2.swap_bytes(),
            ((a_val as u128 * b_val as u128) >> 64) as u64,
            a_val / b_val,
            a_val.max(b_val),
            ((b_val as i64) >> 5) as u64,
        ];
        parts.iter().fold(x2, |acc, p| acc.wrapping_add(*p))
    };
    let memtest = |seed: u64| {
        let mut buf = Vec::new();
        let mut x = seed;
        for _ in 0..8 {
            buf.extend_from_slice(&x.to_le_bytes());
            x = x.wrapping_add(x);
        }
        buf.iter().fold(0u64, |acc, b| acc.wrapping_add(*b as i8 as i64 as u64))
    };
    let interleave = |seed: u64| {
        // Words of the doubled qwords; after ld4/st3, word k = W[(k / 3) * 4 + 1 + k % 3].
        let w: Vec<u32> = (0..8)
            .flat_map(|i| {
                let q = seed.wrapping_mul(1u64 << i);
                [q as u32, (q >> 32) as u32]
            })
            .collect();
        let n = |k: usize| w[(k / 3) * 4 + 1 + k % 3] as u64;
        // v2 lanes are W[4e + 2]; xtn2 puts their low halves in the high qword of v4.
        let hi = (0..4).fold(0u64, |acc, e| acc | ((w[4 * e + 2] as u64 & 0xFFFF) << (16 * e)));
        // tbl: bytes 8..15 of v5 pick bytes of v1 (lanes W[4e + 1]) by v0's bytes (W[4e]).
        let bytes = |v: &dyn Fn(usize) -> u32| -> Vec<u8> { (0..4).flat_map(|e| v(e).to_le_bytes()).collect() };
        let (table, index) = (bytes(&|e| w[4 * e + 1]), bytes(&|e| w[4 * e]));
        let tbl = (8..16).fold(0u64, |acc, i| {
            let k = index[i] as usize;
            acc | ((if k < 16 { table[k] } else { 0 } as u64) << (8 * (i - 8)))
        });
        (((n(2) | (n(3) << 32)) ^ tbl) ^ hi) + 64
    };
    let flags32 = |w: u32| {
        let wide = w as u64 + 0xffff_ffff;
        (wide as u32) as u64 + ((wide >> 32) << 32)
    };
    let mut cases: Vec<(&str, u64, u64, u64)> = vec![
        ("fib", 0, 0, 0),
        ("fib", 10, 0, 55),
        ("fib", 90, 0, 2_880_067_194_370_816_120),
        ("sumsq", 100, 0, 338_350),
        ("memtest", 0x8091_a2b3_c4d5_e6f7, 0, memtest(0x8091_a2b3_c4d5_e6f7)),
        ("bitmix", a_val, b_val, bitmix),
        ("fpcalc", 1_000_000, 0, ((1_000_000f64).sqrt() * 1.5 + 2.0) as u64),
        ("icall", 0, 0, 144),
        ("jt", 0, 0, 10),
        ("jt", 2, 0, 30),
        ("jt2", 0, 0, 11),
        ("jt2", 2, 0, 33),
        ("jt2", 7, 0, 99),
        ("vmath", 21, 0, 21 * 21 * 16),
        ("vmath", 3, 0, 144),
        ("unw", 0, 0, 42),
        ("atomic_add", atom_addr, 23, 123),
        ("simd", 21, 0, 42),
        ("interleave", 0x0123_4567_89ab_cdef, 0, interleave(0x0123_4567_89ab_cdef)),
        ("flags32", 5, 0, flags32(5)),
        ("flags32", 0, 0, flags32(0)),
    ];
    cases.extend(ext_cases());
    let mut main = String::from(
        "#include \"swrc_funcs.h\"\n#include <stdio.h>\n#include <stdlib.h>\n\
         static uint8_t *m;\n\
         static uint64_t run(uint64_t fn, uint64_t a0, uint64_t a1) {\n\
           static SwrcCpu c; memset(&c, 0, sizeof c);\n\
           c.x[0] = a0; c.x[1] = a1; c.x[31] = 0xF0000;\n\
           SwrcFn f = swrc_lookup(fn);\n\
           if (!f) { printf(\"missing %llx\\n\", (unsigned long long)fn); exit(2); }\n\
           f(&c, m); return c.x[0];\n}\n\
         int main(void) {\n\
           FILE *fp; m = calloc(0x100000, 1);\n\
           fp = fopen(\"swrc_image.bin\", \"rb\");\n\
           if (!fp || fread(m + SWRC_IMAGE_BASE, 1, SWRC_IMAGE_SIZE, fp) != SWRC_IMAGE_SIZE) return 3;\n\
           fclose(fp);\n",
    );
    for (name, a0, a1, _) in &cases {
        if *name == "atomic_add" {
            // x0 = address, x1 = addend; seed memory with 100
            main += &format!("  swrc_st64(m, 0x{atom_addr:x}ull, 100);\n");
            main += &format!(
                "  printf(\"%llu\\n\", (unsigned long long)run(0x{:x}ull, 0x{a0:x}ull, 0x{a1:x}ull));\n",
                labels[name]
            );
        } else {
            main += &format!(
                "  printf(\"%llu\\n\", (unsigned long long)run(0x{:x}ull, 0x{a0:x}ull, 0x{a1:x}ull));\n",
                labels[name]
            );
        }
    }
    main += &format!("  printf(\"%llu\\n\", (unsigned long long)swrc_ld64(m, 0x{atom_addr:x}ull));\n  return 0;\n}}\n");
    std::fs::write(dir.join("test_main.c"), main).unwrap();

    let mut sources: Vec<String> = out.files.iter().filter(|f| f.path.ends_with(".c")).map(|f| f.path.clone()).collect();
    sources.push("test_main.c".into());
    let exe = dir.join(if cfg!(windows) { "e2e.exe" } else { "e2e" });
    if let Err(e) = swrc_recomp::compile::build(&dir, &sources, &exe, swrc_recomp::compile::Kind::Executable, 2) {
        let msg = e.to_string();
        if msg.contains("no C compiler found") {
            not_run_no_compiler(&msg);
            return;
        }
        panic!("{msg}");
    }
    let run = Command::new(&exe).current_dir(&dir).output().unwrap();
    assert!(
        run.status.success(),
        "run failed ({:?}) in {}: {}
{}",
        run.status,
        dir.display(),
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    let got: Vec<u64> = String::from_utf8_lossy(&run.stdout).lines().map(|l| l.trim().parse().unwrap()).collect();
    for (i, (name, a0, _, want)) in cases.iter().enumerate() {
        assert_eq!(got[i], *want, "{name}({a0:#x}): got {:#x}, want {want:#x}", got[i]);
    }
    assert_eq!(*got.last().unwrap(), 123, "atomic store reached memory");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn encodings_used_by_tests_decode_as_expected() {
    // Cross-check a few hand-written words against the bitmask decoder.
    assert_eq!(swrc_recomp::lift::decode_bit_masks(0, 0x27, 8, true, 64).unwrap().0, 0xff00_ff00_ff00_ff00);
    // and x4, x2, #0xff00ff00ff00ff00 : N=0 immr=8 imms=0x27
    assert_eq!(0x9200_0000 | (8 << 16) | (0x27 << 10) | (2 << 5) | 4, 0x9208_9C44u32);
}

/// No C compiler: say NOT RUN loudly and tell tools/gate.sh (the same protocol
/// as swrc_runtime::not_run, which this crate can't depend on).
fn not_run_no_compiler(why: &str) {
    use std::io::Write;
    let test = std::thread::current().name().unwrap_or("?").to_string();
    let exe = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default();
    let why = why.replace(['\t', '\n', '\r'], " ");
    eprintln!("NOT RUN (c-compiler): {test}: {why}");
    if let Some(path) = std::env::var_os("SWRC_NOT_RUN_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "NOT RUN\t{exe}\t{test}\tc-compiler\t{why}");
        }
    }
    if std::env::var("SWRC_REQUIRE_HOMEBREW").as_deref() == Ok("1") {
        panic!("NOT RUN (c-compiler) but SWRC_REQUIRE_HOMEBREW=1: {why}");
    }
}
