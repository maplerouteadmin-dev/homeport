//! Native replacements for guest code, the scalable boundary for retail titles:
//!
//! - SDK functions replaced by symbol name. The recompiler turns the bodies of
//!   the functions listed in `swrc_hle.json` into a call to the runtime, which
//!   runs the handler registered for that name.
//! - Host functions: synthetic guest addresses handed to the program (for
//!   example NVN's proc table). A call to one runs its handler.
//!
//! Handlers see the guest CPU (arguments in X0-X7, result in X0) and the
//! kernel, as an SVC does. A 32-bit program's calls are translated to that
//! convention around each handler (abi32.rs), so handlers are the same.

use crate::cpu::{Cpu, halt};
use crate::kernel::Kernel;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub type Handler = Arc<dyn Fn(&mut Call) + Send + Sync>;

/// One call into a handler.
pub struct Call<'a> {
    pub k: &'a mut Kernel,
    pub cpu: &'a mut Cpu,
    /// The replaced function's or host function's name.
    pub name: &'a str,
}

impl Call<'_> {
    pub fn arg(&self, i: usize) -> u64 {
        self.cpu.x[i]
    }
    pub fn ret(&mut self, v: u64) {
        self.cpu.x[0] = v;
    }
    /// The i-th floating-point argument (S0-S7).
    pub fn farg(&self, i: usize) -> f32 {
        f32::from_bits(unsafe { self.cpu.q[i].d[0] } as u32)
    }
    pub fn r32(&self, addr: u64) -> u32 {
        self.k.mem.read_u32(addr).unwrap_or(0)
    }
    pub fn r64(&self, addr: u64) -> u64 {
        self.k.mem.read_u64(addr).unwrap_or(0)
    }
    pub fn w32(&mut self, addr: u64, v: u32) {
        let _ = self.k.mem.write(addr, &v.to_le_bytes());
    }
    pub fn w64(&mut self, addr: u64, v: u64) {
        let _ = self.k.mem.write(addr, &v.to_le_bytes());
    }
    /// A guest pointer (or `size_t`) at `addr`: 4 bytes in a 32-bit
    /// program, 8 otherwise.
    pub fn rptr(&self, addr: u64) -> u64 {
        if crate::abi32::is_32bit() { self.r32(addr) as u64 } else { self.r64(addr) }
    }
    pub fn wptr(&mut self, addr: u64, v: u64) {
        if crate::abi32::is_32bit() {
            // A guest pointer of a 32-bit program can't hold more.
            if v > u32::MAX as u64 {
                self.fatal(format!("32-bit pointer write of 0x{v:x} to 0x{addr:x} (does not fit in 32 bits)"));
                return;
            }
            self.w32(addr, v as u32)
        } else {
            self.w64(addr, v)
        }
    }
    pub fn zero(&mut self, addr: u64, len: usize) {
        let _ = self.k.mem.write(addr, &vec![0u8; len]);
    }
    pub fn copy(&mut self, dst: u64, src: u64, len: usize) {
        if let Ok(b) = self.k.mem.read_vec(src, len) {
            let _ = self.k.mem.write(dst, &b);
        }
    }
    /// Stops the process with `msg`.
    pub fn fatal(&mut self, msg: String) {
        self.k.log_line(format!("[swrc] fatal: {msg}"));
        self.k.fatal = Some(msg);
        self.k.set_exiting();
        self.cpu.halt = halt::FATAL;
    }
    /// Reads a NUL-terminated string from guest memory.
    pub fn cstr(&self, addr: u64) -> String {
        self.k.mem.read_cstr(addr, 256).unwrap_or_default()
    }
}

/// A handler that runs without the kernel lock and may call guest code
/// (the title's own SDK functions: event signals, object setters).
pub type GuestHandler = Arc<dyn Fn(&mut GuestCall) + Send + Sync>;

/// What a guest handler needs from the host: the kernel, briefly, and a way
/// to run guest code.
pub trait GuestEnv {
    fn with_kernel(&self, f: &mut dyn FnMut(&mut Kernel));
    /// Runs the guest function at `addr` on `cpu` until it returns; the
    /// halt code (0: returned normally).
    fn run(&self, cpu: &mut Cpu, addr: u64) -> u32;
    /// The same, as a value that outlives this call (fiber.rs: a guest
    /// fiber starts on a host stack of its own).
    fn raw_runner(&self) -> RawRunner;
}

/// The loaded module's run entry and guest memory: runs guest code anywhere.
#[derive(Clone, Copy)]
pub struct RawRunner {
    pub run_fn: unsafe extern "C" fn(*mut Cpu, *mut u8, u64) -> u32,
    pub mem: usize,
}

impl RawRunner {
    pub fn run(&self, cpu: &mut Cpu, addr: u64) -> u32 {
        crate::suspend::nested(true);
        crate::host::enter_guest();
        let code = unsafe { cpu.run(self.run_fn, self.mem as *mut u8, addr) };
        crate::host::leave_guest();
        crate::suspend::nested(false);
        code
    }
}

/// One call into a guest handler.
pub struct GuestCall<'a> {
    pub cpu: &'a mut Cpu,
    /// The base of guest memory (as generated code uses it).
    pub m: *mut u8,
    pub name: &'a str,
    pub env: &'a dyn GuestEnv,
    /// Set by a `try` handler that leaves the call to the original code.
    pub declined: bool,
}

impl GuestCall<'_> {
    pub fn arg(&self, i: usize) -> u64 {
        self.cpu.x[i]
    }
    pub fn ret(&mut self, v: u64) {
        self.cpu.x[0] = v;
    }
    /// A `try` handler's way to let the original function run.
    pub fn decline(&mut self) {
        self.declined = true;
    }
    pub fn r32(&self, a: u64) -> u32 {
        if crate::memory::mapped_now(a, 4) { guest::r32(self.m, a) } else { 0 }
    }
    pub fn r64(&self, a: u64) -> u64 {
        guest::r64_checked(self.m, a)
    }
    pub fn w32(&mut self, a: u64, v: u32) {
        self.write(a, &v.to_le_bytes());
    }
    pub fn w64(&mut self, a: u64, v: u64) {
        self.write(a, &v.to_le_bytes());
    }
    /// A guest pointer at `a` (4 bytes in a 32-bit program, else 8).
    pub fn rptr(&self, a: u64) -> u64 {
        if crate::abi32::is_32bit() { self.r32(a) as u64 } else { self.r64(a) }
    }
    pub fn wptr(&mut self, a: u64, v: u64) {
        if crate::abi32::is_32bit() {
            // A guest pointer of a 32-bit program can't hold more: stop
            // loudly rather than hand the game a truncated address.
            if v > u32::MAX as u64 {
                let msg = format!("32-bit pointer write of 0x{v:x} to 0x{a:x} (does not fit in 32 bits)");
                eprintln!("[swrc] fatal: {msg}");
                self.env.with_kernel(&mut |k| {
                    k.log_line(format!("[swrc] fatal: {msg}"));
                    k.fatal = Some(msg.clone());
                });
                return;
            }
            self.w32(a, v as u32)
        } else {
            self.w64(a, v)
        }
    }
    pub fn read(&self, a: u64, n: usize) -> Vec<u8> {
        guest::read_vec(self.m, a, n)
    }
    /// Writes through the kernel (marks texture memory written).
    pub fn write(&mut self, a: u64, bytes: &[u8]) {
        self.env.with_kernel(&mut |k| {
            let _ = k.mem.write(a, bytes);
        });
    }
    /// Guest memory of `size` bytes for the host's own use (never freed).
    pub fn alloc(&mut self, size: u64) -> u64 {
        let mut at = 0;
        self.env.with_kernel(&mut |k| at = k.alloc_host(size).unwrap_or(0));
        at
    }
    /// The address of symbol `name` in the program (0 if absent).
    pub fn symbol(&self, name: &str) -> u64 {
        let mut at = 0;
        self.env.with_kernel(&mut |k| at = k.hle.symbol(name));
        at
    }
    /// Calls the guest function at `f` with `args` in X0.., returning X0.
    /// The caller's callee-saved registers, stack and link are kept.
    pub fn call(&mut self, f: u64, args: &[u64]) -> u64 {
        if f == 0 || self.cpu.halt != 0 {
            return 0;
        }
        if crate::abi32::is_32bit() {
            // AAPCS: words in r0-r3 and on the stack; the result in r0.
            let env = self.env;
            let (r, code) = crate::abi32::call_guest(self.cpu, &mut crate::abi32::Raw(self.m), f, args, |cpu, f| env.run(cpu, f));
            if code != 0 {
                self.cpu.halt = code;
            }
            return r;
        }
        let saved: [u64; 13] = std::array::from_fn(|i| self.cpu.x[19 + i]);
        for (i, a) in args.iter().enumerate().take(8) {
            self.cpu.x[i] = *a;
        }
        let code = self.env.run(self.cpu, f);
        let r = self.cpu.x[0];
        self.cpu.x[19..32].copy_from_slice(&saved);
        if code != 0 {
            self.cpu.halt = code;
        }
        r
    }
}

/// Host functions live at these synthetic addresses, inside the guest
/// reservation but never mapped: they are only ever called, not read.
pub const HOST_FN_BASE: u64 = 0xE_0000_0000;
const HOST_FN_STRIDE: u64 = 0x10;
/// The same for a 32-bit program, whose pointers are 32 bits: below 4 GB,
/// where the 32-bit process layout keeps a region unmapped for them
/// (0xF800_0000-0xFFFF_0000, as branch arm32-rt's `aarch32::layout`).
pub const HOST_FN_BASE_32: u64 = crate::aarch32::layout::HOST_FN_BASE;

/// Where host function addresses start for the running program.
#[inline]
pub fn host_fn_base() -> u64 {
    if crate::abi32::is_32bit() { HOST_FN_BASE_32 } else { HOST_FN_BASE }
}

/// Whether `addr` is in the host function range (it may still be unused).
#[inline]
pub fn is_host_fn(addr: u64) -> bool {
    addr >= host_fn_base()
}

/// A host function simple enough to run without the kernel lock: it only
/// reads its arguments and guest memory at `m` (as generated code does) and
/// sets registers. The game calls a few of these hundreds of times a frame.
pub type FastFn = Box<dyn Fn(&mut Cpu, *mut u8) + Send + Sync>;

pub const FAST_SLOTS: usize = 4096;
static FAST: [std::sync::atomic::AtomicUsize; FAST_SLOTS] = [const { std::sync::atomic::AtomicUsize::new(0) }; FAST_SLOTS];

/// The lock-free version of host function `addr`, if it has one.
pub fn fast(addr: u64) -> Option<&'static FastFn> {
    if crate::env_flag!("SWRC_NO_FAST_HLE") {
        return None;
    }
    let i = (addr.checked_sub(host_fn_base())? / HOST_FN_STRIDE) as usize;
    let f = FAST.get(i)?.load(std::sync::atomic::Ordering::Acquire);
    // Entries are leaked boxes: never freed, so the reference stays valid.
    (f != 0).then(|| unsafe { &*(f as *const FastFn) })
}

thread_local! {
    static FAST_DECLINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A fast function's way to leave this call to its locked handler (for a
/// case only that one handles; nothing may have been changed yet).
pub fn decline_fast() {
    FAST_DECLINED.set(true);
}

/// Runs fast function `f` (host function `addr`) on `cpu`. A 32-bit
/// program's arguments are moved to where the handler reads them first
/// (abi32.rs). False: `f` declined (`decline_fast`), the locked handler is
/// to run.
pub fn run_fast(f: &FastFn, cpu: &mut Cpu, m: *mut u8, addr: u64) -> bool {
    if !crate::abi32::is_32bit() {
        f(cpu, m);
        return !FAST_DECLINED.replace(false);
    }
    let i = ((addr - host_fn_base()) / HOST_FN_STRIDE) as usize;
    let mut declined = false;
    crate::abi32::wrap(cpu, &mut crate::abi32::Raw(m), crate::abi32::slot_layout(i), |cpu| {
        f(cpu, m);
        declined = FAST_DECLINED.replace(false);
        declined
    });
    !declined
}

/// Host function slots that have a guest handler (`Hle::guest_fn`): the
/// others are looked up without the kernel lock first.
static GUEST_SLOTS: [std::sync::atomic::AtomicBool; FAST_SLOTS] = [const { std::sync::atomic::AtomicBool::new(false) }; FAST_SLOTS];

/// Whether host function `addr` may have a guest handler (false: only a
/// host handler, or none).
pub fn maybe_guest(addr: u64) -> bool {
    let Some(i) = addr.checked_sub(host_fn_base()).map(|d| (d / HOST_FN_STRIDE) as usize) else { return true };
    GUEST_SLOTS.get(i).is_none_or(|s| s.load(std::sync::atomic::Ordering::Acquire))
}

/// Guest memory accessors for fast functions (unaligned, like the guest's).
/// `m` is the base of the guest address space reservation, which covers
/// every address `ok` accepts; the guest's own loads and stores use it the
/// same way.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub mod guest {
    pub fn ok(a: u64, n: u64) -> bool {
        a != 0 && a.checked_add(n).is_some_and(|e| e <= crate::memory::RESERVED)
    }
    pub fn r64(m: *mut u8, a: u64) -> u64 {
        if ok(a, 8) {
            unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u64) }
        } else {
            0
        }
    }
    pub fn r32(m: *mut u8, a: u64) -> u32 {
        if ok(a, 4) {
            unsafe { std::ptr::read_unaligned(m.add(a as usize) as *const u32) }
        } else {
            0
        }
    }
    pub fn w64(m: *mut u8, a: u64, v: u64) {
        if ok(a, 8) {
            unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u64, v) }
        }
    }
    pub fn w32(m: *mut u8, a: u64, v: u32) {
        if ok(a, 4) {
            unsafe { std::ptr::write_unaligned(m.add(a as usize) as *mut u32, v) }
        }
    }
    /// Zeroes `n` bytes at `a` if mapped.
    pub fn write_zero(m: *mut u8, a: u64, n: usize) {
        if crate::memory::mapped_now(a, n as u64) {
            unsafe { std::ptr::write_bytes(m.add(a as usize), 0, n) };
        }
    }
    /// `n` bytes at `a`, zeros where unmapped (as the kernel's reads give).
    pub fn read_vec(m: *mut u8, a: u64, n: usize) -> Vec<u8> {
        // Copied without zeroing first: every recorded command that points
        // somewhere comes here, on the title's own thread (35,000 a frame in
        // Animal Crossing), and zeroed allocations showed in its profile.
        if n > 0 && crate::memory::mapped_now(a, n as u64) && crate::envs::ab() {
            let mut v = Vec::with_capacity(n);
            unsafe {
                std::ptr::copy_nonoverlapping(m.add(a as usize), v.as_mut_ptr(), n);
                v.set_len(n);
            }
            return v;
        }
        let mut v = vec![0u8; n];
        if n > 0 && crate::memory::mapped_now(a, n as u64) {
            unsafe { std::ptr::copy_nonoverlapping(m.add(a as usize), v.as_mut_ptr(), n) };
        }
        v
    }
    /// A checked u64 read (0 when unmapped).
    pub fn r64_checked(m: *mut u8, a: u64) -> u64 {
        if crate::memory::mapped_now(a, 8) { r64(m, a) } else { 0 }
    }
}

/// What command capture needs from a call: its arguments and guest memory
/// reads. Implemented by the locked `Call` and by the lock-free `Args`.
pub trait CallArgs {
    fn arg(&self, i: usize) -> u64;
    fn farg(&self, i: usize) -> f32;
    fn r64(&self, addr: u64) -> u64;
    fn read_vec(&self, addr: u64, n: usize) -> Vec<u8>;
    /// As `read_vec`, small reads kept inline (recorded commands' data).
    fn read_small(&self, addr: u64, n: usize) -> crate::nvn::OpData {
        crate::nvn::OpData::from_vec(self.read_vec(addr, n))
    }
}

impl CallArgs for Call<'_> {
    fn arg(&self, i: usize) -> u64 {
        self.cpu.x[i]
    }
    fn farg(&self, i: usize) -> f32 {
        Call::farg(self, i)
    }
    fn r64(&self, addr: u64) -> u64 {
        Call::r64(self, addr)
    }
    fn read_vec(&self, addr: u64, n: usize) -> Vec<u8> {
        self.k.mem.read_vec(addr, n).unwrap_or_else(|_| vec![0; n])
    }
}

/// A call's arguments and guest memory, without the kernel.
pub struct Args<'a> {
    pub cpu: &'a Cpu,
    pub m: *mut u8,
}

impl CallArgs for Args<'_> {
    fn arg(&self, i: usize) -> u64 {
        self.cpu.x[i]
    }
    fn farg(&self, i: usize) -> f32 {
        f32::from_bits(unsafe { self.cpu.q[i].d[0] } as u32)
    }
    fn r64(&self, addr: u64) -> u64 {
        guest::r64_checked(self.m, addr)
    }
    fn read_vec(&self, addr: u64, n: usize) -> Vec<u8> {
        guest::read_vec(self.m, addr, n)
    }
    fn read_small(&self, addr: u64, n: usize) -> crate::nvn::OpData {
        if n > 0 && crate::memory::mapped_now(addr, n as u64) && crate::envs::ab() {
            crate::nvn::OpData::from_slice(unsafe { std::slice::from_raw_parts(self.m.add(addr as usize), n) })
        } else {
            crate::nvn::OpData::from_vec(guest::read_vec(self.m, addr, n))
        }
    }
}

#[derive(Default)]
pub struct Hle {
    /// Replaced SDK functions: address -> symbol name (from swrc_hle.json).
    symbols: HashMap<u64, String>,
    /// Handlers of replaced SDK functions, by symbol name.
    by_name: HashMap<String, Handler>,
    /// Host functions: address -> (name, handler), and name -> address.
    host_fns: BTreeMap<u64, (Arc<str>, Handler)>,
    host_addr: HashMap<String, u64>,
    /// Guest handlers: of replaced or tried SDK functions by name, and host
    /// functions by address (sharing the host function addresses).
    guest_by_name: HashMap<String, GuestHandler>,
    guest_fns: BTreeMap<u64, (String, GuestHandler)>,
    /// Host and guest functions made so far (the next address).
    fn_count: u64,
    /// Every symbol of the program (name -> address), for guest handlers.
    all_symbols: HashMap<String, u64>,
    /// Names already reported (missing handlers, unimplemented procs).
    reported: HashSet<String>,
}

impl Hle {
    pub fn new() -> Self {
        let mut h = Hle::default();
        crate::nvn::install(&mut h);
        crate::movie::install(&mut h);
        crate::fontpatch::install(&mut h);
        crate::la_jobs::install(&mut h);
        crate::dread::install(&mut h);
        crate::acnh_miles::install(&mut h);
        crate::totk_pick::install(&mut h);
        crate::mousecam::install(&mut h);
        crate::smo::install(&mut h);
        crate::fiber::install(&mut h);
        crate::hagi::install(&mut h);
        crate::quirks::install_hooks(&mut h);
        crate::vkhle::install(&mut h);
        crate::jit::install(&mut h);
        h
    }

    /// The replaced functions of the loaded program (address -> name).
    pub fn set_symbols(&mut self, symbols: HashMap<u64, String>) {
        crate::acnh_miles::hooks_loaded(symbols.values());
        self.symbols = symbols;
    }

    /// The address `swrc_hle.json` lists under `name` (hook data addresses).
    pub fn hle_address(&self, name: &str) -> Option<u64> {
        self.symbols.iter().find(|(_, n)| *n == name).map(|(a, _)| *a)
    }

    /// Parses `swrc_hle.json` ({"0x...": "name"}).
    pub fn parse_symbols(json: &[u8]) -> Result<HashMap<u64, String>, String> {
        let map: BTreeMap<String, String> = serde_json::from_slice(json).map_err(|e| format!("swrc_hle.json: {e}"))?;
        map.into_iter()
            .map(|(a, n)| {
                u64::from_str_radix(a.trim_start_matches("0x"), 16)
                    .map(|a| (a, n))
                    .map_err(|e| format!("swrc_hle.json: address {a}: {e}"))
            })
            .collect()
    }

    /// Registers the replacement of the SDK function `name`.
    pub fn register(&mut self, name: &str, f: impl Fn(&mut Call) + Send + Sync + 'static) {
        self.by_name.insert(name.to_string(), Arc::new(f));
    }

    /// The address of host function `name`, created with `f` on first use.
    pub fn host_fn(&mut self, name: &str, f: impl FnOnce() -> Handler) -> u64 {
        if let Some(a) = self.host_addr.get(name) {
            return *a;
        }
        let addr = host_fn_base() + HOST_FN_STRIDE * self.fn_count;
        let i = self.fn_count as usize;
        self.fn_count += 1;
        crate::abi32::note_slot(i, name);
        if crate::env_flag!("SWRC_HLE_SLOTS") {
            eprintln!("[hle] host function {i} at {addr:x}: {name}");
        }
        if i < FAST_SLOTS
            && let Some(fast) = crate::nvn::fast_handler(name.strip_prefix("nvn:").unwrap_or(name))
        {
            FAST[i].store(Box::into_raw(Box::new(fast)) as usize, std::sync::atomic::Ordering::Release);
        }
        self.host_fns.insert(addr, (Arc::from(name), f()));
        self.host_addr.insert(name.to_string(), addr);
        addr
    }

    /// Registers a guest handler for the SDK function `name` (replaced, or
    /// tried first: see `hle_try` in the recompiler).
    pub fn register_guest(&mut self, name: &str, f: impl Fn(&mut GuestCall) + Send + Sync + 'static) {
        self.guest_by_name.insert(name.to_string(), Arc::new(f));
    }

    /// The address of guest-handled host function `name`, made on first use.
    pub fn guest_fn(&mut self, name: &str, f: impl Fn(&mut GuestCall) + Send + Sync + 'static) -> u64 {
        if let Some(a) = self.host_addr.get(name) {
            return *a;
        }
        let addr = host_fn_base() + HOST_FN_STRIDE * self.fn_count;
        crate::abi32::note_slot(self.fn_count as usize, name);
        if crate::env_flag!("SWRC_HLE_SLOTS") {
            eprintln!("[hle] guest-handled function {} at {addr:x}: {name}", self.fn_count);
        }
        if let Some(slot) = GUEST_SLOTS.get(self.fn_count as usize) {
            slot.store(true, std::sync::atomic::Ordering::Release);
        }
        self.fn_count += 1;
        self.guest_fns.insert(addr, (name.to_string(), Arc::new(f)));
        self.host_addr.insert(name.to_string(), addr);
        addr
    }

    /// The guest handler for `addr` (a host function, or a replaced or
    /// tried SDK function), if it has one.
    pub fn guest(&self, addr: u64) -> Option<(String, GuestHandler)> {
        if let Some((n, h)) = self.guest_fns.get(&addr) {
            return Some((n.clone(), h.clone()));
        }
        let name = self.symbols.get(&addr)?;
        self.guest_by_name.get(name).map(|h| (name.clone(), h.clone()))
    }

    /// Every symbol of the program, for `symbol`.
    pub fn set_all_symbols(&mut self, symbols: HashMap<String, u64>) {
        self.all_symbols = symbols;
    }

    /// The address of the program's symbol `name` (0 if absent).
    pub fn symbol(&self, name: &str) -> u64 {
        self.all_symbols.get(name).copied().unwrap_or(0)
    }

    /// The replaced SDK function at `addr`: its name and handler (if any).
    pub fn replaced(&self, addr: u64) -> Option<(Arc<str>, Option<Handler>)> {
        let name = self.symbols.get(&addr)?;
        Some((Arc::from(name.as_str()), self.by_name.get(name).cloned()))
    }

    /// The host function at `addr`.
    pub fn host(&self, addr: u64) -> Option<(Arc<str>, Handler)> {
        self.host_fns.get(&addr).map(|(n, h)| (n.clone(), h.clone()))
    }

    /// True the first time `what` is reported.
    pub fn first_report(&mut self, what: &str) -> bool {
        self.reported.insert(what.to_string())
    }
}

struct LockProf(String, std::time::Instant);

impl Drop for LockProf {
    fn drop(&mut self) {
        use std::collections::HashMap;
        /// (calls, name -> (nanoseconds, count)).
        type Times = (u64, HashMap<String, (u64, u64)>);
        static T: std::sync::Mutex<Option<Times>> = std::sync::Mutex::new(None);
        let ns = self.1.elapsed().as_nanos() as u64;
        let mut g = T.lock().unwrap();
        let (n, m) = g.get_or_insert_with(|| (0, HashMap::new()));
        let e = m.entry(std::mem::take(&mut self.0)).or_default();
        e.0 += ns;
        e.1 += 1;
        *n += 1;
        if *n % 500_000 == 0 {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by_key(|(_, (ns, _))| std::cmp::Reverse(*ns));
            let total: u64 = m.values().map(|(ns, _)| ns).sum();
            let top: Vec<String> = v.iter().take(15).map(|(k, (ns, c))| format!("{k} {:.0}ms/{c}", *ns as f64 / 1e6)).collect();
            eprintln!("[lockprof] {:.0} ms held in {n} calls: {}", total as f64 / 1e6, top.join(", "));
        }
    }
}

/// Runs a replaced SDK function or host function for `addr` with the kernel
/// locked. Returns false when `addr` is neither.
pub fn dispatch(k: &mut Kernel, cpu: &mut Cpu, addr: u64) -> bool {
    let (name, handler): (Arc<str>, _) = if let Some((name, h)) = k.hle.host(addr) {
        (name, Some(h))
    } else if let Some((name, h)) = k.hle.replaced(addr) {
        (name, h)
    } else {
        return false;
    };
    // SWRC_HLECOUNT: calls per host function, the top ones every 3000 calls x 100.
    if crate::env_flag!("SWRC_HLECOUNT") {
        use std::collections::HashMap;
        static COUNTS: std::sync::Mutex<Option<(u64, HashMap<String, u64>)>> = std::sync::Mutex::new(None);
        let mut g = COUNTS.lock().unwrap();
        let (n, m) = g.get_or_insert_with(|| (0, HashMap::new()));
        *m.entry(name.to_string()).or_default() += 1;
        *n += 1;
        if *n % 300_000 == 0 {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
            let top: Vec<String> = v.iter().take(25).map(|(k, c)| format!("{k} {c}")).collect();
            eprintln!("[hlecount] after {n} calls: {}", top.join(", "));
        }
    }
    // SWRC_LOCKPROF: time spent in each host function (the kernel lock is held).
    let started = crate::env_flag!("SWRC_LOCKPROF").then(std::time::Instant::now);
    let _prof = started.map(|t| LockProf(name.to_string(), t));
    let slow = crate::env_flag!("SWRC_SLOW_READS").then(|| (std::time::Instant::now(), name.to_string()));
    let _slow = SlowCall(slow);
    // A 32-bit program's arguments go where the handler reads them.
    let saved = crate::abi32::is_32bit().then(|| crate::abi32::enter(cpu, &mut k.mem, crate::abi32::layout(&name)));
    match handler {
        Some(h) => h(&mut Call { k, cpu, name: &name }),
        None => {
            let mut call = Call { k, cpu, name: &name };
            call.fatal(format!("{name} is replaced by the runtime but has no implementation yet"));
        }
    }
    if let Some(saved) = saved {
        crate::abi32::leave(cpu, saved, false);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_functions_get_stable_addresses() {
        let mut h = Hle::default();
        let a = h.host_fn("one", || Arc::new(|c: &mut Call| c.ret(1)));
        let b = h.host_fn("two", || Arc::new(|c: &mut Call| c.ret(2)));
        assert_eq!(h.host_fn("one", || unreachable!()), a);
        assert_ne!(a, b);
        assert!(a >= HOST_FN_BASE);
        assert_eq!(h.host(b).map(|x| x.0.to_string()), Some("two".to_string()));
        assert!(h.host(a + 1).is_none());
    }

    #[test]
    fn parses_the_symbol_list() {
        let m = Hle::parse_symbols(br#"{"0xbbd3460": "nvnBootstrapLoader"}"#).unwrap();
        assert_eq!(m.get(&0xbbd3460).map(String::as_str), Some("nvnBootstrapLoader"));
    }
}

/// SWRC_SLOW_READS: a host function that held the kernel lock 50 ms or more.
struct SlowCall(Option<(std::time::Instant, String)>);
impl Drop for SlowCall {
    fn drop(&mut self) {
        if let Some((t, name)) = &self.0
            && t.elapsed().as_millis() >= 50
        {
            eprintln!("[hle] {name} held the kernel lock {} ms", t.elapsed().as_millis());
        }
    }
}
