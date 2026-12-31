//! One Homeport window at a time. A second one (a second click on the
//! shortcut) brings the first to the front and closes: two windows could
//! each prepare the same game folder, or write the same saves, at once.
//! The first window holds a TCP port on 127.0.0.1 (freed by the system when
//! it closes or crashes, so nothing is left behind); a second one asks it to
//! show itself. Homeport's other ways of running (--launch from Steam, the
//! sync helper, --move-game, ...) don't open a window and aren't affected.
//! HOMEPORT_ALLOW_SECOND=1 lets a second window open (development).
//!
//! Since 0.4.17 a window also says its version and process number (a second
//! line after the answer, which older versions don't read), and closes when
//! asked to (`CLOSE`). A newer Homeport that finds an older one open offers
//! to close it and open itself (main.rs `replace_older_window`): a player
//! saw the old window come up after updating and thought the update failed.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const ASK: &[u8] = b"HOMEPORT SHOW\n";
const YES: &str = "HOMEPORT OK";
const CLOSE: &[u8] = b"HOMEPORT CLOSE\n";
const VERSION: &str = "HOMEPORT VERSION";

/// The port (HOMEPORT_INSTANCE_PORT=N for tests).
fn port() -> u16 {
    std::env::var("HOMEPORT_INSTANCE_PORT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(47823)
}

/// Set when a second window asked this one to show itself.
static SHOW: AtomicBool = AtomicBool::new(false);
/// Set when a newer Homeport asked this window to close.
static CLOSING: AtomicBool = AtomicBool::new(false);
static CONTEXT: std::sync::OnceLock<eframe::egui::Context> = std::sync::OnceLock::new();

/// Set once this window is gone: its place is free (`release`).
static RELEASED: AtomicBool = AtomicBool::new(false);

/// This process goes on without a window (it sees a game through): the next
/// Homeport to start opens a window of its own.
pub fn release() {
    release_on(port());
}

fn release_on(port: u16) {
    RELEASED.store(true, Ordering::SeqCst);
    // Wakes `answer`, which lets go of the port.
    let _ = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(1));
}

/// What starting found.
#[derive(Debug, PartialEq)]
pub enum Start {
    /// This is the only window (or the port is someone else's: go on).
    First,
    /// Another Homeport window answered and was asked to show itself.
    Second(Other),
}

/// The Homeport window that was open first.
#[derive(Debug, PartialEq, Clone, Default)]
pub struct Other {
    /// Its version and process number; None from versions before 0.4.17,
    /// which don't say.
    pub version: Option<String>,
    pub pid: Option<u32>,
}

impl Other {
    /// Whether it is an older version than this one.
    pub fn is_older(&self) -> bool {
        match &self.version {
            None => true,
            Some(v) => older(v, env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Whether version `a` comes before `b` ("0.4.11" < "0.4.17").
pub fn older(a: &str, b: &str) -> bool {
    let n = |v: &str| v.trim().split(['.', '-', '+']).map(|p| p.parse::<u64>().unwrap_or(0)).take(3).collect::<Vec<_>>();
    n(a) < n(b)
}

/// Set (to 1) for the Homeport that Restart Homeport now starts: the old
/// one may not have let go of the place yet.
pub const RESTARTED: &str = "HOMEPORT_RESTARTED";

/// How long a restarted Homeport waits for the old one's place.
const RESTART_WAIT: Duration = Duration::from_secs(10);

/// Claims the one window, or asks the window that has it to show itself.
pub fn claim() -> Start {
    let wait = std::env::var_os(RESTARTED).is_some_and(|v| v == "1").then_some(RESTART_WAIT);
    claim_on(port(), wait)
}

/// `wait`: how long to wait for the place to come free first (after a
/// restart; the window still holding it is the one that is closing, and
/// it would only have been asked to show itself).
fn claim_on(port: u16, wait: Option<Duration>) -> Start {
    if std::env::var_os("HOMEPORT_ALLOW_SECOND").is_some() {
        return Start::First;
    }
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let until = std::time::Instant::now() + wait.unwrap_or_default();
    let mut bound = TcpListener::bind(at);
    while bound.is_err() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        bound = TcpListener::bind(at);
    }
    match bound {
        Ok(l) => {
            std::thread::spawn(move || answer(l));
            Start::First
        }
        Err(_) => match ask(at, ASK) {
            Some(other) => Start::Second(other),
            // Something else uses the port: no guard, as before.
            None => Start::First,
        },
    }
}

/// Sends `what` to the window at `at`; what it said about itself, if a
/// Homeport answered.
fn ask(at: SocketAddr, what: &[u8]) -> Option<Other> {
    let mut s = TcpStream::connect_timeout(&at, Duration::from_secs(1)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    s.write_all(what).ok()?;
    let mut r = BufReader::new(s);
    let mut line = String::new();
    if r.read_line(&mut line).is_err() || line.trim() != YES {
        return None;
    }
    // 0.4.17 and later: "HOMEPORT VERSION <version> <pid>" (older ones
    // close the connection here).
    let mut other = Other::default();
    line.clear();
    if r.read_line(&mut line).is_ok()
        && let Some(rest) = line.trim().strip_prefix(VERSION)
    {
        let mut w = rest.split_whitespace();
        other.version = w.next().map(str::to_owned);
        other.pid = w.next().and_then(|p| p.parse().ok());
    }
    Some(other)
}

/// Closes the older window `other` and claims the place: whether this
/// window may open now. Windows of 0.4.17 and later are asked to close (as
/// if the player closed them); older ones are ended (the process that
/// holds the port, if it is a Homeport).
pub fn replace(other: &Other) -> bool {
    replace_on(port(), other)
}

fn replace_on(port: u16, other: &Other) -> bool {
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    if other.version.is_some() {
        if ask(at, CLOSE).is_none() {
            return false;
        }
    } else {
        let Some(pid) = holder(port).filter(|p| *p != std::process::id()) else { return false };
        if !is_homeport(pid) {
            return false;
        }
        end(pid);
    }
    // Its place comes free once it has gone (a few seconds at most).
    for _ in 0..100 {
        if let Ok(l) = TcpListener::bind(at) {
            std::thread::spawn(move || answer(l));
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// The process listening on 127.0.0.1:`port`.
#[cfg(windows)]
fn holder(port: u16) -> Option<u32> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("netstat").args(["-ano", "-p", "TCP"]).creation_flags(0x0800_0000).output().ok()?;
    holder_in(&String::from_utf8_lossy(&out.stdout), port)
}

/// From `netstat -ano -p TCP`: the listener's process (the state's word is
/// in the system's language, so it is told by the remote address).
#[cfg(any(windows, test))]
fn holder_in(netstat: &str, port: u16) -> Option<u32> {
    let local = format!("127.0.0.1:{port}");
    netstat.lines().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.len() >= 5 && w[0] == "TCP" && w[1] == local && w[2] == "0.0.0.0:0").then(|| w[w.len() - 1].parse().ok()).flatten()
    })
}

#[cfg(unix)]
fn holder(port: u16) -> Option<u32> {
    let tcp = std::fs::read_to_string("/proc/net/tcp").ok()?;
    let inode = inode_in(&tcp, port)?;
    let want = format!("socket:[{inode}]");
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|p| {
        let pid: u32 = p.file_name().to_str()?.parse().ok()?;
        std::fs::read_dir(p.path().join("fd"))
            .ok()?
            .flatten()
            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t.to_string_lossy() == want))
            .then_some(pid)
    })
}

/// From /proc/net/tcp: the inode of the listener on 127.0.0.1:`port`.
#[cfg(any(unix, test))]
fn inode_in(tcp: &str, port: u16) -> Option<String> {
    let local = format!("0100007F:{port:04X}");
    tcp.lines().skip(1).find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.len() > 9 && w[1] == local && w[3] == "0A").then(|| w[9].to_owned())
    })
}

#[cfg(not(any(windows, unix)))]
fn holder(_port: u16) -> Option<u32> {
    None
}

/// Whether process `pid` is a Homeport window (swrc-gui, or the name an
/// update gave the program before it).
fn is_homeport(pid: u32) -> bool {
    exe_of(pid).is_some_and(|p| {
        let name = p.rsplit(['/', '\\']).next().unwrap_or("").to_lowercase();
        name.starts_with("swrc-gui")
    })
}

#[cfg(windows)]
fn exe_of(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut n) != 0;
        CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..n as usize]))
    }
}

#[cfg(unix)]
fn exe_of(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned())
}

#[cfg(not(any(windows, unix)))]
fn exe_of(_pid: u32) -> Option<String> {
    None
}

/// Ends the older window's process and what it started (a Prepare's swrc
/// and compilers; the caller made sure no game is being played).
fn end(pid: u32) {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    } else {
        let _ = std::process::Command::new("pkill").args(["-TERM", "-P", &pid.to_string()]).status();
        let mut c = std::process::Command::new("kill");
        c.args(["-TERM", &pid.to_string()]);
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let _ = c.status();
}

fn answer(l: TcpListener) {
    for s in l.incoming().flatten() {
        if RELEASED.load(Ordering::SeqCst) {
            return;
        }
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut line = String::new();
        let mut r = BufReader::new(&s);
        if r.read_line(&mut line).is_ok() && (line.as_bytes() == ASK || line.as_bytes() == CLOSE) {
            // Set before answering: the second window (and the test) may
            // look as soon as it has the answer.
            if line.as_bytes() == CLOSE {
                CLOSING.store(true, Ordering::SeqCst);
            } else {
                SHOW.store(true, Ordering::SeqCst);
            }
            let me = format!("{YES}\n{VERSION} {} {}\n", env!("CARGO_PKG_VERSION"), std::process::id());
            let _ = (&s).write_all(me.as_bytes());
            if let Some(c) = CONTEXT.get() {
                c.request_repaint();
            }
        }
    }
}

/// The window's context, so a request to show wakes it.
pub fn set_context(c: &eframe::egui::Context) {
    let _ = CONTEXT.set(c.clone());
}

/// Whether a second window asked this one to show itself (once).
pub fn take_show() -> bool {
    SHOW.swap(false, Ordering::SeqCst)
}

/// Whether a newer Homeport asked this window to close (once).
pub fn take_close() -> bool {
    CLOSING.swap(false, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_window_shows_the_first() {
        // A free port, then the first claim holds it.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        assert_eq!(claim_on(port, None), Start::First);
        let Start::Second(other) = claim_on(port, None) else { panic!("no answer") };
        assert_eq!(other.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert_eq!(other.pid, Some(std::process::id()));
        assert!(!other.is_older());
        assert!(take_show());
        assert!(!take_show());
        // A port held by something that isn't Homeport: go on.
        let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let p = other.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in other.incoming().flatten() {
                let _ = (&s).write_all(b"HTTP/1.0 400 nope\r\n");
            }
        });
        assert_eq!(claim_on(p, None), Start::First);
        // The first window closed, its process still there for a game: the
        // next one opens.
        release_on(port);
        let free = (0..50).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
        });
        RELEASED.store(false, Ordering::SeqCst);
        assert!(free);
    }

    #[test]
    fn a_restarted_window_waits_for_the_old_ones_place() {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        // The closing window: still answers for half a second.
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        l.set_nonblocking(true).unwrap();
        let old = std::thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_millis(500);
            while std::time::Instant::now() < until {
                if let Ok((s, _)) = l.accept() {
                    let _ = (&s).write_all(format!("{YES}\n{VERSION} 0.4.22 1\n").as_bytes());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let started = std::time::Instant::now();
        assert_eq!(claim_on(port, Some(Duration::from_secs(5))), Start::First);
        assert!(started.elapsed() >= Duration::from_millis(400));
        old.join().unwrap();
        // It holds the place now.
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(older("0.4.11", "0.4.17"));
        assert!(older("0.4.9", "0.4.10"));
        assert!(!older("0.4.17", "0.4.17"));
        assert!(!older("0.5.0", "0.4.17"));
        assert!(Other::default().is_older());
    }

    #[test]
    fn the_older_windows_process_is_found_by_its_port() {
        let netstat = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  \
            TCP    127.0.0.1:47823        127.0.0.1:50000        ESTABLISHED     77\r\n  \
            TCP    127.0.0.1:47823        0.0.0.0:0              ABH\u{d6}REN         4242\r\n  \
            TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       900\r\n";
        assert_eq!(holder_in(netstat, 47823), Some(4242));
        assert_eq!(holder_in(netstat, 47824), None);
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
            0: 0100007F:BACF 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123456 1 0000000000000000 100 0 0 10 0\n   \
            1: 0100007F:BACF 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 999 1 0000000000000000 100 0 0 10 0\n";
        assert_eq!(inode_in(tcp, 47823).as_deref(), Some("123456"));
        assert_eq!(inode_in(tcp, 80), None);
    }

    #[test]
    fn a_newer_window_closes_one_that_knows_how() {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        // A stand-in for a 0.4.17+ window: answers, and lets go of the port
        // when asked to close (as the window's frame does).
        let l = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).unwrap();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut line = String::new();
                let _ = BufReader::new(&s).read_line(&mut line);
                let _ = (&s).write_all(format!("{YES}\n{VERSION} 0.4.17 1\n").as_bytes());
                if line.as_bytes() == CLOSE {
                    return;
                }
            }
        });
        let Start::Second(other) = claim_on(port, None) else { panic!("no answer") };
        assert_eq!(other.version.as_deref(), Some("0.4.17"));
        assert!(replace_on(port, &other));
        // This one has the place now (left held: RELEASED is shared with
        // the other test).
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
    }
}
