//! 32-bit (AArch32) processes: the address-space layout below 4 GB, the
//! registers a 32-bit thread starts with, and the return convention of
//! code lifted by `swrc-recomp`'s a32 path. Nothing here runs for a 64-bit
//! program: every caller checks [`active`] (or `Kernel::aarch32`) first.
//!
//! Register mapping of lifted A32 code on `Cpu` (see swrc_a32.h): r0-r14 in
//! the low halves of x[0..15] (r13 = SP, r14 = LR), x[15] = the target of
//! the next return or computed branch, TPIDRURO in `tpidrro_el0`.

use crate::cpu::Cpu;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set once, when a 32-bit program's process is set up (one per runtime).
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the running program is 32-bit.
#[inline]
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// The heap region's size: 1 GB, or 2 GB for a process without an alias
/// region (the heap then takes the alias region's place).
static HEAP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(layout::HEAP_SIZE);

pub fn heap_size() -> u64 {
    HEAP.load(Ordering::Relaxed)
}

pub(crate) fn set_heap_size(v: u64) {
    HEAP.store(v, Ordering::Relaxed);
}

pub(crate) fn set_active() {
    ACTIVE.store(true, Ordering::Relaxed);
    // arm32-abi's flag (pointer widths, HLE call ABI, host function base).
    crate::abi32::set_32bit(true);
}

pub const SP: usize = 13;
pub const LR: usize = 14;
/// Holds the return target after a function returns (lifted code checks it).
pub const RET: usize = 15;

/// Address-space layout of a 32-bit process (NPDM address space type 1 or 2).
///
/// Horizon's 32-bit space (Atmosphère/yuzu KAddressSpaceInfo, width 32): the
/// code region ("MapSmall") is 2 MB .. 1 GB, the rest up to 4 GB ("MapLarge")
/// holds a 1 GB heap region and a 1 GB alias region at kernel-chosen places,
/// and the stack region is the whole space. Here the regions are fixed, and
/// the stack region the guest is told about is a part of its own (as the
/// 64-bit layout does) so the SDK's thread stacks never land on the pages
/// the runtime keeps for itself (TLS, host allocations). Everything ends
/// below 4 GB: the program holds addresses in 32-bit registers.
pub mod layout {
    /// The code region: modules from 0x200000 (`swrc recomp`'s 32-bit load
    /// base). GetInfo 12/13 (ASLR region) answer with it, as on the console.
    pub const ASLR_BASE: u64 = 0x20_0000;
    pub const ASLR_SIZE: u64 = 0x4000_0000 - ASLR_BASE;
    pub const HEAP_BASE: u64 = 0x4000_0000;
    pub const HEAP_SIZE: u64 = 0x4000_0000;
    pub const ALIAS_BASE: u64 = 0x8000_0000;
    pub const ALIAS_SIZE: u64 = 0x4000_0000;
    pub const STACK_BASE: u64 = 0xC000_0000;
    /// The main thread's stack, first in the stack region.
    pub const MAIN_STACK: u64 = STACK_BASE;
    pub const TLS_BASE: u64 = 0xE000_0000;
    pub const TLS_SIZE: u64 = 0x10_0000;
    /// The part of the stack region the guest is told about (GetInfo 15)
    /// and may map stacks into: below TLS_BASE.
    pub const GUEST_STACK_SIZE: u64 = TLS_BASE - STACK_BASE;
    pub const CONFIG_BASE: u64 = 0xE100_0000;
    /// Memory the runtime's own handlers allocate in guest space.
    pub const HOST_ALLOC_BASE: u64 = 0xE800_0000;
    pub const HOST_ALLOC_SIZE: u64 = 0x1000_0000;
    /// Kept free for host-function addresses handed to a 32-bit program
    /// (NVN procs and the like must fit in 32 bits; `hle::HOST_FN_BASE` is
    /// above 4 GB). Not mapped: a call there ends in `host_missing`.
    pub const HOST_FN_BASE: u64 = 0xF800_0000;
    pub const HOST_FN_END: u64 = 0xFFFF_0000;
}

/// GetInfo answers that differ for a 32-bit process (the region ids); None
/// for the others, which are the same as for 64-bit.
pub fn get_info(alias: (u64, u64), id0: u32) -> Option<u64> {
    Some(match id0 {
        2 => alias.0,
        3 => alias.1,
        4 => layout::HEAP_BASE,
        5 => heap_size(),
        12 => layout::ASLR_BASE,
        13 => layout::ASLR_SIZE,
        14 => layout::STACK_BASE,
        15 => layout::GUEST_STACK_SIZE,
        _ => return None,
    })
}

/// Registers a 32-bit thread starts with: r0 = `r0`, r1 = `r1`, SP, and LR
/// = `ret` (returning there ends the thread).
pub fn start_regs(cpu: &mut Cpu, r0: u64, r1: u64, stack_top: u64, ret: u64, tls: u64) {
    cpu.x[0] = r0 & 0xFFFF_FFFF;
    cpu.x[1] = r1 & 0xFFFF_FFFF;
    cpu.x[SP] = stack_top & 0xFFFF_FFFF;
    cpu.x[LR] = ret & 0xFFFF_FFFF;
    cpu.x[RET] = ret & 0xFFFF_FFFF;
    cpu.tpidrro_el0 = tls;
}

/// After a host function (HLE handler, stub) stands in for a guest function
/// called from lifted A32 code: it returns to LR, and the caller's lifted
/// code finds the return target in x[15].
#[inline]
pub fn hle_return(cpu: &mut Cpu) {
    if active() {
        cpu.x[RET] = cpu.x[LR] & 0xFFFF_FFFF;
    }
}

/// Return addresses from a 32-bit frame-pointer chain (clang's A32 frame
/// records: r11 points at {saved r11, saved lr}), innermost (LR) first.
pub fn backtrace(mem: &crate::memory::GuestMemory, cpu: &Cpu) -> Vec<u64> {
    let mut out = vec![cpu.x[LR] & 0xFFFF_FFFF];
    let mut fp = cpu.x[11] & 0xFFFF_FFFF;
    for _ in 0..24 {
        if fp == 0 || !fp.is_multiple_of(4) {
            break;
        }
        let (Ok(next), Ok(lr)) = (mem.read_u32(fp), mem.read_u32(fp + 4)) else {
            break;
        };
        if lr == 0 {
            break;
        }
        out.push(lr as u64);
        if next as u64 <= fp {
            break;
        }
        fp = next as u64;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::layout::*;
    use super::*;

    #[test]
    fn layout_fits_below_4gb_without_overlaps() {
        let regions = [
            (ASLR_BASE, ASLR_SIZE),
            (HEAP_BASE, HEAP_SIZE),
            (ALIAS_BASE, ALIAS_SIZE),
            (STACK_BASE, GUEST_STACK_SIZE),
            (TLS_BASE, TLS_SIZE),
            (CONFIG_BASE, 0x4000),
            (HOST_ALLOC_BASE, HOST_ALLOC_SIZE),
            (HOST_FN_BASE, HOST_FN_END - HOST_FN_BASE),
        ];
        for (i, a) in regions.iter().enumerate() {
            assert!(a.0 + a.1 <= 1 << 32, "region {i} ends past 4 GB");
            assert!(a.0.is_multiple_of(0x20_0000) || i >= 4, "region {i} not 2 MB aligned");
            for b in &regions[i + 1..] {
                assert!(a.0 + a.1 <= b.0 || b.0 + b.1 <= a.0, "regions overlap: {a:x?} {b:x?}");
            }
        }
        // Horizon's sizes: 1 GB heap and alias regions, code from 2 MB to 1 GB.
        assert_eq!((HEAP_SIZE, ALIAS_SIZE, ASLR_BASE + ASLR_SIZE), (1 << 30, 1 << 30, 1 << 30));
        // The 64-bit runtime's own ranges are far above.
        assert!(crate::hle::HOST_FN_BASE >= 1 << 32);
    }

    #[test]
    fn get_info_regions() {
        let a = (ALIAS_BASE, ALIAS_SIZE);
        assert_eq!(get_info(a, 4), Some(0x4000_0000));
        assert_eq!(get_info(a, 5), Some(0x4000_0000));
        assert_eq!(get_info(a, 12), Some(0x20_0000));
        assert_eq!(get_info(a, 13), Some(0x3FE0_0000));
        assert_eq!(get_info(a, 14), Some(0xC000_0000));
        assert_eq!(get_info(a, 15), Some(0x2000_0000));
        assert_eq!(get_info(a, 2), Some(0x8000_0000));
        assert_eq!(get_info(a, 6), None);
        assert_eq!(get_info(a, 18), None);
    }

    /// The kernel with the 32-bit regions, through the shared SVC dispatch
    /// and the 32-bit register shuffle.
    #[test]
    fn kernel_regions_and_svcs() {
        use crate::kernel::Kernel;
        use crate::memory::GuestMemory;
        let mut k = Kernel::new(GuestMemory::new().unwrap());
        k.set_aarch32_regions();
        assert_eq!(crate::svc::set_heap_size(&mut k, 0x20_0000), Ok(HEAP_BASE));
        assert_eq!(crate::svc::set_heap_size(&mut k, HEAP_SIZE + 0x20_0000), Err(crate::result::INVALID_SIZE));
        assert_eq!(k.alloc_tls(), Ok(TLS_BASE));
        assert_eq!(k.alloc_tls(), Ok(TLS_BASE + 0x200));
        assert_eq!(k.alloc_host(0x1000), Ok(HOST_ALLOC_BASE));

        // svcGetInfo(14 = stack region address) from 32-bit registers.
        let mut c = Cpu::boxed();
        c.x[..4].copy_from_slice(&[0, 14, 0, 0]);
        c.x[5] = 0x55;
        let s = crate::svc32::enter(&mut c, 0x29);
        crate::svc::dispatch(&mut k, &mut c, 0x29);
        crate::svc32::finish(&mut k.mem, &mut c, 0x29, &s);
        assert_eq!(&c.x[..4], &[0, STACK_BASE, 0, 0]);
        assert_eq!(c.x[5], 0x55);

        // svcQueryMemory past everything mapped: the free block ends at 4 GB.
        let info = HEAP_BASE + 0x100;
        let mut c = Cpu::boxed();
        c.x[..3].copy_from_slice(&[info, 0, 0xF000_0000]);
        let s = crate::svc32::enter(&mut c, 0x06);
        crate::svc::dispatch(&mut k, &mut c, 0x06);
        crate::svc32::finish(&mut k.mem, &mut c, 0x06, &s);
        assert_eq!(c.x[0], 0);
        let (a, n) = (k.mem.read_u64(info).unwrap(), k.mem.read_u64(info + 8).unwrap());
        assert!(a <= 0xF000_0000 && a + n == 1 << 32, "block {a:x}+{n:x}");

        // svcMapMemory into the stack region (thread stacks), not elsewhere.
        let mut c = Cpu::boxed();
        c.x[..3].copy_from_slice(&[STACK_BASE + 0x10_0000, HEAP_BASE, 0x1000]);
        let s = crate::svc32::enter(&mut c, 0x04);
        crate::svc::dispatch(&mut k, &mut c, 0x04);
        crate::svc32::finish(&mut k.mem, &mut c, 0x04, &s);
        assert_eq!(c.x[0], 0);
        c.x[..3].copy_from_slice(&[0x1000_0000, HEAP_BASE + 0x1000, 0x1000]);
        crate::svc::dispatch(&mut k, &mut c, 0x04);
        assert_eq!(c.x[0], crate::result::INVALID_MEMORY_REGION as u64);
    }

    /// Without the switch, the kernel keeps the 64-bit layout.
    #[test]
    fn kernel_64bit_unchanged() {
        use crate::kernel::{Kernel, layout as l64};
        let mut k = Kernel::new(crate::memory::GuestMemory::new().unwrap());
        assert!(!k.aarch32);
        assert_eq!(crate::svc::set_heap_size(&mut k, 0x20_0000), Ok(l64::HEAP_BASE));
        assert_eq!(k.alloc_tls(), Ok(l64::TLS_BASE));
        assert_eq!(k.alloc_host(0x1000), Ok(l64::HOST_ALLOC_BASE));
        assert_eq!(k.alias, (l64::ALIAS_BASE, l64::ALIAS_SIZE));
        let mut c = Cpu::boxed();
        c.x[1] = 14;
        crate::svc::dispatch(&mut k, &mut c, 0x29);
        assert_eq!((c.x[0], c.x[1]), (0, l64::STACK_BASE));
    }

    #[test]
    fn start_registers() {
        let mut c = Cpu::boxed();
        c.x[31] = 7;
        start_regs(&mut c, 0x1234, 0x8001, 0xC010_0000, 0, 0xE000_0000);
        assert_eq!((c.x[0], c.x[1], c.x[13], c.x[14], c.x[15]), (0x1234, 0x8001, 0xC010_0000, 0, 0));
        assert_eq!(c.tpidrro_el0, 0xE000_0000);
        assert_eq!(c.x[31], 7, "AArch64 SP untouched");
    }
}
