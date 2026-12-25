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

    /// Makes the calling host thread calculate as this Cpu's FPCR says
    /// (flush-to-zero, rounding), as the module's swrc_set_fpcr does when the
    /// game writes it. Needed wherever a host thread or fiber starts or
    /// changes to running another Cpu: FPCR is a thread's register on the
    /// console, 0 in a new thread, while on Linux a new host thread starts
    /// with its starter's setting, and a new Windows fiber with the default.
    pub fn match_host_fp(&self) {
        host_fp::set(host_fp::of_fpcr(self.fpcr));
    }

    /// Runs guest code at `addr` with the module's run entry.
    ///
    /// # Safety
    /// As calling `run`: a loaded module's, with its guest memory `mem`.
    pub unsafe fn run(&mut self, run: unsafe extern "C" fn(*mut Cpu, *mut u8, u64) -> u32, mem: *mut u8, addr: u64) -> u32 {
        self.match_host_fp();
        unsafe { run(self, mem, addr) }
    }
}

/// The host's floating-point control register.
pub mod host_fp {
    /// The MXCSR for guest FPCR `v` (as swrc_glue.c's swrc_set_fpcr).
    pub fn of_fpcr(v: u32) -> u32 {
        const RC: [u32; 4] = [0, 0x4000, 0x2000, 0x6000]; // RN RP RM RZ
        0x1F80 | RC[(v >> 22 & 3) as usize] | if v & 1 << 24 != 0 { 0x8040 } else { 0 }
    }
    #[cfg(target_arch = "x86_64")]
    pub fn set(mxcsr: u32) {
        unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &mxcsr, options(nostack, readonly)) };
    }
    #[cfg(target_arch = "x86_64")]
    pub fn get() -> u32 {
        let mut v = 0u32;
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack)) };
        v
    }
    #[cfg(not(target_arch = "x86_64"))]
    pub fn set(_: u32) {}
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

    /// A thread's guest code calculates by its own FPCR (0 when new) from
    /// the first instruction, whatever the thread that started it has set (on
    /// Linux it starts with that).
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn guest_code_starts_with_its_own_fpcr() {
        unsafe extern "C" fn guest(_: *mut Cpu, _: *mut u8, _: u64) -> u32 {
            host_fp::get() & !0x3F
        }
        let starts = |fpcr: u32| {
            std::thread::spawn(move || {
                let mut cpu = Cpu::boxed();
                cpu.fpcr = fpcr;
                unsafe { cpu.run(guest, std::ptr::null_mut(), 0) }
            })
            .join()
            .unwrap()
        };
        std::thread::spawn(move || {
            host_fp::set(host_fp::of_fpcr(1 << 24 | 3 << 22));
            assert_eq!(host_fp::get() & !0x3F, 0xFFC0);
            let modes = [0, 1 << 22, 2 << 22, 3 << 22, 1 << 24].map(|v| (v, starts(v)));
            assert_eq!(modes.map(|m| m.1), [0x1F80, 0x5F80, 0x3F80, 0x7F80, 0x9FC0]);
        })
        .join()
        .unwrap();
    }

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
