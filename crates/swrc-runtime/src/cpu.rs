//! Rust mirrors of the C ABI in `swrc_runtime.h` (SwrcCpu, SwrcHost, SwrcModuleInfo).

use std::ffi::c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub union VReg {
    pub b: [u8; 16],
    pub d: [u64; 2],
}

#[repr(C)]
pub struct Cpu {
    pub x: [u64; 32],
    pub n: u8,
    pub z: u8,
    pub c: u8,
    pub v: u8,
    pub fpcr: u32,
    pub fpsr: u32,
    pub q: [VReg; 32],
    pub tpidr_el0: u64,
    pub tpidrro_el0: u64,
    pub excl_addr: u64,
    pub excl_val: u64,
    pub excl_val2: u64,
    pub excl_valid: i32,
    pub user: *mut c_void,
    pub halt: u32,
    pub jmp: *mut c_void,
    /// Return address being unwound to (SWRC_RETURN), or 0.
    pub unwind: u64,
}

pub const SP: usize = 31;
pub const LR: usize = 30;

/// Values for `Cpu::halt`, matching swrc_runtime.h.
pub mod halt {
    pub const EXIT_PROCESS: u32 = 1;
    pub const EXIT_THREAD: u32 = 2;
    pub const FATAL: u32 = 3;
}

impl Cpu {
    pub fn boxed() -> Box<Cpu> {
        // All-zero is a valid initial state (null pointers, zero registers).
        Box::new(unsafe { std::mem::zeroed() })
    }
}

#[repr(C)]
#[derive(Default, Debug, Clone, Copy)]
pub struct ModuleInfo {
    pub image_base: u64,
    pub image_size: u64,
    pub entry: u64,
    pub function_count: u64,
    pub cpu_size: u32,
    pub host_size: u32,
}

pub type Ctx = *mut c_void;

#[repr(C)]
pub struct HostTable {
    pub size: u32,
    pub ctx: Ctx,
    pub svc: unsafe extern "C" fn(Ctx, *mut Cpu, *mut u8, u32, u64),
    pub unimpl: unsafe extern "C" fn(Ctx, *mut Cpu, u64, u32),
    pub brk: unsafe extern "C" fn(Ctx, *mut Cpu, u32, u64),
    pub mrs: unsafe extern "C" fn(Ctx, *mut Cpu, u32) -> u64,
    pub msr: unsafe extern "C" fn(Ctx, *mut Cpu, u32, u64),
    pub cntvct: unsafe extern "C" fn(Ctx) -> u64,
    pub missing_function: unsafe extern "C" fn(Ctx, *mut Cpu, *mut u8, u64),
    pub stub: unsafe extern "C" fn(Ctx, *mut Cpu, *mut u8, u64),
    /// A `try` replacement (the recompiler's `hle_try`): nonzero when the
    /// runtime handled the call, 0 to run the original code. Modules built
    /// before it have a table without this field.
    pub hle_try: unsafe extern "C" fn(Ctx, *mut Cpu, *mut u8, u64) -> u32,
    /// The host function for a guest address in any loaded module (game
    /// and game_late), or 0. Modules built before it lack this field.
    pub lookup: unsafe extern "C" fn(Ctx, u64) -> usize,
}

/// The table's size for modules built before `hle_try`.
pub const HOST_TABLE_V1_SIZE: usize = std::mem::size_of::<HostTable>() - 2 * std::mem::size_of::<usize>();
/// The table's size for modules built before `lookup`.
pub const HOST_TABLE_V2_SIZE: usize = std::mem::size_of::<HostTable>() - std::mem::size_of::<usize>();

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_matches_c_header() {
        // Offsets follow from swrc_runtime.h; the module also reports its size at load.
        assert_eq!(std::mem::offset_of!(Cpu, fpcr), 260);
        assert_eq!(std::mem::offset_of!(Cpu, q), 272);
        assert_eq!(std::mem::offset_of!(Cpu, tpidrro_el0), 792);
        assert_eq!(std::mem::offset_of!(Cpu, halt), 840);
        assert_eq!(std::mem::size_of::<Cpu>(), 864);
        assert_eq!(std::mem::size_of::<HostTable>(), 96);
        // And before lookup, the 88-byte one.
        assert_eq!(HOST_TABLE_V2_SIZE, 88);
        // Modules built before hle_try have the 80-byte table.
        assert_eq!(HOST_TABLE_V1_SIZE, 80);
    }
}
