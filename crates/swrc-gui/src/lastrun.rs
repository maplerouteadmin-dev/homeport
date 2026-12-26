//! Homeport closing in the middle of a Prepare with no word (its window
//! out of memory, killed by the system, a crash of its own, a power cut):
//! noted while the Prepare runs, and said at the next start with what
//! Homeport can find out about why ("Homeport closed unexpectedly last time
//! while preparing X: here is what to do").
//!
//! The note (`homeport_job.json` beside the settings) is written when a
//! Prepare starts, brought up to date every few seconds (the step, how far,
//! memory), and removed when the Prepare ends in any way Homeport sees. One
//! left at the start is a Prepare that ended without Homeport seeing it.

use crate::advice::{Advice, Platform};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const JOB: &str = "homeport_job.json";
/// The step an ErrorNotice of a Prepare cut off names (its window's title).
pub const STEP: &str = "Homeport closed";
const OUT_OF_MEMORY: &str = "homeport_out_of_memory.log";

/// What a running Prepare noted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Job {
    pub version: String,
    pub game: String,
    pub folder: PathBuf,
    /// The step's heading ("Recompile") and how far it was ("Translating
    /// ARM64 into C: 39%").
    pub step: String,
    pub at: String,
    /// Unix seconds: when it started, and the last note.
    pub started: u64,
    pub updated: u64,
    /// Bytes: the computer's memory, free at the last note, the least free
    /// during the step, and the most its program used.
    pub memory_total: Option<u64>,
    pub memory_free: Option<u64>,
    pub memory_lowest_free: Option<u64>,
    pub step_peak: Option<u64>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Job {
    fn to_json(&self) -> String {
        serde_json::json!({
            "version": self.version, "game": self.game, "folder": self.folder.to_string_lossy(), "step": self.step, "at": self.at,
            "started": self.started, "updated": self.updated, "memory_total": self.memory_total, "memory_free": self.memory_free,
            "memory_lowest_free": self.memory_lowest_free, "step_peak": self.step_peak,
        })
        .to_string()
    }

    fn of_json(text: &str) -> Option<Job> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let n = |k: &str| v.get(k).and_then(|x| x.as_u64());
        Some(Job {
            version: s("version"),
            game: s("game"),
            folder: PathBuf::from(s("folder")),
            step: s("step"),
            at: s("at"),
            started: n("started")?,
            updated: n("updated").unwrap_or_default(),
            memory_total: n("memory_total"),
            memory_free: n("memory_free"),
            memory_lowest_free: n("memory_lowest_free"),
            step_peak: n("step_peak"),
        })
    }
}

/// Notes the running Prepare (written whole, then moved in place: never
/// half a note).
pub fn note(dir: &Path, job: &Job) {
    let _ = std::fs::create_dir_all(dir);
    let part = dir.join(format!("{JOB}.part"));
    if std::fs::write(&part, job.to_json()).is_ok() {
        let _ = std::fs::rename(&part, dir.join(JOB));
    }
}

/// The Prepare ended and Homeport saw it end.
pub fn done(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(JOB));
}

/// A note left by a Prepare that ended without Homeport seeing it (taken:
/// it is said once).
pub fn take(dir: &Path) -> Option<Job> {
    let path = dir.join(JOB);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    Job::of_json(&text)
}

// ── The window's own out of memory ─────────────────────────────────────
//
// When memory runs out, an allocation fails and Rust ends the program at
// once (no panic, so the panic note can't say it). This allocator writes a
// fixed line into a file opened at the start, without allocating, first.

static NOTE: OnceLock<std::fs::File> = OnceLock::new();

/// The system's allocator, noting a failed allocation.
pub struct NoteOnFailure;

#[cold]
fn failed(size: usize) {
    if let Some(mut f) = NOTE.get() {
        // The size in digits, on the stack.
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        let mut n = size;
        loop {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 || at == 0 {
                break;
            }
        }
        let _ = f.write_all(b"Homeport's window ran out of memory: an allocation of ");
        let _ = f.write_all(&digits[at..]);
        let _ = f.write_all(b" bytes failed.\n");
    }
}

// SAFETY: every call goes to the system allocator unchanged; a failure is
// only noted (with no allocation) before it is returned as it was.
unsafe impl GlobalAlloc for NoteOnFailure {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if p.is_null() {
            failed(l.size());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if p.is_null() {
            failed(l.size());
        }
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, l, size) };
        if p.is_null() {
            failed(size);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, l: Layout) {
        unsafe { System.dealloc(ptr, l) }
    }
}

/// Opens the out-of-memory note for this run; returns what the last run
/// noted there (it is emptied).
pub fn arm(dir: &Path) -> Option<String> {
    let path = dir.join(OUT_OF_MEMORY);
    let before = std::fs::read_to_string(&path).ok().filter(|t| !t.trim().is_empty());
    let _ = std::fs::create_dir_all(dir);
    if let Ok(f) = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&path) {
        let _ = NOTE.set(f);
    }
    before
}

// ── Why it closed ──────────────────────────────────────────────────────

/// What Homeport could find out about a Prepare that ended without it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The window's own out-of-memory note.
    pub out_of_memory: bool,
    /// The panic note's first line, when it was written during the Prepare.
    pub panic: Option<String>,
    /// The computer started again since the last note.
    pub restarted: bool,
    /// The system's own word on memory running out during the Prepare
    /// (Windows' low memory event, Linux's out-of-memory guard).
    pub system: Option<String>,
}

/// Looks for why (`oom`: `arm`'s answer; `panic`: the panic note's text and
/// when it was written).
pub fn find(job: &Job, oom: Option<&str>, panic: Option<(&str, u64)>) -> Found {
    Found {
        out_of_memory: oom.is_some(),
        panic: panic.filter(|(_, at)| *at + 5 >= job.started).and_then(|(t, _)| panic_line(t)),
        restarted: booted().is_some_and(|b| b > job.updated + 5),
        system: system_said(job.started),
    }
}

/// The panic's own words ("panicked at …: <message>").
fn panic_line(note: &str) -> Option<String> {
    note.lines().find(|l| l.contains("panicked at")).or_else(|| note.lines().find(|l| !l.trim().is_empty() && !l.starts_with("Homeport "))).map(|l| l.trim().chars().take(300).collect())
}

/// When the computer started (Unix seconds).
fn booted() -> Option<u64> {
    #[cfg(windows)]
    {
        // SAFETY: no arguments; milliseconds since the start.
        let up = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() } / 1000;
        Some(now().saturating_sub(up))
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/stat").ok()?.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Runs a system tool for at most 5 seconds; its output.
fn tool(program: &str, args: &[&str]) -> Option<String> {
    let mut c = std::process::Command::new(program);
    c.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut out, &mut s);
        s
    });
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    reader.join().ok()
}

/// The system's word on memory running out since `since` (Unix seconds).
fn system_said(since: u64) -> Option<String> {
    let secs = now().saturating_sub(since) + 60;
    #[cfg(windows)]
    {
        let query = format!(
            "*[System[Provider[@Name='Microsoft-Windows-Resource-Exhaustion-Detector'] and (EventID=2004) and TimeCreated[timediff(@SystemTime) <= {}]]]",
            secs.saturating_mul(1000)
        );
        let text = tool("wevtutil", &["qe", "System", &format!("/q:{query}"), "/c:1", "/rd:true", "/f:text"])?;
        windows_low_memory(&text)
    }
    #[cfg(target_os = "linux")]
    {
        let since = format!("@{}", now().saturating_sub(secs));
        let text = tool("journalctl", &["-q", "--no-pager", "-o", "cat", "--since", &since, "-t", "kernel", "-t", "systemd-oomd", "-t", "earlyoom", "-n", "5000"])?;
        linux_out_of_memory(&text)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (secs, tool as fn(&str, &[&str]) -> Option<String>);
        None
    }
}

/// Windows' "low virtual memory" event (Resource-Exhaustion-Detector 2004):
/// the programs that used the most, with their sizes.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_low_memory(text: &str) -> Option<String> {
    // An event, in any language; its list of programs read in English only.
    if !text.contains("Event[") {
        return None;
    }
    let list = text.find("consumed the most virtual memory:").and_then(|at| text[at + "consumed the most virtual memory:".len()..].lines().next()).unwrap_or("").trim().trim_end_matches('.');
    let programs: Vec<String> = list
        .split(", ")
        .filter_map(|p| {
            let (name, rest) = p.split_once(" (")?;
            let bytes: u64 = rest.split_once("consumed ")?.1.split_whitespace().next()?.parse().ok()?;
            name.to_ascii_lowercase().ends_with(".exe").then(|| format!("{} {:.1} GB", name.trim(), bytes as f64 / (1u64 << 30) as f64))
        })
        .take(4)
        .collect();
    Some(if programs.is_empty() {
        "Windows reported that memory ran low while Homeport was preparing.".to_string()
    } else {
        format!("Windows reported that memory ran low while Homeport was preparing; the programs using the most were {}.", programs.join(", "))
    })
}

/// Linux's out-of-memory guard ending Homeport (the kernel's, systemd-oomd
/// or earlyoom).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_out_of_memory(text: &str) -> Option<String> {
    let line = text.lines().rev().find(|l| {
        let l = l.to_ascii_lowercase();
        (l.contains("out of memory") || l.contains("oom") || l.contains("memory pressure") || l.contains("killed process"))
            && (l.contains("swrc") || l.contains("homeport") || l.contains("clang") || l.contains("cc1"))
    })?;
    let who = ["swrc-gui", "swrc", "clang", "cc1"].into_iter().find(|w| line.to_ascii_lowercase().contains(w)).unwrap_or("a Homeport program");
    Some(format!("Linux's out-of-memory guard ended {who} while Homeport was preparing (the system log says so)."))
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
}

/// What the player is told at the next start.
pub fn advice(job: &Job, found: &Found, p: Platform) -> Advice {
    let game = if job.game.is_empty() { "a game".to_string() } else { job.game.clone() };
    let at = match (job.step.as_str(), job.at.as_str()) {
        ("", _) => String::new(),
        (s, "") => format!(" It was at the {s} step."),
        (s, a) => format!(" It was at the {s} step ({a})."),
    };
    let memory = match (job.memory_total, job.memory_lowest_free.or(job.memory_free), job.step_peak) {
        (Some(t), Some(low), Some(peak)) => format!(" At its last note this computer had {} free of {}, and the step used up to {}.", gb(low), gb(t), gb(peak)),
        (Some(t), Some(low), None) => format!(" At its last note this computer had {} free of {}.", gb(low), gb(t)),
        _ => String::new(),
    };
    let low = match (job.memory_total, job.memory_lowest_free.or(job.memory_free)) {
        (Some(t), Some(l)) => l < (768 << 20) || l * 20 < t,
        _ => false,
    };
    let again = "Press Prepare game again: the parts already done are kept, so it carries on where it stopped.".to_string();
    let memory_steps = |mut v: Vec<String>| {
        v.push("Close other programs while Homeport prepares, above all web browsers and other games.".into());
        v.push(match p {
            Platform::Windows => "Let Windows use a page file: Settings > System > About > Advanced system settings > Performance: Settings > Advanced > Virtual memory: tick \"Automatically manage paging file size\" (on a drive with 20 GB or more free).".into(),
            Platform::Linux => "Add swap (16 GB helps on a 16 GB computer): see your distribution's guide to a swap file.".into(),
            Platform::Deck { .. } => "Prepare with no game open. A bigger swap file (8 to 16 GB) helps big games: see the Steam Deck guide.".into(),
        });
        v.push(again.clone());
        v
    };
    let what = format!("Homeport closed unexpectedly last time, while preparing {game}.");
    let (cause, known, ours, steps, anchor) = if let Some(line) = &found.panic {
        (format!("Homeport's window stopped with an error of its own (a bug, not something you did): {line}.{at}"), true, true, vec![again.clone(), "Update Homeport if a newer version is offered.".into()], "homeport-crashed-or-closed")
    } else if found.out_of_memory {
        (format!("Homeport's window ran out of memory: the computer's memory was full (Homeport noted it as it closed).{at}{memory}"), true, false, memory_steps(Vec::new()), "out-of-memory")
    } else if let Some(said) = &found.system {
        (format!("{said}{at}{memory}"), true, false, memory_steps(Vec::new()), "out-of-memory")
    } else if found.restarted {
        let keep = match p {
            Platform::Windows => "Windows Update may restart the computer by itself: set active hours, or pause updates while a big game prepares (Settings > Windows Update).",
            Platform::Deck { .. } => "Keep the Deck plugged in and stop it from sleeping while it prepares (the Steam Deck guide says how).",
            Platform::Linux => "Keep the computer plugged in and stop it from sleeping while it prepares.",
        };
        (format!("The computer started again (a restart, an update or a power cut) while Homeport was preparing.{at}"), true, false, vec![keep.into(), again.clone()], "homeport-crashed-or-closed")
    } else if low {
        (
            format!("Homeport can't tell for sure why, but memory was almost full at its last note, so running out of memory is the likely reason.{at}{memory}"),
            false,
            false,
            memory_steps(Vec::new()),
            "out-of-memory",
        )
    } else {
        (
            format!("Homeport doesn't know why: it left no note of an error, and memory looked fine at its last note. It may have been ended from outside (Task Manager, signing out).{at}{memory}"),
            false,
            true,
            vec![again.clone()],
            "homeport-crashed-or-closed",
        )
    };
    let mut steps = steps;
    if !known || ours {
        steps.push("If it happens again, send us the log (prepare.log in the game's folder; Send the log below does it for you).".into());
    }
    Advice { what, cause, known, ours, steps, anchor }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GB: u64 = 1 << 30;

    fn acnh() -> Job {
        Job {
            version: "0.4.4".into(),
            game: "Animal Crossing: New Horizons".into(),
            folder: "x".into(),
            step: "Build".into(),
            at: "Compiling: 412 of 1050 files".into(),
            started: 1000,
            updated: 2000,
            memory_total: Some(16 * GB),
            memory_free: Some(GB / 4),
            memory_lowest_free: Some(GB / 8),
            step_peak: Some(3 * GB),
        }
    }

    #[test]
    fn the_note_round_trips_and_is_taken_once() {
        let d = std::env::temp_dir().join(format!("hp-lastrun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        note(&d, &acnh());
        assert_eq!(take(&d), Some(acnh()));
        assert_eq!(take(&d), None);
        note(&d, &acnh());
        done(&d);
        assert_eq!(take(&d), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Animal Crossing on 16 GB Windows (0.4.4): the window just closed at
    /// 39%, with no message, then or at the next start.
    #[test]
    fn acnh_closing_with_no_word_is_said_at_the_next_start() {
        let job = acnh();
        // The window's own note: memory, for sure.
        let a = advice(&job, &Found { out_of_memory: true, ..Default::default() }, Platform::Windows);
        assert!(a.what.contains("closed unexpectedly") && a.what.contains("Animal Crossing"), "{}", a.what);
        assert!(a.cause.contains("ran out of memory") && a.cause.contains("Build step (Compiling: 412 of 1050 files)") && a.cause.contains("0.1 GB free of 16.0 GB"), "{}", a.cause);
        assert!(a.known && a.steps.iter().any(|s| s.contains("paging file")));
        // Windows' event, with the programs.
        let ev = "Event[0]:\n  Description:\nWindows successfully diagnosed a low virtual memory condition. The following programs consumed the most virtual memory: clang-cl.exe (4412) consumed 6442450944 bytes, swrc-gui.exe (1200) consumed 1073741824 bytes, firefox.exe (77) consumed 2147483648 bytes.\n";
        let said = windows_low_memory(ev).unwrap();
        assert!(said.contains("clang-cl.exe 6.0 GB, swrc-gui.exe 1.0 GB, firefox.exe 2.0 GB"), "{said}");
        assert_eq!(windows_low_memory("Event[0]:\n  Beschreibung: Windows hat einen Zustand mit wenig virtuellem Speicher erkannt."), Some("Windows reported that memory ran low while Homeport was preparing.".into()));
        assert_eq!(windows_low_memory(""), None);
        let a = advice(&job, &Found { system: Some(said), ..Default::default() }, Platform::Windows);
        assert!(a.cause.starts_with("Windows reported that memory ran low") && a.known);
        // Nothing noted, but memory was almost gone: said as likely, not sure.
        let a = advice(&job, &Found::default(), Platform::Windows);
        assert!(!a.known && a.cause.contains("can't tell for sure") && a.anchor == "out-of-memory", "{a:?}");
        // Nothing at all: unknown, and the log asked for.
        let fine = Job { memory_free: Some(9 * GB), memory_lowest_free: Some(8 * GB), ..job.clone() };
        let a = advice(&fine, &Found::default(), Platform::Windows);
        assert!(a.cause.starts_with("Homeport doesn't know why") && a.steps.last().unwrap().contains("send us the log"), "{a:?}");
        // A restart, a panic.
        assert!(advice(&fine, &Found { restarted: true, ..Default::default() }, Platform::Windows).cause.contains("started again"));
        let a = advice(&fine, &Found { panic: panic_line("Homeport 0.4.4 on windows, at 5 (Unix time):\npanicked at src/main.rs:1:1:\nboom"), ..Default::default() }, Platform::Linux);
        assert!(a.ours && a.cause.contains("panicked at"), "{a:?}");
    }

    #[test]
    fn linux_guard_lines_are_read() {
        let log = "Out of memory: Killed process 4242 (swrc-gui) total-vm:20000000kB, anon-rss:9000000kB\n";
        assert!(linux_out_of_memory(log).unwrap().contains("ended swrc-gui"));
        assert!(linux_out_of_memory("Out of memory: Killed process 1 (firefox)").is_none());
        assert!(linux_out_of_memory("systemd-oomd: Killed /user.slice/app-homeport.scope due to memory pressure").is_some());
    }

    #[test]
    fn the_out_of_memory_note_needs_no_allocation_and_is_read_once() {
        let d = std::env::temp_dir().join(format!("hp-oom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(OUT_OF_MEMORY), "Homeport's window ran out of memory: an allocation of 64 bytes failed.\n").unwrap();
        assert!(arm(&d).unwrap().contains("64 bytes"));
        failed(1234567);
        let t = std::fs::read_to_string(d.join(OUT_OF_MEMORY)).unwrap();
        // (NOTE is set once per process: another test may have armed first.)
        assert!(t.is_empty() || t.contains("an allocation of 1234567 bytes failed"), "{t}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
