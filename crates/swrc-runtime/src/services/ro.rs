//! `ldr:ro` / `ro:1`: the loader's side of nn::ro, for NROs the program
//! loads itself (Super Smash Bros. Ultimate's fighter, item and common
//! code: about a hundred NROs inside data.arc).
//!
//! On the console the program reads an NRO into a buffer and asks ldr:ro to
//! map it as code at a random address; its own nn::ro then relocates and
//! links it. Here every NRO the program will load was recompiled ahead of
//! time at a fixed address beside the NSOs (`late` modules in
//! swrc_modules.json), so mapping one means finding it by its module ID,
//! mapping its segments at that address and copying the program's bytes
//! there. The program's own nn::ro does the rest, as on the console.

use super::{Ctx, Reply, Service, unknown};
use crate::ipc::Request;
use crate::loader::ModuleLayout;
use crate::memory::{PAGE, perm, state};
use std::sync::{Mutex, OnceLock};

static LATE: OnceLock<Vec<ModuleLayout>> = OnceLock::new();
/// Mapped late modules: (base, end of their mapping).
static MAPPED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// The image's late modules (loader.rs, at start).
pub fn set_late_modules(m: Vec<ModuleLayout>) {
    let _ = LATE.set(m);
}

/// ro's result module (22).
const fn ro(desc: u32) -> u32 {
    22 | (desc << 9)
}
const INVALID_NRO: u32 = ro(1);
const NOT_LOADED: u32 = ro(1062);

pub struct Ro {
    name: &'static str,
}

impl Ro {
    pub fn new(name: &'static str) -> Self {
        Ro { name }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// MapManualLoadModuleMemory(pid, nro_address, nro_size, bss_address, bss_size).
fn map_nro(ctx: &mut Ctx, req: &Request) -> Reply {
    let (nro_addr, nro_size, bss_size) = (req.arg_u64(8), req.arg_u64(16), req.arg_u64(32));
    match map_late_nro(ctx.mem, ctx.log, nro_addr, nro_size, bss_size) {
        Ok(base) => Reply::ok().u64(base),
        Err(e) => Reply::err(e),
    }
}

/// Maps the NRO the program read to `nro_addr` where it was recompiled
/// (found by its module ID) and copies it there: its base, or the error.
/// Also for jit.rs (a JIT plugin, which jit:u loads on the console).
pub fn map_late_nro(mem: &mut crate::memory::GuestMemory, log: &mut Vec<String>, nro_addr: u64, nro_size: u64, bss_size: u64) -> Result<u64, u32> {
    let head = mem.read_vec(nro_addr, 0x60)?;
    if head.get(0x10..0x14) != Some(b"NRO0") {
        log.push(format!("[ro] LoadModule: no NRO at 0x{nro_addr:x}"));
        return Err(INVALID_NRO);
    }
    let id = hex(&head[0x40..0x60]);
    let Some(m) = LATE.get().and_then(|l| l.iter().find(|m| m.module_id.as_deref() == Some(id.as_str()))) else {
        // Not recompiled ahead of time: nothing can run it.
        // SWRC_SAVE_NRO=<folder>: saved there as the title read it, for
        // `swrc recomp` (a title whose NRO `swrc nros` can't find).
        if let Some(dir) = crate::envs::var("SWRC_SAVE_NRO")
            && let Ok(bytes) = mem.read_vec(nro_addr, nro_size as usize)
        {
            let file = std::path::Path::new(&dir).join(format!("{}.nro", &id[..16]));
            let saved = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, bytes));
            log.push(format!("[ro] NRO saved to {}: {saved:?}", file.display()));
        }
        log.push(format!(
            "[ro] LoadModule: NRO {id} (0x{nro_size:x} bytes + 0x{bss_size:x} bss) was not recompiled with the game: \
             give it to `swrc recomp` (game/nro)"
        ));
        return Err(INVALID_NRO);
    };
    let end = (m.base + nro_size + bss_size).next_multiple_of(PAGE).max(m.data.1.next_multiple_of(PAGE));
    {
        let mapped = MAPPED.lock().unwrap();
        if mapped.iter().any(|(b, _)| *b == m.base) {
            log.push(format!("[ro] LoadModule: {} is already mapped", m.name));
            return Err(INVALID_NRO);
        }
    }
    let bytes = mem.read_vec(nro_addr, nro_size as usize)?;
    let segments = [
        (m.text, state::CODE_STATIC, perm::RX),
        (m.rodata, state::CODE_STATIC, perm::R),
        ((m.data.0, end), state::CODE_MUTABLE, perm::RW),
    ];
    let mut at = m.base;
    for ((lo, hi), st, pm) in segments {
        let start = (lo & !(PAGE - 1)).max(at);
        let stop = hi.next_multiple_of(PAGE).max(start);
        if stop == start {
            continue;
        }
        if let Err(e) = mem.map(start, stop - start, st, pm) {
            log.push(format!("[ro] LoadModule: mapping {} at 0x{start:x} failed (0x{e:x})", m.name));
            let _ = mem.unmap(m.base, start - m.base);
            return Err(e);
        }
        at = stop;
    }
    mem.write(m.base, &bytes)?;
    MAPPED.lock().unwrap().push((m.base, at));
    log.push(format!(
        "[ro] LoadModule: {} at 0x{:x} (0x{nro_size:x} bytes + 0x{bss_size:x} bss)",
        m.name, m.base
    ));
    Ok(m.base)
}

/// UnmapManualLoadModuleMemory(pid, address).
fn unmap_nro(ctx: &mut Ctx, req: &Request) -> Reply {
    let addr = req.arg_u64(8);
    let mut mapped = MAPPED.lock().unwrap();
    let Some(i) = mapped.iter().position(|(b, _)| *b == addr) else {
        return Reply::err(NOT_LOADED);
    };
    let (b, e) = mapped.remove(i);
    match ctx.mem.unmap(b, e - b) {
        Ok(()) => {
            ctx.log.push(format!("[ro] UnloadModule at 0x{b:x}"));
            Reply::ok()
        }
        Err(e) => Reply::err(e),
    }
}

impl Service for Ro {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            0 => map_nro(ctx, req),
            1 => unmap_nro(ctx, req),
            // RegisterModuleInfo / UnregisterModuleInfo (the NRRs: the
            // modules were checked when they were recompiled),
            // RegisterProcessHandle, RegisterProcessModuleInfo.
            2 | 3 | 4 | 10 => Reply::ok(),
            c => unknown(ctx, self.name, c),
        }
    }
}
