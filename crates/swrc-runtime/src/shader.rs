//! Maxwell (SM 5.x) shader interpreter for the software rasteriser.
//!
//! Encodings follow envytools' GM107 tables. Graphics programs start with a
//! 0x50-byte header (SPH); the code after it groups three instructions with
//! one scheduling control word, which comes first in each group of four.

/// What a running shader reads and writes outside its registers.
pub trait ShaderEnv {
    /// Reads a 32-bit word of constant buffer `index` at byte `offset`.
    fn cbuf(&mut self, index: u32, offset: u32) -> u32;
    /// ALD: reads an input attribute word (byte address).
    fn attr_in(&mut self, addr: u32) -> u32;
    /// AST: writes an output attribute word (byte address).
    fn attr_out(&mut self, addr: u32, value: u32);
    /// IPA: interpolated attribute. `mode`: 0 pass, 1 multiply, 2 constant, 3 sc.
    fn ipa(&mut self, addr: u32, mode: u32) -> f32;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShaderError {
    /// An instruction this interpreter does not implement (opcode, word).
    Unsupported(u16, u64),
    /// Control flow left the program or looped too long.
    BadControlFlow,
}

pub const RZ: usize = 255;
const STEP_LIMIT: usize = 1 << 20;

pub struct Exec {
    pub regs: [u32; 256],
    pub preds: [bool; 8],
    pub killed: bool,
}

impl Exec {
    fn new() -> Self {
        let mut preds = [false; 8];
        preds[7] = true;
        Exec {
            regs: [0; 256],
            preds,
            killed: false,
        }
    }
    fn r(&self, i: usize) -> u32 {
        if i == RZ { 0 } else { self.regs[i] }
    }
    fn f(&self, i: usize) -> f32 {
        f32::from_bits(self.r(i))
    }
    fn set(&mut self, i: usize, v: u32) {
        if i != RZ {
            self.regs[i] = v;
        }
    }
    fn setf(&mut self, i: usize, v: f32) {
        self.set(i, v.to_bits());
    }
    fn pred(&self, i: usize, not: bool) -> bool {
        self.preds[i & 7] != not
    }
    fn set_pred(&mut self, i: usize, v: bool) {
        if i & 7 != 7 {
            self.preds[i & 7] = v;
        }
    }
}

fn bits(w: u64, lo: u32, n: u32) -> u64 {
    (w >> lo) & ((1u64 << n) - 1)
}
fn bit(w: u64, b: u32) -> bool {
    (w >> b) & 1 == 1
}
fn sext(v: u64, n: u32) -> i64 {
    ((v << (64 - n)) as i64) >> (64 - n)
}

/// 20-bit signed immediate: bits 20..38 plus the sign in bit 56.
fn imm20(w: u64) -> u32 {
    let v = bits(w, 20, 19) | (bits(w, 56, 1) << 19);
    sext(v, 20) as i32 as u32
}
/// Float immediate: the top 20 bits of an f32 (bits 20..38, sign in 56).
fn fimm20(w: u64) -> u32 {
    ((bits(w, 20, 19) | (bits(w, 56, 1) << 19)) << 12) as u32
}
fn imm32(w: u64) -> u32 {
    bits(w, 20, 32) as u32
}
/// Constant-buffer operand: c[bits 34..38][signed 14 bits at 20, times 4].
fn cbuf_operand(w: u64) -> (u32, u32) {
    (bits(w, 34, 5) as u32, (sext(bits(w, 20, 14), 14) << 2) as u32)
}

/// Code word index of instruction `k`.
fn word_of(k: usize) -> usize {
    1 + (k / 3) * 4 + k % 3
}
/// Instruction index of code word `w` (None for control words).
fn insn_of(word: usize) -> Option<usize> {
    (!word.is_multiple_of(4)).then(|| (word / 4) * 3 + word % 4 - 1)
}

fn sat(v: f32, on: bool) -> f32 {
    if on { v.clamp(0.0, 1.0) } else { v }
}
fn fneg_abs(v: f32, neg: bool, abs: bool) -> f32 {
    let v = if abs { v.abs() } else { v };
    if neg { -v } else { v }
}
fn fcmp(op: u64, a: f32, b: f32) -> bool {
    let unordered = a.is_nan() || b.is_nan();
    let ordered = match op & 7 {
        0 => false,
        1 => a < b,
        2 => a == b,
        3 => a <= b,
        4 => a > b,
        5 => a != b,
        6 => a >= b,
        _ => !unordered,
    };
    match op {
        0..=6 => ordered && !unordered,
        7 => !unordered,
        8 => unordered,
        15 => true,
        _ => ordered || unordered,
    }
}
fn icmp(op: u64, a: u32, b: u32, signed: bool) -> bool {
    let ord = if signed { (a as i32).cmp(&(b as i32)) } else { a.cmp(&b) };
    use std::cmp::Ordering::*;
    match op {
        0 => false,
        1 => ord == Less,
        2 => ord == Equal,
        3 => ord != Greater,
        4 => ord == Greater,
        5 => ord != Equal,
        6 => ord != Less,
        _ => true,
    }
}
fn bop(op: u64, a: bool, b: bool) -> bool {
    match op {
        0 => a && b,
        1 => a || b,
        _ => a != b,
    }
}
fn lop(op: u64, a: u32, b: u32) -> u32 {
    match op {
        0 => a & b,
        1 => a | b,
        2 => a ^ b,
        _ => b,
    }
}

/// Runs a program (code words after the header) to completion.
pub fn run(code: &[u64], env: &mut dyn ShaderEnv) -> Result<Exec, ShaderError> {
    let mut x = Exec::new();
    let mut k = 0usize;
    for _ in 0..STEP_LIMIT {
        let Some(&w) = code.get(word_of(k)) else {
            return Err(ShaderError::BadControlFlow);
        };
        k += 1;
        // Predicate guard: bits 16..18, negate bit 19 (7 = always).
        if !x.pred(bits(w, 16, 3) as usize, bit(w, 19)) {
            continue;
        }
        let op = (w >> 48) as u16;
        let d = bits(w, 0, 8) as usize;
        let a = bits(w, 8, 8) as usize;
        let rb = bits(w, 20, 8) as usize;
        let rc = bits(w, 39, 8) as usize;
        // The second source of three-form instructions: register, cbuf or immediate.
        let src_b = |x: &Exec, env: &mut dyn ShaderEnv, float_imm: bool| -> u32 {
            match op >> 12 {
                0x5 => x.r(rb),
                0x4 => {
                    let (i, o) = cbuf_operand(w);
                    env.cbuf(i, o)
                }
                _ => {
                    if float_imm {
                        fimm20(w)
                    } else {
                        imm20(w)
                    }
                }
            }
        };
        match op & 0xFEF8 {
            // MOV
            0x5C98 | 0x4C98 | 0x3898 => {
                let v = src_b(&x, env, false);
                x.set(d, v);
            }
            // FADD
            0x5C58 | 0x4C58 | 0x3858 => {
                let fa = fneg_abs(x.f(a), bit(w, 48), bit(w, 46));
                let fb = fneg_abs(f32::from_bits(src_b(&x, env, true)), bit(w, 45), bit(w, 49));
                x.setf(d, sat(fa + fb, bit(w, 50)));
            }
            // FMUL
            0x5C68 | 0x4C68 | 0x3868 => {
                let fb = f32::from_bits(src_b(&x, env, true));
                let v = x.f(a) * if bit(w, 48) { -fb } else { fb };
                x.setf(d, sat(v, bit(w, 50)));
            }
            // FMNMX: pred39 true selects the minimum
            0x5C60 | 0x4C60 | 0x3860 => {
                let fa = fneg_abs(x.f(a), bit(w, 48), bit(w, 46));
                let fb = fneg_abs(f32::from_bits(src_b(&x, env, true)), bit(w, 45), bit(w, 49));
                let min = x.pred(bits(w, 39, 3) as usize, bit(w, 42));
                x.setf(d, if min { fa.min(fb) } else { fa.max(fb) });
            }
            // IADD
            0x5C10 | 0x4C10 | 0x3810 => {
                let ia = if bit(w, 49) { x.r(a).wrapping_neg() } else { x.r(a) };
                let ib = src_b(&x, env, false);
                let ib = if bit(w, 48) { ib.wrapping_neg() } else { ib };
                x.set(d, ia.wrapping_add(ib));
            }
            // ISCADD: (a << shift) + b
            0x5C18 | 0x4C18 | 0x3818 => {
                let ia = if bit(w, 49) { x.r(a).wrapping_neg() } else { x.r(a) };
                let ib = src_b(&x, env, false);
                let ib = if bit(w, 48) { ib.wrapping_neg() } else { ib };
                x.set(d, (ia << bits(w, 39, 5)).wrapping_add(ib));
            }
            // LOP
            0x5C40 | 0x4C40 | 0x3840 => {
                let ia = if bit(w, 39) { !x.r(a) } else { x.r(a) };
                let ib = src_b(&x, env, false);
                let ib = if bit(w, 40) { !ib } else { ib };
                x.set(d, lop(bits(w, 41, 2), ia, ib));
            }
            // SHL / SHR
            0x5C48 | 0x4C48 | 0x3848 => {
                let s = src_b(&x, env, false);
                x.set(d, if s >= 32 { 0 } else { x.r(a) << s });
            }
            0x5C28 | 0x4C28 | 0x3828 => {
                let s = src_b(&x, env, false).min(32);
                let v = if bit(w, 48) {
                    ((x.r(a) as i32) >> s.min(31)) as u32
                } else if s >= 32 {
                    0
                } else {
                    x.r(a) >> s
                };
                x.set(d, v);
            }
            // SEL: pred39 ? a : b
            0x5CA0 | 0x4CA0 | 0x38A0 => {
                let ib = src_b(&x, env, false);
                let p = x.pred(bits(w, 39, 3) as usize, bit(w, 42));
                x.set(d, if p { x.r(a) } else { ib });
            }
            // I2F (integer source types at bits 10..13: bit 13 signed)
            0x5CB8 | 0x4CB8 | 0x38B8 => {
                let v = src_b(&x, env, false);
                let signed = bit(w, 13);
                let f = if signed { v as i32 as f32 } else { v as f32 };
                x.setf(d, fneg_abs(f, bit(w, 45), bit(w, 49)));
            }
            // F2I (destination type at bits 8..12: bit 12 signed; rounding 39..40)
            0x5CB0 | 0x4CB0 | 0x38B0 => {
                let f = fneg_abs(f32::from_bits(src_b(&x, env, true)), bit(w, 45), bit(w, 49));
                let f = match bits(w, 39, 2) {
                    1 => f.floor(),
                    2 => f.ceil(),
                    3 => f.trunc(),
                    _ => f.round_ties_even(),
                };
                let v = if bit(w, 12) { f as i32 as u32 } else { f as u32 };
                x.set(d, v);
            }
            _ => match op {
                // MOV32I
                o if o & 0xFFF0 == 0x0100 => x.set(d, imm32(w)),
                // FADD32I / FMUL32I / FFMA32I
                o if o & 0xFC00 == 0x0800 => {
                    let fa = fneg_abs(x.f(a), bit(w, 56), bit(w, 54));
                    let fb = fneg_abs(f32::from_bits(imm32(w)), bit(w, 53), bit(w, 57));
                    x.setf(d, fa + fb);
                }
                o if o & 0xFF00 == 0x1E00 => x.setf(d, sat(x.f(a) * f32::from_bits(imm32(w)), bit(w, 55))),
                o if o & 0xFC00 == 0x0C00 => {
                    let fb = f32::from_bits(imm32(w));
                    let fa = if bit(w, 56) { -x.f(a) } else { x.f(a) };
                    let fc = if bit(w, 57) { -x.f(d) } else { x.f(d) };
                    x.setf(d, sat(fa.mul_add(fb, fc), bit(w, 55)));
                }
                // IADD32I / LOP32I
                o if o & 0xFE80 == 0x1C00 => {
                    let ia = if bit(w, 56) { x.r(a).wrapping_neg() } else { x.r(a) };
                    x.set(d, ia.wrapping_add(imm32(w)));
                }
                o if o & 0xFC00 == 0x0400 => {
                    let ia = if bit(w, 55) { !x.r(a) } else { x.r(a) };
                    let ib = if bit(w, 56) { !imm32(w) } else { imm32(w) };
                    x.set(d, lop(bits(w, 53, 2), ia, ib));
                }
                // FFMA: register/cbuf/immediate forms
                o if o & 0xFF80 == 0x5980 || o & 0xFF80 == 0x4980 || o & 0xFF80 == 0x5180 || o & 0xFE80 == 0x3280 => {
                    let (fb, fc) = match o & 0xFF80 {
                        0x5980 => (x.f(rb), x.f(rc)),
                        0x4980 => {
                            let (i, off) = cbuf_operand(w);
                            (f32::from_bits(env.cbuf(i, off)), x.f(rc))
                        }
                        0x5180 => {
                            let (i, off) = cbuf_operand(w);
                            (x.f(rc), f32::from_bits(env.cbuf(i, off)))
                        }
                        _ => (f32::from_bits(fimm20(w)), x.f(rc)),
                    };
                    let fb = if bit(w, 48) { -fb } else { fb };
                    let fc = if bit(w, 49) { -fc } else { fc };
                    x.setf(d, sat(x.f(a).mul_add(fb, fc), bit(w, 50)));
                }
                // FSETP
                o if o & 0xFFF0 == 0x5BB0 || o & 0xFFF0 == 0x4BB0 || o & 0xFEF0 == 0x36B0 => {
                    let fa = fneg_abs(x.f(a), bit(w, 43), bit(w, 7));
                    let fb = match o >> 12 {
                        0x5 => x.f(rb),
                        0x4 => {
                            let (i, off) = cbuf_operand(w);
                            f32::from_bits(env.cbuf(i, off))
                        }
                        _ => f32::from_bits(fimm20(w)),
                    };
                    let fb = fneg_abs(fb, bit(w, 6), bit(w, 44));
                    let r = fcmp(bits(w, 48, 4), fa, fb);
                    let p = x.pred(bits(w, 39, 3) as usize, bit(w, 42));
                    let op2 = bits(w, 45, 2);
                    x.set_pred(bits(w, 3, 3) as usize, bop(op2, r, p));
                    x.set_pred(bits(w, 0, 3) as usize, bop(op2, !r, p));
                }
                // ISETP
                o if o & 0xFFF0 == 0x5B60 || o & 0xFFF0 == 0x4B60 || o & 0xFEF0 == 0x3660 => {
                    let ib = match o >> 12 {
                        0x5 => x.r(rb),
                        0x4 => {
                            let (i, off) = cbuf_operand(w);
                            env.cbuf(i, off)
                        }
                        _ => imm20(w),
                    };
                    let r = icmp(bits(w, 49, 3), x.r(a), ib, bit(w, 48));
                    let p = x.pred(bits(w, 39, 3) as usize, bit(w, 42));
                    let op2 = bits(w, 45, 2);
                    x.set_pred(bits(w, 3, 3) as usize, bop(op2, r, p));
                    x.set_pred(bits(w, 0, 3) as usize, bop(op2, !r, p));
                }
                // MUFU
                o if o & 0xFFF8 == 0x5080 => {
                    let v = fneg_abs(x.f(a), bit(w, 48), bit(w, 46));
                    let r = match bits(w, 20, 4) {
                        0 => v.cos(),
                        1 => v.sin(),
                        2 => v.exp2(),
                        3 => v.log2(),
                        4 => 1.0 / v,
                        5 => 1.0 / v.sqrt(),
                        8 => v.sqrt(),
                        _ => return Err(ShaderError::Unsupported(op, w)),
                    };
                    x.setf(d, sat(r, bit(w, 50)));
                }
                // ALD: load 1-4 attribute words
                o if o & 0xFFF8 == 0xEFD8 => {
                    let n = 1 + bits(w, 47, 2) as usize;
                    let addr = bits(w, 20, 10) as u32 + x.r(a);
                    for i in 0..n {
                        let v = env.attr_in(addr + 4 * i as u32);
                        x.set(d + i, v);
                    }
                }
                // AST: store 1-4 attribute words from registers starting at bits 0..7
                o if o & 0xFFF8 == 0xEFF0 => {
                    let n = 1 + bits(w, 47, 2) as usize;
                    let addr = bits(w, 20, 10) as u32 + x.r(a);
                    for i in 0..n {
                        env.attr_out(addr + 4 * i as u32, x.r(d + i));
                    }
                }
                // LDC: c[index][reg + signed 16-bit offset]
                o if o & 0xFFF8 == 0xEF90 => {
                    let index = bits(w, 36, 5) as u32;
                    let offset = (x.r(a) as i64 + sext(bits(w, 20, 16), 16)) as u32;
                    let words = match bits(w, 48, 3) {
                        5 => 2,
                        6 => 4,
                        _ => 1,
                    };
                    for i in 0..words {
                        let v = env.cbuf(index, offset + 4 * i as u32);
                        x.set(d + i, v);
                    }
                }
                // IPA: interpolate attribute at bits 28..37
                o if o & 0xFF00 == 0xE000 && !bit(w, 38) => {
                    let mode = bits(w, 54, 2) as u32;
                    let mut v = env.ipa(bits(w, 28, 10) as u32, mode);
                    if mode == 1 {
                        v *= x.f(rb);
                    }
                    x.setf(d, sat(v, bit(w, 51)));
                }
                // EXIT / KIL
                o if o & 0xFFF0 == 0xE300 => return Ok(x),
                o if o & 0xFFF0 == 0xE330 => {
                    x.killed = true;
                    return Ok(x);
                }
                // BRA (relative to the next instruction, in bytes)
                o if o & 0xFFF0 == 0xE240 && !bit(w, 5) => {
                    let here = word_of(k - 1) as i64 * 8;
                    let target = here + 8 + sext(bits(w, 20, 24), 24);
                    if target < 0 || target % 8 != 0 {
                        return Err(ShaderError::BadControlFlow);
                    }
                    k = insn_of((target / 8) as usize).ok_or(ShaderError::BadControlFlow)?;
                }
                // NOP and scheduling-only instructions (DEPBAR, BAR.SYNC on one thread).
                o if o & 0xFFF8 == 0x50B0 || o & 0xFFF0 == 0xF0F0 || o & 0xFFF8 == 0xF0A8 => {}
                _ => return Err(ShaderError::Unsupported(op, w)),
            },
        }
    }
    Err(ShaderError::BadControlFlow)
}

/// Pixel-shader output map from the header: a 4-bit component mask per render target.
pub fn ps_output_masks(sph: &[u8]) -> [u8; 8] {
    let v = sph.get(0x48..0x4C).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0xF);
    std::array::from_fn(|i| ((v >> (4 * i)) & 0xF) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        attrs: Vec<u32>,
        out: Vec<(u32, u32)>,
        cb: Vec<u32>,
    }
    impl ShaderEnv for Env {
        fn cbuf(&mut self, _index: u32, offset: u32) -> u32 {
            self.cb.get(offset as usize / 4).copied().unwrap_or(0)
        }
        fn attr_in(&mut self, addr: u32) -> u32 {
            self.attrs.get(addr as usize / 4).copied().unwrap_or(0)
        }
        fn attr_out(&mut self, addr: u32, value: u32) {
            self.out.push((addr, value));
        }
        fn ipa(&mut self, addr: u32, _mode: u32) -> f32 {
            addr as f32
        }
    }

    /// Lays instructions out in groups of three behind a control word.
    fn program(insns: &[u64]) -> Vec<u64> {
        let mut v = Vec::new();
        for (k, i) in insns.iter().enumerate() {
            if k % 3 == 0 {
                v.push(0x001f_8000_fc00_07e0);
            }
            v.push(*i);
        }
        v
    }

    #[test]
    fn deko_basic_vertex_shader() {
        // The vertex shader compiled from deko3d's deko_basic example.
        let code = [
            0x00040401fcc0070f,
            0xefd87f802fc7ff00,
            0x3848000000470007,
            0xef94001003070700,
            0x00168400b0200341,
            0xef94001003470701,
            0xef94001003870702,
            0xef94001003c70703,
            0x00168800b42005a1,
            0xef94001000070704,
            0xef94001000470705,
            0xef94001000870706,
            0x004784151ca1572a,
            0xef94001000c70707,
            0xeff1ff800707ff00,
            0xeff1ff800807ff04,
            0x001f8000ffe1ffef,
            0xe30000000007000f,
            0xe2400fffff87000f,
            0x50b0000000070f00,
        ];
        // constbuf 1: colors[3] at 0x00, positions[3] at 0x30 (vec4 each).
        let mut cb = vec![0u32; 24];
        let colors = [[1.0f32, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
        let positions = [[0.0f32, 1.0, 0.0, 1.0], [-1.0, -1.0, 0.0, 1.0], [1.0, -1.0, 0.0, 1.0]];
        for i in 0..3 {
            for c in 0..4 {
                cb[i * 4 + c] = colors[i][c].to_bits();
                cb[12 + i * 4 + c] = positions[i][c].to_bits();
            }
        }
        let mut attrs = vec![0u32; 0x400 / 4];
        attrs[0x2FC / 4] = 2; // gl_VertexID
        let mut env = Env { attrs, out: Vec::new(), cb };
        run(&code, &mut env).unwrap();
        let get = |a: u32| f32::from_bits(env.out.iter().find(|(x, _)| *x == a).unwrap().1);
        assert_eq!([get(0x70), get(0x74), get(0x78), get(0x7C)], [1.0, -1.0, 0.0, 1.0]);
        assert_eq!([get(0x80), get(0x84), get(0x88), get(0x8C)], [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn float_ops_compares_and_branches() {
        // R1 = 2.0 (MOV32I); R2 = R1 * 3.0 (FMUL32I); FSETP.GT P0 = R2 > 5.0;
        // @P0 BRA skip; R3 = 1; skip: R4 = R2 + R1 (FADD); EXIT
        let insns = [
            0x0100_0000_0000_0001 | ((2.0f32.to_bits() as u64) << 20) | 0x0007_0000,
            0x1E00_0000_0000_0102 | ((3.0f32.to_bits() as u64) << 20) | 0x0007_0000,
            // FSETP.GT.AND P0, PT, R2, 5.0, PT (immediate form 36b0)
            0x36B0_0000_0000_0000 | (4u64 << 48) | (7u64 << 39) | (((5.0f32.to_bits() >> 12) as u64 & 0x7FFFF) << 20) | (2 << 8) | 0x7 | 0x0007_0000,
            // @P0 BRA +8 (skip the next instruction)
            0xE240_0000_0000_000F | (8u64 << 20),
            0x0100_0000_0000_0003 | (1u64 << 20) | 0x0007_0000,
            0x5C58_0000_0000_0004 | (1 << 20) | (2 << 8) | 0x0007_0000,
            0xE300_0000_0007_000F,
        ];
        let mut env = Env {
            attrs: vec![],
            out: vec![],
            cb: vec![],
        };
        let x = run(&program(&insns), &mut env).unwrap();
        assert_eq!(f32::from_bits(x.regs[2]), 6.0);
        assert_eq!(x.regs[3], 0, "branch skipped the MOV32I");
        assert_eq!(f32::from_bits(x.regs[4]), 8.0);
    }

    #[test]
    fn reports_unsupported_instructions() {
        let mut env = Env {
            attrs: vec![],
            out: vec![],
            cb: vec![],
        };
        let r = run(&program(&[0xDEAD_0000_0007_0000]), &mut env);
        assert!(matches!(r, Err(ShaderError::Unsupported(0xDEAD, _))));
    }
}
