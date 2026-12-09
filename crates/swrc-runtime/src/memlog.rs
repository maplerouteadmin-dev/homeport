//! SWRC_MEMLOG: every 2 s, where the process's memory is: the Rust heap
//! (counted by [`Counting`], the binaries' global allocator), the guest's
//! mapped memory, and the rest of the process's private memory (Vulkan,
//! the driver, C allocations).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, Ordering};

static HEAP: AtomicI64 = AtomicI64::new(0);

/// The system allocator, counting the bytes allocated.
pub struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            HEAP.fetch_add(l.size() as i64, Ordering::Relaxed);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            HEAP.fetch_add(l.size() as i64, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        HEAP.fetch_sub(l.size() as i64, Ordering::Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            HEAP.fetch_add(n as i64 - l.size() as i64, Ordering::Relaxed);
        }
        q
    }
}

/// Bytes on the Rust heap now (0 when [`Counting`] isn't the allocator).
pub fn heap() -> i64 {
    HEAP.load(Ordering::Relaxed)
}

/// The process's private memory and working set, in bytes.
pub fn process() -> (u64, u64) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) != 0 {
            return (m.PagefileUsage as u64, m.WorkingSetSize as u64);
        }
    }
    (0, 0)
}

/// Starts the log; `guest` gives the guest's mapped bytes.
pub fn start(guest: impl Fn() -> u64 + Send + 'static) {
    if std::env::var_os("SWRC_MEMLOG").is_none() {
        return;
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let (private, ws) = process();
            let (h, g) = (heap().max(0) as u64, guest());
            let mb = |b: u64| b >> 20;
            eprintln!(
                "[mem] frame {}: private {} MB (Rust heap {} MB, guest mapped {} MB, other {} MB), working set {} MB",
                crate::nvn::presents(),
                mb(private),
                mb(h),
                mb(g),
                mb(private.saturating_sub(h + g)),
                mb(ws)
            );
        }
    });
}
