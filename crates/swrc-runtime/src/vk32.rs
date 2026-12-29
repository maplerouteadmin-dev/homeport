//! Vulkan for 32-bit programs (Super Mario 3D All-Stars' Super Mario Galaxy,
//! an AArch32 program drawing through the console's Vulkan driver).
//!
//! vkhle's handlers read the game's structures in the 64-bit layout. A
//! 32-bit program's differ wherever a pointer, a `size_t` or a dispatchable
//! handle sits (4 bytes there, 8 here, and everything after them moves). So
//! around each replaced function of a 32-bit program:
//!
//! - [`tables::pre`] copies the structures the arguments point to into the
//!   64-bit layout, in a scratch area of guest memory past the program's 4 GB
//!   (the handlers see guest addresses, not where they live), and points the
//!   arguments there. Pointers to data that is the same in both layouts
//!   (strings, shader code, arrays of numbers and of non-dispatchable
//!   handles, plain structures) are only widened: a 32-bit address is the
//!   same guest address.
//! - Dispatchable handles (VkInstance, VkPhysicalDevice, VkDevice, VkQueue,
//!   VkCommandBuffer: pointers on the console) are 32-bit tokens for the
//!   host's handles.
//! - Results the handler writes into scratch (handles, structures with
//!   pointers or `size_t`, a mapped pointer) are written back in the 32-bit
//!   layout by [`tables::post`].
//!
//! The tables (`vk32_gen.rs`) are generated from ash's definitions by
//! tools/gen_vk32.py. Nothing here runs for a 64-bit program.

use crate::cpu::Cpu;
use std::collections::HashMap;
use std::sync::Mutex;

#[path = "vk32_gen.rs"]
pub mod tables;

/// Scratch for the 64-bit copies: guest memory past what a 32-bit program
/// can address, mapped on first use. Each call starts at the beginning of
/// its thread's slice (calls on different threads run at once).
const SCRATCH_BASE: u64 = 0x18_0000_0000;
const SLICE: u64 = 0x100_0000;
const SLICES: u64 = 64;

/// Tokens for dispatchable handles: 32-bit values the program never
/// dereferences (the replaced driver made them), in a range no guest memory
/// is mapped at (the top of the host-allocation region, unused).
const TOKEN_BASE: u32 = 0xF7F0_0000;

struct Tokens {
    to_host: Vec<u64>,
    to_token: HashMap<u64, u32>,
}
static TOKENS: Mutex<Option<Tokens>> = Mutex::new(None);

fn token_of(host: u64) -> u32 {
    if host == 0 {
        return 0;
    }
    let mut g = TOKENS.lock().unwrap();
    let t = g.get_or_insert_with(|| Tokens { to_host: Vec::new(), to_token: HashMap::new() });
    if let Some(&k) = t.to_token.get(&host) {
        return k;
    }
    let k = TOKEN_BASE + 16 * t.to_host.len() as u32;
    t.to_host.push(host);
    t.to_token.insert(host, k);
    k
}

fn host_of(token: u32) -> u64 {
    if token < TOKEN_BASE {
        return token as u64;
    }
    let g = TOKENS.lock().unwrap();
    g.as_ref().and_then(|t| t.to_host.get(((token - TOKEN_BASE) / 16) as usize).copied()).unwrap_or(0)
}

/// Which scratch slice each thread uses, and how far the slices are mapped.
static SLICE_OF: Mutex<Option<HashMap<std::thread::ThreadId, u64>>> = Mutex::new(None);

fn my_slice(map: &mut dyn FnMut(u64, u64) -> bool) -> u64 {
    let id = std::thread::current().id();
    let mut g = SLICE_OF.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    if let Some(&s) = m.get(&id) {
        return s;
    }
    let n = m.len() as u64 % SLICES;
    let s = SCRATCH_BASE + n * SLICE;
    if !m.values().any(|&v| v == s) {
        map(s, SLICE);
    }
    m.insert(id, s);
    s
}

/// Converts one call's structures (see the module comment).
pub struct X {
    m: *mut u8,
    at: u64,
    end: u64,
}

impl X {
    pub fn new(m: *mut u8, map: &mut dyn FnMut(u64, u64) -> bool) -> X {
        let s = my_slice(map);
        X { m, at: s, end: s + SLICE }
    }
    fn mapped(&self, a: u64, n: u64) -> bool {
        a != 0 && crate::memory::mapped_now(a, n)
    }
    pub fn r32(&self, a: u64) -> u32 {
        if !self.mapped(a, 4) {
            return 0;
        }
        unsafe { std::ptr::read_unaligned(self.m.add(a as usize) as *const u32) }
    }
    pub fn r64(&self, a: u64) -> u64 {
        if !self.mapped(a, 8) {
            return 0;
        }
        unsafe { std::ptr::read_unaligned(self.m.add(a as usize) as *const u64) }
    }
    fn w32(&self, a: u64, v: u32) {
        if self.mapped(a, 4) {
            unsafe { std::ptr::write_unaligned(self.m.add(a as usize) as *mut u32, v) }
        }
    }
    fn w64(&self, a: u64, v: u64) {
        unsafe { std::ptr::write_unaligned(self.m.add(a as usize) as *mut u64, v) }
    }
    fn alloc(&mut self, n: u64) -> u64 {
        let a = (self.at + 15) & !15;
        let n = n.max(8);
        if a + n > self.end {
            panic!("vk32: scratch full ({n:#x} bytes more)");
        }
        unsafe { std::ptr::write_bytes(self.m.add(a as usize), 0, n as usize) };
        self.at = a + n;
        a
    }
    /// Argument i as the handler reads it (X0-X7, then 8-byte stack slots).
    pub fn arg(&self, cpu: &Cpu, i: usize) -> u64 {
        if i < 8 { cpu.x[i] } else { self.r64(cpu.x[31] + 8 * (i as u64 - 8)) }
    }
    fn set_arg(&self, cpu: &mut Cpu, i: usize, v: u64) {
        if i < 8 {
            cpu.x[i] = v
        } else {
            self.w64(cpu.x[31] + 8 * (i as u64 - 8), v)
        }
    }

    // Fields of a structure: s in the program's layout, d in the copy.
    pub fn copy(&mut self, s: u64, d: u64, n: u64) {
        if self.mapped(s, n) {
            unsafe { std::ptr::copy_nonoverlapping(self.m.add(s as usize), self.m.add(d as usize), n as usize) }
        }
    }
    pub fn wide(&mut self, s: u64, d: u64) {
        let v = self.r32(s) as u64;
        self.w64(d, v);
    }
    pub fn dh(&mut self, s: u64, d: u64) {
        let v = host_of(self.r32(s));
        self.w64(d, v);
    }
    /// A pNext chain: each structure Vulkan knows converted; unknown ones
    /// (the console's own) are left out.
    pub fn next(&mut self, s: u64, d: u64) {
        let mut p = self.r32(s) as u64;
        let mut hops = 0;
        while p != 0 && hops < 16 {
            hops += 1;
            let st = self.r32(p) as i32;
            if let Some((_, s64, f)) = tables::next_size(st) {
                let nd = self.alloc(s64);
                f(self, p, nd);
                self.w64(d, nd);
                return;
            }
            crate::vkhle::report32(st);
            p = self.r32(p + 4) as u64;
        }
        self.w64(d, 0);
    }
    pub fn dh_array(&mut self, s: u64, d: u64, n: u64) {
        let p = self.r32(s) as u64;
        if p == 0 || n == 0 {
            self.w64(d, 0);
            return;
        }
        let nd = self.alloc(8 * n);
        for i in 0..n {
            let v = host_of(self.r32(p + 4 * i));
            self.w64(nd + 8 * i, v);
        }
        self.w64(d, nd);
    }
    pub fn array(&mut self, s: u64, d: u64, n: u64, s32: u64, s64: u64, f: fn(&mut X, u64, u64)) {
        let p = self.r32(s) as u64;
        // An unused pointer may hold anything (Vulkan ignores some by state).
        if p == 0 || n == 0 || n > 0x10000 || !self.mapped(p, s32 * n) {
            self.w64(d, 0);
            return;
        }
        let nd = self.alloc(s64 * n);
        for i in 0..n {
            f(self, p + i * s32, nd + i * s64);
        }
        self.w64(d, nd);
    }
    pub fn ptr_array(&mut self, s: u64, d: u64, n: u64) {
        let p = self.r32(s) as u64;
        if p == 0 || n == 0 || n > 0x10000 {
            self.w64(d, 0);
            return;
        }
        let nd = self.alloc(8 * n);
        for i in 0..n {
            let v = self.r32(p + 4 * i) as u64;
            self.w64(nd + 8 * i, v);
        }
        self.w64(d, nd);
    }

    // Arguments.
    pub fn arg_dh(&mut self, cpu: &mut Cpu, i: usize) {
        let v = host_of(self.arg(cpu, i) as u32);
        self.set_arg(cpu, i, v);
    }
    pub fn arg_dh_array(&mut self, cpu: &mut Cpu, i: usize, n: u64) {
        let p = self.arg(cpu, i);
        if p == 0 || n == 0 {
            return;
        }
        let nd = self.alloc(8 * n);
        for k in 0..n {
            let v = host_of(self.r32(p + 4 * k));
            self.w64(nd + 8 * k, v);
        }
        self.set_arg(cpu, i, nd);
    }
    pub fn arg_array(&mut self, cpu: &mut Cpu, i: usize, n: u64, s32: u64, s64: u64, f: fn(&mut X, u64, u64)) {
        let p = self.arg(cpu, i);
        if p == 0 || n == 0 || n > 0x10000 {
            return;
        }
        let nd = self.alloc(s64 * n);
        for k in 0..n {
            f(self, p + k * s32, nd + k * s64);
        }
        self.set_arg(cpu, i, nd);
    }
    pub fn arg_ptr_array(&mut self, cpu: &mut Cpu, i: usize, n: u64) {
        let p = self.arg(cpu, i);
        if p == 0 || n == 0 || n > 0x10000 {
            return;
        }
        let nd = self.alloc(8 * n);
        for k in 0..n {
            let v = self.r32(p + 4 * k) as u64;
            self.w64(nd + 8 * k, v);
        }
        self.set_arg(cpu, i, nd);
    }

    // Results.
    pub fn out(&mut self, cpu: &mut Cpu, i: usize, size: u64) -> u64 {
        if self.arg(cpu, i) == 0 {
            return 0;
        }
        let nd = self.alloc(size);
        self.set_arg(cpu, i, nd);
        nd
    }
    pub fn out_struct(&mut self, cpu: &mut Cpu, i: usize, n: u64, s32: u64, s64: u64, f: fn(&mut X, u64, u64)) -> u64 {
        let p = self.arg(cpu, i);
        if p == 0 {
            return 0;
        }
        let n = n.max(1);
        let nd = self.alloc(s64 * n);
        // sType and pNext as the program set them (a chain asks for more).
        for k in 0..n {
            f(self, p + k * s32, nd + k * s64);
        }
        self.set_arg(cpu, i, nd);
        nd
    }
    pub fn out_dh_back(&mut self, out: u64, orig: u64, n: u64) {
        if out == 0 || orig == 0 {
            return;
        }
        for k in 0..n.min(0x10000) {
            let v = self.r64(out + 8 * k);
            self.w32(orig + 4 * k, token_of(v));
        }
    }
    pub fn out_ptr_back(&mut self, out: u64, orig: u64) {
        if out == 0 || orig == 0 {
            return;
        }
        let v = self.r64(out);
        if v > u32::MAX as u64 {
            crate::vkhle::report(&format!("vk32: pointer {v:#x} does not fit a 32-bit program"));
        }
        self.w32(orig, v as u32);
    }
    pub fn out_struct_back(&mut self, out: u64, orig: u64, n: u64, s32: u64, s64: u64, b: fn(&mut X, u64, u64)) {
        if out == 0 || orig == 0 {
            return;
        }
        for k in 0..n.clamp(1, 0x10000) {
            b(self, out + k * s64, orig + k * s32);
        }
    }
    pub fn dh_back(&mut self, d: u64, s: u64) {
        let v = token_of(self.r64(d));
        self.w32(s, v);
    }
    pub fn narrow(&mut self, d: u64, s: u64) {
        let v = self.r64(d) as u32;
        self.w32(s, v);
    }
    pub fn copy_back(&mut self, d: u64, s: u64, n: u64) {
        if self.mapped(s, n) {
            unsafe { std::ptr::copy_nonoverlapping(self.m.add(d as usize), self.m.add(s as usize), n as usize) }
        }
    }
}

/// The AAPCS signatures of the replaced functions with 64-bit arguments.
pub fn install_signatures() {
    for (name, sig) in tables::SIGNATURES {
        crate::abi32::set_signature(name, sig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip() {
        let a = token_of(0x7ff6_1234_5678);
        let b = token_of(0x7ff6_1234_9999);
        assert_ne!(a, b);
        assert!(a >= TOKEN_BASE);
        assert_eq!(host_of(a), 0x7ff6_1234_5678);
        assert_eq!(token_of(0x7ff6_1234_5678), a);
        assert_eq!(token_of(0), 0);
        assert_eq!(host_of(0), 0);
    }
}
