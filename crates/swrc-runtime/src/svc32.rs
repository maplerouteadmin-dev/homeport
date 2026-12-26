//! System calls from 32-bit (AArch32) programs.
//!
//! Horizon's 32-bit SVC ABI has the same call numbers and the same kernel
//! functions as the 64-bit one; only the registers differ: arguments and
//! results are 32-bit in r0-r7, a 64-bit value takes two registers in a
//! per-call order (GetInfo's sub-id in r0 (low) and r3 (high), its result in
//! r1:r2; SleepThread's time in r0:r1; WaitSynchronization's timeout in
//! r0/r3), and registers that are not outputs keep their values.
//!
//! [`enter`] rewrites the registers into the AArch64 convention the shared
//! `threads::dispatch` / `svc::dispatch` read, and [`leave`] puts the
//! outputs back the 32-bit way and restores every other register. The
//! table follows the kernel's 32-bit wrappers (the register assignment of
//! Atmosphère's/yuzu's `*64From32` SVC wrappers, matched per argument with
//! the 64-bit ones); it was generated, one entry per SVC.

use crate::cpu::Cpu;

/// Where a 64-bit-convention register's value lives in the 32-bit ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reg {
    /// One 32-bit register.
    One(u8),
    /// A 64-bit value: (low register, high register).
    Pair(u8, u8),
}
use Reg::{One, Pair};

/// For each SVC: (inputs, outputs) as (AArch64 register, 32-bit location).
pub type Abi = (&'static [(u8, Reg)], &'static [(u8, Reg)]);

/// The registers of an SVC as the 32-bit code had them, for [`leave`].
#[derive(Clone, Copy)]
pub struct Saved {
    r: [u32; 16],
    abi: Option<Abi>,
}

/// The 32-bit register layout of SVC `imm`, None for unknown numbers.
pub fn abi(imm: u32) -> Option<Abi> {
    Some(match imm {
        // SetHeapSize
        0x01 => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // SetMemoryPermission
        0x02 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // SetMemoryAttribute
        0x03 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // MapMemory
        0x04 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // UnmapMemory
        0x05 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // QueryMemory
        0x06 => (&[(0, One(0)), (2, One(2))], &[(0, One(0)), (1, One(1))]),
        // ExitProcess
        0x07 => (&[], &[]),
        // CreateThread
        0x08 => (&[(1, One(1)), (2, One(2)), (3, One(3)), (4, One(0)), (5, One(4))], &[(0, One(0)), (1, One(1))]),
        // StartThread
        0x09 => (&[(0, One(0))], &[(0, One(0))]),
        // ExitThread
        0x0A => (&[], &[]),
        // SleepThread
        0x0B => (&[(0, Pair(0, 1))], &[]),
        // GetThreadPriority
        0x0C => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // SetThreadPriority
        0x0D => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // GetThreadCoreMask
        0x0E => (&[(2, One(2))], &[(0, One(0)), (1, One(1)), (2, Pair(2, 3))]),
        // SetThreadCoreMask
        0x0F => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3))], &[(0, One(0))]),
        // GetCurrentProcessorNumber
        0x10 => (&[], &[(0, One(0))]),
        // SignalEvent
        0x11 => (&[(0, One(0))], &[(0, One(0))]),
        // ClearEvent
        0x12 => (&[(0, One(0))], &[(0, One(0))]),
        // MapSharedMemory
        0x13 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // UnmapSharedMemory
        0x14 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // CreateTransferMemory
        0x15 => (&[(1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // CloseHandle
        0x16 => (&[(0, One(0))], &[(0, One(0))]),
        // ResetSignal
        0x17 => (&[(0, One(0))], &[(0, One(0))]),
        // WaitSynchronization
        0x18 => (&[(1, One(1)), (2, One(2)), (3, Pair(0, 3))], &[(0, One(0)), (1, One(1))]),
        // CancelSynchronization
        0x19 => (&[(0, One(0))], &[(0, One(0))]),
        // ArbitrateLock
        0x1A => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // ArbitrateUnlock
        0x1B => (&[(0, One(0))], &[(0, One(0))]),
        // WaitProcessWideKeyAtomic
        0x1C => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, Pair(3, 4))], &[(0, One(0))]),
        // SignalProcessWideKey
        0x1D => (&[(0, One(0)), (1, One(1))], &[]),
        // GetSystemTick
        0x1E => (&[], &[(0, Pair(0, 1))]),
        // ConnectToNamedPort
        0x1F => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // SendSyncRequest
        0x21 => (&[(0, One(0))], &[(0, One(0))]),
        // SendSyncRequestWithUserBuffer
        0x22 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // SendAsyncRequestWithUserBuffer
        0x23 => (&[(1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // GetProcessId
        0x24 => (&[(1, One(1))], &[(0, One(0)), (1, Pair(1, 2))]),
        // GetThreadId
        0x25 => (&[(1, One(1))], &[(0, One(0)), (1, Pair(1, 2))]),
        // Break
        0x26 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[]),
        // OutputDebugString
        0x27 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // ReturnFromException
        0x28 => (&[(0, One(0))], &[]),
        // GetInfo
        0x29 => (&[(1, One(1)), (2, One(2)), (3, Pair(0, 3))], &[(0, One(0)), (1, Pair(1, 2))]),
        // FlushEntireDataCache
        0x2A => (&[], &[]),
        // FlushDataCache
        0x2B => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // MapPhysicalMemory
        0x2C => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // UnmapPhysicalMemory
        0x2D => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // GetDebugFutureThreadInfo
        0x2E => (&[(2, One(2)), (3, Pair(0, 1))], &[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3)), (4, One(4)), (5, Pair(5, 6))]),
        // GetLastThreadInfo
        0x2F => (&[], &[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3)), (4, One(4)), (5, One(5)), (6, One(6))]),
        // GetResourceLimitLimitValue
        0x30 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, Pair(1, 2))]),
        // GetResourceLimitCurrentValue
        0x31 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, Pair(1, 2))]),
        // SetThreadActivity
        0x32 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // GetThreadContext3
        0x33 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // WaitForAddress
        0x34 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, Pair(3, 4))], &[(0, One(0))]),
        // SignalToAddress
        0x35 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // SynchronizePreemptionState
        0x36 => (&[], &[]),
        // GetResourceLimitPeakValue
        0x37 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, Pair(1, 2))]),
        // CreateIoPool
        0x39 => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // CreateIoRegion
        0x3A => (&[(1, One(1)), (2, Pair(2, 3)), (3, One(0)), (4, One(4)), (5, One(5))], &[(0, One(0)), (1, One(1))]),
        // KernelDebug
        0x3C => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4)), (3, Pair(5, 6))], &[]),
        // ChangeKernelTraceState
        0x3D => (&[(0, One(0))], &[]),
        // CreateSession
        0x40 => (&[(2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1)), (2, One(2))]),
        // AcceptSession
        0x41 => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // ReplyAndReceive
        0x43 => (&[(1, One(1)), (2, One(2)), (3, One(3)), (4, Pair(0, 4))], &[(0, One(0)), (1, One(1))]),
        // ReplyAndReceiveWithUserBuffer
        0x44 => (&[(1, One(1)), (2, One(2)), (3, One(3)), (4, One(0)), (5, One(4)), (6, Pair(5, 6))], &[(0, One(0)), (1, One(1))]),
        // CreateEvent
        0x45 => (&[], &[(0, One(0)), (1, One(1)), (2, One(2))]),
        // MapIoRegion
        0x46 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // UnmapIoRegion
        0x47 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // MapPhysicalMemoryUnsafe
        0x48 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // UnmapPhysicalMemoryUnsafe
        0x49 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // SetUnsafeLimit
        0x4A => (&[(0, One(0))], &[(0, One(0))]),
        // CreateCodeMemory
        0x4B => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, One(1))]),
        // ControlCodeMemory
        0x4C => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, Pair(4, 5)), (4, One(6))], &[(0, One(0))]),
        // SleepSystem
        0x4D => (&[], &[]),
        // ReadWriteRegister
        0x4E => (&[(1, Pair(2, 3)), (2, One(0)), (3, One(1))], &[(0, One(0)), (1, One(1))]),
        // SetProcessActivity
        0x4F => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // CreateSharedMemory
        0x50 => (&[(1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // MapTransferMemory
        0x51 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // UnmapTransferMemory
        0x52 => (&[(0, One(0)), (1, One(1)), (2, One(2))], &[(0, One(0))]),
        // CreateInterruptEvent
        0x53 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, One(1))]),
        // QueryPhysicalAddress
        0x54 => (&[(1, One(1))], &[(0, One(0))]),
        // QueryIoMapping
        0x55 => (&[(2, Pair(2, 3)), (3, One(0))], &[(0, One(0)), (1, One(1)), (2, One(2))]),
        // CreateDeviceAddressSpace
        0x56 => (&[(1, Pair(2, 3)), (2, Pair(0, 1))], &[(0, One(0)), (1, One(1))]),
        // AttachDeviceAddressSpace
        0x57 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // DetachDeviceAddressSpace
        0x58 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // MapDeviceAddressSpaceByForce
        0x59 => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4)), (4, Pair(5, 6)), (5, One(7))], &[(0, One(0))]),
        // MapDeviceAddressSpaceAligned
        0x5A => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4)), (4, Pair(5, 6)), (5, One(7))], &[(0, One(0))]),
        // UnmapDeviceAddressSpace
        0x5C => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4)), (4, Pair(5, 6))], &[(0, One(0))]),
        // InvalidateProcessDataCache
        0x5D => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4))], &[(0, One(0))]),
        // StoreProcessDataCache
        0x5E => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4))], &[(0, One(0))]),
        // FlushProcessDataCache
        0x5F => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4))], &[(0, One(0))]),
        // DebugActiveProcess
        0x60 => (&[(1, Pair(2, 3))], &[(0, One(0)), (1, One(1))]),
        // BreakDebugProcess
        0x61 => (&[(0, One(0))], &[(0, One(0))]),
        // TerminateDebugProcess
        0x62 => (&[(0, One(0))], &[(0, One(0))]),
        // GetDebugEvent
        0x63 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // ContinueDebugEvent
        0x64 => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // GetProcessList
        0x65 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, One(1))]),
        // GetThreadList
        0x66 => (&[(1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // GetDebugThreadContext
        0x67 => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4))], &[(0, One(0))]),
        // SetDebugThreadContext
        0x68 => (&[(0, One(0)), (1, Pair(2, 3)), (2, One(1)), (3, One(4))], &[(0, One(0))]),
        // QueryDebugProcessMemory
        0x69 => (&[(0, One(0)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // ReadDebugProcessMemory
        0x6A => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // WriteDebugProcessMemory
        0x6B => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0))]),
        // SetHardwareBreakPoint
        0x6C => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4))], &[(0, One(0))]),
        // GetDebugThreadParam
        0x6D => (&[(2, One(2)), (3, Pair(0, 1)), (4, One(3))], &[(0, One(0)), (1, Pair(1, 2)), (2, One(3))]),
        // GetSystemInfo
        0x6F => (&[(1, One(1)), (2, One(2)), (3, Pair(0, 3))], &[(0, One(0)), (1, Pair(1, 2))]),
        // CreatePort
        0x70 => (&[(2, One(2)), (3, One(3)), (4, One(0))], &[(0, One(0)), (1, One(1)), (2, One(2))]),
        // ManageNamedPort
        0x71 => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, One(1))]),
        // ConnectToPort
        0x72 => (&[(1, One(1))], &[(0, One(0)), (1, One(1))]),
        // SetProcessMemoryPermission
        0x73 => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4)), (3, One(5))], &[(0, One(0))]),
        // MapProcessMemory
        0x74 => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4))], &[(0, One(0))]),
        // UnmapProcessMemory
        0x75 => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3)), (3, One(4))], &[(0, One(0))]),
        // QueryProcessMemory
        0x76 => (&[(0, One(0)), (2, One(2)), (3, Pair(1, 3))], &[(0, One(0)), (1, One(1))]),
        // MapProcessCodeMemory
        0x77 => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4)), (3, Pair(5, 6))], &[(0, One(0))]),
        // UnmapProcessCodeMemory
        0x78 => (&[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4)), (3, Pair(5, 6))], &[(0, One(0))]),
        // CreateProcess
        0x79 => (&[(1, One(1)), (2, One(2)), (3, One(3))], &[(0, One(0)), (1, One(1))]),
        // StartProcess
        0x7A => (&[(0, One(0)), (1, One(1)), (2, One(2)), (3, Pair(3, 4))], &[(0, One(0))]),
        // TerminateProcess
        0x7B => (&[(0, One(0))], &[(0, One(0))]),
        // GetProcessInfo
        0x7C => (&[(1, One(1)), (2, One(2))], &[(0, One(0)), (1, Pair(1, 2))]),
        // CreateResourceLimit
        0x7D => (&[], &[(0, One(0)), (1, One(1))]),
        // SetResourceLimitLimitValue
        0x7E => (&[(0, One(0)), (1, One(1)), (2, Pair(2, 3))], &[(0, One(0))]),
        // MapInsecureMemory
        0x90 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        // UnmapInsecureMemory
        0x91 => (&[(0, One(0)), (1, One(1))], &[(0, One(0))]),
        _ => return None,
    })
}

fn get(r: &[u32; 16], at: Reg) -> u64 {
    match at {
        One(i) => r[i as usize] as u64,
        Pair(lo, hi) => r[lo as usize] as u64 | (r[hi as usize] as u64) << 32,
    }
}

/// Rewrites the registers of SVC `imm` from the 32-bit ABI into the AArch64
/// one (x0-x7). An SVC without a table entry keeps r0-r7 as x0-x7 (all its
/// arguments 32-bit), which is what most calls are.
pub fn enter(cpu: &mut Cpu, imm: u32) -> Saved {
    let mut r = [0u32; 16];
    for (i, v) in r.iter_mut().enumerate() {
        *v = cpu.x[i] as u32;
    }
    let abi = abi(imm);
    if let Some((ins, _)) = abi {
        for x in &mut cpu.x[..8] {
            *x = 0;
        }
        for &(x, at) in ins {
            cpu.x[x as usize] = get(&r, at);
        }
    } else {
        for i in 0..8 {
            cpu.x[i] = r[i] as u64;
        }
    }
    Saved { r, abi }
}

/// Puts SVC `imm`'s results back in the 32-bit registers and restores r0-r15
/// that are not outputs (upper halves zero, as lifted code keeps them).
pub fn leave(cpu: &mut Cpu, saved: &Saved) {
    let out = cpu.x;
    for i in 0..16 {
        cpu.x[i] = saved.r[i] as u64;
    }
    match saved.abi {
        Some((_, outs)) => {
            for &(x, at) in outs {
                let v = out[x as usize];
                match at {
                    One(i) => cpu.x[i as usize] = v & 0xFFFF_FFFF,
                    Pair(lo, hi) => {
                        cpu.x[lo as usize] = v & 0xFFFF_FFFF;
                        cpu.x[hi as usize] = v >> 32;
                    }
                }
            }
        }
        // Unknown call: the result code, as the shared dispatch reports
        // "not implemented" in x0.
        None => cpu.x[0] = out[0] & 0xFFFF_FFFF,
    }
}

/// [`leave`], after QueryMemory's block is clipped at 4 GB.
pub fn finish(mem: &mut crate::memory::GuestMemory, cpu: &mut Cpu, imm: u32, saved: &Saved) {
    if imm == 0x06 && cpu.x[0] == 0 {
        clip_query(mem, saved.r[0] as u64);
    }
    leave(cpu, saved);
}

/// QueryMemory in a 32-bit process: the block reported for an address is
/// clipped at 4 GB, where the address space ends (the runtime's own space
/// goes on to 512 GB; the program walks blocks with 32-bit additions).
pub fn clip_query(mem: &mut crate::memory::GuestMemory, info: u64) {
    let (Ok(addr), Ok(size)) = (mem.read_u64(info), mem.read_u64(info + 8)) else {
        return;
    };
    const END: u64 = 1 << 32;
    if addr < END && addr.saturating_add(size) > END {
        let _ = mem.write(info + 8, &(END - addr).to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu_with(r: &[u32]) -> Box<Cpu> {
        let mut c = Cpu::boxed();
        for (i, v) in r.iter().enumerate() {
            c.x[i] = *v as u64;
        }
        c
    }

    #[test]
    fn get_info_shuffle() {
        // GetInfo(type 11 = random entropy, handle 0, sub-id 0x2_00000001).
        let mut c = cpu_with(&[1, 11, 0, 2, 0xAA, 0xBB, 0xCC, 0xDD, 8, 9, 10, 11, 12, 13, 14, 15]);
        let s = enter(&mut c, 0x29);
        assert_eq!(&c.x[..4], &[0, 11, 0, 0x2_0000_0001]);
        // The shared dispatch answers: result 0, value in x1.
        c.x[0] = 0;
        c.x[1] = 0x1122_3344_5566_7788;
        c.x[2] = 0xDEAD;
        leave(&mut c, &s);
        assert_eq!(&c.x[..4], &[0, 0x5566_7788, 0x1122_3344, 2]);
        // Everything else as before.
        assert_eq!(&c.x[4..16], &[0xAA, 0xBB, 0xCC, 0xDD, 8, 9, 10, 11, 12, 13, 14, 15]);
    }

    #[test]
    fn sleep_and_waits() {
        // SleepThread(-1): r0:r1 = 0xFFFFFFFF:0xFFFFFFFF -> x0 = -1.
        let mut c = cpu_with(&[0xFFFF_FFFF, 0xFFFF_FFFF, 5]);
        let s = enter(&mut c, 0x0B);
        assert_eq!(c.x[0] as i64, -1);
        assert_eq!(c.x[2], 0);
        leave(&mut c, &s);
        assert_eq!(&c.x[..3], &[0xFFFF_FFFF, 0xFFFF_FFFF, 5]);

        // WaitSynchronization(handles r1, count r2, timeout r0 (low) / r3 (high)).
        let mut c = cpu_with(&[0x3B9A_CA00, 0x1000, 2, 0]);
        let s = enter(&mut c, 0x18);
        assert_eq!(&c.x[..4], &[0, 0x1000, 2, 1_000_000_000]);
        c.x[0] = 0;
        c.x[1] = 1;
        leave(&mut c, &s);
        assert_eq!(&c.x[..4], &[0, 1, 2, 0]);

        // WaitProcessWideKeyAtomic(addr, key, tag, timeout r3:r4).
        let mut c = cpu_with(&[0x100, 0x200, 0x8001, 0xFFFF_FFFF, 0xFFFF_FFFF]);
        enter(&mut c, 0x1C);
        assert_eq!(&c.x[..4], &[0x100, 0x200, 0x8001, u64::MAX]);
        assert_eq!(c.x[4], 0);

        // WaitForAddress(addr, type, value, timeout r3:r4).
        let mut c = cpu_with(&[0x100, 1, 7, 10, 0]);
        enter(&mut c, 0x34);
        assert_eq!(&c.x[..4], &[0x100, 1, 7, 10]);
    }

    #[test]
    fn create_thread_and_core_mask() {
        // CreateThread: priority r0, entry r1, arg r2, stack r3, core r4.
        let mut c = cpu_with(&[44, 0x20_1000, 0x55, 0xC010_0000, 0xFFFF_FFFE]);
        let s = enter(&mut c, 0x08);
        assert_eq!(&c.x[..6], &[0, 0x20_1000, 0x55, 0xC010_0000, 44, 0xFFFF_FFFE]);
        assert_eq!(c.x[5] as i32, -2);
        c.x[0] = 0;
        c.x[1] = 0x18001;
        leave(&mut c, &s);
        assert_eq!(&c.x[..5], &[0, 0x18001, 0x55, 0xC010_0000, 0xFFFF_FFFE]);

        // GetThreadCoreMask(handle r2) -> core r1, mask r2:r3.
        let mut c = cpu_with(&[0, 0, 0xFFFF_8001, 9]);
        let s = enter(&mut c, 0x0E);
        assert_eq!(c.x[2], 0xFFFF_8001);
        (c.x[0], c.x[1], c.x[2]) = (0, 1, 0x1_0000_0002);
        leave(&mut c, &s);
        assert_eq!(&c.x[..4], &[0, 1, 2, 1]);

        // SetThreadCoreMask(handle, core, mask r2:r3).
        let mut c = cpu_with(&[0xFFFF_8001, 0xFFFF_FFFF, 0xF, 0]);
        enter(&mut c, 0x0F);
        assert_eq!(&c.x[..3], &[0xFFFF_8001, 0xFFFF_FFFF, 0xF]);
    }

    #[test]
    fn tick_ids_and_unknown() {
        let mut c = cpu_with(&[3, 4, 5]);
        let s = enter(&mut c, 0x1E);
        c.x[0] = 0x0000_0007_0000_0009;
        leave(&mut c, &s);
        assert_eq!(&c.x[..3], &[9, 7, 5]);

        // GetThreadId(handle r1) -> r1:r2.
        let mut c = cpu_with(&[0, 0xFFFF_8001, 0, 0x33]);
        let s = enter(&mut c, 0x25);
        assert_eq!(c.x[1], 0xFFFF_8001);
        (c.x[0], c.x[1]) = (0, 0x52);
        leave(&mut c, &s);
        assert_eq!(&c.x[..4], &[0, 0x52, 0, 0x33]);

        // An SVC with no entry: r0-r7 pass as they are, the result to r0.
        assert!(abi(0x7F_FFFF).is_none());
        let mut c = cpu_with(&[1, 2, 3]);
        let s = enter(&mut c, 0x7F_FFFF);
        assert_eq!(&c.x[..3], &[1, 2, 3]);
        c.x[0] = 0xF001;
        c.x[1] = 77;
        leave(&mut c, &s);
        assert_eq!(&c.x[..3], &[0xF001, 2, 3]);
    }

    #[test]
    fn signal_and_break_keep_registers() {
        // SignalProcessWideKey and Break return nothing: r0 stays.
        for imm in [0x1D, 0x26] {
            let mut c = cpu_with(&[0x100, 1, 2]);
            let s = enter(&mut c, imm);
            c.x[0] = 0;
            leave(&mut c, &s);
            assert_eq!(c.x[0], 0x100, "svc {imm:x}");
        }
    }

    #[test]
    fn every_svc_tms_calls_has_an_entry() {
        // From the survey of Tokyo Mirage Sessions #FE Encore's modules.
        let used = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16,
            0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1F, 0x21, 0x22, 0x23, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2F, 0x32, 0x33, 0x34, 0x35,
            0x40, 0x41, 0x43, 0x44, 0x45, 0x48, 0x49, 0x50, 0x51, 0x52, 0x53, 0x5F, 0x70, 0x72,
        ];
        for imm in used {
            let (ins, outs) = abi(imm).unwrap_or_else(|| panic!("svc {imm:x} has no entry"));
            // Inputs and outputs stay in r0-r7, each 64-bit slot at most once.
            for &(x, at) in ins.iter().chain(outs) {
                assert!(x < 8, "svc {imm:x}");
                match at {
                    One(i) => assert!(i < 8),
                    Pair(lo, hi) => assert!(lo < 8 && hi < 8 && lo != hi),
                }
            }
        }
        // FlushProcessDataCache(handle r0, address r2:r3, size r1:r4).
        assert_eq!(abi(0x5F).unwrap().0, &[(0, One(0)), (1, Pair(2, 3)), (2, Pair(1, 4))]);
    }
}
