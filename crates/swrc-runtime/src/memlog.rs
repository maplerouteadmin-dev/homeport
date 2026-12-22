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

/// A failed allocation of more than 64 GB is a size read from the wrong
/// place: where it was asked for goes to the log before the abort.
fn failed(size: usize) {
    if size > 1 << 36 {
        eprintln!("[alloc] {size} bytes asked for at:\n{}", std::backtrace::Backtrace::force_capture());
    }
}

/// SWRC_MEMLOG_BIG=MB (with SWRC_MEMLOG=1): once the Rust heap is above that many MB, where
/// allocations of 1 MB or more come from (one backtrace every 2 s), to
/// find what makes the heap grow. 0 = off.
static BIG_MIN: AtomicI64 = AtomicI64::new(0);
static BIG_LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static BIG_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn big(size: usize) {
    let min = BIG_MIN.load(Ordering::Relaxed);
    if min == 0 || size < 1 << 20 {
        return;
    }
    thread_local! {
        static IN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if IN.get() || heap() < min {
        return;
    }
    let Some(t0) = BIG_START.get() else { return };
    let now = t0.elapsed().as_millis() as u64;
    let last = BIG_LAST.load(Ordering::Relaxed);
    if now < last + 2000 || BIG_LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    IN.set(true);
    eprintln!(
        "[mem] big allocation: {size} bytes, heap {} MB, thread {:?}, at:\n{}",
        heap() >> 20,
        std::thread::current().name(),
        std::backtrace::Backtrace::force_capture()
    );
    IN.set(false);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            count(l.size() as i64);
            big(l.size());
        } else {
            failed(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            count(l.size() as i64);
            big(l.size());
        } else {
            failed(l.size());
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
            if n > l.size() {
                big(n);
            }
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
    if let Some(mb) = std::env::var("SWRC_MEMLOG_BIG").ok().and_then(|v| v.parse::<i64>().ok()) {
        BIG_START.get_or_init(std::time::Instant::now);
        BIG_MIN.store(mb.max(1) << 20, Ordering::Relaxed);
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
