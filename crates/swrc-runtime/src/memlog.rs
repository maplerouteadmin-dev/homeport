//! SWRC_MEMLOG: every 2 s, where the process's memory is: the Rust heap
//! (counted by [`Counting`], the binaries' global allocator), the guest's
//! mapped memory, and the rest of the process's private memory (Vulkan,
//! the driver, C allocations).

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

/// The bytes counted, in parts: each thread adds to one of them. (One
/// count for all was a cache line every allocating core fought over, a few
/// percent of a Steam Deck's GPU thread.) Memory freed by another thread
/// than its maker leaves both parts off; only the sum means something.
#[repr(align(64))]
struct Part(AtomicI64);
static HEAP: [Part; 64] = [const { Part(AtomicI64::new(0)) }; 64];

fn count(bytes: i64) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local! {
        // (No destructor and nothing allocated: safe inside the allocator.)
        static PART: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
    }
    let i = PART.get();
    let i = if i != usize::MAX {
        i
    } else {
        let i = NEXT.fetch_add(1, Ordering::Relaxed) % HEAP.len();
        PART.set(i);
        i
    };
    HEAP[i].0.fetch_add(bytes, Ordering::Relaxed);
}

/// The system allocator, counting the bytes allocated.
pub struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            count(l.size() as i64);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            count(l.size() as i64);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        count(-(l.size() as i64));
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, n) };
        if !q.is_null() {
            count(n as i64 - l.size() as i64);
        }
        q
    }
}

/// Bytes on the Rust heap now (0 when [`Counting`] isn't the allocator).
pub fn heap() -> i64 {
    HEAP.iter().map(|p| p.0.load(Ordering::Relaxed)).sum()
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
