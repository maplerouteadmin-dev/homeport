//! One Homeport window at a time. A second one (a second click on the
//! shortcut) brings the first to the front and closes: two windows could
//! each prepare the same game folder, or write the same saves, at once.
//! The first window holds a TCP port on 127.0.0.1 (freed by the system when
//! it closes or crashes, so nothing is left behind); a second one asks it to
//! show itself. Homeport's other ways of running (--launch from Steam, the
//! sync helper, --move-game, ...) don't open a window and aren't affected.
//! HOMEPORT_ALLOW_SECOND=1 lets a second window open (development).

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const ASK: &[u8] = b"HOMEPORT SHOW\n";
const YES: &str = "HOMEPORT OK";

/// The port (HOMEPORT_INSTANCE_PORT=N for tests).
fn port() -> u16 {
    std::env::var("HOMEPORT_INSTANCE_PORT").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(47823)
}

/// Set when a second window asked this one to show itself.
static SHOW: AtomicBool = AtomicBool::new(false);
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
    Second,
}

/// Claims the one window, or asks the window that has it to show itself.
pub fn claim() -> Start {
    claim_on(port())
}

fn claim_on(port: u16) -> Start {
    if std::env::var_os("HOMEPORT_ALLOW_SECOND").is_some() {
        return Start::First;
    }
    let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match TcpListener::bind(at) {
        Ok(l) => {
            std::thread::spawn(move || answer(l));
            Start::First
        }
        Err(_) if ask(at) => Start::Second,
        // Something else uses the port: no guard, as before.
        Err(_) => Start::First,
    }
}

/// Asks the window at `at` to show itself; whether a Homeport answered.
fn ask(at: SocketAddr) -> bool {
    let Ok(mut s) = TcpStream::connect_timeout(&at, Duration::from_secs(1)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    if s.write_all(ASK).is_err() {
        return false;
    }
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).is_ok() && line.trim() == YES
}

fn answer(l: TcpListener) {
    for s in l.incoming().flatten() {
        if RELEASED.load(Ordering::SeqCst) {
            return;
        }
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut line = String::new();
        let mut r = BufReader::new(&s);
        if r.read_line(&mut line).is_ok() && line.as_bytes() == ASK {
            // Set before answering: the second window (and the test) may
            // look as soon as it has the answer.
            SHOW.store(true, Ordering::SeqCst);
            let _ = (&s).write_all(format!("{YES}\n").as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_window_shows_the_first() {
        // A free port, then the first claim holds it.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        assert_eq!(claim_on(port), Start::First);
        assert_eq!(claim_on(port), Start::Second);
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
        assert_eq!(claim_on(p), Start::First);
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
}
