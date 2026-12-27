//! SWRC_SAMPLER=<from>-<to> (Windows, debug): a sampling profiler for the
//! GPU queue thread. A thread suspends it about once a millisecond between
//! presented frames <from> and <to>, unwinds its stack and, at <to>, prints
//! the hottest functions (with their inlined callees) as [prof] lines.
//! (Spans add a clock read and a lock each; this shows the costs between.)
//! SWRC_SAMPLER_GUEST=1 samples the title's main thread instead.

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Diagnostics::Debug::*;
    use windows_sys::Win32::System::Threading::*;

    const DEPTH: usize = 96;

    #[repr(C, align(16))]
    struct Ctx(CONTEXT);

    fn range() -> Option<(u64, u64)> {
        let v = crate::envs::var("SWRC_SAMPLER")?;
        let (a, b) = v.split_once('-')?;
        Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
    }

    /// Registers the calling thread as the one sampled (once): the GPU
    /// queue thread, or with SWRC_SAMPLER_GUEST=1 the first guest thread
    /// (the title's main thread) instead.
    pub fn register_current() {
        if crate::env_flag!("SWRC_SAMPLER_GUEST") {
            return;
        }
        register();
    }

    /// The guest thread's call (see [`register_current`]).
    pub fn register_guest() {
        if crate::env_flag!("SWRC_SAMPLER_GUEST") {
            register();
        }
    }

    fn register() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        let Some((from, to)) = range() else { return };
        ONCE.call_once(|| {
            let h = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, GetCurrentThreadId()) };
            if h.is_null() {
                return;
            }
            let h = h as usize;
            std::thread::Builder::new()
                .name("sampler".into())
                .spawn(move || run(h as HANDLE, from, to))
                .ok();
        });
    }

    fn sample(h: HANDLE, out: &mut [u64; DEPTH]) -> usize {
        let mut ctx: Ctx = unsafe { std::mem::zeroed() };
        ctx.0.ContextFlags = CONTEXT_FULL_AMD64;
        let mut n = 0;
        unsafe {
            if SuspendThread(h) == u32::MAX {
                return 0;
            }
            // Nothing here allocates: the thread may hold the heap's lock.
            if GetThreadContext(h, &mut ctx.0) != 0 {
                let c = &mut ctx.0;
                while n < DEPTH && c.Rip != 0 {
                    out[n] = c.Rip;
                    n += 1;
                    let mut base = 0u64;
                    let f = RtlLookupFunctionEntry(c.Rip, &mut base, std::ptr::null_mut());
                    if f.is_null() {
                        // A leaf function: the return address is at Rsp.
                        c.Rip = *(c.Rsp as *const u64);
                        c.Rsp += 8;
                    } else {
                        let mut data = std::ptr::null_mut();
                        let mut frame = 0u64;
                        RtlVirtualUnwind(UNW_FLAG_NHANDLER, base, c.Rip, f, c, &mut data, &mut frame, std::ptr::null_mut());
                    }
                }
            }
            ResumeThread(h);
        }
        n
    }

    /// (function, file:line) frames for an address, innermost first.
    fn resolve(p: HANDLE, addr: u64, cache: &mut HashMap<u64, Vec<(String, String)>>) -> Vec<(String, String)> {
        if let Some(v) = cache.get(&addr) {
            return v.clone();
        }
        let mut buf = vec![0u64; (std::mem::size_of::<SYMBOL_INFO>() + 1024) / 8 + 1];
        let sym = buf.as_mut_ptr() as *mut SYMBOL_INFO;
        let name = |sym: *mut SYMBOL_INFO| unsafe {
            let n = (*sym).NameLen as usize;
            let s = std::slice::from_raw_parts((*sym).Name.as_ptr() as *const u8, n);
            String::from_utf8_lossy(s).into_owned()
        };
        let line_of = |l: &IMAGEHLP_LINE64| unsafe {
            if l.FileName.is_null() {
                return String::new();
            }
            let f = std::ffi::CStr::from_ptr(l.FileName as *const i8).to_string_lossy();
            let f = f.rsplit(['\\', '/']).take(2).collect::<Vec<_>>();
            format!("{}/{}:{}", f.get(1).unwrap_or(&""), f[0], l.LineNumber)
        };
        let mut v = Vec::new();
        unsafe {
            let n = SymAddrIncludeInlineTrace(p, addr);
            let (mut ctx, mut idx) = (0u32, 0u32);
            if n > 0 && SymQueryInlineTrace(p, addr, 0, addr, addr, &mut ctx, &mut idx) != 0 {
                for i in 0..n {
                    (*sym).SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
                    (*sym).MaxNameLen = 1000;
                    let mut d = 0u64;
                    let mut l: IMAGEHLP_LINE64 = std::mem::zeroed();
                    l.SizeOfStruct = std::mem::size_of::<IMAGEHLP_LINE64>() as u32;
                    let mut d32 = 0u32;
                    let ln = if SymGetLineFromInlineContext(p, addr, ctx + i, 0, &mut d32, &mut l) != 0 { line_of(&l) } else { String::new() };
                    if SymFromInlineContext(p, addr, ctx + i, &mut d, sym) != 0 {
                        v.push((name(sym), ln));
                    }
                }
            }
            (*sym).SizeOfStruct = std::mem::size_of::<SYMBOL_INFO>() as u32;
            (*sym).MaxNameLen = 1000;
            let mut d = 0u64;
            let mut l: IMAGEHLP_LINE64 = std::mem::zeroed();
            l.SizeOfStruct = std::mem::size_of::<IMAGEHLP_LINE64>() as u32;
            let mut d32 = 0u32;
            let ln = if SymGetLineFromAddr64(p, addr, &mut d32, &mut l) != 0 { line_of(&l) } else { String::new() };
            let f = if SymFromAddr(p, addr, &mut d, sym) != 0 { name(sym) } else { format!("?{addr:x}") };
            // The physical function's line is the innermost inline frame's
            // own; label it with the outer function.
            if v.is_empty() {
                v.push((f, ln));
            } else {
                v.push((f, String::new()));
            }
        }
        cache.insert(addr, v.clone());
        v
    }

    fn run(h: HANDLE, from: u64, to: u64) {
        let mut samples: Vec<([u64; DEPTH], usize)> = Vec::new();
        let mut stack = [0u64; DEPTH];
        let mut idle = 0u64;
        loop {
            std::thread::sleep(std::time::Duration::from_micros(500));
            let f = crate::nvn::presents();
            if f < from {
                continue;
            }
            if f >= to {
                break;
            }
            let n = sample(h, &mut stack);
            if n == 0 {
                idle += 1;
                continue;
            }
            samples.push((stack, n));
        }
        // SWRC_SAMPLER_RAW=<file>: every sample's addresses (innermost
        // first, hex) a line, after the base address of the game's module:
        // for the game's own code, which has no symbols here (its .map
        // names the function and the C file of an address).
        if let Some(path) = crate::envs::var("SWRC_SAMPLER_RAW") {
            use std::io::Write;
            let game: Vec<u16> = "game.dll\0".encode_utf16().collect();
            let base = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(game.as_ptr()) } as usize;
            if let Ok(f) = std::fs::File::create(path) {
                let mut f = std::io::BufWriter::new(f);
                let _ = writeln!(f, "game {base:x}");
                for (s, n) in &samples {
                    let line: Vec<String> = s[..*n].iter().map(|a| format!("{a:x}")).collect();
                    let _ = writeln!(f, "{}", line.join(" "));
                }
            }
        }
        let p = unsafe { GetCurrentProcess() };
        unsafe {
            SymSetOptions(SYMOPT_UNDNAME | SYMOPT_DEFERRED_LOADS | SYMOPT_LOAD_LINES);
            // SWRC_SAMPLER_SYMS: where the .pdb is (when the exe was copied).
            let path = crate::envs::var("SWRC_SAMPLER_SYMS").map(|v| std::ffi::CString::new(v).unwrap_or_default());
            SymInitialize(p, path.as_ref().map_or(std::ptr::null(), |c| c.as_ptr() as *const u8), 1);
        }
        let mut cache = HashMap::new();
        let mut leaf: HashMap<String, u64> = HashMap::new();
        let mut leaf_fn: HashMap<String, u64> = HashMap::new();
        let mut incl: HashMap<String, u64> = HashMap::new();
        let mut pairs: HashMap<String, u64> = HashMap::new();
        for (s, n) in &samples {
            let mut chain: Vec<(String, String)> = Vec::new();
            for (i, a) in s[..*n].iter().enumerate() {
                let a = if i == 0 { *a } else { a - 1 };
                chain.extend(resolve(p, a, &mut cache));
            }
            if let Some((f, l)) = chain.first() {
                *leaf.entry(format!("{f} @ {l}")).or_default() += 1;
                *leaf_fn.entry(f.clone()).or_default() += 1;
            }
            // Leaf function and its first caller outside std/core/alloc/hashbrown.
            let own = chain
                .iter()
                .find(|(f, _)| f.starts_with("swrc"))
                .map(|(f, l)| format!("{f} @ {l}"))
                .unwrap_or_default();
            *pairs.entry(own).or_default() += 1;
            let mut seen: Vec<&str> = Vec::new();
            for (f, _) in &chain {
                if !seen.contains(&f.as_str()) {
                    seen.push(f);
                    *incl.entry(f.clone()).or_default() += 1;
                }
            }
        }
        // SWRC_SAMPLER_FOCUS=a,b: for samples with a function containing a
        // (or b...) on the stack, the first two of our frames calling it.
        let focus: Vec<&str> = crate::envs::var("SWRC_SAMPLER_FOCUS").map(|v| v.split(',').collect()).unwrap_or_default();
        let mut focused: Vec<HashMap<String, u64>> = vec![HashMap::new(); focus.len()];
        let ours = |f: &str| f.starts_with("swrc") && !f.contains("memlog") && !f.contains("stats::span") && !f.contains("::closure");
        for (s, n) in &samples {
            let mut chain: Vec<(String, String)> = Vec::new();
            for (i, a) in s[..*n].iter().enumerate() {
                let a = if i == 0 { *a } else { a - 1 };
                chain.extend(resolve(p, a, &mut cache));
            }
            for (k, want) in focus.iter().enumerate() {
                let Some(at) = chain.iter().position(|(f, _)| f.contains(want)) else { continue };
                let callers: Vec<String> = chain[at + 1..]
                    .iter()
                    .filter(|(f, _)| ours(f) && !f.contains(want))
                    .take(2)
                    .map(|(f, l)| format!("{} @ {l}", f.trim_start_matches("swrc_runtime::")))
                    .collect();
                *focused[k].entry(callers.join(" <- ")).or_default() += 1;
            }
        }
        let total = samples.len().max(1) as f64;
        let top = |m: &HashMap<String, u64>, title: &str, k: usize| {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            eprintln!("[prof] {title} ({} samples, {idle} failed):", samples.len());
            for (name, c) in v.into_iter().take(k) {
                eprintln!("[prof] {:5.1}% {name}", *c as f64 * 100.0 / total);
            }
        };
        top(&incl, "inclusive", 90);
        for (k, want) in focus.iter().enumerate() {
            top(&focused[k], &format!("callers of {want}"), 25);
        }
        top(&leaf_fn, "self by function", 50);
        top(&pairs, "self by first swrc frame and line", 120);
        top(&leaf, "self by line", 60);
    }
}

#[cfg(windows)]
pub use imp::{register_current, register_guest};

#[cfg(not(windows))]
pub fn register_current() {}

#[cfg(not(windows))]
pub fn register_guest() {}
