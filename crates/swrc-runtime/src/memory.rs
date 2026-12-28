//! Guest address space: one host reservation, committed on demand, plus a
//! region table that mirrors Horizon's memory states for `svcQueryMemory`.

use crate::result::{self, KResult};
use std::collections::BTreeMap;

/// Size of the guest address space reported to software (39-bit).
pub const ADDRESS_SPACE_END: u64 = 1 << 39;
/// Host reservation; every guest mapping must fall below this. 128 GB of
/// address space (nothing is committed until mapped): room for a 64 GB
/// VAMM alias region at 32 GB, as on a console (quirks::vamm_alias_size).
pub const RESERVED: u64 = 0x20_0000_0000;
pub const PAGE: u64 = 0x1000;

/// Horizon MemoryType values (switchbrew "SVC#MemoryType").
pub mod state {
    pub const UNMAPPED: u32 = 0x00;
    pub const NORMAL: u32 = 0x02;
    pub const CODE_STATIC: u32 = 0x03;
    pub const CODE_MUTABLE: u32 = 0x04;
    pub const HEAP: u32 = 0x05;
    pub const SHARED: u32 = 0x06;
    pub const STACK: u32 = 0x0B;
    pub const THREAD_LOCAL: u32 = 0x0C;
    pub const TRANSFER: u32 = 0x0D;
    pub const INACCESSIBLE: u32 = 0x10;
}

pub mod perm {
    pub const NONE: u32 = 0;
    pub const R: u32 = 1;
    pub const RW: u32 = 3;
    pub const RX: u32 = 5;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub size: u64,
    pub state: u32,
    pub perm: u32,
    pub attr: u32,
}

/// `MemoryInfo` as written by svcQueryMemory (0x28 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemInfo {
    pub addr: u64,
    pub size: u64,
    pub state: u32,
    pub attr: u32,
    pub perm: u32,
}

impl MemInfo {
    pub fn to_bytes(self) -> [u8; 0x28] {
        let mut b = [0u8; 0x28];
        b[0..8].copy_from_slice(&self.addr.to_le_bytes());
        b[8..16].copy_from_slice(&self.size.to_le_bytes());
        b[16..20].copy_from_slice(&self.state.to_le_bytes());
        b[20..24].copy_from_slice(&self.attr.to_le_bytes());
        b[24..28].copy_from_slice(&self.perm.to_le_bytes());
        b
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::Memory::{
        GetWriteWatch, MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VIRTUAL_ALLOCATION_TYPE, VirtualAlloc, VirtualFree,
    };
    // winnt.h
    const MEM_WRITE_WATCH: VIRTUAL_ALLOCATION_TYPE = 0x0020_0000;
    const WRITE_WATCH_FLAG_RESET: u32 = 1;
    /// Reserved with write watching, so the GPU side can tell which pages
    /// the guest wrote (CPU-written textures).
    pub unsafe fn reserve(size: usize) -> *mut u8 {
        let p = unsafe { VirtualAlloc(std::ptr::null(), size, MEM_RESERVE | MEM_WRITE_WATCH, PAGE_NOACCESS) as *mut u8 };
        if !p.is_null() {
            return p;
        }
        unsafe { VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_NOACCESS) as *mut u8 }
    }
    /// Host addresses of pages in [p, p + len) written since the last call
    /// (which resets them); None when write watching is unavailable.
    pub unsafe fn written_pages(p: *mut u8, len: usize) -> Option<Vec<usize>> {
        // SWRC_NO_WRITE_WATCH=1: as on Linux without tracking (to reproduce
        // Steam Deck issues).
        static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *OFF.get_or_init(|| std::env::var_os("SWRC_NO_WRITE_WATCH").is_some()) {
            return None;
        }
        thread_local! {
            static BUF: std::cell::RefCell<Vec<*mut core::ffi::c_void>> = std::cell::RefCell::new(vec![std::ptr::null_mut(); 4096]);
        }
        BUF.with(|b| unsafe { written_pages_into(p, len, &mut b.borrow_mut()) })
    }

    unsafe fn written_pages_into(p: *mut u8, len: usize, buf: &mut [*mut core::ffi::c_void]) -> Option<Vec<usize>> {
        let mut out = Vec::new();
        loop {
            let mut count = buf.len();
            let mut gran = 0u32;
            let r = unsafe { GetWriteWatch(WRITE_WATCH_FLAG_RESET, p as _, len, buf.as_mut_ptr(), &mut count, &mut gran) };
            if r != 0 {
                return None;
            }
            out.extend(buf[..count].iter().map(|a| *a as usize));
            if count < buf.len() {
                return Some(out);
            }
        }
    }
    pub unsafe fn commit(p: *mut u8, len: usize) -> bool {
        unsafe { !VirtualAlloc(p as _, len, MEM_COMMIT, PAGE_READWRITE).is_null() }
    }
    pub unsafe fn decommit(p: *mut u8, len: usize) {
        unsafe { VirtualFree(p as _, len, MEM_DECOMMIT) };
    }
    pub unsafe fn release(p: *mut u8, _size: usize) {
        unsafe { VirtualFree(p as _, 0, MEM_RELEASE) };
    }
}

#[cfg(unix)]
mod os {
    /// Host addresses of pages in [p, p + len) written since the last call
    /// for them (which resets them); None without write tracking. Linux:
    /// see `wp` (the same mechanism Wine uses for GetWriteWatch).
    pub unsafe fn written_pages(p: *mut u8, len: usize) -> Option<Vec<usize>> {
        #[cfg(target_os = "linux")]
        {
            super::wp::scan(p as usize, len)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (p, len);
            None
        }
    }
    pub unsafe fn reserve(size: usize) -> *mut u8 {
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if p == libc::MAP_FAILED {
            return std::ptr::null_mut();
        }
        #[cfg(target_os = "linux")]
        super::wp::register(p as usize, size);
        p as *mut u8
    }
    pub unsafe fn commit(p: *mut u8, len: usize) -> bool {
        unsafe { libc::mprotect(p as _, len, libc::PROT_READ | libc::PROT_WRITE) == 0 }
    }
    pub unsafe fn decommit(p: *mut u8, len: usize) {
        unsafe {
            libc::madvise(p as _, len, libc::MADV_DONTNEED);
            libc::mprotect(p as _, len, libc::PROT_NONE);
        }
    }
    pub unsafe fn release(p: *mut u8, size: usize) {
        #[cfg(target_os = "linux")]
        super::wp::forget(p as usize);
        unsafe { libc::munmap(p as _, size) };
    }
}

/// Whether the host reports which guest pages were written (Windows write
/// watching; Linux only with SWRC_WRITE_TRACKING=1). Without it, GPU copies
/// of guest memory can't be kept up to date.
pub fn tracks_writes() -> bool {
    #[cfg(windows)]
    {
        // (Looked up once: asked per vertex and index buffer of each draw.)
        !crate::env_flag!("SWRC_NO_WRITE_WATCH")
    }
    #[cfg(target_os = "linux")]
    {
        wp::active()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Linux write tracking (opt-in, SWRC_WRITE_TRACKING=1; see `register`):
/// guest memory is registered with userfaultfd in
/// asynchronous write-protect mode, so a write to a protected page just
/// unprotects it (no signal, no fault for the program to handle, and
/// system calls writing there work); PAGEMAP_SCAN then lists the pages
/// written in a range and protects them again. Linux 6.7 and later (the
/// Steam Deck's included); elsewhere textures are compared by contents.
#[cfg(target_os = "linux")]
mod wp {
    use std::sync::OnceLock;

    const SYS_USERFAULTFD: libc::c_long = 323;
    const UFFD_API: u64 = 0xAA;
    const UFFD_FEATURE_WP_ASYNC: u64 = 1 << 15;
    const UFFDIO_API: libc::c_ulong = 0xC018_AA3F;
    const UFFDIO_REGISTER: libc::c_ulong = 0xC020_AA00;
    const UFFDIO_REGISTER_MODE_WP: u64 = 1 << 1;
    const PAGEMAP_SCAN: libc::c_ulong = 0xC060_6610;
    const PM_SCAN_WP_MATCHING: u64 = 1 << 0;
    const PM_SCAN_CHECK_WPASYNC: u64 = 1 << 1;
    const PAGE_IS_WRITTEN: u64 = 1 << 1;

    #[repr(C)]
    struct UffdioApi {
        api: u64,
        features: u64,
        ioctls: u64,
    }
    #[repr(C)]
    struct UffdioRegister {
        start: u64,
        len: u64,
        mode: u64,
        ioctls: u64,
    }
    #[repr(C)]
    struct PmScanArg {
        size: u64,
        flags: u64,
        start: u64,
        end: u64,
        walk_end: u64,
        vec: u64,
        vec_len: u64,
        max_pages: u64,
        category_inverted: u64,
        category_mask: u64,
        category_anyof_mask: u64,
        return_mask: u64,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct PageRegion {
        start: u64,
        end: u64,
        categories: u64,
    }

    /// (userfaultfd, /proc/self/pagemap), opened once.
    static STATE: OnceLock<Option<(i32, i32)>> = OnceLock::new();
    /// The ranges registered (each guest memory's reservation).
    static RANGES: std::sync::Mutex<Vec<(usize, usize)>> = std::sync::Mutex::new(Vec::new());

    /// Tracks writes in [p, p + len) from now on (false: not available).
    pub fn register(p: usize, len: usize) -> bool {
        let Some((uffd, _)) = *STATE.get_or_init(|| unsafe {
            // Full tracking is opt-in: on a Steam Deck (Linux 7.2) scans
            // of every watched pool cost 25 ms a frame and reported pages
            // whose contents hadn't changed. Registered for texture checks
            // alone otherwise (`written`): only the pages of the textures
            // checked are ever protected, so only they cost a fault.
            if !full() && !texture_watch() {
                return None;
            }
            // User-mode only: all this needs, and allowed without
            // privileges (vm.unprivileged_userfaultfd = 0).
            const UFFD_USER_MODE_ONLY: libc::c_int = 1;
            let uffd = libc::syscall(SYS_USERFAULTFD, libc::O_CLOEXEC | libc::O_NONBLOCK | UFFD_USER_MODE_ONLY) as i32;
            if uffd < 0 {
                return None;
            }
            let mut api = UffdioApi {
                api: UFFD_API,
                features: UFFD_FEATURE_WP_ASYNC,
                ioctls: 0,
            };
            let pagemap = libc::open(c"/proc/self/pagemap".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC);
            if libc::ioctl(uffd, UFFDIO_API, &mut api) != 0 || pagemap < 0 {
                libc::close(uffd);
                if pagemap >= 0 {
                    libc::close(pagemap);
                }
                return None;
            }
            Some((uffd, pagemap))
        }) else {
            return false;
        };
        let mut reg = UffdioRegister {
            start: p as u64,
            len: len as u64,
            mode: UFFDIO_REGISTER_MODE_WP,
            ioctls: 0,
        };
        if unsafe { libc::ioctl(uffd, UFFDIO_REGISTER, &mut reg) } != 0 {
            return false;
        }
        RANGES.lock().unwrap().push((p, p + len));
        true
    }

    /// SWRC_WRITE_TRACKING=1: every watched pool tracked (`scan`).
    fn full() -> bool {
        static V: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("SWRC_WRITE_TRACKING").is_some());
        *V
    }

    /// Written-page checks before texture comparisons (`written`), on
    /// unless SWRC_NO_TEXTURE_WATCH=1.
    fn texture_watch() -> bool {
        static V: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("SWRC_NO_TEXTURE_WATCH").is_none());
        *V
    }

    /// Whether full write tracking is on.
    pub fn active() -> bool {
        full() && STATE.get().is_some_and(|s| s.is_some())
    }

    /// Pages written in [p, p + len) since they were last scanned (which
    /// protects them again), for the texture checks; None when not
    /// available.
    pub fn written(p: usize, len: usize) -> Option<Vec<usize>> {
        if !texture_watch() || full() {
            return None;
        }
        scan_inner(p, len)
    }

    /// Stops treating the reservation at `p` as tracked (it's being freed).
    pub fn forget(p: usize) {
        RANGES.lock().unwrap().retain(|&(s, _)| s != p);
    }

    /// Pages written in [p, p + len) since the last scan of them, which
    /// protects them again.
    pub fn scan(p: usize, len: usize) -> Option<Vec<usize>> {
        if !full() {
            return None;
        }
        scan_inner(p, len)
    }

    fn scan_inner(p: usize, len: usize) -> Option<Vec<usize>> {
        let (_, pagemap) = (*STATE.get()?)?;
        // Only registered memory is tracked.
        if !RANGES.lock().unwrap().iter().any(|&(s, e)| s <= p && p + len <= e) {
            return None;
        }
        let mut out = Vec::new();
        let mut regions = vec![PageRegion::default(); (len / super::PAGE as usize).clamp(1, 512)];
        let (mut start, end) = (p as u64, (p + len) as u64);
        while start < end {
            let mut arg = PmScanArg {
                size: std::mem::size_of::<PmScanArg>() as u64,
                flags: PM_SCAN_WP_MATCHING | PM_SCAN_CHECK_WPASYNC,
                start,
                end,
                walk_end: 0,
                vec: regions.as_mut_ptr() as u64,
                vec_len: regions.len() as u64,
                max_pages: 0,
                category_inverted: 0,
                category_mask: PAGE_IS_WRITTEN,
                category_anyof_mask: 0,
                return_mask: PAGE_IS_WRITTEN,
            };
            let n = unsafe { libc::ioctl(pagemap, PAGEMAP_SCAN, &mut arg) };
            if n < 0 {
                return None;
            }
            for r in &regions[..n as usize] {
                out.extend((r.start..r.end).step_by(super::PAGE as usize).map(|a| a as usize));
            }
            if arg.walk_end <= start || arg.walk_end >= end {
                break;
            }
            start = arg.walk_end;
        }
        Some(out)
    }
}

/// Guest memory decommitted (zeroed) so far: `texture_pages_written` can't
/// see those pages change.
static DECOMMITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The last of them, oldest first. A title that streams (Breath of the Wild
/// walking) unmaps a few ranges every frame: what lies elsewhere is as it was.
static DECOMMITTED: std::sync::Mutex<std::collections::VecDeque<(u64, u64)>> = std::sync::Mutex::new(std::collections::VecDeque::new());
const DECOMMITTED_KEPT: usize = 4096;

/// [addr, end) was zeroed. Called once it is: a check that read the count
/// before sees it change later.
fn note_decommit(addr: u64, end: u64) {
    let mut l = DECOMMITTED.lock().unwrap();
    if l.len() == DECOMMITTED_KEPT {
        l.pop_front();
    }
    l.push_back((addr, end));
    DECOMMITS.fetch_add(1, std::sync::atomic::Ordering::Release);
}

/// The ranges decommitted since the count was `seen`, which becomes the
/// count now; None when that is too long ago to say.
pub fn decommitted_since(seen: &mut u64) -> Option<Vec<(u64, u64)>> {
    if DECOMMITS.load(std::sync::atomic::Ordering::Acquire) == *seen {
        return Some(Vec::new());
    }
    let l = DECOMMITTED.lock().unwrap();
    let now = DECOMMITS.load(std::sync::atomic::Ordering::Acquire);
    let n = (now - std::mem::replace(seen, now)) as usize;
    (n <= l.len()).then(|| l.range(l.len() - n..).copied().collect())
}

/// Guest ranges whose host pages the GPU imported (Vulkan external host
/// memory). An import holds the physical pages it was made over: pages
/// decommitted under it and committed again are new pages the GPU never
/// sees, so the title's writes miss the GPU and the GPU's writes (compute
/// skinning) miss the title. Smash unmaps and maps heap memory inside
/// imported chunks during a match, and its stages drew from that stale
/// memory: random slabs, black scenes, shadow maps of junk triangles.
/// Unmapping inside these ranges zeroes the pages instead (what a commit
/// after the decommit would have given) and keeps them.
static PINNED: std::sync::Mutex<Vec<(u64, u64)>> = std::sync::Mutex::new(Vec::new());

pub fn pin(addr: u64, size: u64) {
    PINNED.lock().unwrap().push((addr, addr + size));
}

/// Guest memory moved into memory of the GPU's (Linux): the pages of a range
/// are replaced, in place, by a mapping of a file descriptor (a dma-buf), so
/// the title and the GPU share them without the driver having to hold on to
/// the program's own pages (which it checks again at every submission).
#[cfg(target_os = "linux")]
pub mod moved {
    use super::{GuestMemory, PAGE, PINNED};
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};

    /// The host range being moved now (end 0: none), and when a move last
    /// ended (monotonic milliseconds).
    static START: AtomicUsize = AtomicUsize::new(0);
    static END: AtomicUsize = AtomicUsize::new(0);
    static ENDED: AtomicU64 = AtomicU64::new(0);
    static LAST: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
    /// Held while a range moves and while mappings change.
    pub(super) static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn now_ms() -> u64 {
        let mut t: libc::timespec = unsafe { std::mem::zeroed() };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
        t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
    }

    /// For the fault handler: whether the fault at host address `a` was a
    /// write into a range being moved (read-only meanwhile). Returns once
    /// the move is over; the write then runs again. (Only calls that a
    /// signal handler may make.)
    pub fn waited(a: usize) -> bool {
        let mut waited = false;
        while (START.load(SeqCst)..END.load(SeqCst)).contains(&a) {
            waited = true;
            let t = libc::timespec { tv_sec: 0, tv_nsec: 50_000 };
            unsafe { libc::nanosleep(&t, std::ptr::null_mut()) };
        }
        // Or the move ended between the fault and this look.
        waited || ((LAST[0].load(SeqCst)..LAST[1].load(SeqCst)).contains(&a) && now_ms() < ENDED.load(SeqCst) + 200)
    }

    /// Replaces the pages of [addr, addr + size), contents kept, by a
    /// shared mapping of `fd`. Reads go on meanwhile; writes wait. The
    /// range then stays mapped whatever the title unmaps (as if pinned).
    pub fn replace(mem: &GuestMemory, addr: u64, size: u64, fd: std::os::fd::BorrowedFd) -> Result<(), String> {
        use std::os::fd::AsRawFd;
        let _lock = LOCK.lock().unwrap();
        if !addr.is_multiple_of(PAGE) || !size.is_multiple_of(PAGE) || !super::mapped_now(addr, size) {
            return Err("not whole mapped pages".into());
        }
        let (p, len) = (unsafe { mem.host_base().add(addr as usize) }, size as usize);
        let map = |at: *mut u8, fixed: i32| {
            let r = unsafe { libc::mmap(at as _, len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED | fixed, fd.as_raw_fd(), 0) };
            if r == libc::MAP_FAILED { Err(format!("mmap: {}", std::io::Error::last_os_error())) } else { Ok(r as *mut u8) }
        };
        let to = map(std::ptr::null_mut(), 0)?;
        END.store(0, SeqCst);
        START.store(p as usize, SeqCst);
        END.store(p as usize + len, SeqCst);
        let mut r = Err("mprotect failed".to_string());
        if unsafe { libc::mprotect(p as _, len, libc::PROT_READ) } == 0 {
            unsafe { std::ptr::copy_nonoverlapping(p, to, len) };
            r = map(p, libc::MAP_FIXED).map(|_| ());
        }
        match &r {
            Ok(()) => {
                let mut pins = PINNED.lock().unwrap();
                if !pins.iter().any(|&(a, b)| a <= addr && addr + size <= b) {
                    pins.push((addr, addr + size));
                }
            }
            Err(_) => unsafe {
                libc::mprotect(p as _, len, libc::PROT_READ | libc::PROT_WRITE);
            },
        }
        LAST[0].store(p as usize, SeqCst);
        LAST[1].store(p as usize + len, SeqCst);
        ENDED.store(now_ms(), SeqCst);
        END.store(0, SeqCst);
        unsafe { libc::munmap(to as _, len) };
        r
    }
}

pub fn unpin(addr: u64, size: u64) {
    let mut p = PINNED.lock().unwrap();
    if let Some(i) = p.iter().position(|r| *r == (addr, addr + size)) {
        p.swap_remove(i);
    }
}

/// The pinned (GPU-imported) ranges holding `addr`, for crash reports:
/// None when the list is busy.
pub fn pinned_at(addr: u64) -> Option<Vec<(u64, u64)>> {
    let g = PINNED.try_lock().ok()?;
    Some(g.iter().filter(|(a, b)| *a <= addr && addr < *b).copied().collect())
}

/// [start, end) split into (piece, pinned) runs, in order.
fn pinned_pieces(start: u64, end: u64) -> Vec<(u64, u64, bool)> {
    let mut cover: Vec<(u64, u64)> = PINNED
        .lock()
        .unwrap()
        .iter()
        .filter(|(a, b)| *a < end && *b > start)
        .map(|(a, b)| ((*a).max(start), (*b).min(end)))
        .collect();
    cover.sort();
    let mut out = Vec::new();
    let mut at = start;
    for (a, b) in cover {
        if b <= at {
            continue;
        }
        if a > at {
            out.push((at, a, false));
        }
        out.push((at.max(a), b, true));
        at = b;
    }
    if at < end {
        out.push((at, end, false));
    }
    out
}

/// Counts writes made through `write` and `copy` (the kernel, services and
/// the GPU worker; not the title's own code): a copy of guest memory taken
/// at one count is still current at the same count.
pub static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The `WRITES` count of the last write to each page, by page number
/// modulo the table size (pages sharing a slot share a count: a copy may be
/// taken again needlessly, never kept wrongly).
const WRITE_SLOTS: usize = 1 << 16;
static PAGE_WRITES: [std::sync::atomic::AtomicU64; WRITE_SLOTS] = [const { std::sync::atomic::AtomicU64::new(0) }; WRITE_SLOTS];

/// Counts a write of [addr, addr + len) (after the bytes are written).
fn count_write(addr: u64, len: u64) {
    use std::sync::atomic::Ordering::{AcqRel, Release};
    let n = WRITES.fetch_add(1, AcqRel) + 1;
    if len == 0 {
        return;
    }
    let (first, last) = (addr / PAGE, (addr + len - 1) / PAGE);
    if last - first >= WRITE_SLOTS as u64 {
        PAGE_WRITES.iter().for_each(|s| _ = s.fetch_max(n, Release));
        return;
    }
    for p in first..=last {
        PAGE_WRITES[p as usize % WRITE_SLOTS].fetch_max(n, Release);
    }
}

/// Asks the CPU to fetch the start of `[p, p + len)` (a few cache lines;
/// its own prefetching follows on from there). Any address will do.
pub fn prefetch(p: *const u8, len: usize) {
    #[cfg(target_arch = "x86_64")]
    for at in (0..len.min(512)).step_by(64) {
        unsafe { std::arch::x86_64::_mm_prefetch(p.wrapping_add(at) as *const i8, std::arch::x86_64::_MM_HINT_T0) };
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = (p, len);
}

/// The current write count, for `unwritten_since` (read before copying).
pub fn write_count() -> u64 {
    WRITES.load(std::sync::atomic::Ordering::Acquire)
}

/// Whether no write through `write` or `copy` touched [addr, addr + len)
/// after write count `n` was read.
pub fn unwritten_since(addr: u64, len: u64, n: u64) -> bool {
    if len == 0 {
        return true;
    }
    let (first, last) = (addr / PAGE, (addr + len - 1) / PAGE);
    if last - first >= WRITE_SLOTS as u64 {
        return write_count() == n;
    }
    (first..=last).all(|p| PAGE_WRITES[p as usize % WRITE_SLOTS].load(std::sync::atomic::Ordering::Acquire) <= n)
}

/// Bumped whenever any GuestMemory's mappings change (or a view is made):
/// `fully_mapped`'s per-thread cache is good while it is unchanged.
static MAP_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    /// The last regions that held a whole checked range: (MAP_GEN, the
    /// region map's address, start, end). Several: a draw reads a texture
    /// pool, uniform buffers and meshes, often in different regions, and
    /// with one entry most checks missed and walked the B-tree.
    static LAST_MAPPED: [std::cell::Cell<(u64, usize, u64, u64)>; 4] = const { [const { std::cell::Cell::new((0, 0, 0, 0)) }; 4] };
    /// The entry of `LAST_MAPPED` replaced next.
    static LAST_MAPPED_NEXT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The owning memory's mappings, published on every change, for code that
/// reads guest memory without the kernel lock (see `mapped_now`).
static PUBLISHED: parking_lot::RwLock<Option<std::sync::Arc<BTreeMap<u64, Region>>>> = parking_lot::RwLock::new(None);

fn fully_mapped_in(regions: &BTreeMap<u64, Region>, addr: u64, end: u64) -> bool {
    let mut cur = addr;
    // From the region holding `addr` (walking from the first region made
    // every check linear in the number of mappings).
    let from = regions.range(..=addr).next_back().map_or(0, |(&s, _)| s);
    for (&s, r) in regions.range(from..end) {
        if s + r.size <= cur {
            continue;
        }
        if s > cur {
            return false;
        }
        cur = s + r.size;
        if cur >= end {
            return true;
        }
    }
    cur >= end
}

/// SWRC_WRITESLOG: which threads write guest memory through the kernel's
/// API (each write drops the GPU worker's reusable copies), printed with
/// the [perf] lines.
pub static WRITERS: parking_lot::Mutex<Option<std::collections::HashMap<String, (u64, u64)>>> = parking_lot::Mutex::new(None);

fn note_write(_addr: u64, len: u64) {
    if crate::env_flag!("SWRC_WRITESLOG") {
        let name = std::thread::current().name().unwrap_or("?").split('-').next().unwrap_or("?").to_string();
        let mut w = WRITERS.lock();
        let e = w.get_or_insert_with(Default::default).entry(name).or_default();
        e.0 += 1;
        e.1 += len;
    }
}

/// Host address of guest address 0 of the owning memory (0 before it exists).
pub static HOST_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether [addr, addr + len) is mapped, per the last published mappings.
pub fn mapped_now(addr: u64, len: u64) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    if len == 0 {
        return true;
    }
    // As `GuestMemory::fully_mapped`: most checks fall in a region one of
    // the last did. (A title's main thread asks for every pointer of every
    // command it records, 35,000 commands a frame in Animal Crossing: the
    // lock and the B-tree walk were 3% of that thread.)
    let cur_gen = PUBLISHED_GEN.load(std::sync::atomic::Ordering::Acquire);
    if LAST_PUBLISHED.with(|l| {
        l.iter().any(|c| {
            let (g, s, e) = c.get();
            g == cur_gen && addr >= s && end <= e
        })
    }) {
        return true;
    }
    let p = PUBLISHED.read();
    let Some(regions) = p.as_ref() else { return false };
    let ok = fully_mapped_in(regions, addr, end);
    if ok
        && let Some((&s, r)) = regions.range(..=addr).next_back()
        && end <= s + r.size
    {
        let n = LAST_PUBLISHED_NEXT.get();
        LAST_PUBLISHED.with(|l| l[n].set((cur_gen, s, s + r.size)));
        LAST_PUBLISHED_NEXT.set((n + 1) % 4);
    }
    ok
}

/// Counts the changes of `PUBLISHED` (0: none yet). Raised after the new
/// mappings are in place, under their lock: a range remembered from the old
/// ones carries the old count and is asked for again.
static PUBLISHED_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    /// `mapped_now`'s last regions: (PUBLISHED_GEN, start, end).
    static LAST_PUBLISHED: [std::cell::Cell<(u64, u64, u64)>; 4] = const { [const { std::cell::Cell::new((0, 0, 0)) }; 4] };
    static LAST_PUBLISHED_NEXT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The writable guest addresses (8-byte aligned) holding the 64-bit `value`,
/// per the last published mappings (the live script's FIND; debugging).
pub fn find_u64(value: u64) -> Vec<u64> {
    let base = HOST_BASE.load(std::sync::atomic::Ordering::Relaxed);
    let Some(regions) = PUBLISHED.read().clone() else { return Vec::new() };
    let mut out = Vec::new();
    if base == 0 {
        return out;
    }
    for (&start, r) in regions.iter().filter(|(_, r)| r.perm & 2 != 0) {
        // SAFETY: a mapped, readable guest range.
        let words = unsafe { std::slice::from_raw_parts((base + start as usize) as *const u64, (r.size / 8) as usize) };
        out.extend(words.iter().enumerate().filter(|(_, w)| **w == value).map(|(i, _)| start + 8 * i as u64));
        if out.len() > 4096 {
            break;
        }
    }
    out
}

pub struct GuestMemory {
    base: *mut u8,
    /// Shared with views (copied only when the owner changes a mapping
    /// while a view holds it; a copy per GPU submission was a few percent
    /// of the GPU worker and the submitting thread).
    regions: std::sync::Arc<BTreeMap<u64, Region>>,
    /// Owns the reservation (false for views).
    owner: bool,
}

// The reservation is owned exclusively by this value; access is serialised by
// the kernel lock or happens through guest code on the owning threads.
unsafe impl Send for GuestMemory {}

impl Drop for GuestMemory {
    fn drop(&mut self) {
        if self.owner {
            unsafe { os::release(self.base, RESERVED as usize) };
        }
    }
}

impl GuestMemory {
    pub fn new() -> std::io::Result<Self> {
        let base = unsafe { os::reserve(RESERVED as usize) };
        if base.is_null() {
            return Err(std::io::Error::other("could not reserve guest address space"));
        }
        HOST_BASE.store(base as usize, std::sync::atomic::Ordering::Relaxed);
        MAP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(Self {
            base,
            regions: Default::default(),
            owner: true,
        })
    }

    /// A view of the same memory with a snapshot of the current mappings,
    /// for work done outside the kernel lock (the GPU queue). Reads and
    /// writes go to the same memory; mapping changes made later are not seen.
    pub fn view(&self) -> GuestMemory {
        GuestMemory {
            base: self.base,
            regions: self.regions.clone(),
            owner: false,
        }
    }

    /// Host address of guest address 0 (the `m` pointer of generated code).
    pub fn host_base(&self) -> *mut u8 {
        self.base
    }

    /// Guest addresses of the pages in [addr, addr + size) written since the
    /// last call for them (the call resets them). None when the host cannot
    /// tell (callers then compare contents instead).
    pub fn written_pages(&self, addr: u64, size: u64) -> Option<Vec<u64>> {
        if size == 0 || addr.checked_add(size).is_none_or(|e| e > RESERVED) {
            return Some(Vec::new());
        }
        let pages = unsafe { os::written_pages(self.base.add(addr as usize), size as usize)? };
        Some(pages.into_iter().map(|h| (h - self.base as usize) as u64).collect())
    }

    /// For texture checks without full tracking (Linux): guest addresses of
    /// the pages in [addr, addr + size) written since this range was last
    /// asked about (only pages asked about are watched). None: not known
    /// (compare contents). Pages zeroed meanwhile (`decommits`) read as
    /// unwritten.
    pub fn texture_pages_written(&self, addr: u64, size: u64) -> Option<Vec<u64>> {
        if size == 0 || addr.checked_add(size).is_none_or(|e| e > RESERVED) {
            return None;
        }
        #[cfg(target_os = "linux")]
        {
            // Whole pages (the scan takes page-aligned ranges).
            let (start, end) = (addr & !(PAGE - 1), (addr + size).next_multiple_of(PAGE));
            let p = unsafe { self.base.add(start as usize) } as usize;
            let pages = wp::written(p, (end - start) as usize)?;
            Some(pages.into_iter().map(|h| (h - self.base as usize) as u64).collect())
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn overlaps(&self, addr: u64, end: u64) -> bool {
        self.regions.range(..end).next_back().is_some_and(|(s, r)| s + r.size > addr)
    }

    fn check_range(addr: u64, size: u64) -> KResult<u64> {
        if !addr.is_multiple_of(PAGE) {
            return Err(result::INVALID_ADDRESS);
        }
        if size == 0 || !size.is_multiple_of(PAGE) {
            return Err(result::INVALID_SIZE);
        }
        let end = addr.checked_add(size).ok_or(result::INVALID_MEMORY_REGION)?;
        if end > RESERVED {
            return Err(result::INVALID_MEMORY_REGION);
        }
        Ok(end)
    }

    /// Maps fresh zeroed memory. The whole range must be unmapped.
    pub fn map(&mut self, addr: u64, size: u64, state: u32, perm: u32) -> KResult<()> {
        let end = Self::check_range(addr, size)?;
        if self.overlaps(addr, end) {
            return Err(result::INVALID_CURRENT_MEMORY);
        }
        #[cfg(target_os = "linux")]
        let _lock = moved::LOCK.lock().unwrap();
        if !unsafe { os::commit(self.base.add(addr as usize), size as usize) } {
            return Err(result::OUT_OF_MEMORY);
        }
        std::sync::Arc::make_mut(&mut self.regions).insert(addr, Region { size, state, perm, attr: 0 });
        MAP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.publish();
        Ok(())
    }

    fn publish(&self) {
        if self.owner {
            let mut p = PUBLISHED.write();
            *p = Some(self.regions.clone());
            PUBLISHED_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }

    /// Splits the region containing `at` so that a region boundary lies there.
    fn split_at(&mut self, at: u64) {
        let Some((&s, &r)) = self.regions.range(..at).next_back() else {
            return;
        };
        if s + r.size > at {
            let m = std::sync::Arc::make_mut(&mut self.regions);
            m.insert(s, Region { size: at - s, ..r });
            m.insert(at, Region { size: s + r.size - at, ..r });
        }
    }

    fn fully_mapped(&self, addr: u64, end: u64) -> bool {
        // Most checks fall in the region the last one did (the GPU worker
        // checks every buffer and texture it reads, tens of thousands a
        // frame; two B-tree walks each were ~10% of its time).
        let cur_gen = MAP_GEN.load(std::sync::atomic::Ordering::Relaxed);
        let me = std::sync::Arc::as_ptr(&self.regions) as usize;
        let hit = LAST_MAPPED.with(|l| {
            l.iter().any(|c| {
                let (g, m, s, e) = c.get();
                g == cur_gen && m == me && addr >= s && end <= e
            })
        });
        if hit {
            return true;
        }
        let ok = fully_mapped_in(&self.regions, addr, end);
        if ok
            && let Some((&s, r)) = self.regions.range(..=addr).next_back()
            && end <= s + r.size
        {
            let n = LAST_MAPPED_NEXT.get();
            LAST_MAPPED.with(|l| l[n].set((cur_gen, me, s, s + r.size)));
            LAST_MAPPED_NEXT.set((n + 1) % 4);
        }
        ok
    }

    pub fn unmap(&mut self, addr: u64, size: u64) -> KResult<()> {
        let end = Self::check_range(addr, size)?;
        if !self.fully_mapped(addr, end) {
            return Err(result::INVALID_CURRENT_MEMORY);
        }
        self.split_at(addr);
        self.split_at(end);
        let keys: Vec<u64> = self.regions.range(addr..end).map(|(k, _)| *k).collect();
        let m = std::sync::Arc::make_mut(&mut self.regions);
        for k in keys {
            m.remove(&k);
        }
        MAP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Published before the pages go, so lock-free readers stop first.
        self.publish();
        #[cfg(target_os = "linux")]
        let _lock = moved::LOCK.lock().unwrap();
        for (a, b, pinned) in pinned_pieces(addr, end) {
            let p = unsafe { self.base.add(a as usize) };
            if pinned {
                unsafe { std::ptr::write_bytes(p, 0, (b - a) as usize) };
            } else {
                unsafe { os::decommit(p, (b - a) as usize) };
            }
            note_decommit(a, b);
        }
        Ok(())
    }

    /// Changes the recorded permission/state of a mapped range.
    pub fn update(&mut self, addr: u64, size: u64, f: impl Fn(&mut Region)) -> KResult<()> {
        let end = Self::check_range(addr, size)?;
        if !self.fully_mapped(addr, end) {
            return Err(result::INVALID_CURRENT_MEMORY);
        }
        self.split_at(addr);
        self.split_at(end);
        for (_, r) in std::sync::Arc::make_mut(&mut self.regions).range_mut(addr..end) {
            f(r);
        }
        // Region boundaries moved (split_at): cached lookups start over.
        MAP_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    pub fn query(&self, addr: u64) -> MemInfo {
        if addr >= ADDRESS_SPACE_END {
            return MemInfo {
                addr: ADDRESS_SPACE_END,
                size: 0u64.wrapping_sub(ADDRESS_SPACE_END),
                state: state::INACCESSIBLE,
                attr: 0,
                perm: 0,
            };
        }
        let prev = self.regions.range(..=addr).next_back();
        if let Some((&s, r)) = prev
            && addr < s + r.size
        {
            // Report the whole run of adjacent regions with identical properties,
            // as the kernel's block manager would.
            let same = |o: &Region| o.state == r.state && o.perm == r.perm && o.attr == r.attr;
            let mut start = s;
            while let Some((&ps, p)) = self.regions.range(..start).next_back() {
                if ps + p.size != start || !same(p) {
                    break;
                }
                start = ps;
            }
            let mut end = s + r.size;
            while let Some(n) = self.regions.get(&end) {
                if !same(n) {
                    break;
                }
                end += n.size;
            }
            return MemInfo {
                addr: start,
                size: end - start,
                state: r.state,
                attr: r.attr,
                perm: r.perm,
            };
        }
        let start = prev.map(|(s, r)| s + r.size).unwrap_or(0);
        let next = self.regions.range(addr + 1..).next().map(|(s, _)| *s).unwrap_or(ADDRESS_SPACE_END);
        MemInfo {
            addr: start,
            size: next - start,
            state: state::UNMAPPED,
            attr: 0,
            perm: 0,
        }
    }

    /// Writable regions (start, size), for memory scans (SWRC_SCAN).
    pub fn writable_regions(&self) -> Vec<(u64, u64)> {
        self.regions.iter().filter(|(_, r)| r.perm & 2 != 0).map(|(a, r)| (*a, r.size)).collect()
    }

    /// Bytes mapped, for SWRC_MEMLOG.
    pub fn mapped_bytes(&self) -> u64 {
        self.regions.values().map(|r| r.size).sum()
    }

    pub fn is_mapped(&self, addr: u64, len: u64) -> bool {
        len == 0 || addr.checked_add(len).is_some_and(|end| self.fully_mapped(addr, end))
    }

    pub fn read(&self, addr: u64, out: &mut [u8]) -> KResult<()> {
        if !self.is_mapped(addr, out.len() as u64) {
            return Err(result::INVALID_ADDRESS);
        }
        unsafe { std::ptr::copy_nonoverlapping(self.base.add(addr as usize), out.as_mut_ptr(), out.len()) };
        Ok(())
    }

    pub fn write(&mut self, addr: u64, data: &[u8]) -> KResult<()> {
        if !self.is_mapped(addr, data.len() as u64) {
            return Err(result::INVALID_ADDRESS);
        }
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), self.base.add(addr as usize), data.len()) };
        count_write(addr, data.len() as u64);
        note_write(addr, data.len() as u64);
        Ok(())
    }

    /// Writes pieces of [addr, addr + size) and nothing between them (other
    /// threads may be writing there): `pieces` is given a function that
    /// writes bytes at an offset from `addr`.
    pub fn write_pieces(&mut self, addr: u64, size: u64, pieces: impl FnOnce(&mut dyn FnMut(u64, &[u8]))) -> KResult<()> {
        if !self.is_mapped(addr, size) {
            return Err(result::INVALID_ADDRESS);
        }
        let (mut from, mut to) = (u64::MAX, 0);
        pieces(&mut |at, data| {
            let end = at.saturating_add(data.len() as u64);
            if end <= size {
                unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), self.base.add((addr + at) as usize), data.len()) };
                (from, to) = (from.min(at), to.max(end));
            }
        });
        if from < to {
            count_write(addr + from, to - from);
            note_write(addr + from, to - from);
        }
        Ok(())
    }

    /// Copies guest memory within the address space (ranges must be mapped).
    pub fn copy(&mut self, dst: u64, src: u64, len: u64) -> KResult<()> {
        if !self.is_mapped(dst, len) || !self.is_mapped(src, len) {
            return Err(result::INVALID_ADDRESS);
        }
        unsafe { std::ptr::copy(self.base.add(src as usize), self.base.add(dst as usize), len as usize) };
        count_write(dst, len);
        note_write(dst, len);
        Ok(())
    }

    fn atomic_u32(&self, addr: u64) -> KResult<&std::sync::atomic::AtomicU32> {
        if !addr.is_multiple_of(4) || !self.is_mapped(addr, 4) {
            return Err(result::INVALID_ADDRESS);
        }
        // Aligned, mapped and owned by this reservation for its whole life.
        Ok(unsafe { std::sync::atomic::AtomicU32::from_ptr(self.base.add(addr as usize) as *mut u32) })
    }
    /// Atomic load of a guest word (kernel synchronisation objects).
    pub fn load_u32(&self, addr: u64) -> KResult<u32> {
        Ok(self.atomic_u32(addr)?.load(std::sync::atomic::Ordering::SeqCst))
    }
    pub fn store_u32(&self, addr: u64, v: u32) -> KResult<()> {
        self.atomic_u32(addr)?.store(v, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    /// Compare-and-swap on a guest word; returns the previous value.
    pub fn cas_u32(&self, addr: u64, expected: u32, new: u32) -> KResult<u32> {
        let a = self.atomic_u32(addr)?;
        Ok(
            match a.compare_exchange(expected, new, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst) {
                Ok(v) | Err(v) => v,
            },
        )
    }

    pub fn read_vec(&self, addr: u64, len: usize) -> KResult<Vec<u8>> {
        if !self.is_mapped(addr, len as u64) {
            return Err(result::INVALID_ADDRESS);
        }
        // Copied without zeroing first (textures and buffers of megabytes).
        let mut v = Vec::with_capacity(len);
        unsafe {
            std::ptr::copy_nonoverlapping(self.base.add(addr as usize), v.as_mut_ptr(), len);
            v.set_len(len);
        }
        Ok(v)
    }
    pub fn read_u32(&self, addr: u64) -> KResult<u32> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    pub fn read_u64(&self, addr: u64) -> KResult<u64> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    pub fn write_u32(&mut self, addr: u64, v: u32) -> KResult<()> {
        self.write(addr, &v.to_le_bytes())
    }
    pub fn write_u64(&mut self, addr: u64, v: u64) -> KResult<()> {
        self.write(addr, &v.to_le_bytes())
    }
    /// Reads a NUL-terminated string of at most `max` bytes.
    pub fn read_cstr(&self, addr: u64, max: usize) -> KResult<String> {
        let mut out = Vec::new();
        for i in 0..max as u64 {
            let mut b = [0u8; 1];
            self.read(addr + i, &mut b)?;
            if b[0] == 0 {
                break;
            }
            out.push(b[0]);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

#[cfg(test)]
mod tests {

    #[cfg(target_os = "linux")]
    #[test]
    fn moved_range_keeps_contents_and_is_shared() {
        use std::os::fd::{AsFd, FromRawFd, OwnedFd};
        let mut m = GuestMemory::new().unwrap();
        m.map(0x20_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        m.write(0x20_1004, b"before").unwrap();
        let fd = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"moved".as_ptr(), 0)) };
        assert_eq!(unsafe { libc::ftruncate(std::os::fd::AsRawFd::as_raw_fd(&fd), 0x2000) }, 0);
        // (mapped_now looks at the memory made last: other tests make some.)
        if moved::replace(&m, 0x20_1000, 0x2000, fd.as_fd()).is_err() {
            return;
        }
        assert_eq!(m.read_vec(0x20_1004, 6).unwrap(), b"before");
        m.write(0x20_1004, b"after!").unwrap();
        let mut b = [0u8; 6];
        std::os::unix::fs::FileExt::read_exact_at(&std::fs::File::from(fd), &mut b, 4).unwrap();
        assert_eq!(&b, b"after!");
        // Unmapped and mapped again: zeroes, still the same pages.
        m.unmap(0x20_0000, 0x4000).unwrap();
        m.map(0x20_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        assert_eq!(m.read_vec(0x20_1004, 6).unwrap(), [0; 6]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn texture_watch_reports_writes() {
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        // Unavailable (no userfaultfd here): nothing to check.
        if m.texture_pages_written(0x10_0000, 0x4000).is_none() {
            return;
        }
        assert_eq!(m.texture_pages_written(0x10_0000, 0x4000), Some(vec![]));
        m.write(0x10_2010, &[1, 2, 3]).unwrap();
        // The title's own stores: plain host writes.
        unsafe { *m.host_base().add(0x10_3008) = 7 };
        assert_eq!(m.texture_pages_written(0x10_0000, 0x4000), Some(vec![0x10_2000, 0x10_3000]));
        assert_eq!(m.texture_pages_written(0x10_0000, 0x4000), Some(vec![]));
        // A part asked about alone; the rest keeps its own writes.
        unsafe { *m.host_base().add(0x10_0000) = 1 };
        unsafe { *m.host_base().add(0x10_1000) = 1 };
        assert_eq!(m.texture_pages_written(0x10_0000, 0x1000), Some(vec![0x10_0000]));
        assert_eq!(m.texture_pages_written(0x10_1000, 0x1000), Some(vec![0x10_1000]));
        // Not page-aligned: the pages it touches.
        unsafe { *m.host_base().add(0x10_2ff0) = 1 };
        assert_eq!(m.texture_pages_written(0x10_1800, 0x1000), Some(vec![0x10_2000]));
    }

    #[test]
    #[cfg(windows)]
    fn tracks_written_pages() {
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10_0000, 0x4000, state::HEAP, perm::RW).unwrap();
        let _ = m.written_pages(0x10_0000, 0x4000);
        m.write(0x10_2010, &[1, 2, 3]).unwrap();
        assert_eq!(m.written_pages(0x10_0000, 0x4000), Some(vec![0x10_2000]));
        assert_eq!(m.written_pages(0x10_0000, 0x4000), Some(vec![]));
    }
    use super::*;

    /// What was unmapped is named, not only counted. (Other tests unmap too.)
    #[test]
    fn decommits_are_named() {
        let mut m = GuestMemory::new().unwrap();
        m.map(0x40_0000, 0x8000, state::HEAP, perm::RW).unwrap();
        let mut seen = 0;
        let _ = decommitted_since(&mut seen);
        m.unmap(0x40_2000, 0x3000).unwrap();
        assert!(decommitted_since(&mut seen).unwrap().contains(&(0x40_2000, 0x40_5000)));
    }

    #[test]
    fn mapped_check_cache_sees_unmaps_and_other_memories() {
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10000, 0x4000, state::HEAP, perm::RW).unwrap();
        assert!(m.is_mapped(0x11000, 0x100));
        assert!(m.is_mapped(0x11000, 0x100), "cached");
        let v = m.view();
        m.unmap(0x10000, 0x4000).unwrap();
        assert!(!m.is_mapped(0x11000, 0x100), "unmapped after the cached check");
        assert!(v.is_mapped(0x11000, 0x100), "the view keeps its snapshot");
        assert!(!m.is_mapped(0x11000, 0x100));
        assert!(!m.is_mapped(0x13f00, 0x200));
    }

    #[test]
    fn writes_are_counted_per_page() {
        // Pages no other test writes (the counts are global).
        let mut m = GuestMemory::new().unwrap();
        m.map(0x0543_0000, 0x3000, state::HEAP, perm::RW).unwrap();
        let n = write_count();
        assert!(unwritten_since(0x0543_0000, 0x3000, n));
        m.write(0x0543_1ff0, &[1; 0x20]).unwrap();
        assert!(unwritten_since(0x0543_0000, 0x1000, n), "the page before is untouched");
        assert!(!unwritten_since(0x0543_1000, 0x10, n), "first written page");
        assert!(!unwritten_since(0x0543_2000, 0x10, n), "the write ran into the next page");
        assert!(!unwritten_since(0x0543_0f00, 0x200, n), "a range reaching a written page");
        assert!(unwritten_since(0x0543_1000, 0x2000, write_count()), "a copy taken after the write is current");
        assert!(unwritten_since(0x0543_1000, 0, n), "empty ranges");
    }

    #[test]
    fn map_query_unmap() {
        let mut m = GuestMemory::new().unwrap();
        m.map(0x10000, 0x4000, state::HEAP, perm::RW).unwrap();
        assert_eq!(m.map(0x12000, 0x1000, state::HEAP, perm::RW), Err(result::INVALID_CURRENT_MEMORY));
        m.write_u64(0x13ff8, 0xdead_beef).unwrap();
        assert_eq!(m.read_u64(0x13ff8).unwrap(), 0xdead_beef);
        assert!(m.read_u64(0x13ffc).is_err());
        let q = m.query(0x11234);
        assert_eq!((q.addr, q.size, q.state), (0x10000, 0x4000, state::HEAP));
        let free = m.query(0x20000);
        assert_eq!((free.addr, free.size, free.state), (0x14000, ADDRESS_SPACE_END - 0x14000, 0));
        assert_eq!(m.query(0).size, 0x10000);
        m.update(0x11000, 0x1000, |r| r.perm = perm::R).unwrap();
        assert_eq!(m.query(0x11000).perm, perm::R);
        assert_eq!(m.query(0x10000).size, 0x1000);
        m.map(0x14000, 0x2000, state::HEAP, perm::RW).unwrap();
        let merged = m.query(0x15000);
        assert_eq!((merged.addr, merged.size), (0x12000, 0x4000));
        m.unmap(0x14000, 0x2000).unwrap();
        m.unmap(0x11000, 0x2000).unwrap();
        assert_eq!(m.query(0x11800).state, state::UNMAPPED);
        assert_eq!(m.query(0x13000).state, state::HEAP);
        assert_eq!(m.query(ADDRESS_SPACE_END).state, state::INACCESSIBLE);
    }
}
