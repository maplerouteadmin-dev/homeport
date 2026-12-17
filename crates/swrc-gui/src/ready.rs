//! Waiting for a UDP socket with a limit, without losing what arrives (as
//! the runtime's `net/ready.rs`, which the launcher doesn't link). On
//! Windows a datagram that arrives just as a receive's own timeout ends it
//! is dropped, so a search could miss an answer. Waiting here first takes
//! nothing from the socket.

use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

/// Whether a receive on `s` would return at once, waiting up to `limit`.
#[cfg(windows)]
fn readable(s: &UdpSocket, limit: Duration) -> bool {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, WSAPOLLFD, WSAPoll};
    let mut p = WSAPOLLFD { fd: s.as_raw_socket() as _, events: POLLRDNORM, revents: 0 };
    // SAFETY: one valid entry. (-1, a failed wait, counts as ready: the
    // receive reports the error.)
    unsafe { WSAPoll(&mut p, 1, limit.as_millis() as i32) != 0 }
}

#[cfg(unix)]
fn readable(s: &UdpSocket, limit: Duration) -> bool {
    use std::os::fd::AsRawFd;
    let mut p = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: as above.
    unsafe { libc::poll(&mut p, 1, limit.as_millis() as i32) != 0 }
}

/// The next datagram, if one comes within `limit`. The socket's own timeout
/// should be [`FALLBACK`].
pub fn receive(s: &UdpSocket, buf: &mut [u8], limit: Duration) -> Option<(usize, SocketAddr)> {
    readable(s, limit).then(|| s.recv_from(buf).ok()).flatten()
}

/// Only for a wakeup with nothing to read.
pub const FALLBACK: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_then_receives() {
        let a = UdpSocket::bind("127.0.0.1:0").unwrap();
        a.set_read_timeout(Some(FALLBACK)).unwrap();
        let mut b = [0u8; 8];
        assert!(receive(&a, &mut b, Duration::from_millis(5)).is_none());
        UdpSocket::bind("127.0.0.1:0").unwrap().send_to(b"hi", a.local_addr().unwrap()).unwrap();
        assert_eq!(receive(&a, &mut b, Duration::from_secs(2)).unwrap().0, 2);
    }
}
