//! Process setup. Homebrew (NRO) follows the homebrew loader ABI (switchbrew
//! "Homebrew ABI"): X0 = loader config entries, X1 = -1, heap and argv
//! supplied by config. A program recompiled from NSO modules starts like a
//! Horizon process: each module's segments mapped with their own memory state
//! and permissions (text R-X and rodata R as CodeStatic, data and bss RW as
//! CodeMutable), the first module's entry called with X0 = 0 and X1 = the main
//! thread handle, and no heap until the program asks for one. For a retail
//! title the first module is rtld, which finds the other modules by walking
//! the address space with svcQueryMemory and links them itself.

use crate::cpu::{Cpu, LR, ModuleInfo, SP};
use crate::image::Image;
use crate::kernel::{GuestThread, Kernel, Object, layout};
use crate::memory::{PAGE, perm, state};
use crate::svc::{MAIN_THREAD_ID, set_heap_size};
use std::sync::Arc;

/// Return address given to the entry point; returning there ends the process.
pub const HOST_RETURN: u64 = 0;
pub const MAIN_STACK_SIZE: u64 = 0x10_0000;

#[derive(Clone, Debug)]
pub struct LaunchOptions {
    /// argv[0] followed by arguments.
    pub args: Vec<String>,
    pub heap_size: u64,
    /// libnx AppletType: 0 = Application (applet services, hid), -2 = None.
    pub applet_type: i64,
}

/// libnx AppletType_Application.
pub const APPLET_TYPE_APPLICATION: i64 = 0;
/// libnx AppletType_None: run without the applet framework.
pub const APPLET_TYPE_NONE: i64 = -2;

impl Default for LaunchOptions {
    fn default() -> Self {
        LaunchOptions {
            args: vec!["sdmc:/switch/app.nro".into()],
            heap_size: 0x800_0000,
            applet_type: APPLET_TYPE_APPLICATION,
        }
    }
}

mod key {
    pub const END_OF_LIST: u32 = 0;
    pub const MAIN_THREAD_HANDLE: u32 = 1;
    pub const OVERRIDE_HEAP: u32 = 3;
    pub const ARGV: u32 = 5;
    pub const SYSCALL_AVAILABLE_HINT: u32 = 6;
    pub const APPLET_TYPE: u32 = 7;
    pub const RANDOM_SEED: u32 = 14;
    pub const HOS_VERSION: u32 = 16;
    pub const SYSCALL_AVAILABLE_HINT2: u32 = 17;
}

fn quote_arg(a: &str) -> String {
    if a.contains(' ') { format!("\"{a}\"") } else { a.to_string() }
}

/// One module of the image (`swrc_modules.json`, written by `swrc recomp`).
#[derive(Clone, Debug, serde::Deserialize)]
pub struct ModuleLayout {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub text: (u64, u64),
    pub rodata: (u64, u64),
    pub data: (u64, u64),
    /// Loaded by the program at run time through nn::ro (an NRO), so not
    /// mapped at start: services/ro.rs maps it when the program asks.
    #[serde(default)]
    pub late: bool,
    /// A late module's NRO module ID (hex), to recognise it by.
    #[serde(default)]
    pub module_id: Option<String>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct Layout {
    /// "nro", "nso" or "nso32" (a 32-bit program, started like "nso").
    pub kind: String,
    pub modules: Vec<ModuleLayout>,
}

impl Layout {
    pub fn parse(json: &[u8]) -> Result<Layout, String> {
        serde_json::from_slice(json).map_err(|e| format!("swrc_modules.json: {e}"))
    }
    /// Started as a Horizon process rather than through the homebrew ABI.
    pub fn is_process(&self) -> bool {
        self.kind == "nso" || self.is_aarch32()
    }
    /// A 32-bit (AArch32) program, recompiled by the a32 path.
    pub fn is_aarch32(&self) -> bool {
        self.kind == "nso32"
    }
}

/// What the runtime uses from a program's NPDM (`main.npdm`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Npdm {
    pub name: String,
    pub main_thread_priority: u8,
    pub main_thread_core: u8,
    pub main_thread_stack_size: u32,
    pub program_id: u64,
    pub system_resource_size: u32,
    /// Flags bits 1-3: 0 = 32-bit, 1 = 36-bit, 2 = 32-bit without the alias
    /// region (Tokyo Mirage Sessions), 3 = 39-bit.
    pub address_space_type: u8,
}

impl Npdm {
    /// Parses the META header and the program ID from its ACI0 section.
    pub fn parse(b: &[u8]) -> Option<Npdm> {
        let u32_at = |o: usize| b.get(o..o + 4).map(|v| u32::from_le_bytes(v.try_into().unwrap()));
        if b.get(..4) != Some(b"META") {
            return None;
        }
        let name = b.get(0x20..0x30)?;
        let name = String::from_utf8_lossy(name.split(|&c| c == 0).next().unwrap_or(&[])).into_owned();
        let aci = u32_at(0x70)? as usize;
        let program_id = match b.get(aci..aci + 4) {
            Some(b"ACI0") => u64::from_le_bytes(b.get(aci + 0x10..aci + 0x18)?.try_into().ok()?),
            _ => 0,
        };
        Some(Npdm {
            name,
            main_thread_priority: *b.get(0xE)?,
            main_thread_core: *b.get(0xF)?,
            main_thread_stack_size: u32_at(0x1C)?,
            system_resource_size: u32_at(0x14)?,
            program_id,
            address_space_type: (*b.get(0xC)? >> 1) & 7,
        })
    }
}

/// Maps each module's segments with Horizon's states and permissions and
/// copies the image into them.
fn map_modules(k: &mut Kernel, layout: &Layout, image_base: u64, image: &Image) -> Result<(), String> {
    crate::services::ro::set_late_modules(layout.modules.iter().filter(|m| m.late).cloned().collect());
    for m in layout.modules.iter().filter(|m| !m.late) {
        let mut mapped_to = m.base;
        let segments = [
            (m.text, state::CODE_STATIC, perm::RX),
            (m.rodata, state::CODE_STATIC, perm::R),
            (m.data, state::CODE_MUTABLE, perm::RW),
        ];
        for ((lo, hi), st, pm) in segments {
            let start = (lo & !(PAGE - 1)).max(mapped_to);
            let end = hi.next_multiple_of(PAGE).max(start);
            if end == start {
                continue;
            }
            k.mem
                .map(start, end - start, st, pm)
                .map_err(|e| format!("mapping module `{}` at 0x{start:x} failed (result 0x{e:x})", m.name))?;
            // (A packed image holds no zero pages: fresh memory is zero.)
            for (at, bytes) in image.runs(start - image_base, end - image_base) {
                k.mem
                    .write(image_base + at, bytes)
                    .map_err(|e| format!("writing module `{}` (0x{e:x})", m.name))?;
            }
            mapped_to = end;
        }
    }
    Ok(())
}

/// Starts a program made of NSO modules the way Horizon starts a process.
fn setup_process(k: &mut Kernel, info: &ModuleInfo, image: &Image, layout: &Layout, npdm: Option<&Npdm>) -> Result<Box<Cpu>, String> {
    let err = |what: &str, e: u32| format!("mapping {what} failed (result 0x{e:x})");
    let aarch32 = layout.is_aarch32();
    if aarch32 {
        k.use_aarch32_layout();
    }
    let main_stack = if aarch32 { crate::aarch32::layout::MAIN_STACK } else { layout::MAIN_STACK };
    map_modules(k, layout, info.image_base, image)?;
    let stack_size = npdm
        .map(|n| n.main_thread_stack_size as u64)
        .filter(|s| *s > 0)
        .unwrap_or(MAIN_STACK_SIZE)
        .next_multiple_of(PAGE);
    let priority = npdm.map(|n| n.main_thread_priority as u32).unwrap_or(0x2C);
    if let Some(n) = npdm {
        k.program_id = n.program_id;
        // OpenCourse World (SMM2 only, ocw.rs): decided once the program is
        // known, before it runs; its name services join the others.
        crate::services::ocw::init(n.program_id);
        if crate::services::ocw::active().is_some() {
            crate::services::sdk::register_online(&mut k.registry);
        }
        k.system_resource_size = n.system_resource_size as u64;
        // (A 32-bit process keeps its alias region below 4 GB.)
        if n.system_resource_size > 0 && !aarch32 {
            k.alias = (layout::VAMM_ALIAS_BASE, crate::quirks::vamm_alias_size(n.program_id));
        k.total_memory = crate::quirks::total_memory(n.program_id);
        }
    }
    if aarch32 {
        // Without an alias region (address space type 2) its 1 GB goes to the heap.
        if npdm.is_some_and(|n| n.address_space_type == 2) && crate::envs::var("SWRC_A32_HEAP1G").is_none() {
            crate::aarch32::set_heap_size(2 * crate::aarch32::layout::HEAP_SIZE);
            k.alias = (crate::aarch32::layout::HEAP_BASE + crate::aarch32::heap_size(), 0);
        }
        // GetInfo 6 (total memory): what start-up code (TMS's own nninitStartup)
        // sets the heap to, minus GetInfo 7 (used, 1 MB at start), must fit the
        // heap region; the 64-bit 3.875 GiB does not.
        k.total_memory = crate::aarch32::heap_size() + 0x10_0000;
    }
    crate::quirks::apply(k, layout);
    k.mem
        .map(main_stack, stack_size, state::STACK, perm::RW)
        .map_err(|e| err("main stack", e))?;
    let tls = k.alloc_tls().map_err(|e| err("TLS", e))?;
    let main = Arc::new(GuestThread::new(
        MAIN_THREAD_ID,
        info.entry,
        0,
        main_stack + stack_size,
        tls,
        priority,
        0,
    ));
    main.started.store(true, std::sync::atomic::Ordering::SeqCst);
    k.threads.insert(MAIN_THREAD_ID, main.clone());
    let thread = k.add_handle(Object::Thread(main));
    k.main_thread = thread;
    let mut cpu = Cpu::boxed();
    if aarch32 {
        // r0 = 0, r1 = the main thread's handle, as for 64-bit.
        crate::aarch32::start_regs(&mut cpu, 0, thread as u64, main_stack + stack_size, HOST_RETURN, tls);
    } else {
        cpu.x[0] = 0;
        cpu.x[1] = thread as u64;
        cpu.x[LR] = HOST_RETURN;
        cpu.x[SP] = layout::MAIN_STACK + stack_size;
        cpu.tpidrro_el0 = tls;
    }
    cpu.user = MAIN_THREAD_ID as usize as *mut std::ffi::c_void;
    Ok(cpu)
}

pub fn setup(k: &mut Kernel, info: &ModuleInfo, image: &Image, modules: Option<&Layout>, npdm: Option<&Npdm>, opts: &LaunchOptions) -> Result<Box<Cpu>, String> {
    if image.len() != info.image_size {
        return Err(format!(
            "image is {} bytes but the module expects {} (rebuild with matching swrc recomp output)",
            image.len(),
            info.image_size
        ));
    }
    if let Some(l) = modules.filter(|l| l.is_process()) {
        return setup_process(k, info, image, l, npdm);
    }
    let err = |what: &str, e: u32| format!("mapping {what} failed (result 0x{e:x})");
    let image_pages = (info.image_size + PAGE - 1) & !(PAGE - 1);
    k.mem
        .map(info.image_base, image_pages, state::CODE_STATIC, 7)
        .map_err(|e| err("module image", e))?;
    for (at, bytes) in image.runs(0, image.len()) {
        k.mem.write(info.image_base + at, bytes).map_err(|e| err("module image", e))?;
    }
    set_heap_size(k, opts.heap_size).map_err(|e| err("heap", e))?;
    k.mem
        .map(layout::MAIN_STACK, MAIN_STACK_SIZE, state::STACK, perm::RW)
        .map_err(|e| err("main stack", e))?;
    let tls = k.alloc_tls().map_err(|e| err("TLS", e))?;
    k.mem
        .map(layout::CONFIG_BASE, 4 * PAGE, state::NORMAL, perm::RW)
        .map_err(|e| err("loader config", e))?;

    let main = Arc::new(GuestThread::new(
        MAIN_THREAD_ID,
        info.entry,
        layout::CONFIG_BASE,
        layout::MAIN_STACK + MAIN_STACK_SIZE,
        tls,
        0x2C,
        0,
    ));
    main.started.store(true, std::sync::atomic::Ordering::SeqCst);
    k.threads.insert(MAIN_THREAD_ID, main.clone());
    let thread = k.add_handle(Object::Thread(main));
    k.main_thread = thread;
    let argv_addr = layout::CONFIG_BASE + PAGE;
    let mut argv: Vec<u8> = opts.args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ").into_bytes();
    argv.truncate(2 * PAGE as usize - 1);
    argv.push(0);
    k.mem.write(argv_addr, &argv).map_err(|e| err("argv", e))?;

    let (r0, r1) = (k.random(), k.random());
    let entries: [(u32, u64, u64); 9] = [
        (key::MAIN_THREAD_HANDLE, thread as u64, 0),
        (key::APPLET_TYPE, opts.applet_type as u64, 0),
        (key::OVERRIDE_HEAP, layout::HEAP_BASE, opts.heap_size),
        (key::ARGV, 0, argv_addr),
        (key::HOS_VERSION, k.hos_version as u64, 0),
        (key::SYSCALL_AVAILABLE_HINT, u64::MAX, u64::MAX),
        (key::SYSCALL_AVAILABLE_HINT2, u64::MAX, 0),
        (key::RANDOM_SEED, r0, r1),
        (key::END_OF_LIST, 0, 0),
    ];
    let mut cfg = Vec::with_capacity(entries.len() * 24);
    for (key, v0, v1) in entries {
        cfg.extend_from_slice(&key.to_le_bytes());
        cfg.extend_from_slice(&0u32.to_le_bytes());
        cfg.extend_from_slice(&v0.to_le_bytes());
        cfg.extend_from_slice(&v1.to_le_bytes());
    }
    k.mem.write(layout::CONFIG_BASE, &cfg).map_err(|e| err("loader config", e))?;

    let mut cpu = Cpu::boxed();
    cpu.x[0] = layout::CONFIG_BASE;
    cpu.x[1] = u64::MAX;
    cpu.x[LR] = HOST_RETURN;
    cpu.x[SP] = layout::MAIN_STACK + MAIN_STACK_SIZE;
    cpu.tpidrro_el0 = tls;
    cpu.user = MAIN_THREAD_ID as usize as *mut std::ffi::c_void;
    Ok(cpu)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_npdm_meta_and_program_id() {
        let mut b = vec![0u8; 0x200];
        b[..4].copy_from_slice(b"META");
        b[0xE] = 44;
        b[0xF] = 0;
        b[0x1C..0x20].copy_from_slice(&0x40000u32.to_le_bytes());
        b[0x20..0x26].copy_from_slice(b"retail");
        b[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        b[0x80..0x84].copy_from_slice(b"ACI0");
        b[0x90..0x98].copy_from_slice(&0x0100_0000_0053_4c00u64.to_le_bytes());
        let n = Npdm::parse(&b).unwrap();
        assert_eq!(n.name, "retail");
        assert_eq!((n.main_thread_priority, n.main_thread_stack_size), (44, 0x40000));
        assert_eq!(n.program_id, 0x0100_0000_0053_4c00);
        assert!(Npdm::parse(b"NOPE").is_none());
    }
}
