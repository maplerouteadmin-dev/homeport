//! Maxwell macro engine (MME) interpreter.
//!
//! Programs are uploaded to the 3D engine and invoked through methods
//! 0xE00+2n. They run on eight 32-bit registers (r0 reads as zero), consume
//! their call parameters in order, read engine registers, and send method
//! writes back to the engine. Branches and the exit flag have one delay slot.

/// What a running macro can do to the engine.
pub trait MmeHost {
    /// Reads engine register `method`.
    fn read(&mut self, method: u32) -> u32;
    /// Writes `value` to engine method `method` (performing its action).
    fn send(&mut self, method: u32, value: u32);
}

/// Upper bound on executed instructions per call (guards against runaway loops).
const STEP_LIMIT: usize = 1 << 20;

#[derive(Clone, Copy)]
struct Op(u32);

impl Op {
    fn operation(self) -> u32 {
        self.0 & 7
    }
    fn result_op(self) -> u32 {
        (self.0 >> 4) & 7
    }
    fn branch_if_nonzero(self) -> bool {
        (self.0 >> 4) & 1 == 1
    }
    fn annul(self) -> bool {
        (self.0 >> 5) & 1 == 1
    }
    fn exit(self) -> bool {
        (self.0 >> 7) & 1 == 1
    }
    fn dst(self) -> usize {
        ((self.0 >> 8) & 7) as usize
    }
    fn src_a(self) -> usize {
        ((self.0 >> 11) & 7) as usize
    }
    fn src_b(self) -> usize {
        ((self.0 >> 14) & 7) as usize
    }
    /// 18-bit signed immediate.
    fn imm(self) -> i32 {
        (self.0 as i32) >> 14
    }
    fn alu_op(self) -> u32 {
        (self.0 >> 17) & 0x1F
    }
    fn bf_src(self) -> u32 {
        (self.0 >> 17) & 0x1F
    }
    fn bf_size(self) -> u32 {
        (self.0 >> 22) & 0x1F
    }
    fn bf_dst(self) -> u32 {
        (self.0 >> 27) & 0x1F
    }
    fn bf_mask(self) -> u32 {
        ((1u64 << self.bf_size()) - 1) as u32
    }
}

struct Machine<'a, H: MmeHost> {
    code: &'a [u32],
    regs: [u32; 8],
    carry: bool,
    pc: usize,
    delayed_pc: Option<usize>,
    method: u32,
    increment: u32,
    params: &'a [u32],
    next_param: usize,
    host: &'a mut H,
    steps: usize,
}

impl<H: MmeHost> Machine<'_, H> {
    fn reg(&self, r: usize) -> u32 {
        self.regs[r]
    }
    fn set(&mut self, r: usize, v: u32) {
        if r != 0 {
            self.regs[r] = v;
        }
    }
    fn fetch(&mut self) -> u32 {
        let v = self.params.get(self.next_param).copied().unwrap_or(0);
        self.next_param += 1;
        v
    }
    fn set_method(&mut self, v: u32) {
        self.method = v & 0xFFF;
        self.increment = (v >> 12) & 0x3F;
    }
    fn send(&mut self, v: u32) {
        self.host.send(self.method, v);
        self.method = (self.method + self.increment) & 0xFFF;
    }

    fn alu(&mut self, op: u32, a: u32, b: u32) -> u32 {
        match op {
            0 => {
                let r = a as u64 + b as u64;
                self.carry = r > u32::MAX as u64;
                r as u32
            }
            1 => {
                let r = a as u64 + b as u64 + self.carry as u64;
                self.carry = r > u32::MAX as u64;
                r as u32
            }
            2 => {
                let r = (a as u64).wrapping_sub(b as u64);
                self.carry = r < 0x1_0000_0000;
                r as u32
            }
            3 => {
                let r = (a as u64).wrapping_sub(b as u64).wrapping_sub((!self.carry) as u64);
                self.carry = r < 0x1_0000_0000;
                r as u32
            }
            8 => a ^ b,
            9 => a | b,
            10 => a & b,
            11 => a & !b,
            12 => !(a & b),
            _ => 0,
        }
    }

    fn result(&mut self, op: u32, dst: usize, v: u32) {
        match op {
            0 => {
                let p = self.fetch();
                self.set(dst, p);
            }
            1 => self.set(dst, v),
            2 => {
                self.set(dst, v);
                self.set_method(v);
            }
            3 => {
                let p = self.fetch();
                self.set(dst, p);
                self.send(v);
            }
            4 => {
                self.set(dst, v);
                self.send(v);
            }
            5 => {
                let p = self.fetch();
                self.set(dst, p);
                self.set_method(v);
            }
            6 => {
                self.set(dst, v);
                self.set_method(v);
                let p = self.fetch();
                self.send(p);
            }
            _ => {
                self.set(dst, v);
                self.set_method(v);
                self.send((v >> 12) & 0x3F);
            }
        }
    }

    /// Executes one instruction; returns false when the macro has exited.
    fn step(&mut self, delay_slot: bool) -> bool {
        self.steps += 1;
        if self.steps > STEP_LIMIT {
            return false;
        }
        let base = self.pc;
        let op = Op(self.code.get(self.pc).copied().unwrap_or(0));
        self.pc += 1;
        if let Some(t) = self.delayed_pc.take() {
            self.pc = t;
        }
        match op.operation() {
            0 => {
                let (a, b) = (self.reg(op.src_a()), self.reg(op.src_b()));
                let v = self.alu(op.alu_op(), a, b);
                self.result(op.result_op(), op.dst(), v);
            }
            1 => {
                let v = self.reg(op.src_a()).wrapping_add(op.imm() as u32);
                self.result(op.result_op(), op.dst(), v);
            }
            2 => {
                let (mut dst, src) = (self.reg(op.src_a()), self.reg(op.src_b()));
                let field = (src >> op.bf_src()) & op.bf_mask();
                dst &= !(op.bf_mask() << op.bf_dst());
                dst |= field << op.bf_dst();
                self.result(op.result_op(), op.dst(), dst);
            }
            3 => {
                let (shift, src) = (self.reg(op.src_a()), self.reg(op.src_b()));
                let v = (src.checked_shr(shift).unwrap_or(0) & op.bf_mask()) << op.bf_dst();
                self.result(op.result_op(), op.dst(), v);
            }
            4 => {
                let (shift, src) = (self.reg(op.src_a()), self.reg(op.src_b()));
                let v = ((src >> op.bf_src()) & op.bf_mask()).checked_shl(shift).unwrap_or(0);
                self.result(op.result_op(), op.dst(), v);
            }
            5 => {
                let method = self.reg(op.src_a()).wrapping_add(op.imm() as u32);
                let v = self.host.read(method & 0xFFF);
                self.result(op.result_op(), op.dst(), v);
            }
            7 => {
                let v = self.reg(op.src_a());
                let taken = (v != 0) == op.branch_if_nonzero();
                if taken && !delay_slot {
                    let target = (base as i64 + op.imm() as i64).max(0) as usize;
                    if op.annul() {
                        self.pc = target;
                        return true;
                    }
                    self.delayed_pc = Some(target);
                    return self.step(true);
                }
            }
            _ => {}
        }
        // The exit flag has a delay slot too (and is ignored inside one).
        if op.exit() && !delay_slot {
            self.step(true);
            return false;
        }
        true
    }
}

/// Uploaded macro code and start addresses.
pub struct MacroEngine {
    pub code: Vec<u32>,
    pub starts: Vec<u32>,
    pub code_ptr: usize,
    pub start_ptr: usize,
}

impl Default for MacroEngine {
    fn default() -> Self {
        MacroEngine {
            code: vec![0; 0x2000],
            starts: vec![0; 0x80],
            code_ptr: 0,
            start_ptr: 0,
        }
    }
}

impl MacroEngine {
    pub fn upload_code(&mut self, word: u32) {
        if let Some(c) = self.code.get_mut(self.code_ptr) {
            *c = word;
        }
        self.code_ptr += 1;
    }
    pub fn upload_start(&mut self, word: u32) {
        if let Some(s) = self.starts.get_mut(self.start_ptr) {
            *s = word;
        }
        self.start_ptr += 1;
    }

    /// Runs macro `index` with its call parameters.
    pub fn call(&self, index: usize, params: &[u32], host: &mut impl MmeHost) {
        let Some(&start) = self.starts.get(index) else { return };
        run(&self.code, start as usize, params, host);
    }
}

/// Runs a macro starting at code word `start`.
pub fn run(code: &[u32], start: usize, params: &[u32], host: &mut impl MmeHost) {
    let mut m = Machine {
        code,
        regs: [0; 8],
        carry: false,
        pc: start,
        delayed_pc: None,
        method: 0,
        increment: 0,
        params,
        next_param: 0,
        host,
        steps: 0,
    };
    let first = m.fetch();
    m.set(1, first);
    while m.step(false) {}
}

#[cfg(test)]
// Hand-assembled instructions spell out zero-valued fields for readability.
#[allow(clippy::identity_op)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Recorder {
        regs: BTreeMap<u32, u32>,
        sent: Vec<(u32, u32)>,
    }
    impl MmeHost for Recorder {
        fn read(&mut self, method: u32) -> u32 {
            self.regs.get(&method).copied().unwrap_or(0)
        }
        fn send(&mut self, method: u32, value: u32) {
            self.regs.insert(method, value);
            self.sent.push((method, value));
        }
    }

    /// 0x11: add-immediate 0 into r0 with result "move" (word 0 would fetch a parameter).
    const NOP: u32 = 0x11;

    /// Assembles an instruction.
    fn ins(operation: u32, result: u32, dst: u32, a: u32, b_or_imm: u32, exit: bool) -> u32 {
        operation | (result << 4) | ((exit as u32) << 7) | (dst << 8) | (a << 11) | (b_or_imm << 14)
    }
    fn addi(result: u32, dst: u32, a: u32, imm: i32, exit: bool) -> u32 {
        1 | (result << 4) | ((exit as u32) << 7) | (dst << 8) | (a << 11) | (((imm as u32) & 0x3FFFF) << 14)
    }

    #[test]
    fn sends_parameters_to_incrementing_methods() {
        // r1 = first param (implicit). Set method 0x100 with increment 1,
        // send r1, then send the next two params (fetch-and-send), exit.
        let code = [
            addi(2, 0, 0, 0x100 | (1 << 12), false), // MoveAndSetMethod: method=0x100, inc=1
            ins(0, 4, 0, 1, 0, false),               // ALU add r1+r0 -> MoveAndSend r1
            addi(3, 0, 0, 0, false),                 // FetchAndSend: send result (0)... uses immediate result
            ins(0, 3, 0, 0, 0, true),                // FetchAndSend 0 and exit
            NOP,                                     // delay slot
        ];
        let mut h = Recorder::default();
        run(&code, 0, &[7, 8, 9], &mut h);
        assert_eq!(h.sent, [(0x100, 7), (0x101, 0), (0x102, 0)]);
    }

    #[test]
    fn loops_with_delay_slot_branch() {
        // r2 = param count from first param; loop: send fetched param, r2 -= 1, branch while nonzero.
        let code = [
            addi(1, 2, 1, 0, false),                 // r2 = r1 (count)
            addi(2, 0, 0, 0x200 | (1 << 12), false), // method 0x200, inc 1
            // loop body (pc 2): fetch param into r3 and send r3
            ins(0, 0, 3, 0, 0, false), // IgnoreAndFetch -> r3 = param
            ins(0, 4, 0, 3, 0, false), // send r3
            addi(1, 2, 2, -1, false),  // r2 -= 1
            // branch back to pc 2 if r2 != 0 (offset -3 from this instruction at pc 5), not annulled
            7 | (1 << 4) | (2 << 11) | (((-3i32 as u32) & 0x3FFFF) << 14),
            NOP,                      // delay slot
            ins(0, 1, 0, 0, 0, true), // exit
            NOP,
        ];
        let mut h = Recorder::default();
        run(&code, 0, &[3, 10, 20, 30], &mut h);
        assert_eq!(h.sent, [(0x200, 10), (0x201, 20), (0x202, 30)]);
    }

    #[test]
    fn reads_engine_registers_and_extracts_bits() {
        // r2 = read(0x50); r3 = insert bits 4..8 of r2 into bit 0; send r3 to 0x60.
        let mut h = Recorder::default();
        h.regs.insert(0x50, 0xAB0);
        let extract = 2 | (1 << 4) | (3 << 8) | (0 << 11) | (2 << 14) | (4 << 17) | (8 << 22) | (0 << 27);
        let code = [
            5 | (1 << 4) | (2 << 8) | (0 << 11) | (0x50 << 14), // r2 = read(r0 + 0x50)
            extract,
            addi(2, 0, 0, 0x60, false),
            ins(0, 4, 0, 3, 0, true),
            NOP,
        ];
        run(&code, 0, &[0], &mut h);
        assert_eq!(h.sent, [(0x60, 0xAB)]);
    }
}
