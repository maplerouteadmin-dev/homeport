//! Performance figures for the window title: the title's frame rate and
//! frame times (from presented frames), and this process's CPU, GPU, video
//! memory and RAM use, read from the same Windows counters Task Manager uses
//! (process times, working set, and the "GPU Engine" / "GPU Process Memory"
//! performance counters).

use std::time::{Duration, Instant};

/// Named time accumulators for finding slow frames (SWRC_SLOWFRAMES):
/// name -> (nanoseconds, calls).
static SPANS: std::sync::Mutex<Vec<(&'static str, u64, u64)>> = std::sync::Mutex::new(Vec::new());

/// Runs `f`, adding its time to span `name` when SWRC_SLOWFRAMES is set.
pub fn span<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    if !crate::env_flag!("SWRC_SLOWFRAMES") {
        return f();
    }
    let t = Instant::now();
    let r = f();
    let ns = t.elapsed().as_nanos() as u64;
    let mut s = SPANS.lock().unwrap();
    match s.iter_mut().find(|(n, _, _)| *n == name) {
        Some(e) => {
            e.1 += ns;
            e.2 += 1;
        }
        None => s.push((name, ns, 1)),
    }
    r
}

/// Adds `ns` to span `name` (for a stretch timed by the caller).
pub fn span_add(name: &'static str, ns: u64) {
    let mut s = SPANS.lock().unwrap();
    match s.iter_mut().find(|(n, _, _)| *n == name) {
        Some(e) => {
            e.1 += ns;
            e.2 += 1;
        }
        None => s.push((name, ns, 1)),
    }
}

/// A copy of the span totals: (name, microseconds, calls).
pub fn spans() -> Vec<(&'static str, u64, u64)> {
    SPANS.lock().unwrap().iter().map(|(n, ns, c)| (*n, ns / 1000, *c)).collect()
}

/// Accumulates presented frames and reports once per interval.
pub struct Stats {
    last_report: Instant,
    last_frame: Option<Instant>,
    frames: u32,
    worst: Duration,
    pub text: String,
}

/// The latest system figures, from the sampler thread (reading Windows'
/// GPU counters and thread list takes milliseconds: on the window thread
/// it made frames late twice a second).
static LATEST: std::sync::Mutex<Option<Sample>> = std::sync::Mutex::new(None);
/// The per-thread figures are only taken while the Performance page shows.
static THREADS_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn want_threads(on: bool) {
    THREADS_WANTED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Starts the sampler thread (once).
pub(crate) fn start_sampler() {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("swrc-stats".into()).spawn(|| {
            let mut sys = SysCounters::new();
            loop {
                let s = sys.sample();
                *LATEST.lock().unwrap() = Some(s);
                if THREADS_WANTED.load(std::sync::atomic::Ordering::Relaxed) {
                    sample_threads();
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    });
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

impl Stats {
    pub fn new() -> Self {
        Stats {
            last_report: Instant::now(),
            last_frame: None,
            frames: 0,
            worst: Duration::ZERO,
            text: String::new(),
        }
    }

    /// A frame the title presented.
    pub fn frame(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.last_frame {
            self.worst = self.worst.max(now - prev);
        }
        self.last_frame = Some(now);
        self.frames += 1;
    }

    /// Updates `text` about twice a second; returns whether it changed.
    pub fn tick(&mut self) -> bool {
        let elapsed = self.last_report.elapsed();
        if elapsed < Duration::from_millis(500) {
            return false;
        }
        let fps = self.frames as f64 / elapsed.as_secs_f64();
        let avg_ms = if self.frames > 0 {
            elapsed.as_secs_f64() * 1000.0 / self.frames as f64
        } else {
            0.0
        };
        let worst_ms = self.worst.as_secs_f64() * 1000.0;
        start_sampler();
        let s = LATEST.lock().unwrap().clone().unwrap_or_default();
        let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
        let mut t = format!("{fps:.1} fps  |  frametime {avg_ms:.1} ms (worst {worst_ms:.1} ms)");
        if let Some(cpu) = s.cpu {
            t += &format!("  |  CPU {cpu:.0}%");
        }
        match (s.gpu, s.vram) {
            (Some(g), Some(v)) => t += &format!("  |  GPU {g:.0}%  VRAM {:.1} GB", gb(v)),
            (Some(g), None) => t += &format!("  |  GPU {g:.0}%"),
            (None, Some(v)) => t += &format!("  |  VRAM {:.1} GB", gb(v)),
            _ => {}
        }
        if let Some(r) = s.ram {
            t += &format!("  |  RAM {:.1} GB", gb(r));
        }
        self.text = t;
        self.last_report = Instant::now();
        self.frames = 0;
        self.worst = Duration::ZERO;
        true
    }
}

/// This process's GPU use, percent, as last sampled (Windows; None
/// elsewhere or before the first sample). Starts the sampler.
pub(crate) fn latest_gpu() -> Option<f64> {
    start_sampler();
    LATEST.lock().unwrap().as_ref().and_then(|s| s.gpu)
}

#[derive(Default, Clone)]
struct Sample {
    /// Percent of the whole machine (all cores), as Task Manager shows it.
    cpu: Option<f64>,
    /// Busiest GPU engine type's utilisation for this process, percent.
    gpu: Option<f64>,
    vram: Option<u64>,
    ram: Option<u64>,
}

#[cfg(windows)]
struct SysCounters {
    last_cpu: Option<(Instant, u64)>,
    cores: f64,
    query: isize,
    gpu_engine: isize,
    gpu_mem: isize,
}

#[cfg(windows)]
impl SysCounters {
    fn new() -> Self {
        use windows_sys::Win32::System::Performance::*;
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        let pid = std::process::id();
        let wide = |s: String| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let mut query = 0isize;
        let (mut gpu_engine, mut gpu_mem) = (0isize, 0isize);
        unsafe {
            if PdhOpenQueryW(std::ptr::null(), 0, &mut query) == 0 {
                let e = wide(format!("\\GPU Engine(pid_{pid}_*)\\Utilization Percentage"));
                if PdhAddEnglishCounterW(query, e.as_ptr(), 0, &mut gpu_engine) != 0 {
                    gpu_engine = 0;
                }
                let m = wide(format!("\\GPU Process Memory(pid_{pid}_*)\\Dedicated Usage"));
                if PdhAddEnglishCounterW(query, m.as_ptr(), 0, &mut gpu_mem) != 0 {
                    gpu_mem = 0;
                }
                PdhCollectQueryData(query);
            } else {
                query = 0;
            }
        }
        SysCounters {
            last_cpu: None,
            cores,
            query,
            gpu_engine,
            gpu_mem,
        }
    }

    /// (instance name, value) pairs of a wildcard counter.
    fn array(counter: isize, fmt: u32) -> Vec<(String, f64)> {
        use windows_sys::Win32::System::Performance::*;
        if counter == 0 {
            return Vec::new();
        }
        let (mut size, mut count) = (0u32, 0u32);
        unsafe {
            let r = PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, std::ptr::null_mut());
            if r != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            // u64-aligned buffer holding the items and their names.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, items) != 0 {
                return Vec::new();
            }
            (0..count as usize)
                .map(|i| {
                    let it = &*items.add(i);
                    let mut n = 0;
                    while *it.szName.add(n) != 0 {
                        n += 1;
                    }
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(it.szName, n));
                    let v = if fmt == PDH_FMT_LARGE {
                        it.FmtValue.Anonymous.largeValue as f64
                    } else {
                        it.FmtValue.Anonymous.doubleValue
                    };
                    (name, v)
                })
                .collect()
        }
    }

    fn sample(&mut self) -> Sample {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Performance::*;
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let mut s = Sample::default();
        unsafe {
            let p = GetCurrentProcess();
            let z = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut c, mut e, mut k, mut u) = (z, z, z, z);
            if GetProcessTimes(p, &mut c, &mut e, &mut k, &mut u) != 0 {
                let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                let busy = t(k) + t(u); // 100 ns units
                let now = Instant::now();
                if let Some((then, prev)) = self.last_cpu {
                    let wall = now.duration_since(then).as_secs_f64() * 1e7;
                    if wall > 0.0 {
                        s.cpu = Some(((busy - prev) as f64 / wall / self.cores * 100.0).clamp(0.0, 100.0));
                    }
                }
                self.last_cpu = Some((now, busy));
            }
            let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if K32GetProcessMemoryInfo(p, &mut m, m.cb) != 0 {
                s.ram = Some(m.WorkingSetSize as u64);
            }
            if self.query != 0 && PdhCollectQueryData(self.query) == 0 {
                // Task Manager's figure: the busiest engine type, summing the
                // engines of that type.
                let mut by_type: Vec<(String, f64)> = Vec::new();
                for (name, v) in Self::array(self.gpu_engine, PDH_FMT_DOUBLE) {
                    let ty = name.rsplit("engtype_").next().unwrap_or("").to_string();
                    match by_type.iter_mut().find(|(t, _)| *t == ty) {
                        Some((_, sum)) => *sum += v,
                        None => by_type.push((ty, v)),
                    }
                }
                s.gpu = by_type
                    .iter()
                    .map(|(_, v)| *v)
                    .fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))))
                    .map(|v| v.min(100.0));
                let mem: f64 = Self::array(self.gpu_mem, PDH_FMT_LARGE).iter().map(|(_, v)| v).sum();
                if mem > 0.0 {
                    s.vram = Some(mem as u64);
                }
            }
        }
        s
    }
}

#[cfg(windows)]
impl Drop for SysCounters {
    fn drop(&mut self) {
        if self.query != 0 {
            unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query) };
        }
    }
}

/// Linux: CPU from /proc/self/stat, memory from /proc/self/statm (no GPU
/// figures: Mesa has no per-process counters to read).
#[cfg(not(windows))]
struct SysCounters {
    last_cpu: Option<(Instant, u64)>,
    cores: f64,
}

#[cfg(not(windows))]
impl SysCounters {
    fn new() -> Self {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
        SysCounters { last_cpu: None, cores }
    }
    fn sample(&mut self) -> Sample {
        let mut s = Sample::default();
        if let Some(busy) = std::fs::read_to_string("/proc/self/stat").ok().and_then(|t| proc_cpu_ticks(&t)) {
            let busy = busy * 10_000_000 / clock_ticks();
            let now = Instant::now();
            if let Some((then, prev)) = self.last_cpu {
                let wall = now.duration_since(then).as_secs_f64() * 1e7;
                if wall > 0.0 {
                    s.cpu = Some((busy.saturating_sub(prev) as f64 / wall / self.cores * 100.0).clamp(0.0, 100.0));
                }
            }
            self.last_cpu = Some((now, busy));
        }
        if let Some(pages) = std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|t| t.split_whitespace().nth(1)?.parse::<u64>().ok())
        {
            s.ram = Some(pages * 4096);
        }
        s
    }
}

/// utime + stime (clock ticks) from a /proc/.../stat line.
#[cfg(not(windows))]
fn proc_cpu_ticks(stat: &str) -> Option<u64> {
    // The name (field 2) may hold spaces: fields count from its ')'.
    let f: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

#[cfg(not(windows))]
fn clock_ticks() -> u64 {
    #[cfg(unix)]
    {
        let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if t > 0 {
            return t as u64;
        }
    }
    100
}

/// The time between frames reaching the screen (microseconds), newest last,
/// for the F1 Performance page's graph.
static SHOWN: std::sync::Mutex<std::collections::VecDeque<u32>> = std::sync::Mutex::new(std::collections::VecDeque::new());

/// Frames the graph keeps.
pub const SHOWN_KEPT: usize = 240;

pub fn record_shown(us: u32) {
    let mut s = SHOWN.lock().unwrap();
    if s.len() >= SHOWN_KEPT {
        s.pop_front();
    }
    s.push_back(us);
}

pub fn shown_history() -> Vec<u32> {
    SHOWN.lock().unwrap().iter().copied().collect()
}

/// CPU use per thread name (percent of one core), busiest first, as last
/// sampled (about twice a second), for the Performance page.
static THREADS: std::sync::Mutex<Vec<(String, f64)>> = std::sync::Mutex::new(Vec::new());

pub fn thread_use() -> Vec<(String, f64)> {
    THREADS.lock().unwrap().clone()
}

/// Each thread's CPU time (100 ns units) by id, with its name.
#[cfg(windows)]
pub(crate) fn thread_times() -> Vec<(u32, String, u64)> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    use windows_sys::Win32::System::Threading::*;
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let pid = GetCurrentProcessId();
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te) != 0;
        while ok {
            if te.th32OwnerProcessID == pid {
                let h = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, te.th32ThreadID);
                if !h.is_null() {
                    let z = FILETIME {
                        dwLowDateTime: 0,
                        dwHighDateTime: 0,
                    };
                    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
                    if GetThreadTimes(h, &mut c, &mut e, &mut k, &mut u) != 0 {
                        let t = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
                        let mut name = String::new();
                        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
                        if GetThreadDescription(h, &mut p) >= 0 && !p.is_null() {
                            let mut n = 0;
                            while *p.add(n) != 0 {
                                n += 1;
                            }
                            name = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
                            LocalFree(p as _);
                        }
                        out.push((te.th32ThreadID, name, t(k) + t(u)));
                    }
                    CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut te) != 0;
        }
        CloseHandle(snap);
    }
    out
}

/// Linux: each thread's CPU time from /proc/self/task/<id>/stat (100 ns
/// units, as on Windows), named by its comm.
#[cfg(not(windows))]
pub(crate) fn thread_times() -> Vec<(u32, String, u64)> {
    let hz = clock_ticks();
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let Some(id) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ticks) = std::fs::read_to_string(e.path().join("stat")).ok().and_then(|t| proc_cpu_ticks(&t)) else {
            continue;
        };
        let name = std::fs::read_to_string(e.path().join("comm")).map(|n| n.trim().to_string()).unwrap_or_default();
        out.push((id, name, ticks * 10_000_000 / hz));
    }
    out
}

/// Updates THREADS from the CPU time each thread used since last time.
fn sample_threads() {
    static LAST: std::sync::Mutex<Option<(Instant, std::collections::HashMap<u32, u64>)>> = std::sync::Mutex::new(None);
    let now = Instant::now();
    let times = thread_times();
    let mut last = LAST.lock().unwrap();
    if let Some((then, prev)) = last.as_ref() {
        let secs = now.duration_since(*then).as_secs_f64().max(1e-3);
        let mut by_name: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
        for (id, name, t) in &times {
            let used = t.saturating_sub(prev.get(id).copied().unwrap_or(*t)) as f64 / 1e7;
            // Guest threads are numbered; others go by their names.
            let name = if name.is_empty() { "other".to_string() } else { name.clone() };
            *by_name.entry(name).or_default() += used / secs * 100.0;
        }
        let mut v: Vec<(String, f64)> = by_name.into_iter().filter(|(_, p)| *p >= 0.5).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        *THREADS.lock().unwrap() = v;
    }
    *last = Some((now, times.into_iter().map(|(id, _, t)| (id, t)).collect()));
}

/// The title bar's figures (CPU, GPU, memory), for the Performance page.
static SUMMARY: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

pub fn set_summary(text: &str) {
    *SUMMARY.lock().unwrap() = text.to_string();
}

pub fn summary() -> String {
    SUMMARY.lock().unwrap().clone()
}
