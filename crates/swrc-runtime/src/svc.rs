//! Supervisor-call dispatch (switchbrew "SVC"). Register conventions: inputs
//! in X0..X7, result code in W0, outputs from X1 upward.

use crate::cpu::{Cpu, halt};
use crate::ipc::{self, Request, Response, ty};
use crate::kernel::{CURRENT_PROCESS, CURRENT_THREAD, Domain, Kernel, Object, PROCESS_ID, Session, layout};
use crate::memory::{perm, state};
use crate::result::{self, KResult};
use crate::services::{Ctx, Reply, Service, sm::Sm};
use std::collections::BTreeMap;
use std::sync::Arc;

const HEAP_ALIGN: u64 = 0x20_0000;
pub const MAIN_THREAD_ID: u64 = 0x52;

/// Return addresses from the guest's frame-pointer chain ([x29] = caller's
/// x29, [x29 + 8] = return address), innermost first.
pub fn backtrace(k: &Kernel, cpu: &Cpu) -> Vec<u64> {
    if k.aarch32 {
        return crate::aarch32::backtrace(&k.mem, cpu);
    }
    let mut out = vec![cpu.x[30]];
    let mut fp = cpu.x[29];
    for _ in 0..24 {
        if fp == 0 || !fp.is_multiple_of(8) {
            break;
        }
        let (Ok(next), Ok(lr)) = (k.mem.read_u64(fp), k.mem.read_u64(fp + 8)) else {
            break;
        };
        if lr == 0 {
            break;
        }
        out.push(lr);
        if next <= fp {
            break;
        }
        fp = next;
    }
    out
}

fn fatal(k: &mut Kernel, cpu: &mut Cpu, msg: String) {
    crate::calltrace::flush("fatal");
    let trace: Vec<String> = backtrace(k, cpu).iter().map(|a| format!("0x{a:x}")).collect();
    k.log_line(format!("[swrc] guest backtrace: {}", trace.join(" <- ")));
    k.log_line(format!("[swrc] fatal: {msg}"));
    k.fatal = Some(msg);
    cpu.halt = halt::FATAL;
}

/// Grows or shrinks the heap at HEAP_BASE to `size` bytes.
pub fn set_heap_size(k: &mut Kernel, size: u64) -> KResult<u64> {
    let (heap_base, heap_max) = k.heap_region();
    if !size.is_multiple_of(HEAP_ALIGN) || size > heap_max {
        return Err(result::INVALID_SIZE);
    }
    // Over the application's memory (a per-game limit, quirks.rs): the
    // resource limit's answer, which nn::os::SetMemoryHeapSize returns as
    // out of memory instead of stopping.
    if size > crate::quirks::heap_limit(k.program_id) {
        return Err(result::LIMIT_REACHED);
    }
    let cur = k.heap_size;
    if size > cur {
        k.mem.map(heap_base + cur, size - cur, state::HEAP, perm::RW)?;
    } else if size < cur {
        k.mem.unmap(heap_base + size, cur - size)?;
    }
    k.heap_size = size;
    Ok(heap_base)
}

fn in_region(addr: u64, size: u64, base: u64, len: u64) -> bool {
    addr >= base && addr.checked_add(size).is_some_and(|e| e <= base + len)
}

fn get_info(k: &mut Kernel, id0: u32, handle: u32, id1: u64) -> KResult<u64> {
    let used = k.heap_size + k.phys_mapped + 0x10_0000;
    let _ = handle;
    // A 32-bit process: its regions are below 4 GB.
    if k.aarch32
        && let Some(v) = crate::aarch32::get_info(k.alias, id0)
    {
        return Ok(v);
    }
    Ok(match id0 {
        0 => 0xF,
        1 => u64::MAX,
        2 => k.alias.0,
        3 => k.alias.1,
        4 => layout::HEAP_BASE,
        5 => layout::HEAP_SIZE,
        6 | 21 => k.total_memory,
        7 | 22 => used,
        // SystemResourceSizeTotal / Used (the NPDM's; used: a page table's
        // worth, nothing is really spent).
        16 => k.system_resource_size,
        // UserExceptionContextAddress: 0x200 bytes in the TLS area.
        // nn::os::SetDyingMessageRegion (Pokemon Scarlet/Violet at start)
        // writes its region's address and size at +0x1c0.
        20 => {
            if k.exception_context == 0 {
                k.exception_context = k.alloc_tls()?;
            }
            k.exception_context
        }
        17 => k.system_resource_size.min(0x10_0000),
        8 | 9 | 10 => 0,
        11 if id1 < 4 => k.random(),
        12 => layout::ASLR_BASE,
        // With the VAMM alias region (32 GB up) the ASLR region ends below
        // it: the game picks where shared memory goes inside the ASLR
        // region, and the time service's landed in VAMM's pages, which the
        // game then handed out (its clock read garbage and aborted).
        13 if k.alias.0 == layout::VAMM_ALIAS_BASE => layout::VAMM_ALIAS_BASE - layout::ASLR_BASE,
        13 => layout::ASLR_SIZE,
        14 => layout::STACK_BASE,
        15 => layout::GUEST_STACK_SIZE,
        18 => k.program_id,
        23 => 1,
        24 => 0x40,
        25 | 0xF000_0002 => k.ticks(),
        26 => 1,
        // IoRegionHint; AliasRegionExtraSize (firmware 18+, SDK 20 games
        // ask at start: Animal Crossing 3.0.x): none.
        27 | 28 => 0,
        _ => return Err(result::INVALID_ENUM_VALUE),
    })
}

fn set_out(cpu: &mut Cpu, r: KResult<u64>) {
    match r {
        Ok(v) => {
            cpu.x[0] = 0;
            cpu.x[1] = v;
        }
        Err(e) => cpu.x[0] = e as u64,
    }
}

pub fn dispatch(k: &mut Kernel, cpu: &mut Cpu, imm: u32) {
    let x = cpu.x;
    let w = |i: usize| x[i] as u32;
    match imm {
        0x01 => set_out(cpu, set_heap_size(k, x[1])),
        // SetMemoryPermission(addr, size, perm)
        0x02 => {
            let r = k.mem.update(x[0], x[1], |r| r.perm = w(2));
            cpu.x[0] = r.err().unwrap_or(0) as u64;
        }
        // SetMemoryAttribute(addr, size, mask, attr)
        0x03 => {
            let (mask, attr) = (w(2), w(3));
            let r = k.mem.update(x[0], x[1], |r| r.attr = (r.attr & !mask) | (attr & mask));
            cpu.x[0] = r.err().unwrap_or(0) as u64;
        }
        0x04 => cpu.x[0] = map_memory(k, x[0], x[1], x[2]).err().unwrap_or(0) as u64,
        0x05 => cpu.x[0] = unmap_memory(k, x[0], x[1], x[2]).err().unwrap_or(0) as u64,
        // QueryMemory(info*, _, addr)
        0x06 => {
            let info = k.mem.query(x[2]);
            let r = k.mem.write(x[0], &info.to_bytes());
            cpu.x[0] = r.err().unwrap_or(0) as u64;
            cpu.x[1] = 0;
        }
        0x07 => {
            k.log_line("[swrc] svcExitProcess");
            let trace: Vec<String> = backtrace(k, cpu).iter().map(|a| format!("0x{a:x}")).collect();
            k.log_line(format!("[swrc] exit backtrace: {}", trace.join(" <- ")));
            if k.exit_code.is_none() {
                k.exit_code = Some(0);
            }
            k.set_exiting();
            cpu.halt = halt::EXIT_PROCESS;
        }
        // ExitThread: unwind this thread's guest code.
        0x0A => cpu.halt = halt::EXIT_THREAD,
        // SetThreadCoreMask: one emulated core set fits every request.
        0x0F => {
            if crate::env_flag!("SWRC_THREADLOG") {
                eprintln!(
                    "[swrc] SetThreadCoreMask(handle 0x{:x}, ideal core {}, mask 0x{:x}) by thread {:x}",
                    cpu.x[0],
                    cpu.x[1] as i32,
                    cpu.x[2],
                    crate::threads::current_id(cpu)
                );
            }
            let (core, mask) = (cpu.x[1] as i32, cpu.x[2]);
            let me = crate::threads::current_id(cpu);
            cpu.x[0] = match k.thread_by_handle(cpu.x[0] as u32, me) {
                Some(t) => {
                    // -2: the process default core (0); -1: unchanged. With a
                    // mask that excludes the ideal core, the lowest allowed core.
                    let new = match core {
                        -2 => 0,
                        // -1 and -3 (keep): unchanged.
                        -1 | -3 => t.core.load(std::sync::atomic::Ordering::Relaxed),
                        c if !(0..4).contains(&c) => 0,
                        c => c,
                    };
                    let new = if mask != 0 && mask & (1 << new) == 0 {
                        mask.trailing_zeros() as i32
                    } else {
                        new
                    };
                    t.core.store(new, std::sync::atomic::Ordering::Relaxed);
                    0
                }
                None => result::INVALID_HANDLE as u64,
            }
        }
        // SignalEvent / ClearEvent / ResetSignal
        0x11 | 0x12 | 0x17 => {
            let h = w(0);
            cpu.x[0] = match k.get(h) {
                // ResetSignal fails when there was nothing to reset.
                Some(Object::Event(e)) if imm == 0x17 && !e.is_signaled() && crate::quirks::tells_unsignaled_resets(k.program_id) => {
                    result::INVALID_STATE as u64
                }
                Some(Object::Event(e)) => {
                    if imm == 0x11 {
                        e.signal()
                    } else {
                        e.clear()
                    }
                    0
                }
                _ => result::INVALID_HANDLE as u64,
            };
        }
        // MapSharedMemory(handle, addr, size, perm)
        0x13 => {
            let r = match k.get(w(0)) {
                Some(Object::SharedMemory(s)) => {
                    let s = s.clone();
                    let mut shm = s.lock().unwrap_or_else(|e| e.into_inner());
                    let res = if x[2] != shm.size {
                        Err(result::INVALID_SIZE)
                    } else {
                        k.mem.map(x[1], x[2], state::SHARED, w(3))
                    };
                    if res.is_ok() {
                        shm.mapped_at = Some(x[1]);
                        if crate::env_flag!("SWRC_HIDLOG") {
                            eprintln!("[shm] shared memory {:#x} mapped at {:#x} ({:#x} bytes)", x[0], x[1], x[2]);
                        }
                        let n = shm.init.len().min(shm.size as usize);
                        let _ = k.mem.write(x[1], &shm.init[..n]);
                    }
                    res
                }
                _ => Err(result::INVALID_HANDLE),
            };
            cpu.x[0] = r.err().unwrap_or(0) as u64;
        }
        0x14 => cpu.x[0] = k.mem.unmap(x[1], x[2]).err().unwrap_or(0) as u64,
        // CreateTransferMemory(_, addr, size, perm) -> handle
        0x15 => {
            let r = k
                .mem
                .update(x[1], x[2], |r| r.perm = w(3))
                .map(|_| k.add_handle(Object::TransferMemory { addr: x[1], size: x[2] }) as u64);
            set_out(cpu, r);
        }
        0x16 => {
            let h = w(0);
            let r = match k.close_take(h) {
                Some(Object::TransferMemory { addr, size }) => {
                    let _ = k.mem.update(addr, size, |r| r.perm = perm::RW);
                    0
                }
                Some(_) => 0,
                None if h == CURRENT_PROCESS || h == CURRENT_THREAD => 0,
                None => result::INVALID_HANDLE,
            };
            cpu.x[0] = r as u64;
        }
        0x1E => cpu.x[0] = k.ticks(),
        // ConnectToNamedPort(_, name*) -> handle
        0x1F => {
            let r = k.mem.read_cstr(x[1], 12).and_then(|name| {
                if name == "sm:" {
                    Ok(k.add_handle(Object::Session(Session::Single(Box::new(Sm { initialized: false })))) as u64)
                } else {
                    k.log_line(format!("[swrc] unknown named port {name:?}"));
                    Err(result::NOT_FOUND)
                }
            });
            set_out(cpu, r);
        }
        0x21 | 0x22 => {
            let r = if imm == 0x21 {
                send_sync_request(k, w(0), cpu.tpidrro_el0, ipc::MSG_SIZE as u64)
            } else {
                send_sync_request(k, w(2), x[0], x[1])
            };
            cpu.x[0] = r as u64;
            // A service reported a fatal error (fatal:u): stop the process.
            if k.fatal.is_some() {
                cpu.halt = halt::FATAL;
            }
        }
        0x24 => set_out(cpu, Ok(PROCESS_ID)),
        // Break(reason, info*, size)
        0x26 => {
            if x[0] & 0x8000_0000 != 0 {
                cpu.x[0] = 0;
            } else {
                let detail = match (x[2], k.mem.read_u32(x[1])) {
                    (4, Ok(rc)) => format!(", result 0x{rc:x} (module {}, description {})", rc & 0x1ff, rc >> 9),
                    _ => String::new(),
                };
                fatal(k, cpu, format!("svcBreak(reason 0x{:x}, info 0x{:x}, size 0x{:x}){detail}", x[0], x[1], x[2]));
            }
        }
        // OutputDebugString(str*, len)
        0x27 => {
            let r = k.mem.read_vec(x[0], x[1].min(0x10000) as usize).map(|b| {
                let s = String::from_utf8_lossy(&b).trim_end_matches(['\n', '\r', '\0']).to_string();
                k.log_line(s);
            });
            cpu.x[0] = r.err().unwrap_or(0) as u64;
        }
        0x28 => fatal(k, cpu, "svcReturnFromException".into()),
        // FlushEntireDataCache / FlushDataCache: memory is coherent here.
        0x2A | 0x2B => cpu.x[0] = 0,
        // GetResourceLimitLimitValue / GetResourceLimitCurrentValue(handle, resource)
        0x30 | 0x31 => {
            let limit = imm == 0x30;
            let v = match (w(2), limit) {
                (0, true) => k.total_memory,
                (0, false) => k.heap_size + 0x10_0000,
                (1, true) => 256,  // threads
                (2, true) => 1024, // events
                (3, true) => 256,  // transfer memories
                (4, true) => 1024, // sessions
                (_, false) => 0,
                _ => 0,
            };
            set_out(cpu, Ok(v));
        }
        0x29 => set_out(cpu, get_info(k, w(1), w(2), x[3])),
        0x2C => cpu.x[0] = map_physical(k, x[0], x[1]).err().unwrap_or(0) as u64,
        0x2D => cpu.x[0] = unmap_physical(k, x[0], x[1]).err().unwrap_or(0) as u64,
        // FlushProcessDataCache (32-bit TMS, many times at start): nothing to flush.
        0x5F if k.aarch32 => cpu.x[0] = 0,
        _ => {
            k.log_line(format!("[swrc] unimplemented svc 0x{imm:x}"));
            cpu.x[0] = result::NOT_IMPLEMENTED as u64;
        }
    }
}

/// The mapped (or, with `want_mapped` false, unmapped) page runs in
/// `[addr, addr + size)`.
fn runs(k: &Kernel, addr: u64, size: u64, want_mapped: bool) -> Vec<(u64, u64)> {
    let (end, mut a, mut out) = (addr + size, addr, Vec::new());
    while a < end {
        let q = k.mem.query(a);
        let stop = (q.addr + q.size).min(end).max(a + crate::memory::PAGE);
        // Mapped means mapped by svcMapPhysicalMemory (state Normal): other
        // mappings in the range stay. The game's address allocator put the
        // time service's shared memory inside the alias region, and an
        // unmap of the range around it took it away.
        let take = if want_mapped { q.state == state::NORMAL } else { q.state == state::UNMAPPED };
        if take {
            out.push((a, stop - a));
        }
        a = stop;
    }
    out
}

/// svcMapPhysicalMemory(addr, size): memory for the pages of the range not
/// mapped yet, inside the alias region (nn::os VAMM's pages).
fn map_physical(k: &mut Kernel, addr: u64, size: u64) -> KResult<()> {
    if addr % crate::memory::PAGE != 0 || size % crate::memory::PAGE != 0 || size == 0 {
        return Err(result::INVALID_SIZE);
    }
    if !in_region(addr, size, k.alias.0, k.alias.1) {
        return Err(result::INVALID_MEMORY_REGION);
    }
    // As on the console, the pages come out of the process's memory: past
    // it the call fails (Smash's resource cache grows until it does, then
    // evicts; it took 21 GB of the PC's here).
    let todo = runs(k, addr, size, false);
    let more: u64 = todo.iter().map(|r| r.1).sum();
    if k.heap_size + k.phys_mapped + more + 0x10_0000 > k.total_memory {
        return Err(result::LIMIT_REACHED);
    }
    for (a, n) in todo {
        k.mem.map(a, n, state::NORMAL, perm::RW)?;
        k.phys_mapped += n;
        // SWRC_WATCH_MAPPED=addr[,len] (hex): a write watchpoint armed when
        // the page is first mapped here (start-up, before any frame).
        if let Some(w) = crate::envs::var("SWRC_WATCH_MAPPED") {
            let mut it = w.split(',').map(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            if let Some(Some(w)) = it.next()
                && w >= a
                && w < a + n
            {
                crate::crash::arm_watch(w, it.next().flatten().unwrap_or(8));
            }
        }
        if let Some(w) = crate::envs::var("SWRC_POLL").and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok())
            && w >= a
            && w < a + n
        {
            crate::crash::poll(w);
        }
    }
    if crate::env_flag!("SWRC_PHYSLOG") || (k.phys_mapped - more) >> 28 != k.phys_mapped >> 28 {
        eprintln!("[vamm] {} MB mapped (+{} KB at {addr:#x}+{size:#x}), heap {} MB", k.phys_mapped >> 20, more >> 10, k.heap_size >> 20);
    }
    Ok(())
}

/// svcUnmapPhysicalMemory(addr, size): the mapped pages of the range go.
fn unmap_physical(k: &mut Kernel, addr: u64, size: u64) -> KResult<()> {
    if addr % crate::memory::PAGE != 0 || size % crate::memory::PAGE != 0 || size == 0 {
        return Err(result::INVALID_SIZE);
    }
    if !in_region(addr, size, k.alias.0, k.alias.1) {
        return Err(result::INVALID_MEMORY_REGION);
    }
    if crate::env_flag!("SWRC_PHYSLOG") {
        eprintln!("[vamm] unmap {addr:#x}+{size:#x}");
    }
    for (a, n) in runs(k, addr, size, true) {
        k.mem.unmap(a, n)?;
        k.phys_mapped = k.phys_mapped.saturating_sub(n);
    }
    Ok(())
}

fn map_memory(k: &mut Kernel, dst: u64, src: u64, size: u64) -> KResult<()> {
    // The SDK of firmware 1.0.0's time (Breath of the Wild 1.0.0) doesn't ask
    // for the stack region (GetInfo 14 and 15 came with 2.0.0): it maps its
    // thread stacks at random in the 36-bit address space's fixed one.
    let ok_dst = if k.aarch32 {
        use crate::aarch32::layout as l32;
        in_region(dst, size, l32::STACK_BASE, l32::GUEST_STACK_SIZE) || in_region(dst, size, k.alias.0, k.alias.1)
    } else {
        in_region(dst, size, layout::STACK_BASE, layout::GUEST_STACK_SIZE)
            || in_region(dst, size, k.alias.0, k.alias.1)
            || in_region(dst, size, layout::OLD_STACK_BASE, layout::OLD_STACK_SIZE)
    };
    if !ok_dst {
        return Err(result::INVALID_MEMORY_REGION);
    }
    if !k.mem.is_mapped(src, size) {
        return Err(result::INVALID_CURRENT_MEMORY);
    }
    k.mem.map(dst, size, state::STACK, perm::RW)?;
    k.mem.copy(dst, src, size)?;
    k.mem.update(src, size, |r| r.perm = perm::NONE)?;
    k.mappings.insert(dst, (src, size));
    Ok(())
}

fn unmap_memory(k: &mut Kernel, dst: u64, src: u64, size: u64) -> KResult<()> {
    match k.mappings.get(&dst) {
        Some(&(s, sz)) if s == src && sz == size => {}
        _ => return Err(result::INVALID_MEMORY_REGION),
    }
    k.mem.copy(src, dst, size)?;
    k.mem.unmap(dst, size)?;
    k.mem.update(src, size, |r| r.perm = perm::RW)?;
    k.mappings.remove(&dst);
    Ok(())
}

/// Turns reply objects into handles or domain objects and builds the response.
fn finish_reply(k: &mut Kernel, reply: Reply, domain: Option<&mut Domain>) -> Response {
    let mut resp = Response {
        result: reply.result,
        data: reply.data,
        ..Default::default()
    };
    for o in reply.copy {
        resp.copy_handles.push(k.add_handle(o));
    }
    match domain {
        Some(d) => {
            for o in reply.moves {
                match o {
                    Object::Session(Session::Single(s)) => {
                        let id = d.next_id;
                        d.next_id += 1;
                        d.objects.insert(id, s);
                        resp.out_objects.push(id);
                    }
                    other => resp.move_handles.push(k.add_handle(other)),
                }
            }
        }
        None => {
            for o in reply.moves {
                resp.move_handles.push(k.add_handle(o));
            }
        }
    }
    resp
}

fn call_service(k: &mut Kernel, svc: &mut dyn Service, req: &Request) -> Reply {
    let transfer_memory = req
        .copy_handles
        .iter()
        .filter_map(|h| match k.get(*h) {
            Some(Object::TransferMemory { addr, size }) => Some((*addr, *size)),
            _ => None,
        })
        .collect();
    let mut ctx = Ctx {
        mem: &mut k.mem,
        registry: &k.registry,
        log: &mut k.log,
        lenient: k.lenient,
        hos_version: k.hos_version,
        trace: k.trace_ipc || crate::input::live_trace(),
        trace_gpu: k.trace_gpu,
        program_id: k.program_id,
        fatal: None,
        transfer_memory,
    };
    let reply = svc.call(&mut ctx, req);
    if let Some(msg) = ctx.fatal {
        k.log_line(format!("[swrc] fatal: {msg}"));
        k.fatal = Some(msg);
    }
    reply
}

pub fn send_sync_request(k: &mut Kernel, handle: u32, msg_addr: u64, size: u64) -> u32 {
    let len = size.min(ipc::MSG_SIZE as u64) as usize;
    let mut msg = match k.mem.read_vec(msg_addr, len) {
        Ok(m) => m,
        Err(e) => return e,
    };
    msg.resize(ipc::MSG_SIZE, 0);
    let Some(obj) = k.take(handle) else {
        return result::INVALID_HANDLE;
    };
    let Object::Session(mut session) = obj else {
        k.put_back(handle, obj);
        return result::INVALID_HANDLE;
    };
    let log_before = k.log.len();
    let is_domain = matches!(session, Session::Domain(_));
    let req = match ipc::parse(&msg, is_domain) {
        Ok(r) => r,
        Err(e) => {
            k.put_back(handle, Object::Session(session));
            return e;
        }
    };
    let tipc = req.is_tipc();
    let trace_name = if k.trace_ipc || crate::input::live_trace() || crate::env_flag!("SWRC_IPCTIME") {
        match &session {
            Session::Single(s) => s.name().to_string(),
            Session::Domain(d) => {
                let d = d.lock().unwrap_or_else(|e| e.into_inner());
                match req.domain {
                    Some(h) => d
                        .objects
                        .get(&h.object_id)
                        .map(|o| format!("{} (domain object {})", o.name(), h.object_id))
                        .unwrap_or_else(|| format!("domain object {}", h.object_id)),
                    None => d.objects.get(&1).map(|o| format!("{} (domain)", o.name())).unwrap_or_default(),
                }
            }
        }
    } else {
        String::new()
    };
    let mut resp_domain = is_domain && !tipc;
    let mut blocking = None;
    let resp: Option<Response> = match req.ty {
        ty::CLOSE | 15 => None,
        ty::CONTROL | ty::CONTROL_WITH_CONTEXT => {
            resp_domain = false;
            Some(control(k, &mut session, &req))
        }
        _ => match &mut session {
            Session::Single(s) => {
                let mut reply = call_service(k, s.as_mut(), &req);
                match reply.blocking.take() {
                    Some(b) => {
                        blocking = Some(b);
                        None
                    }
                    None => Some(finish_reply(k, reply, None)),
                }
            }
            Session::Domain(d) => {
                let mut d = d.lock().unwrap_or_else(|e| e.into_inner());
                let dh = req.domain.unwrap_or(ipc::DomainHeader { kind: 1, object_id: 0 });
                if dh.kind == 2 {
                    d.objects.remove(&dh.object_id);
                    Some(Response::default())
                } else if let Some(mut obj) = d.objects.remove(&dh.object_id) {
                    let mut reply = call_service(k, obj.as_mut(), &req);
                    d.objects.insert(dh.object_id, obj);
                    match reply.blocking.take() {
                        Some(b) => {
                            blocking = Some(b);
                            None
                        }
                        None => Some(finish_reply(k, reply, Some(&mut d))),
                    }
                } else {
                    Some(Response {
                        result: result::SF_TARGET_NOT_FOUND,
                        ..Default::default()
                    })
                }
            }
        },
    };
    if k.echo {
        for l in &k.log[log_before..] {
            eprintln!("{l}");
        }
    }
    k.put_back(handle, Object::Session(session));
    if let Some(blocking) = blocking {
        // The session is back in the table first: other threads may use it
        // while this one waits.
        k.pending_ipc = Some(PendingIpc {
            handle,
            msg_addr,
            len,
            msg,
            req,
            resp_domain,
            tipc,
            trace_name,
            blocking,
        });
        return 0;
    }
    write_back(k, msg_addr, len, msg, &req, resp, resp_domain, tipc, &trace_name)
}

/// A service call that waits outside the kernel lock: everything needed to
/// answer it afterwards ([`complete_blocking`]).
pub struct PendingIpc {
    handle: u32,
    msg_addr: u64,
    len: usize,
    msg: Vec<u8>,
    req: Request,
    resp_domain: bool,
    tipc: bool,
    trace_name: String,
    blocking: crate::services::Blocking,
}

/// Runs a parked service call's wait with the kernel lock and the emulated
/// core released, then its finish with the lock held, and writes the reply
/// to the caller's message buffer. Returns the SVC result.
pub fn complete_blocking(g: &mut parking_lot::MutexGuard<'_, Kernel>, p: PendingIpc) -> u32 {
    let PendingIpc {
        handle,
        msg_addr,
        len,
        msg,
        req,
        resp_domain,
        tipc,
        trace_name,
        blocking,
    } = p;
    let exit = g.exit_flag.clone();
    let wait = blocking.wait;
    crate::sched::release();
    let waited = parking_lot::MutexGuard::unlocked(g, || {
        let v = wait(&exit);
        crate::sched::acquire(false);
        v
    });
    let k: &mut Kernel = g;
    let log_before = k.log.len();
    let transfer_memory = Vec::new();
    let mut ctx = Ctx {
        mem: &mut k.mem,
        registry: &k.registry,
        log: &mut k.log,
        lenient: k.lenient,
        hos_version: k.hos_version,
        trace: k.trace_ipc || crate::input::live_trace(),
        trace_gpu: k.trace_gpu,
        program_id: k.program_id,
        fatal: None,
        transfer_memory,
    };
    let mut reply = (blocking.finish)(&mut ctx, waited, &req);
    if let Some(msg) = ctx.fatal {
        k.log_line(format!("[swrc] fatal: {msg}"));
        k.fatal = Some(msg);
    }
    if reply.blocking.take().is_some() {
        k.log_line(format!("[swrc] {trace_name}: cmd {} asked to wait twice", req.cmd));
    }
    // A domain session's new objects go into its domain, as for any reply;
    // the session may have been closed while this thread waited.
    let resp = match k.take(handle) {
        Some(Object::Session(Session::Domain(d))) => {
            let resp = finish_reply(k, reply, Some(&mut d.lock().unwrap_or_else(|e| e.into_inner())));
            k.put_back(handle, Object::Session(Session::Domain(d)));
            resp
        }
        Some(other) => {
            k.put_back(handle, other);
            finish_reply(k, reply, None)
        }
        None => finish_reply(k, reply, None),
    };
    if k.echo {
        for l in &k.log[log_before..] {
            eprintln!("{l}");
        }
    }
    write_back(k, msg_addr, len, msg, &req, Some(resp), resp_domain, tipc, &trace_name)
}

/// Traces a reply and writes it to the caller's message buffer.
#[allow(clippy::too_many_arguments)]
fn write_back(
    k: &mut Kernel,
    msg_addr: u64,
    len: usize,
    mut msg: Vec<u8>,
    req: &Request,
    resp: Option<Response>,
    resp_domain: bool,
    tipc: bool,
    trace_name: &str,
) -> u32 {
    if crate::env_flag!("SWRC_IPCTIME") && !trace_name.contains("hid") {
        eprintln!("[ipct] {:.3} s: {trace_name} cmd {} (ty {}) on {:?}", crate::services::audren_engine::clock_us() as f64 / 1e6, req.cmd, req.ty, std::thread::current().name());
    }
    if k.trace_ipc || crate::input::live_trace() {
        let what = match req.ty {
            ty::CLOSE | 15 => "close".to_string(),
            ty::CONTROL | ty::CONTROL_WITH_CONTEXT => format!("control {}", req.cmd),
            _ if req.domain.is_some_and(|d| d.kind == 2) => "close object".to_string(),
            _ => format!("cmd {}", req.cmd),
        };
        let rc = resp.as_ref().map(|r| r.result).unwrap_or(0);
        let handles = resp
            .as_ref()
            .map(|r| [r.copy_handles.clone(), r.move_handles.clone()].concat())
            .unwrap_or_default();
        let hs = if handles.is_empty() {
            String::new()
        } else {
            format!(" handles {handles:x?}")
        };
        k.log_line(format!("[ipc] {trace_name}: {what} -> 0x{rc:x}{hs}"));
        if let Ok(w) = std::env::var("SWRC_WATCH")
            && format!("{trace_name}: {what}").contains(std::env::var("SWRC_WATCH_AT").unwrap_or_default().as_str())
        {
            let mut it = w.split(',');
            let hid = k
                .registry
                .system
                .hid_shmem
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).mapped_at);
            let parse = |a: &str| -> Option<u64> {
                match a.strip_prefix("hid+") {
                    Some(off) => Some(hid? + u64::from_str_radix(off.trim_start_matches("0x"), 16).ok()?),
                    None => u64::from_str_radix(a.trim_start_matches("0x"), 16).ok(),
                }
            };
            if let Some(a) = it.next().and_then(parse) {
                let len = it.next().and_then(|l| l.parse().ok()).unwrap_or(1);
                crate::crash::arm_watch(a, len);
            }
        }
        if std::env::var("SWRC_IPC_BT").is_ok_and(|v| format!("{trace_name}: {what}").contains(v.as_str())) {
            k.log_line(format!("[ipc]   from {}", crate::crash::backtrace_text()));
        }
    }
    let Some(resp) = resp else {
        return 0;
    };
    if let Err(e) = ipc::write_response(&mut msg, &resp, resp_domain, tipc) {
        return e;
    }
    if std::env::var_os("SWRC_IPC_DUMP").is_some_and(|v| trace_name.contains(v.to_str().unwrap_or("?"))) {
        let hex: Vec<String> = msg[..0x40]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| format!("{:08x}", u32::from_le_bytes(*w)))
            .collect();
        k.log_line(format!("[ipc] {trace_name} cmd {} reply: {} (data {:x?})", req.cmd, hex.join(" "), resp.data));
        k.log_line(format!(
            "[ipc]   buffers a {:x?} b {:x?} c {:x?} x {:x?} w {:x?}",
            req.a, req.b, req.c, req.x, req.w
        ));
        if let Some(sp) = crate::crash::current_sp() {
            for row in 0..64u64 {
                let a = sp + row * 16;
                let w: Vec<String> = (0..4).map(|i| format!("{:08x}", k.mem.read_u32(a + 4 * i).unwrap_or(0))).collect();
                k.log_line(format!("[ipc]   sp+{:03x} {}", row * 16, w.join(" ")));
            }
        }
    }
    match k.mem.write(msg_addr, &msg[..len]) {
        Ok(()) => 0,
        Err(e) => e,
    }
}

fn control(k: &mut Kernel, session: &mut Session, req: &Request) -> Response {
    let ok = |data: Vec<u8>| Response { data, ..Default::default() };
    match req.cmd {
        // ConvertCurrentObjectToDomain -> object id
        0 => {
            let placeholder = Session::Domain(Arc::new(std::sync::Mutex::new(Domain {
                objects: BTreeMap::new(),
                next_id: 2,
            })));
            match std::mem::replace(session, placeholder) {
                Session::Single(s) => {
                    if let Session::Domain(d) = session {
                        d.lock().unwrap_or_else(|e| e.into_inner()).objects.insert(1, s);
                    }
                    ok(1u32.to_le_bytes().to_vec())
                }
                d => {
                    *session = d;
                    Response {
                        result: result::INVALID_STATE,
                        ..Default::default()
                    }
                }
            }
        }
        // CloneCurrentObject / CloneCurrentObjectEx
        2 | 4 => {
            let clone = match session {
                // A cloned domain session shares the domain's object table.
                Session::Domain(d) => Some(Session::Domain(d.clone())),
                Session::Single(s) => {
                    let name = s.name().to_string();
                    let fresh: Option<Box<dyn Service>> = if name == "sm:" {
                        Some(Box::new(Sm { initialized: true }))
                    } else {
                        k.registry.open(&name)
                    };
                    fresh.map(Session::Single)
                }
            };
            match clone {
                Some(s) => {
                    let h = k.add_handle(Object::Session(s));
                    Response {
                        move_handles: vec![h],
                        ..Default::default()
                    }
                }
                None => Response {
                    result: result::NOT_IMPLEMENTED,
                    ..Default::default()
                },
            }
        }
        // QueryPointerBufferSize -> u16
        3 => ok(0x8000u32.to_le_bytes().to_vec()),
        c => {
            k.log_line(format!("[swrc] unimplemented control command {c}"));
            Response {
                result: result::SF_UNKNOWN_COMMAND,
                ..Default::default()
            }
        }
    }
}
