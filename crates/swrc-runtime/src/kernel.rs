//! Kernel state: handle table, objects, address-space layout and process info.

use crate::memory::GuestMemory;
use crate::services::{HostConfig, Registry, Service};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

/// Fixed guest layout. All regions sit inside the host reservation.
pub mod layout {
    pub const ASLR_BASE: u64 = 0x800_0000;
    /// Ends at 64 GB (the host reservation's size before it grew to 128 GB
    /// for big VAMM alias regions); what games are told is unchanged.
    pub const ASLR_SIZE: u64 = 0x10_0000_0000 - ASLR_BASE;
    pub const HEAP_BASE: u64 = 0x1_0000_0000;
    pub const HEAP_SIZE: u64 = 0x1_8000_0000;
    pub const ALIAS_BASE: u64 = 0x3_0000_0000;
    pub const ALIAS_SIZE: u64 = 0x1_0000_0000;
    /// The alias region of a process with a system resource size (VAMM):
    /// 8 GB, above everything else.
    pub const VAMM_ALIAS_BASE: u64 = 0x8_0000_0000;
    pub const VAMM_ALIAS_SIZE: u64 = 0x2_0000_0000;
    pub const STACK_BASE: u64 = 0x4_0000_0000;
    pub const STACK_SIZE: u64 = 0x1_0000_0000;
    /// Runtime-owned pages (main stack, TLS, loader config) inside the stack region.
    pub const MAIN_STACK: u64 = STACK_BASE;
    /// The part of the stack region the guest is told about (GetInfo 15)
    /// and may map stacks into: below TLS_BASE, so the SDK's thread stacks
    /// (placed at random in it) never land on TLS, the config page or
    /// HOST_ALLOC_BASE (Animal Crossing's movie lost its decoder buffers
    /// to a thread stack in about half the runs).
    pub const GUEST_STACK_SIZE: u64 = TLS_BASE - STACK_BASE;
    /// Where programs of firmware 1.0.0's time map thread stacks, above
    /// the program's own modules (svc.rs, map_memory).
    pub const OLD_STACK_BASE: u64 = 0x1000_0000;
    pub const OLD_STACK_SIZE: u64 = 0x7000_0000;
    pub const TLS_BASE: u64 = STACK_BASE + 0x8000_0000;
    pub const TLS_SIZE: u64 = 0x10_0000;
    pub const CONFIG_BASE: u64 = STACK_BASE + 0x9000_0000;
    /// Memory the runtime's own handlers allocate in guest space (decoder
    /// buffers the title reads and writes).
    pub const HOST_ALLOC_BASE: u64 = STACK_BASE + 0xA000_0000;
    pub const HOST_ALLOC_SIZE: u64 = 0x1000_0000;
    pub const TOTAL_MEMORY: u64 = 0xF_8000_0000 / 0x10; // 3.875 GiB reported
}

pub const CURRENT_PROCESS: u32 = 0xFFFF_8000;
pub const CURRENT_THREAD: u32 = 0xFFFF_8001;
pub const PROCESS_ID: u64 = 0x51;

#[derive(Default)]
pub struct Event {
    pub signaled: AtomicBool,
    /// Stays signalled when cleared (vsync, "buffer available"): waits on it
    /// always complete, matching a consumer that is never behind.
    pub sticky: bool,
    /// The threads waiting on it (their condition variables), and how many:
    /// signalling wakes them, whichever host thread does it.
    waiters: parking_lot::Mutex<Vec<Arc<parking_lot::Condvar>>>,
    waiting: std::sync::atomic::AtomicUsize,
}
impl Event {
    pub fn sticky() -> Self {
        Event {
            signaled: AtomicBool::new(true),
            sticky: true,
            ..Default::default()
        }
    }
    pub fn signal(&self) {
        self.signaled.store(true, Ordering::SeqCst);
        if self.waiting.load(Ordering::SeqCst) > 0 {
            for cv in self.waiters.lock().iter() {
                cv.notify_one();
            }
        }
    }
    /// `cv` (a thread's, waited on with the kernel lock) is notified by each
    /// signal until `remove_waiter`. The thread looks at the event after this.
    /// (A signal without the kernel lock just between its look and its sleep
    /// is missed; it looks again within 10 ms.)
    pub fn add_waiter(&self, cv: &Arc<parking_lot::Condvar>) {
        let mut w = self.waiters.lock();
        w.push(cv.clone());
        self.waiting.store(w.len(), Ordering::SeqCst);
    }
    #[cfg(test)]
    pub fn is_waited_on(&self) -> bool {
        self.waiting.load(Ordering::SeqCst) > 0
    }
    pub fn remove_waiter(&self, cv: &Arc<parking_lot::Condvar>) {
        let mut w = self.waiters.lock();
        if let Some(i) = w.iter().position(|c| Arc::ptr_eq(c, cv)) {
            w.swap_remove(i);
        }
        self.waiting.store(w.len(), Ordering::SeqCst);
    }
    pub fn clear(&self) {
        if !self.sticky {
            self.signaled.store(false, Ordering::SeqCst)
        }
    }
    pub fn is_signaled(&self) -> bool {
        self.signaled.load(Ordering::SeqCst)
    }
}

pub struct SharedMemory {
    pub size: u64,
    pub mapped_at: Option<u64>,
    /// Contents copied into the guest mapping when it is mapped.
    pub init: Vec<u8>,
}

impl SharedMemory {
    pub fn object(size: u64, init: Vec<u8>) -> Object {
        Object::SharedMemory(Arc::new(std::sync::Mutex::new(SharedMemory { size, mapped_at: None, init })))
    }
}

/// A domain: several service objects multiplexed over one session. Cloned
/// session handles share the same domain.
pub struct Domain {
    pub objects: BTreeMap<u32, Box<dyn Service>>,
    pub next_id: u32,
}

pub enum Session {
    Single(Box<dyn Service>),
    Domain(Arc<std::sync::Mutex<Domain>>),
}

/// A guest thread (svcCreateThread). Runs on its own host thread once started.
pub struct GuestThread {
    pub id: u64,
    pub entry: u64,
    pub arg: u64,
    pub stack_top: u64,
    pub tls: u64,
    pub priority: AtomicU32,
    pub core: std::sync::atomic::AtomicI32,
    pub started: AtomicBool,
    pub exited: AtomicBool,
    /// Its handle was closed (with `exited`, its TLS slot is reused).
    pub handle_closed: AtomicBool,
    /// Set by svcCancelSynchronization; consumed by the next wait.
    pub cancel: AtomicBool,
}

impl GuestThread {
    pub fn new(id: u64, entry: u64, arg: u64, stack_top: u64, tls: u64, priority: u32, core: i32) -> Self {
        GuestThread {
            id,
            entry,
            arg,
            stack_top,
            tls,
            priority: AtomicU32::new(priority),
            core: std::sync::atomic::AtomicI32::new(core),
            started: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            handle_closed: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
        }
    }
}

/// Wakes one blocked thread: it waits on its own condition variable, so
/// signalling a mutex, condition variable or address wakes only the threads
/// it releases (not every blocked thread).
#[derive(Default)]
pub struct WakeFlag {
    flag: AtomicBool,
    pub cv: parking_lot::Condvar,
}

impl WakeFlag {
    pub fn wake(&self) {
        self.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        self.cv.notify_one();
        if crate::env_flag!("SWRC_LEGACY_WAKE") {
            crate::threads::LEGACY_CV.notify_all();
        }
    }
    pub fn is_set(&self) -> bool {
        self.flag.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// A thread blocked in the kernel, woken through `woken`.
pub struct Waiter {
    pub tag: u32,
    pub woken: Arc<WakeFlag>,
    /// A condition-variable waiter's mutex (0 for the other queues).
    pub lock: u64,
}

/// Starts a host thread for a guest thread (provided by the host runtime).
pub type Spawner = Arc<dyn Fn(Arc<GuestThread>) + Send + Sync>;

pub enum Object {
    Session(Session),
    Event(Arc<Event>),
    Thread(Arc<GuestThread>),
    Process,
    SharedMemory(Arc<std::sync::Mutex<SharedMemory>>),
    TransferMemory { addr: u64, size: u64 },
}

impl Object {
    pub fn kind(&self) -> &'static str {
        match self {
            Object::Session(_) => "session",
            Object::Event(_) => "event",
            Object::Thread(_) => "thread",
            Object::Process => "process",
            Object::SharedMemory(_) => "shared memory",
            Object::TransferMemory { .. } => "transfer memory",
        }
    }
}

pub struct Kernel {
    pub mem: GuestMemory,
    /// Native replacements: SDK functions by name and host functions.
    pub hle: crate::hle::Hle,
    handles: BTreeMap<u32, Object>,
    next_handle: u32,
    /// Handle slots freed by close, reused first (Horizon: a handle is
    /// (linear id << 15) | slot, so values stay small).
    free_slots: Vec<u32>,
    next_linear: u32,
    pub heap_size: u64,
    /// Lines written with svcOutputDebugString and runtime diagnostics.
    pub log: Vec<String>,
    /// Echo log lines to stderr as they arrive.
    pub echo: bool,
    /// Log every IPC request with its result.
    pub trace_ipc: bool,
    /// Log every system call (thread, number, arguments, result).
    pub trace_svc: bool,
    /// Log GPU draws and dump shader programs.
    pub trace_gpu: bool,
    pub exit_code: Option<u64>,
    pub fatal: Option<String>,
    pub start: Instant,
    pub registry: Registry,
    /// Unknown services/commands succeed with empty replies instead of failing.
    pub lenient: bool,
    /// svcMapMemory mappings: destination -> (source, size).
    pub mappings: BTreeMap<u64, (u64, u64)>,
    pub rng: u64,
    pub program_id: u64,
    /// The NPDM's system resource size (GetInfo 16): nonzero turns on the
    /// SDK's virtual address memory (nn::os VAMM, Super Smash Bros.
    /// Ultimate), which maps physical memory into the alias region.
    pub system_resource_size: u64,
    /// Bytes mapped with svcMapPhysicalMemory (nn::os VAMM's pages): part
    /// of the process's memory, as the heap is.
    pub phys_mapped: u64,
    /// The alias region (GetInfo 2, 3): bigger for a process with a system
    /// resource size, whose VAMM reserves its address regions there.
    pub alias: (u64, u64),
    /// The memory the process may use (heap plus physical maps), as
    /// GetInfo reports it and svcMapPhysicalMemory enforces it.
    pub total_memory: u64,
    pub hos_version: u32,
    pub main_thread: u32,
    /// Guest threads by id (the id is also stored in `Cpu::user`).
    pub threads: BTreeMap<u64, Arc<GuestThread>>,
    next_thread_id: u64,
    next_tls: u64,
    /// TLS slots of finished threads, for reuse.
    free_tls: Vec<u64>,
    /// The process's user exception context (GetInfo 20): a thread-local
    /// slot of its own, made at first ask.
    pub exception_context: u64,
    /// Bytes of HOST_ALLOC_BASE handed out (`alloc_host`).
    host_alloc_used: u64,
    /// Set when the process is exiting: blocked threads wake and stop.
    /// Set it with [`Kernel::set_exiting`], which also raises `exit_flag`.
    pub exiting: bool,
    /// `exiting`, readable without the kernel lock: a service call blocked
    /// outside the lock (`services::Blocking`) watches it.
    pub exit_flag: Arc<AtomicBool>,
    /// A service call that asked to block (`Reply::blocking`), parked here by
    /// `svc::send_sync_request` for the SVC handler to finish outside the lock.
    pub pending_ipc: Option<crate::svc::PendingIpc>,
    /// svcArbitrateLock waiters by mutex address.
    pub mutex_waiters: BTreeMap<u64, VecDeque<Waiter>>,
    /// svcWaitProcessWideKeyAtomic waiters by condition-variable key.
    pub cv_waiters: BTreeMap<u64, VecDeque<Waiter>>,
    /// Threads in svcWaitForAddress, per address (address arbiter).
    pub arb_waiters: BTreeMap<u64, VecDeque<Waiter>>,
    pub spawner: Option<Spawner>,
    /// A 32-bit (AArch32) program: its regions follow `aarch32::layout`
    /// (set with [`Kernel::use_aarch32_layout`]).
    pub aarch32: bool,
}

impl Kernel {
    pub fn new(mem: GuestMemory) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x1234_5678);
        Kernel {
            hle: crate::hle::Hle::new(),
            mem,
            handles: BTreeMap::new(),
            next_handle: 1,
            free_slots: Vec::new(),
            next_linear: 1,
            heap_size: 0,
            log: Vec::new(),
            echo: false,
            trace_ipc: false,
            trace_svc: false,
            trace_gpu: false,
            exit_code: None,
            fatal: None,
            start: Instant::now(),
            registry: Registry::with_defaults(&HostConfig::default()),
            lenient: false,
            mappings: BTreeMap::new(),
            // SWRC_SEED=<n>: the same randomness every run (benchmarks: the
            // same Animal Crossing island).
            rng: crate::envs::var("SWRC_SEED")
                .and_then(|v| v.parse::<u64>().ok())
                .map_or(seed, |s| s.wrapping_mul(0x9E37_79B9_7F4A_7C15))
                | 1,
            program_id: 0x0100_0000_0000_1000,
            system_resource_size: 0,
            phys_mapped: 0,
            alias: (layout::ALIAS_BASE, layout::ALIAS_SIZE),
            total_memory: layout::TOTAL_MEMORY,
            hos_version: (15 << 16) | 1,
            main_thread: 0,
            threads: BTreeMap::new(),
            next_thread_id: crate::svc::MAIN_THREAD_ID + 1,
            next_tls: layout::TLS_BASE,
            free_tls: Vec::new(),
            exception_context: 0,
            host_alloc_used: 0,
            exiting: false,
            exit_flag: Arc::new(AtomicBool::new(false)),
            pending_ipc: None,
            mutex_waiters: BTreeMap::new(),
            cv_waiters: BTreeMap::new(),
            arb_waiters: BTreeMap::new(),
            spawner: None,
            aarch32: false,
        }
    }

    /// Switches to the 32-bit address-space layout (before anything is
    /// mapped: the loader's first step for a 32-bit program).
    pub fn use_aarch32_layout(&mut self) {
        self.set_aarch32_regions();
        crate::aarch32::set_active();
    }

    /// `use_aarch32_layout` without the process-wide flag (unit tests).
    pub(crate) fn set_aarch32_regions(&mut self) {
        use crate::aarch32::layout as l32;
        self.aarch32 = true;
        self.alias = (l32::ALIAS_BASE, l32::ALIAS_SIZE);
        self.next_tls = l32::TLS_BASE;
    }

    /// The TLS area: (base, size).
    fn tls_region(&self) -> (u64, u64) {
        if self.aarch32 {
            (crate::aarch32::layout::TLS_BASE, crate::aarch32::layout::TLS_SIZE)
        } else {
            (layout::TLS_BASE, layout::TLS_SIZE)
        }
    }

    /// Where `alloc_host` hands out memory: (base, size).
    fn host_alloc_region(&self) -> (u64, u64) {
        if self.aarch32 {
            (crate::aarch32::layout::HOST_ALLOC_BASE, crate::aarch32::layout::HOST_ALLOC_SIZE)
        } else {
            (layout::HOST_ALLOC_BASE, layout::HOST_ALLOC_SIZE)
        }
    }

    /// The heap region: (base, size).
    pub fn heap_region(&self) -> (u64, u64) {
        if self.aarch32 {
            (crate::aarch32::layout::HEAP_BASE, crate::aarch32::heap_size())
        } else {
            (layout::HEAP_BASE, layout::HEAP_SIZE)
        }
    }

    pub fn new_thread_id(&mut self) -> u64 {
        let id = self.next_thread_id;
        self.next_thread_id += 1;
        id
    }

    /// Maps `size` bytes (whole pages, zeroed) of guest memory for the
    /// runtime's own use; never freed.
    pub fn alloc_host(&mut self, size: u64) -> crate::result::KResult<u64> {
        let size = size.max(1).next_multiple_of(crate::memory::PAGE);
        // Past anything already mapped there (nothing should be: the guest
        // is kept out of this range), rather than failing at the same
        // address forever.
        let (alloc_base, alloc_size) = self.host_alloc_region();
        while self.host_alloc_used + size <= alloc_size {
            let at = alloc_base + self.host_alloc_used;
            self.host_alloc_used += size;
            match self.mem.map(at, size, crate::memory::state::HEAP, crate::memory::perm::RW) {
                Ok(()) => return Ok(at),
                Err(e) => eprintln!("[kernel] host allocation of 0x{size:x} at 0x{at:x} failed (0x{e:x}); trying further on"),
            }
        }
        Err(crate::result::OUT_OF_RESOURCE)
    }

    /// Allocates a zeroed 0x200-byte thread-local region, mapping pages as needed.
    pub fn alloc_tls(&mut self) -> crate::result::KResult<u64> {
        // A finished thread's slot first: the area holds 2048 and was never
        // reused, so a title creating threads over and over (Pokémon
        // Sword/Shield's Y-Comm, every few seconds) ran out after ~17
        // minutes and aborted.
        if let Some(slot) = self.free_tls.pop() {
            self.mem.write(slot, &[0u8; 0x200])?;
            return Ok(slot);
        }
        let slot = self.next_tls;
        let (tls_base, tls_size) = self.tls_region();
        if slot >= tls_base + tls_size {
            return Err(crate::result::OUT_OF_RESOURCE);
        }
        if slot.is_multiple_of(crate::memory::PAGE) {
            self.mem
                .map(slot, crate::memory::PAGE, crate::memory::state::THREAD_LOCAL, crate::memory::perm::RW)?;
        }
        self.next_tls += 0x200;
        self.mem.write(slot, &[0u8; 0x200])?;
        Ok(slot)
    }

    /// Forgets thread `t` once it has exited and its handle is closed: its
    /// TLS slot is reused.
    pub fn release_thread_if_done(&mut self, t: &Arc<GuestThread>) {
        if t.exited.load(std::sync::atomic::Ordering::SeqCst)
            && t.handle_closed.load(std::sync::atomic::Ordering::SeqCst)
            && self.threads.remove(&t.id).is_some()
        {
            self.free_tls.push(t.tls);
        }
    }

    pub fn thread_by_handle(&self, h: u32, current: u64) -> Option<Arc<GuestThread>> {
        if h == CURRENT_THREAD {
            return self.threads.get(&current).cloned();
        }
        match self.get(h) {
            Some(Object::Thread(t)) => Some(t.clone()),
            _ => None,
        }
    }

    /// Applies host settings (e.g. the SD card folder) to the service registry.
    /// Marks the process as exiting (blocked threads wake and stop).
    pub fn set_exiting(&mut self) {
        self.exiting = true;
        self.exit_flag.store(true, Ordering::SeqCst);
        // Threads paused by a garbage collector that won't resume them now.
        crate::suspend::shutdown();
    }

    pub fn configure(&mut self, cfg: &HostConfig) {
        self.registry = Registry::with_defaults(cfg);
    }

    /// Diagnostics for SWRC_HANDLELOG / invalid handles.
    pub fn handle_stats(&self) -> (usize, u32, usize) {
        (self.handles.len(), self.next_handle, self.free_slots.len())
    }

    pub fn add_handle(&mut self, obj: Object) -> u32 {
        if crate::env_flag!("SWRC_LEGACY_HANDLES") {
            // Experiment: monotonic handle values as before commit 2fce5d2.
            let h = 0x1000 + self.next_handle;
            self.next_handle += 1;
            self.handles.insert(h, obj);
            return h;
        }
        let slot = self.free_slots.pop().unwrap_or_else(|| {
            let s = self.next_handle;
            self.next_handle += 1;
            s
        });
        let linear = self.next_linear;
        self.next_linear = if self.next_linear >= 0x7FFF { 1 } else { self.next_linear + 1 };
        let h = (linear << 15) | (slot & 0x7FFF);
        self.handles.insert(h, obj);
        h
    }
    pub fn get(&self, h: u32) -> Option<&Object> {
        self.handles.get(&h)
    }
    pub fn get_mut(&mut self, h: u32) -> Option<&mut Object> {
        self.handles.get_mut(&h)
    }
    pub fn take(&mut self, h: u32) -> Option<Object> {
        self.handles.remove(&h)
    }
    pub fn put_back(&mut self, h: u32, obj: Object) {
        self.handles.insert(h, obj);
    }
    pub fn close(&mut self, h: u32) -> bool {
        self.close_take(h).is_some()
    }

    /// Closes `h` and returns its object; its slot is reused (CloseHandle
    /// took objects without freeing their slots, so slot numbers only grew).
    pub fn close_take(&mut self, h: u32) -> Option<Object> {
        let obj = self.handles.remove(&h)?;
        self.free_slots.push(h & 0x7FFF);
        if let Object::Thread(t) = &obj {
            t.handle_closed.store(true, std::sync::atomic::Ordering::SeqCst);
            let t = t.clone();
            self.release_thread_if_done(&t);
        }
        let mut closed = CLOSED.lock().unwrap();
        if closed.len() >= 256 {
            closed.pop_front();
        }
        closed.push_back(h);
        Some(obj)
    }

    /// Whether `h` was closed recently (diagnosing invalid handles).
    pub fn recently_closed(&self, h: u32) -> bool {
        CLOSED.lock().unwrap().contains(&h)
    }
    pub fn handle_count(&self) -> usize {
        self.handles.len()
    }

    pub fn log_line(&mut self, line: impl Into<String>) {
        let line = line.into();
        if self.echo {
            eprintln!("{line}");
        }
        self.log.push(line);
    }

    /// System tick at 19.2 MHz since runtime start.
    pub fn ticks(&self) -> u64 {
        let ns = self.start.elapsed().as_nanos() as u64;
        ns / 10_000 * 192 + (ns % 10_000) * 192 / 10_000
    }

    pub fn random(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// The last handles closed (diagnosing invalid handles).
static CLOSED: std::sync::Mutex<std::collections::VecDeque<u32>> = std::sync::Mutex::new(std::collections::VecDeque::new());
