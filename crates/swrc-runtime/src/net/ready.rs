//! Waiting for a socket with a limit, without losing what arrives.
//!
//! A receive that ends by its own timeout (SO_RCVTIMEO) is cancelled, and on
//! Windows a datagram that arrives at that moment is dropped: no later
//! receive sees it. A reader that ticks that way loses packets now and then
//! (a scan finds no network, a game packet never comes). So readers wait
//! here first and only then receive: waiting takes nothing from the socket.

use std::time::Duration;

/// The receive timeout of sockets read after [`readable`]: only a net for a
/// wakeup with nothing to read, long enough never to end a real receive.
pub const FALLBACK: Duration = Duration::from_millis(500);

/// Whether a receive on `s` would return at once (data, an error or the end
/// of the stream), waiting up to `limit` for it.
#[cfg(windows)]
pub fn readable(s: &impl std::os::windows::io::AsRawSocket, limit: Duration) -> bool {
    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, WSAPOLLFD, WSAPoll};
    let mut p = WSAPOLLFD {
        fd: s.as_raw_socket() as _,
        events: POLLRDNORM,
        revents: 0,
    };
    // SAFETY: one valid entry. (-1, a failed wait, counts as ready: the
    // receive reports the error.)
    unsafe { WSAPoll(&mut p, 1, limit.as_millis() as i32) != 0 }
}

#[cfg(unix)]
pub fn readable(s: &impl std::os::fd::AsRawFd, limit: Duration) -> bool {
    let mut p = libc::pollfd {
        fd: s.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: as above.
    unsafe { libc::poll(&mut p, 1, limit.as_millis() as i32) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;
    use std::time::Instant;

    /// Datagrams sent around the moment the wait ends all arrive.
    #[test]
    fn nothing_lost_at_the_tick() {
        const TICK: Duration = Duration::from_millis(20);
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(FALLBACK)).unwrap();
        let to = rx.local_addr().unwrap();
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        assert!(!readable(&rx, Duration::from_millis(1)));
        let sender = std::thread::spawn(move || {
            for i in 0..50u8 {
                std::thread::sleep(TICK);
                tx.send_to(&[i], to).unwrap();
            }
        });
        let mut got = Vec::new();
        let end = Instant::now() + Duration::from_secs(20);
        while got.len() < 50 && Instant::now() < end {
            let mut b = [0u8; 8];
            if readable(&rx, TICK) && rx.recv_from(&mut b).is_ok() {
                got.push(b[0]);
            }
        }
        sender.join().unwrap();
        assert_eq!(got, (0..50).collect::<Vec<u8>>());
    }
}
