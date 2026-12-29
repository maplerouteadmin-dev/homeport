//! nn::jit: code a program generates while it runs (Super Mario 64 in Super
//! Mario 3D All-Stars, whose N64 emulator compiles MIPS code to AArch64).
//!
//! On the console the program hands a plugin NRO to the jit:u system
//! service, which loads it in its own process; the program asks it to
//! generate code (GenerateCode) into code memory that the program sees as
//! executable. Here the plugin was recompiled with the program (a late
//! module, as ldr:ro's NROs), so it runs in the program's own threads, and
//! the code memory is ordinary memory the program gave for it, seen at the
//! same address by both sides. The SDK's nn::jit functions are replaced
//! (the title's recompile settings list them) and call the plugin's
//! exports directly, as jit:u would.
//!
//! The code the plugin writes is AArch64 that no recompile has seen: a call
//! into it ends in `host_missing`, which hands it to [`a64`] (an
//! interpreter) while the address is in the code memory.

use crate::hle::{GuestCall, Hle};
use std::sync::Mutex;

pub mod a64;

/// The environment: one per program (the emulator makes one).
#[derive(Clone, Copy, Default, Debug)]
struct Env {
    /// Code memory: executable for the program (rx), read-only data (ro),
    /// and the work memory the plugin gets as transfer memory.
    rx: u64,
    rx_size: u64,
    ro: u64,
    ro_size: u64,
    tmem: u64,
    tmem_size: u64,
    /// The plugin's exports.
    generate: u64,
    control: u64,
    /// Scratch in guest memory: the plugin's context struct and the like.
    scratch: u64,
}

static ENV: Mutex<Option<Env>> = Mutex::new(None);
static RX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RX_END: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Statistics for the log: GenerateCode calls by command, bytes written.
static GENERATED: Mutex<[(u64, u64); 8]> = Mutex::new([(0, 0); 8]);

/// Whether `addr` is in generated code (the executable code memory).
#[inline]
pub fn contains(addr: u64) -> bool {
    let lo = RX.load(std::sync::atomic::Ordering::Relaxed);
    lo != 0 && addr >= lo && addr < RX_END.load(std::sync::atomic::Ordering::Relaxed)
}

fn log(c: &GuestCall, line: String) {
    c.env.with_kernel(&mut |k| k.log_line(line.clone()));
}

fn trace() -> bool {
    crate::env_flag!("SWRC_JITLOG")
}

/// Calls guest function `f` with register arguments `regs` (x0..) and
/// `stack` words at the callee's stack pointer; returns x0. Callee-saved
/// registers and the stack pointer come back as they were.
fn call_with_stack(c: &mut GuestCall, f: u64, regs: &[u64], stack: &[u64]) -> u64 {
    let sp = c.cpu.x[31];
    let new_sp = (sp - 0x100 - 8 * stack.len() as u64) & !0xF;
    for (i, w) in stack.iter().enumerate() {
        c.w64(new_sp + 8 * i as u64, *w);
    }
    c.cpu.x[31] = new_sp;
    let r = c.call(f, regs);
    c.cpu.x[31] = sp;
    r
}

/// The 64-bit ELF dynamic section of the module at `base` (via MOD0).
fn dynamic(c: &GuestCall, base: u64) -> std::collections::HashMap<i64, u64> {
    let mod0 = base + c.r32(base + 4) as u64;
    let dyn_at = mod0.wrapping_add(c.r32(mod0 + 4) as i32 as i64 as u64);
    let mut tags = std::collections::HashMap::new();
    for i in 0..512u64 {
        let (t, v) = (c.r64(dyn_at + 16 * i) as i64, c.r64(dyn_at + 16 * i + 8));
        if t == 0 {
            break;
        }
        tags.entry(t).or_insert(v);
    }
    tags
}

fn cstr(c: &GuestCall, at: u64) -> String {
    let b = c.read(at, 256);
    let n = b.iter().position(|&x| x == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

/// Relocates the plugin at `base` (as nn::ro would) and returns its
/// defined symbols. Imports resolve to the program's symbols; one the
/// program doesn't have becomes a stub that logs and returns 0.
fn link_plugin(c: &mut GuestCall, base: u64) -> std::collections::HashMap<String, u64> {
    let tags = dynamic(c, base);
    let (symtab, strtab) = (base + tags.get(&6).copied().unwrap_or(0), base + tags.get(&5).copied().unwrap_or(0));
    let nsyms = if strtab > symtab { (strtab - symtab) / 24 } else { 0 };
    let mut defined = std::collections::HashMap::new();
    let mut names = Vec::new();
    for i in 0..nsyms.min(4096) {
        let e = symtab + 24 * i;
        let name = cstr(c, strtab + c.r32(e) as u64);
        let shndx = c.read(e + 6, 2);
        let value = c.r64(e + 8);
        if u16::from_le_bytes([shndx[0], shndx[1]]) != 0 && !name.is_empty() {
            defined.insert(name.clone(), base + value);
        }
        names.push((name, u16::from_le_bytes([shndx[0], shndx[1]]) != 0, value));
    }
    let resolve = |c: &mut GuestCall, i: usize| -> u64 {
        let Some((name, def, value)) = names.get(i) else { return 0 };
        if *def {
            return base + value;
        }
        let at = c.symbol(name);
        if at != 0 {
            return at;
        }
        let n = name.clone();
        let mut stub = 0;
        c.env.with_kernel(&mut |k| {
            let n = n.clone();
            stub = k.hle.guest_fn(&format!("jit-plugin-import:{n}"), move |c: &mut GuestCall| {
                log(c, format!("[jit] the plugin called {n}, which nothing provides (x0 0x{:x})", c.arg(0)));
                c.ret(0);
            });
        });
        stub
    };
    for (table, size) in [(7i64, 8i64), (23, 2)] {
        let (Some(t), Some(sz)) = (tags.get(&table), tags.get(&size)) else { continue };
        for k in 0..(*sz / 24) {
            let r = base + t + 24 * k;
            let (off, info, addend) = (c.r64(r), c.r64(r + 8), c.r64(r + 16) as i64);
            let at = base + off;
            match info as u32 {
                // R_AARCH64_RELATIVE
                1027 => c.w64(at, base.wrapping_add(addend as u64)),
                // ABS64, GLOB_DAT, JUMP_SLOT
                257 | 1025 | 1026 => {
                    let s = resolve(c, (info >> 32) as usize);
                    c.w64(at, s.wrapping_add(addend as u64));
                }
                0 => {}
                other => log(c, format!("[jit] plugin relocation type {other} at 0x{at:x} not handled")),
            }
        }
    }
    defined
}

/// The context the plugin's GenerateCode, Control and OnPrepared get:
/// the code memory as the program sees it (+0x00), the transfer memory
/// (+0x20), and the code memory as the plugin writes it (+0x30): the same.
fn write_context(c: &mut GuestCall, at: u64, e: &Env) {
    for (i, v) in [e.rx, e.rx_size, e.ro, e.ro_size, e.tmem, e.tmem_size, e.rx, e.ro].iter().enumerate() {
        c.w64(at + 8 * i as u64, *v);
    }
}

pub fn install(h: &mut Hle) {
    h.register_guest("_ZN2nn3jit10InitializeEv", |c: &mut GuestCall| c.ret(0));
    h.register_guest("_ZN2nn3jit8FinalizeEv", |c: &mut GuestCall| c.ret(0));
    h.register_guest("_ZN2nn3jit21DestroyJitEnvironmentENS0_9JitHandleE", |c: &mut GuestCall| {
        log(c, "[jit] DestroyJitEnvironment".into());
        c.ret(0);
    });
    // (JitHandle* out, const Configuration& {rx size, ro size}, const
    // PluginInfo& {nrr, nrr size, nro, nro size, ...}, void* work, size_t size)
    h.register_guest(
        "_ZN2nn3jit20CreateJitEnvironmentEPNS0_9JitHandleERKNS0_27JitEnvironmentConfigurationERKNS0_13JitPluginInfoEPvm",
        |c: &mut GuestCall| {
            let (out, cfg, plugin, work, work_size) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4));
            let (rx_size, ro_size) = (c.r64(cfg), c.r64(cfg + 8));
            let (nro, nro_size) = (c.r64(plugin + 0x10), c.r64(plugin + 0x18));
            let mut e = Env {
                rx: work,
                rx_size,
                ro: work + rx_size,
                ro_size,
                tmem: work + rx_size + ro_size,
                tmem_size: work_size.saturating_sub(rx_size + ro_size),
                ..Env::default()
            };
            log(
                c,
                format!(
                    "[jit] CreateJitEnvironment: code 0x{:x} (0x{rx_size:x}), data 0x{:x} (0x{ro_size:x}), work 0x{:x} (0x{:x}); plugin NRO at 0x{nro:x} (0x{nro_size:x} bytes)",
                    e.rx, e.ro, e.tmem, e.tmem_size
                ),
            );
            // The plugin: mapped where it was recompiled, then linked.
            let bss = c.r32(nro + 0x38) as u64;
            let mut mapped: Result<u64, u32> = Err(0);
            let mut lines = Vec::new();
            c.env.with_kernel(&mut |k| mapped = crate::services::ro::map_late_nro(&mut k.mem, &mut lines, nro, nro_size, bss));
            for l in lines {
                log(c, l);
            }
            let Ok(base) = mapped else {
                log(c, "[jit] the plugin NRO can't be loaded: no code can be generated".into());
                c.ret(crate::result::INVALID_STATE as u64);
                return;
            };
            let syms = link_plugin(c, base);
            let sym = |n: &str| syms.get(n).copied().unwrap_or(0);
            e.generate = sym("nnjitpluginGenerateCode");
            e.control = sym("nnjitpluginControl");
            let mut scratch = 0;
            c.env.with_kernel(&mut |k| scratch = k.alloc_host(0x1000).unwrap_or(0));
            e.scratch = scratch;
            // As jit:u's LoadPlugin: constructors, then the exports in order.
            c.call(sym("_init"), &[]);
            let version = c.call(sym("nnjitpluginGetVersion"), &[]) as u32;
            let lookup = {
                let mut at = 0;
                c.env.with_kernel(&mut |k| {
                    at = k.hle.guest_fn("jit-plugin-lookup", |c: &mut GuestCall| {
                        let name = cstr(c, c.arg(0));
                        let at = c.symbol(&name);
                        log(c, format!("[jit] the plugin looks up {name}: 0x{at:x}"));
                        c.ret(at);
                    })
                });
                at
            };
            c.w64(scratch, lookup);
            c.call(sym("nnjitpluginResolveBasicSymbols"), &[lookup]);
            c.call(sym("nnjitpluginSetupDiagnostics"), &[1, scratch]);
            c.call(sym("nnjitpluginConfigure"), &[0]);
            write_context(c, scratch + 0x100, &e);
            c.call(sym("nnjitpluginOnPrepared"), &[scratch + 0x100]);
            log(c, format!("[jit] plugin at 0x{base:x} (version {version}), GenerateCode 0x{:x}, Control 0x{:x}", e.generate, e.control));
            RX.store(e.rx, std::sync::atomic::Ordering::Relaxed);
            RX_END.store(e.rx + e.rx_size, std::sync::atomic::Ordering::Relaxed);
            *ENV.lock().unwrap() = Some(e);
            c.w64(out, 1);
            c.ret(0);
        },
    );
    // JitEnvironmentInfo (by value, x8): the code memory as the program sees it.
    h.register_guest("_ZN2nn3jit21GetJitEnvironmentInfoENS0_9JitHandleE", |c: &mut GuestCall| {
        let e = ENV.lock().unwrap().unwrap_or_default();
        let at = c.cpu.x[8];
        for (i, v) in [e.rx, e.rx_size, e.ro, e.ro_size].iter().enumerate() {
            c.w64(at + 8 * i as u64, *v);
        }
    });
    // (CodeRange* out_rx, CodeRange* out_ro, JitHandle, u64 command, const
    // void* in, size_t in_size, const CodeRange& rx, const CodeRange& ro,
    // [stack] const void* data, size_t data_size, void* out, size_t out_size)
    // -> the plugin's s32.
    h.register_guest(
        "_ZN2nn3jit12GenerateCodeEPNS0_9CodeRangeES2_NS0_9JitHandleEmPKvmRKS1_S7_S5_mPvm",
        |c: &mut GuestCall| {
            let Some(e) = *ENV.lock().unwrap() else {
                c.ret(u32::MAX as u64);
                return;
            };
            let a: Vec<u64> = (0..8).map(|i| c.arg(i)).collect();
            let sp = c.cpu.x[31];
            let (data, data_size, out, out_size) = (c.r64(sp), c.r64(sp + 8), c.r64(sp + 0x10), c.r64(sp + 0x18));
            let s = e.scratch;
            // +0x200 context, +0x240 the s32, +0x260 data as a 0x20-byte struct.
            write_context(c, s + 0x200, &e);
            c.w32(s + 0x240, 0);
            let mut d = c.read(data, data_size.min(0x20) as usize);
            d.resize(0x20, 0);
            c.write(s + 0x260, &d);
            for r in [a[0], a[1]] {
                c.w64(r, 0);
                c.w64(r + 8, 0);
            }
            if trace() {
                let (rxo, rxs) = (c.r64(a[6]), c.r64(a[6] + 8));
                log(c, format!("[jit] GenerateCode command {} in 0x{:x} (0x{:x}) range 0x{rxo:x}+0x{rxs:x} data {:x?}", a[3], a[4], a[5], &d[..data_size.min(0x20) as usize]));
            }
            call_with_stack(c, e.generate, &[s + 0x240, a[0], a[1], s + 0x200, a[3], a[4], a[5], a[6]], &[a[7], s + 0x260, data_size, out, out_size]);
            let r = c.r32(s + 0x240);
            let (off, size) = (c.r64(a[0]), c.r64(a[0] + 8));
            let calls = {
                let mut g = GENERATED.lock().unwrap();
                let slot = &mut g[(a[3] as usize).min(7)];
                slot.0 += 1;
                slot.1 += size;
                g.iter().map(|s| s.0).sum::<u64>()
            };
            if calls.is_power_of_two() || calls % 4096 == 0 {
                log(c, format!("{} (instructions interpreted so far: {})", stats(), a64::EXECUTED.load(std::sync::atomic::Ordering::Relaxed)));
            }
            if trace() {
                log(c, format!("[jit]   -> {r}: code at 0x{:x} (0x{size:x} bytes)", e.rx + off));
            }
            c.ret(r as u64);
        },
    );
    // (JitHandle, u64 command, const void* in, size_t, void* out, size_t) -> s32
    h.register_guest("_ZN2nn3jit7ControlENS0_9JitHandleEmPKvmPvm", |c: &mut GuestCall| {
        let Some(e) = *ENV.lock().unwrap() else {
            c.ret(u32::MAX as u64);
            return;
        };
        let a: Vec<u64> = (0..6).map(|i| c.arg(i)).collect();
        let s = e.scratch;
        write_context(c, s + 0x300, &e);
        c.w32(s + 0x340, 0);
        if trace() {
            log(c, format!("[jit] Control command {} in 0x{:x} (0x{:x}) out 0x{:x} (0x{:x})", a[1], a[2], a[3], a[4], a[5]));
        }
        c.call(e.control, &[s + 0x340, s + 0x300, a[1], a[2], a[3], a[4], a[5]]);
        let r = c.r32(s + 0x340);
        c.ret(r as u64);
    });
}

/// A line for the log: what was generated so far.
pub fn stats() -> String {
    let g = GENERATED.lock().unwrap();
    let parts: Vec<String> = g.iter().enumerate().filter(|(_, s)| s.0 > 0).map(|(i, s)| format!("command {i}: {} calls, 0x{:x} bytes", s.0, s.1)).collect();
    format!("[jit] generated: {}", parts.join("; "))
}
