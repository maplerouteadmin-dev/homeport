//! The game's sockets (`bsd:u`) during local play, as host sockets. The
//! approach follows Project Dodo's `hle_vsock.cpp` (MIT): every guest
//! socket is a real socket on the same port, a thread per socket puts what
//! arrives in the socket's queue, and a datagram to a broadcast address goes
//! to each other node of the ldn network by unicast (a VPN carries no
//! broadcast, and two copies on one PC have none). Datagrams are only taken
//! from the network's nodes (with no network: from local addresses), so an
//! open port on a public network lets nobody in.
//!
//! Errors are Linux errno values (the SDK's numbering); option and flag
//! numbers are FreeBSD's, as the SDK passes them.

use super::{Net, is_local_address, log, ready};
use std::collections::{BTreeMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// errno (Linux numbering).
pub mod errno {
    pub const EBADF: i32 = 9;
    pub const EAGAIN: i32 = 11;
    pub const EACCES: i32 = 13;
    pub const EINVAL: i32 = 22;
    pub const EMFILE: i32 = 24;
    pub const EPIPE: i32 = 32;
    pub const ENOSYS: i32 = 38;
    pub const EDESTADDRREQ: i32 = 89;
    pub const EMSGSIZE: i32 = 90;
    pub const EPROTONOSUPPORT: i32 = 93;
    pub const EOPNOTSUPP: i32 = 95;
    pub const EAFNOSUPPORT: i32 = 97;
    pub const EADDRINUSE: i32 = 98;
    pub const EADDRNOTAVAIL: i32 = 99;
    pub const ENETDOWN: i32 = 100;
    pub const ENETUNREACH: i32 = 101;
    pub const ECONNABORTED: i32 = 103;
    pub const ECONNRESET: i32 = 104;
    pub const EISCONN: i32 = 106;
    pub const ENOTCONN: i32 = 107;
    pub const ETIMEDOUT: i32 = 110;
    pub const ECONNREFUSED: i32 = 111;
    pub const EHOSTUNREACH: i32 = 113;
    pub const EALREADY: i32 = 114;
    pub const EINPROGRESS: i32 = 115;
}
use errno::*;

pub const SOCK_STREAM: u32 = 1;
pub const SOCK_DGRAM: u32 = 2;
const SOCK_NONBLOCK: u32 = 0x2000_0000;
pub const MSG_PEEK: u32 = 0x2;
pub const MSG_DONTWAIT: u32 = 0x80;
pub const O_NONBLOCK: u32 = 0x800;
pub const SOL_SOCKET: u32 = 0xFFFF;
const SO_TYPE: u32 = 0x1008;
const SO_ERROR: u32 = 0x1007;
const SO_SNDBUF: u32 = 0x1001;
const SO_RCVBUF: u32 = 0x1002;
const SO_SNDTIMEO: u32 = 0x1005;
const SO_RCVTIMEO: u32 = 0x1006;
/// Nintendo's non-blocking option.
const SO_NONBLOCK: u32 = 0x1100;
const IPPROTO_TCP: u32 = 6;
const TCP_NODELAY: u32 = 1;
pub const POLLIN: u16 = 0x001;
pub const POLLPRI: u16 = 0x002;
pub const POLLOUT: u16 = 0x004;
pub const POLLERR: u16 = 0x008;
pub const POLLHUP: u16 = 0x010;
pub const POLLNVAL: u16 = 0x020;
pub const POLLRDNORM: u16 = 0x040;
pub const POLLWRNORM: u16 = POLLOUT;
pub const FIONREAD: u32 = 0x4004_667F;

const FD_FIRST: i32 = 3;
const FD_LIMIT: usize = 64;
const MAX_QUEUED: usize = 512;
const STREAM_BUFFER: usize = 256 * 1024;
/// How soon reader threads notice their socket was closed.
const READ_TICK: Duration = Duration::from_millis(20);

/// A host socket error as the guest's errno.
pub fn host_errno(e: &std::io::Error) -> i32 {
    #[cfg(windows)]
    if let Some(c) = e.raw_os_error() {
        let m = match c {
            10004 => Some(4),             // WSAEINTR
            10013 => Some(EACCES),        // WSAEACCES
            10022 => Some(EINVAL),        // WSAEINVAL
            10035 => Some(EAGAIN),        // WSAEWOULDBLOCK
            10036 => Some(EINPROGRESS),   // WSAEINPROGRESS
            10037 => Some(EALREADY),      // WSAEALREADY
            10040 => Some(EMSGSIZE),      // WSAEMSGSIZE
            10047 => Some(EAFNOSUPPORT),  // WSAEAFNOSUPPORT
            10048 => Some(EADDRINUSE),    // WSAEADDRINUSE
            10049 => Some(EADDRNOTAVAIL), // WSAEADDRNOTAVAIL
            10050 => Some(ENETDOWN),      // WSAENETDOWN
            10051 => Some(ENETUNREACH),   // WSAENETUNREACH
            10053 => Some(ECONNABORTED),  // WSAECONNABORTED
            10054 => Some(ECONNRESET),    // WSAECONNRESET
            10056 => Some(EISCONN),       // WSAEISCONN
            10057 => Some(ENOTCONN),      // WSAENOTCONN
            10060 => Some(ETIMEDOUT),     // WSAETIMEDOUT
            10061 => Some(ECONNREFUSED),  // WSAECONNREFUSED
            10065 => Some(EHOSTUNREACH),  // WSAEHOSTUNREACH
            _ => None,
        };
        if let Some(m) = m {
            return m;
        }
    }
    // Linux's own numbers are the SDK's.
    #[cfg(target_os = "linux")]
    if let Some(c) = e.raw_os_error() {
        return c;
    }
    match e.kind() {
        ErrorKind::AddrInUse => EADDRINUSE,
        ErrorKind::AddrNotAvailable => EADDRNOTAVAIL,
        ErrorKind::ConnectionRefused => ECONNREFUSED,
        ErrorKind::ConnectionReset => ECONNRESET,
        ErrorKind::ConnectionAborted => ECONNABORTED,
        ErrorKind::NotConnected => ENOTCONN,
        ErrorKind::TimedOut => ETIMEDOUT,
        ErrorKind::WouldBlock => EAGAIN,
        ErrorKind::BrokenPipe => EPIPE,
        ErrorKind::PermissionDenied => EACCES,
        ErrorKind::HostUnreachable => EHOSTUNREACH,
        ErrorKind::NetworkUnreachable => ENETUNREACH,
        _ => EINVAL,
    }
}

/// A BSD `sockaddr_in` (16 bytes: len, family 2, port and address in
/// network order).
pub fn parse_sockaddr(b: &[u8]) -> Option<SocketAddrV4> {
    if b.len() < 8 || (b[1] != 2 && b[1] != 0) {
        return None;
    }
    Some(SocketAddrV4::new(Ipv4Addr::new(b[4], b[5], b[6], b[7]), u16::from_be_bytes([b[2], b[3]])))
}

pub fn sockaddr(a: SocketAddrV4) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[0] = 16;
    s[1] = 2;
    s[2..4].copy_from_slice(&a.port().to_be_bytes());
    s[4..8].copy_from_slice(&a.ip().octets());
    s
}

enum Host {
    None,
    Udp(Arc<UdpSocket>),
    Tcp(Arc<TcpStream>),
    /// Listening (its accept thread holds the host socket).
    Listen,
    /// A non-blocking connect in progress.
    Connecting,
}

struct VSock {
    stream: bool,
    nonblock: bool,
    rcv_timeout: Option<Duration>,
    /// What the guest bound (its address as given, the real port).
    bound: Option<SocketAddrV4>,
    peer: Option<SocketAddrV4>,
    host: Host,
    /// Datagrams with their source.
    queue: VecDeque<(SocketAddrV4, Vec<u8>)>,
    data: VecDeque<u8>,
    eof: bool,
    accepted: VecDeque<(TcpStream, SocketAddrV4)>,
    /// SO_ERROR (a failed non-blocking connect).
    error: i32,
    /// Which reader thread serves it.
    epoch: u64,
}

impl VSock {
    fn new(stream: bool, nonblock: bool) -> Self {
        VSock {
            stream,
            nonblock,
            rcv_timeout: None,
            bound: None,
            peer: None,
            host: Host::None,
            queue: VecDeque::new(),
            data: VecDeque::new(),
            eof: false,
            accepted: VecDeque::new(),
            error: 0,
            epoch: 0,
        }
    }
    fn readable(&self) -> bool {
        !self.queue.is_empty() || !self.data.is_empty() || self.eof || !self.accepted.is_empty()
    }
    fn writable(&self) -> bool {
        match self.host {
            Host::Tcp(_) => !self.eof,
            Host::Connecting | Host::Listen => false,
            Host::None => !self.stream,
            Host::Udp(_) => true,
        }
    }
}

#[derive(Default)]
struct Table {
    socks: BTreeMap<i32, VSock>,
    next_gen: u64,
    /// Log budget: first datagrams per address and direction.
    seen: BTreeMap<(Ipv4Addr, u8), u32>,
    dropped_logged: u32,
    unknown_logged: Vec<(u32, u32)>,
}

impl Table {
    fn log_first(&mut self, ip: Ipv4Addr, dir: u8) -> bool {
        // `SWRC_VSOCK_TRACE=1`: every packet (for debugging online play).
        static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *ALL.get_or_init(|| std::env::var_os("SWRC_VSOCK_TRACE").is_some()) {
            return true;
        }
        if self.seen.len() > 64 {
            return false;
        }
        let n = self.seen.entry((ip, dir)).or_default();
        *n += 1;
        *n <= 4
    }
}

/// The guest's socket table (one per process, shared by every `bsd`
/// session).
#[derive(Default)]
pub struct Sockets {
    table: Mutex<Table>,
    cv: Condvar,
}

/// A receive's result: the bytes and where they came from.
pub type Received = (Vec<u8>, SocketAddrV4);

/// One `pollfd`: fd, events, revents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PollFd {
    pub fd: i32,
    pub events: u16,
    pub revents: u16,
}

impl Sockets {
    fn lock(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Waits until `f` gives an answer, `deadline` passes (None: never) or
    /// the process exits; re-checks at least every 50 ms.
    fn wait<T>(&self, deadline: Option<Instant>, exit: &AtomicBool, mut f: impl FnMut(&mut Table) -> Option<T>) -> Option<T> {
        let mut t = self.lock();
        loop {
            if let Some(r) = f(&mut t) {
                return Some(r);
            }
            if exit.load(Ordering::SeqCst) {
                return None;
            }
            let mut slice = Duration::from_millis(50);
            if let Some(d) = deadline {
                let now = Instant::now();
                if now >= d {
                    return None;
                }
                slice = slice.min(d - now);
            }
            t = self.cv.wait_timeout(t, slice).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Socket(domain, type, protocol) -> fd.
    pub fn socket(&self, domain: u32, ty: u32, _protocol: u32) -> Result<i32, i32> {
        if domain != 2 {
            return Err(EAFNOSUPPORT);
        }
        let stream = match ty & 0x0FFF_FFFF {
            SOCK_STREAM => true,
            SOCK_DGRAM => false,
            _ => return Err(EPROTONOSUPPORT),
        };
        let mut t = self.lock();
        if t.socks.len() >= FD_LIMIT {
            return Err(EMFILE);
        }
        let fd = (FD_FIRST..).find(|fd| !t.socks.contains_key(fd)).unwrap();
        t.socks.insert(fd, VSock::new(stream, ty & SOCK_NONBLOCK != 0));
        Ok(fd)
    }

    pub fn close(&self, fd: i32) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.remove(&fd).ok_or(EBADF)?;
        shut(&s);
        self.cv.notify_all();
        Ok(0)
    }

    /// Closes every socket (ldn Finalize).
    pub fn reset(&self) {
        let mut t = self.lock();
        for s in t.socks.values() {
            shut(s);
        }
        *t = Table {
            next_gen: t.next_gen,
            ..Table::default()
        };
        self.cv.notify_all();
    }

    /// Bind(fd, address).
    pub fn bind(&self, net: &Arc<Net>, fd: i32, addr: SocketAddrV4) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        if s.bound.is_some() {
            return Err(EINVAL);
        }
        if s.stream {
            s.bound = Some(addr);
            return Ok(0);
        }
        drop(t);
        open_udp(net, fd, addr)?;
        Ok(0)
    }

    pub fn listen(&self, net: &Arc<Net>, fd: i32) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        if !s.stream {
            return Err(EOPNOTSUPP);
        }
        if matches!(s.host, Host::Listen) {
            return Ok(0);
        }
        let want = s.bound.unwrap_or(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
        let l = TcpListener::bind((host_bind_ip(net, *want.ip()), want.port())).map_err(|e| host_errno(&e))?;
        l.set_nonblocking(true).map_err(|e| host_errno(&e))?;
        let port = l.local_addr().map(|a| a.port()).unwrap_or(want.port());
        s.bound = Some(SocketAddrV4::new(*want.ip(), port));
        let l = Arc::new(l);
        s.host = Host::Listen;
        t.next_gen += 1;
        let epoch = t.next_gen;
        t.socks.get_mut(&fd).unwrap().epoch = epoch;
        let net = net.clone();
        std::thread::spawn(move || accept_loop(&net, fd, epoch, &l));
        Ok(0)
    }

    /// Connect: a datagram socket just remembers its peer; a stream socket
    /// connects (in the background when non-blocking: EINPROGRESS).
    /// Ok(None): the caller waits with [`Sockets::wait_connected`].
    pub fn connect(&self, net: &Arc<Net>, fd: i32, addr: SocketAddrV4) -> Result<Option<i32>, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        if !s.stream {
            s.peer = Some(addr);
            let unbound = matches!(s.host, Host::None);
            drop(t);
            if unbound {
                open_udp(net, fd, SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
            }
            return Ok(Some(0));
        }
        match s.host {
            Host::Tcp(_) => return Err(EISCONN),
            Host::Connecting => return Err(EALREADY),
            Host::Listen => return Err(EINVAL),
            _ => {}
        }
        if !is_allowed_target(net, *addr.ip()) {
            return Err(ENETUNREACH);
        }
        s.host = Host::Connecting;
        s.peer = Some(addr);
        let nonblock = s.nonblock;
        let net2 = net.clone();
        std::thread::spawn(move || {
            // SWRC_ONLINE_HTTPS_PORT=N: the game's port-443 connections go to
            // port N (a test server on a machine where 443 needs root).
            let mut to = addr;
            if to.port() == 443 {
                if let Some(p) = std::env::var("SWRC_ONLINE_HTTPS_PORT").ok().and_then(|v| v.trim().parse::<u16>().ok()) {
                    to.set_port(p);
                }
            }
            let r = TcpStream::connect_timeout(&to.into(), Duration::from_secs(5));
            net2.socks.connected(&net2, fd, r);
        });
        if nonblock { Err(EINPROGRESS) } else { Ok(None) }
    }

    /// A background connect finished.
    fn connected(&self, net: &Arc<Net>, fd: i32, r: std::io::Result<TcpStream>) {
        let mut t = self.lock();
        t.next_gen += 1;
        let epoch = t.next_gen;
        let Some(s) = t.socks.get_mut(&fd).filter(|s| matches!(s.host, Host::Connecting)) else {
            return;
        };
        match r {
            Ok(c) => {
                let _ = c.set_read_timeout(Some(ready::FALLBACK));
                let _ = c.set_write_timeout(Some(Duration::from_millis(500)));
                if let Ok(SocketAddr::V4(a)) = c.local_addr() {
                    s.bound = Some(a);
                }
                let c = Arc::new(c);
                s.host = Host::Tcp(c.clone());
                s.epoch = epoch;
                let net = net.clone();
                std::thread::spawn(move || tcp_reader(&net, fd, epoch, &c));
            }
            Err(e) => {
                s.error = host_errno(&e);
                s.host = Host::None;
                s.eof = true;
            }
        }
        self.cv.notify_all();
    }

    /// Waits for a blocking stream connect.
    pub fn wait_connected(&self, fd: i32, exit: &AtomicBool) -> Result<i32, i32> {
        self.wait(None, exit, |t| match t.socks.get_mut(&fd) {
            None => Some(Err(EBADF)),
            Some(s) => match s.host {
                Host::Connecting => None,
                Host::Tcp(_) => Some(Ok(0)),
                _ => Some(Err(match std::mem::take(&mut s.error) {
                    0 => ECONNREFUSED,
                    e => e,
                })),
            },
        })
        .unwrap_or(Err(ETIMEDOUT))
    }

    /// Send / SendTo / Write.
    pub fn send(&self, net: &Arc<Net>, fd: i32, data: &[u8], to: Option<SocketAddrV4>) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        if s.stream {
            let Host::Tcp(c) = &s.host else { return Err(ENOTCONN) };
            let c = c.clone();
            drop(t);
            return (&*c).write_all(data).map(|_| data.len() as i32).map_err(|e| host_errno(&e));
        }
        let dest = nat_out(to.or(s.peer).ok_or(EDESTADDRREQ)?);
        if crate::services::ocw::active().is_some() && !is_allowed_target(net, *dest.ip()) {
            return Err(ENETUNREACH);
        }
        if data.len() > 0xFFE0 {
            return Err(EMSGSIZE);
        }
        let unbound = matches!(s.host, Host::None);
        drop(t);
        if unbound {
            open_udp(net, fd, SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
        }
        // The network first (its lock is never taken inside the table's).
        let lan = net.lan();
        let (own, mask) = lan.as_ref().map(|l| l.ipv4()).unwrap_or((0, 0));
        let peers = lan.as_ref().map(|l| l.peer_addresses()).unwrap_or_default();
        let mut t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        let Host::Udp(u) = &s.host else { return Err(EBADF) };
        let (u, from_port) = (u.clone(), s.bound.map(|b| b.port()).unwrap_or(0));
        let ip = u32::from(*dest.ip());
        let broadcast = ip == u32::MAX || (own != 0 && mask != 0 && ip == (own & mask) | !mask);
        // To this machine's own address: the game's own sockets on that port
        // get it; with none, another program here (the Homeport server on
        // this machine's address) gets it through the network.
        let own_addr = own != 0 && ip == own && t.socks.values().any(|v| !v.stream && v.bound.is_some_and(|b| b.port() == dest.port()));
        let targets: Vec<Ipv4Addr> = if broadcast {
            peers.clone()
        } else if own_addr {
            Vec::new()
        } else {
            vec![*dest.ip()]
        };
        // This machine hears its own broadcasts, and what it sends itself.
        if broadcast || own_addr {
            let src = SocketAddrV4::new(Ipv4Addr::from(own), from_port);
            for v in t.socks.values_mut() {
                if !v.stream && v.bound.is_some_and(|b| b.port() == dest.port()) && v.queue.len() < MAX_QUEUED {
                    v.queue.push_back((src, data.to_vec()));
                }
            }
            self.cv.notify_all();
        }
        let log_it = targets.iter().any(|ip| t.log_first(*ip, 0)) || (broadcast && t.log_first(Ipv4Addr::BROADCAST, 0));
        drop(t);
        let mut result = Ok(data.len() as i32);
        let mut sent = Vec::new();
        for ip in &targets {
            match u.send_to(data, SocketAddrV4::new(*ip, dest.port())) {
                Ok(_) => sent.push(ip.to_string()),
                Err(e) => {
                    sent.push(format!("{ip} (error {e})"));
                    // An address this machine has no route to: on a real
                    // network the packet would just be lost (games try
                    // several addresses for a player and expect some to
                    // fail), so it is dropped rather than failing the send.
                    let unreachable = matches!(e.raw_os_error(), Some(10051 | 10065 | 101 | 113))
                        || matches!(e.kind(), ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable);
                    if !broadcast && !unreachable {
                        result = Err(host_errno(&e));
                    }
                }
            }
        }
        if log_it {
            log(format!(
                "vsock: fd {fd} sent {} bytes to {dest}{}: {}{}",
                data.len(),
                if broadcast {
                    " (broadcast: by unicast to each node)"
                } else if own_addr {
                    " (this machine)"
                } else {
                    ""
                },
                if sent.is_empty() { "no other node yet".to_string() } else { sent.join(", ") },
                dump(data)
            ));
        }
        result
    }

    /// A receive that does not wait: Ok(Some) data, Ok(None) nothing yet
    /// (the caller waits unless the socket or call is non-blocking).
    pub fn try_recv(&self, fd: i32, max: usize, flags: u32) -> Result<Option<Received>, i32> {
        let mut t = self.lock();
        take(&mut t, fd, max, flags)
    }

    /// Whether a receive on `fd` waits, and for how long (None: no limit).
    pub fn recv_mode(&self, fd: i32, flags: u32) -> Result<(bool, Option<Duration>), i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        Ok((!s.nonblock && flags & MSG_DONTWAIT == 0, s.rcv_timeout))
    }

    /// A receive that waits (in a blocking service reply).
    pub fn wait_recv(&self, fd: i32, max: usize, flags: u32, timeout: Option<Duration>, exit: &AtomicBool) -> Result<Received, i32> {
        let deadline = timeout.map(|d| Instant::now() + d);
        self.wait(deadline, exit, |t| take(t, fd, max, flags).transpose()).unwrap_or(Err(EAGAIN))
    }

    /// Poll without waiting: the ready count and every entry's revents.
    pub fn poll_now(&self, fds: &mut [PollFd]) -> i32 {
        let t = self.lock();
        poll_table(&t, fds)
    }

    /// Poll that waits up to `timeout_ms` (negative: no limit).
    pub fn wait_poll(&self, mut fds: Vec<PollFd>, timeout_ms: i32, exit: &AtomicBool) -> (i32, Vec<PollFd>) {
        let deadline = (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
        let n = self
            .wait(deadline, exit, |t| {
                let n = poll_table(t, &mut fds);
                (n > 0).then_some(n)
            })
            .unwrap_or(0);
        (n, fds)
    }

    /// Accept without waiting: Ok(None) when nobody is waiting.
    pub fn try_accept(&self, net: &Arc<Net>, fd: i32) -> Result<Option<(i32, SocketAddrV4)>, i32> {
        let mut t = self.lock();
        accept_one(net, &mut t, fd)
    }

    pub fn accept_mode(&self, fd: i32) -> Result<bool, i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        if !matches!(s.host, Host::Listen) {
            return Err(EINVAL);
        }
        Ok(!s.nonblock)
    }

    pub fn wait_accept(&self, net: &Arc<Net>, fd: i32, exit: &AtomicBool) -> Result<(i32, SocketAddrV4), i32> {
        self.wait(None, exit, |t| accept_one(net, t, fd).transpose()).unwrap_or(Err(EAGAIN))
    }

    pub fn sockname(&self, fd: i32) -> Result<SocketAddrV4, i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        Ok(s.bound.unwrap_or(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
    }

    pub fn peername(&self, fd: i32) -> Result<SocketAddrV4, i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        s.peer.ok_or(ENOTCONN)
    }

    pub fn fcntl(&self, fd: i32, cmd: i32, arg: u32) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        match cmd {
            3 => Ok(if s.nonblock { O_NONBLOCK as i32 } else { 0 }),
            4 => {
                s.nonblock = arg & O_NONBLOCK != 0;
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    pub fn setsockopt(&self, fd: i32, level: u32, name: u32, value: &[u8]) -> Result<i32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        let u32v = || value.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0);
        match (level, name) {
            (SOL_SOCKET, SO_NONBLOCK) => s.nonblock = u32v() != 0,
            (SOL_SOCKET, SO_RCVTIMEO) => {
                // struct timeval: two 64-bit fields (or two 32-bit ones).
                let (sec, usec) = if value.len() >= 16 {
                    (
                        u64::from_le_bytes(value[0..8].try_into().unwrap()),
                        u64::from_le_bytes(value[8..16].try_into().unwrap()),
                    )
                } else {
                    (
                        u32v() as u64,
                        value.get(4..8).map(|b| u32::from_le_bytes(b.try_into().unwrap())).unwrap_or(0) as u64,
                    )
                };
                let d = Duration::from_secs(sec) + Duration::from_micros(usec);
                s.rcv_timeout = (!d.is_zero()).then_some(d);
            }
            (IPPROTO_TCP, TCP_NODELAY) => {
                if let Host::Tcp(c) = &s.host {
                    let _ = c.set_nodelay(u32v() != 0);
                }
            }
            // SO_REUSEADDR, SO_BROADCAST, buffers, SO_SNDTIMEO, linger...:
            // host sockets have what local play needs.
            _ => {
                if !t.unknown_logged.contains(&(level, name)) && t.unknown_logged.len() < 32 {
                    t.unknown_logged.push((level, name));
                    log(format!("vsock: SetSockOpt(level 0x{level:x}, option 0x{name:x}, {value:02x?}) accepted"));
                }
            }
        }
        Ok(0)
    }

    pub fn getsockopt(&self, fd: i32, level: u32, name: u32) -> Result<u32, i32> {
        let mut t = self.lock();
        let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
        Ok(match (level, name) {
            (SOL_SOCKET, SO_TYPE) => {
                if s.stream {
                    SOCK_STREAM
                } else {
                    SOCK_DGRAM
                }
            }
            (SOL_SOCKET, SO_ERROR) => std::mem::take(&mut s.error) as u32,
            (SOL_SOCKET, SO_NONBLOCK) => s.nonblock as u32,
            (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => 0x10000,
            (SOL_SOCKET, SO_RCVTIMEO | SO_SNDTIMEO) => 0,
            _ => {
                log(format!("vsock: GetSockOpt(level 0x{level:x}, option 0x{name:x}) answered 0"));
                0
            }
        })
    }

    /// FIONREAD: bytes waiting.
    pub fn pending(&self, fd: i32) -> Result<u32, i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        Ok(if s.stream {
            s.data.len() as u32
        } else {
            s.queue.front().map(|d| d.1.len() as u32).unwrap_or(0)
        })
    }

    pub fn shutdown(&self, fd: i32, how: i32) -> Result<i32, i32> {
        let t = self.lock();
        let s = t.socks.get(&fd).ok_or(EBADF)?;
        if let Host::Tcp(c) = &s.host {
            let _ = c.shutdown(match how {
                0 => Shutdown::Read,
                1 => Shutdown::Write,
                _ => Shutdown::Both,
            });
        } else if s.stream {
            return Err(ENOTCONN);
        }
        Ok(0)
    }

    /// How many sockets are open (tests, the F1 page).
    pub fn count(&self) -> usize {
        self.lock().socks.len()
    }
}

fn shut(s: &VSock) {
    if let Host::Tcp(c) = &s.host {
        let _ = c.shutdown(Shutdown::Both);
    }
}

/// What a guest bind becomes on the host: the configured address when one
/// is set (two copies on one PC), else what the guest asked.
fn host_bind_ip(net: &Net, guest: Ipv4Addr) -> Ipv4Addr {
    match net.settings.ip {
        Some(ip) => alias_real(ip),
        None => {
            let own = net.lan().map(|l| Ipv4Addr::from(l.ipv4().0));
            if guest.is_unspecified() || Some(guest) == own {
                guest
            } else {
                Ipv4Addr::UNSPECIFIED
            }
        }
    }
}

/// Whether game traffic may go to `ip`: a local address.
fn is_allowed_target(_net: &Net, ip: Ipv4Addr) -> bool {
    // OpenCourse World mode (SMM2): OCW's addresses only, and the local
    // network as offline.
    if let Some(ocw) = crate::services::ocw::active() {
        return is_local_address(ip) || ocw.allows(ip);
    }
    // Online, the game reaches the Homeport server and other players
    // (addresses it got from the server), as a console reaches the internet.
    is_local_address(ip) || crate::services::sdk::online()
}

/// Opens the host UDP socket behind `fd` and its reader.
fn open_udp(net: &Arc<Net>, fd: i32, want: SocketAddrV4) -> Result<(), i32> {
    let ip = host_bind_ip(net, *want.ip());
    // A port the game closed a moment ago may still be held by its reader.
    let end = Instant::now() + Duration::from_millis(80);
    let u = loop {
        match UdpSocket::bind((ip, want.port())) {
            Ok(u) => break u,
            Err(e) if e.kind() == ErrorKind::AddrInUse && want.port() != 0 && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => {
                log(format!("vsock: cannot bind UDP {ip}:{}: {e}", want.port()));
                return Err(host_errno(&e));
            }
        }
    };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(ready::FALLBACK));
    let port = u.local_addr().map(|a| a.port()).unwrap_or(want.port());
    let u = Arc::new(u);
    let mut t = net.socks.lock();
    t.next_gen += 1;
    let epoch = t.next_gen;
    let Some(s) = t.socks.get_mut(&fd) else { return Err(EBADF) };
    s.host = Host::Udp(u.clone());
    s.bound = Some(SocketAddrV4::new(*want.ip(), port));
    s.epoch = epoch;
    drop(t);
    log(format!("vsock: fd {fd} is UDP port {port} on {ip}"));
    let net = net.clone();
    std::thread::spawn(move || udp_reader(&net, fd, epoch, &u));
    Ok(())
}

/// `SWRC_VSOCK_TRACE=2`: a datagram's bytes, for the log.
fn dump(data: &[u8]) -> String {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("SWRC_VSOCK_TRACE").is_ok_and(|v| v.trim() == "2")) {
        return String::new();
    }
    let hex: String = data.iter().take(1600).map(|b| format!("{b:02x}")).collect();
    format!(" [{hex}]")
}

/// `SWRC_ADDR_ALIAS=game=real,...` (testing several copies on one PC): the
/// game sees `game` addresses while its sockets use `real` ones. Copies on
/// one PC otherwise share loopback addresses, which Nintendo's network
/// library treats as this console itself; the server needs the same table
/// (`SWRC_NEX_ALIAS`, real=game) so the addresses it reports match.
fn aliases() -> &'static [(Ipv4Addr, Ipv4Addr)] {
    static A: std::sync::OnceLock<Vec<(Ipv4Addr, Ipv4Addr)>> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        let v = std::env::var("SWRC_ADDR_ALIAS").unwrap_or_default();
        v.split(',')
            .filter_map(|e| {
                let (g, r) = e.trim().split_once('=')?;
                Some((g.trim().parse().ok()?, r.trim().parse().ok()?))
            })
            .collect()
    })
}

/// The real address behind a game address.
pub fn alias_real(ip: Ipv4Addr) -> Ipv4Addr {
    aliases().iter().find(|(g, _)| *g == ip).map_or(ip, |(_, r)| *r)
}

/// The game address of a real one.
fn alias_game(ip: Ipv4Addr) -> Ipv4Addr {
    aliases().iter().find(|(_, r)| *r == ip).map_or(ip, |(g, _)| *g)
}

/// The NAT check's ports (primary and secondary, both pairs).
const NAT_PORTS: [u16; 4] = [10025, 10125, 33334, 33335];

/// The virtual NAT check addresses (`online::NAT1_VIRTUAL`/`NAT2_VIRTUAL`,
/// a LAN server): (server address, second address's port offset).
fn nat_virtual() -> Option<(Ipv4Addr, u16)> {
    crate::services::online::nat_virtual_offset().map(|off| (crate::services::online::server(), off))
}

/// A packet to a virtual NAT check address goes to the server's NAT check
/// port (the second address's at the offset).
fn nat_out(to: SocketAddrV4) -> SocketAddrV4 {
    use crate::services::online::{NAT1_VIRTUAL, NAT2_VIRTUAL};
    match nat_virtual() {
        Some((server, _)) if NAT_PORTS.contains(&to.port()) && *to.ip() == NAT1_VIRTUAL => SocketAddrV4::new(server, to.port()),
        Some((server, off)) if NAT_PORTS.contains(&to.port()) && *to.ip() == NAT2_VIRTUAL => SocketAddrV4::new(server, to.port() + off),
        _ => SocketAddrV4::new(alias_real(*to.ip()), to.port()),
    }
}

/// A packet from the server's NAT check ports comes from the virtual
/// addresses.
fn nat_in(from: SocketAddrV4) -> SocketAddrV4 {
    use crate::services::online::{NAT1_VIRTUAL, NAT2_VIRTUAL};
    match nat_virtual() {
        Some((server, _)) if *from.ip() == server && NAT_PORTS.contains(&from.port()) => SocketAddrV4::new(NAT1_VIRTUAL, from.port()),
        Some((server, off)) if *from.ip() == server && NAT_PORTS.iter().any(|p| p + off == from.port()) => {
            SocketAddrV4::new(NAT2_VIRTUAL, from.port() - off)
        }
        _ => SocketAddrV4::new(alias_game(*from.ip()), from.port()),
    }
}

fn udp_reader(net: &Arc<Net>, fd: i32, epoch: u64, u: &UdpSocket) {
    let mut buf = vec![0u8; 0x10000];
    let alive = |t: &Table| t.socks.get(&fd).is_some_and(|s| s.epoch == epoch);
    loop {
        if !ready::readable(u, READ_TICK) {
            if !alive(&net.socks.lock()) {
                return;
            }
            continue;
        }
        let (n, from) = match u.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(a))) => (n, nat_in(a)),
            Ok(_) => continue,
            Err(_) => {
                // Windows' report of an earlier datagram nobody took.
                if !alive(&net.socks.lock()) {
                    return;
                }
                continue;
            }
        };
        // Only the network's nodes (and this machine); with no network,
        // local addresses.
        let lan = net.lan();
        let ok = match &lan {
            Some(l) if l.in_network() => {
                let own = Ipv4Addr::from(l.ipv4().0);
                *from.ip() == own || l.peer_addresses().contains(from.ip())
            }
            _ => is_local_address(*from.ip()) || crate::services::sdk::online(),
        };
        let mut t = net.socks.lock();
        if !alive(&t) {
            return;
        }
        if !ok {
            if t.dropped_logged < 4 {
                t.dropped_logged += 1;
                log(format!("vsock: fd {fd}: dropped {n} bytes from a source that is not a node of the network"));
            }
            continue;
        }
        let first = t.log_first(*from.ip(), 1);
        let s = t.socks.get_mut(&fd).unwrap();
        if let Some(p) = s.peer
            && p != from
        {
            continue;
        }
        if s.queue.len() < MAX_QUEUED {
            s.queue.push_back((from, buf[..n].to_vec()));
        }
        if first {
            log(format!("vsock: fd {fd} got {n} bytes from {from}{}", dump(&buf[..n])));
        }
        net.socks.cv.notify_all();
    }
}

fn tcp_reader(net: &Arc<Net>, fd: i32, epoch: u64, c: &TcpStream) {
    let mut buf = vec![0u8; 0x4000];
    loop {
        {
            let t = net.socks.lock();
            match t.socks.get(&fd) {
                Some(s) if s.epoch == epoch => {
                    if s.data.len() >= STREAM_BUFFER {
                        drop(t);
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                }
                _ => return,
            }
        }
        if !ready::readable(c, READ_TICK) {
            continue;
        }
        let r = (&*c).read(&mut buf);
        let mut t = net.socks.lock();
        let Some(s) = t.socks.get_mut(&fd).filter(|s| s.epoch == epoch) else { return };
        match r {
            Ok(0) => {
                s.eof = true;
                net.socks.cv.notify_all();
                return;
            }
            Ok(n) => {
                s.data.extend(&buf[..n]);
                net.socks.cv.notify_all();
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => {
                s.error = host_errno(&e);
                s.eof = true;
                net.socks.cv.notify_all();
                return;
            }
        }
    }
}

fn accept_loop(net: &Arc<Net>, fd: i32, epoch: u64, l: &TcpListener) {
    loop {
        {
            let t = net.socks.lock();
            if !t.socks.get(&fd).is_some_and(|s| s.epoch == epoch) {
                return;
            }
        }
        match l.accept() {
            Ok((c, SocketAddr::V4(peer))) if is_local_address(*peer.ip()) => {
                let mut t = net.socks.lock();
                if let Some(s) = t.socks.get_mut(&fd)
                    && s.accepted.len() < 16
                {
                    s.accepted.push_back((c, peer));
                }
                net.socks.cv.notify_all();
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn accept_one(net: &Arc<Net>, t: &mut Table, fd: i32) -> Result<Option<(i32, SocketAddrV4)>, i32> {
    let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
    if !matches!(s.host, Host::Listen) {
        return Err(EINVAL);
    }
    let Some((c, peer)) = s.accepted.pop_front() else { return Ok(None) };
    if t.socks.len() >= FD_LIMIT {
        return Err(EMFILE);
    }
    let new = (FD_FIRST..).find(|fd| !t.socks.contains_key(fd)).unwrap();
    let _ = c.set_nonblocking(false);
    let _ = c.set_read_timeout(Some(ready::FALLBACK));
    let _ = c.set_write_timeout(Some(Duration::from_millis(500)));
    let mut v = VSock::new(true, false);
    if let Ok(SocketAddr::V4(a)) = c.local_addr() {
        v.bound = Some(a);
    }
    v.peer = Some(peer);
    let c = Arc::new(c);
    v.host = Host::Tcp(c.clone());
    t.next_gen += 1;
    v.epoch = t.next_gen;
    let epoch = v.epoch;
    t.socks.insert(new, v);
    let net = net.clone();
    std::thread::spawn(move || tcp_reader(&net, new, epoch, &c));
    Ok(Some((new, peer)))
}

/// Takes what is waiting on `fd` (up to `max` bytes; the rest of a
/// datagram is lost, as with a real socket).
fn take(t: &mut Table, fd: i32, max: usize, flags: u32) -> Result<Option<Received>, i32> {
    let s = t.socks.get_mut(&fd).ok_or(EBADF)?;
    let peek = flags & MSG_PEEK != 0;
    if s.stream {
        if !s.data.is_empty() {
            let n = s.data.len().min(max);
            let v: Vec<u8> = if peek {
                s.data.iter().take(n).copied().collect()
            } else {
                s.data.drain(..n).collect()
            };
            return Ok(Some((v, s.peer.unwrap_or(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))));
        }
        if s.eof {
            let e = std::mem::take(&mut s.error);
            return if e != 0 {
                Err(e)
            } else {
                Ok(Some((Vec::new(), SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))))
            };
        }
        if !matches!(s.host, Host::Tcp(_) | Host::Connecting) {
            return Err(ENOTCONN);
        }
        return Ok(None);
    }
    let Some(d) = (if peek { s.queue.front().cloned() } else { s.queue.pop_front() }) else {
        return Ok(None);
    };
    let (from, mut data) = d;
    data.truncate(max);
    if !peek && t.log_first(*from.ip(), 2) {
        log(format!("vsock: fd {fd}: the game read {} bytes from {from}{}", data.len(), if dump(&[]).is_empty() { String::new() } else { format!(" (from {})", crate::crash::backtrace_text()) }));
    }
    Ok(Some((data, from)))
}

fn poll_table(t: &Table, fds: &mut [PollFd]) -> i32 {
    let mut n = 0;
    for p in fds.iter_mut() {
        p.revents = 0;
        if p.fd < 0 {
            continue;
        }
        match t.socks.get(&p.fd) {
            None => p.revents = POLLNVAL,
            Some(s) => {
                if s.readable() {
                    p.revents |= p.events & (POLLIN | POLLRDNORM);
                }
                if s.writable() {
                    p.revents |= p.events & POLLWRNORM;
                }
                if s.error != 0 {
                    p.revents |= POLLERR;
                }
                if s.stream && s.eof {
                    p.revents |= POLLHUP;
                }
            }
        }
        if p.revents != 0 {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::NetSettings;

    fn net() -> Arc<Net> {
        Net::new(
            NetSettings {
                enabled: true,
                ip: Some(Ipv4Addr::LOCALHOST),
                peers: vec![],
                port: 0,
            },
            None,
            vec![],
        )
    }
    static NO_EXIT: AtomicBool = AtomicBool::new(false);

    #[test]
    fn udp_echo_and_nonblocking() {
        let n = net();
        let s = &n.socks;
        let a = s.socket(2, SOCK_DGRAM, 17).unwrap();
        let b = s.socket(2, SOCK_DGRAM | SOCK_NONBLOCK, 17).unwrap();
        assert_eq!((a, b), (3, 4));
        s.bind(&n, a, SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        s.bind(&n, b, SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let pa = s.sockname(a).unwrap().port();
        assert_ne!(pa, 0);
        // Nothing yet: a non-blocking socket says EAGAIN, a blocking wait times out.
        assert_eq!(s.try_recv(b, 100, 0), Ok(None));
        assert_eq!(s.recv_mode(b, 0), Ok((false, None)));
        assert_eq!(s.recv_mode(a, MSG_DONTWAIT), Ok((false, None)));
        let t = Instant::now();
        assert_eq!(s.wait_recv(a, 100, 0, Some(Duration::from_millis(30)), &NO_EXIT), Err(EAGAIN));
        assert!(t.elapsed() >= Duration::from_millis(25));
        // b -> a, then a echoes back.
        assert_eq!(s.send(&n, b, b"ping", Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pa))), Ok(4));
        let (d, from) = s.wait_recv(a, 100, 0, Some(Duration::from_secs(2)), &NO_EXIT).unwrap();
        assert_eq!(d, b"ping");
        s.send(&n, a, b"pong", Some(from)).unwrap();
        let mut p = vec![
            PollFd {
                fd: b,
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: 99,
                events: POLLIN,
                revents: 0,
            },
        ];
        let (k, p1) = s.wait_poll(p[..1].to_vec(), 2000, &NO_EXIT);
        assert_eq!((k, p1[0].revents), (1, POLLIN));
        let mut p2 = p.clone();
        assert_eq!(s.poll_now(&mut p2), 2);
        assert_eq!(p2[1].revents, POLLNVAL);
        assert_eq!(s.pending(b), Ok(4));
        let (d, _) = s.try_recv(b, 2, MSG_PEEK).unwrap().unwrap();
        assert_eq!(d, b"po");
        let (d, _) = s.try_recv(b, 100, 0).unwrap().unwrap();
        assert_eq!(d, b"pong");
        // Poll with a timeout and nothing ready.
        p.truncate(1);
        let t = Instant::now();
        assert_eq!(s.wait_poll(p, 40, &NO_EXIT).0, 0);
        assert!(t.elapsed() >= Duration::from_millis(35));
        assert_eq!(s.close(a), Ok(0));
        assert_eq!(s.close(a), Err(EBADF));
        s.reset();
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn tcp_connect_accept_send_recv() {
        let n = net();
        let s = &n.socks;
        let l = s.socket(2, SOCK_STREAM, 6).unwrap();
        s.bind(&n, l, SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        s.listen(&n, l).unwrap();
        let port = s.sockname(l).unwrap().port();
        assert_eq!(s.try_accept(&n, l), Ok(None));
        let c = s.socket(2, SOCK_STREAM, 6).unwrap();
        assert_eq!(s.connect(&n, c, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)), Ok(None));
        assert_eq!(s.wait_connected(c, &NO_EXIT), Ok(0));
        let (a, peer) = s.wait_accept(&n, l, &NO_EXIT).unwrap();
        assert_eq!(*peer.ip(), Ipv4Addr::LOCALHOST);
        assert_eq!(s.send(&n, c, b"hello", None), Ok(5));
        let (d, _) = s.wait_recv(a, 100, 0, Some(Duration::from_secs(2)), &NO_EXIT).unwrap();
        assert_eq!(d, b"hello");
        s.close(c).unwrap();
        // The other side sees the end of the stream.
        let (d, _) = s.wait_recv(a, 100, 0, Some(Duration::from_secs(2)), &NO_EXIT).unwrap();
        assert!(d.is_empty());
        // A refused connect.
        let r = s.socket(2, SOCK_STREAM | SOCK_NONBLOCK, 6).unwrap();
        s.close(l).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(s.connect(&n, r, SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)), Err(EINPROGRESS));
        assert!(s.wait_connected(r, &NO_EXIT).is_err());
    }

    #[test]
    fn sockaddr_round_trip() {
        let a = SocketAddrV4::new(Ipv4Addr::new(192, 168, 1, 5), 49152);
        let b = sockaddr(a);
        assert_eq!(&b[..8], &[16, 2, 0xC0, 0x00, 192, 168, 1, 5]);
        assert_eq!(parse_sockaddr(&b), Some(a));
        assert_eq!(parse_sockaddr(&b[..4]), None);
    }

    #[test]
    fn errno_mapping() {
        assert_eq!(host_errno(&std::io::Error::from(ErrorKind::AddrInUse)), EADDRINUSE);
        assert_eq!(host_errno(&std::io::Error::from(ErrorKind::ConnectionRefused)), ECONNREFUSED);
        #[cfg(windows)]
        assert_eq!(host_errno(&std::io::Error::from_raw_os_error(10054)), ECONNRESET);
        #[cfg(target_os = "linux")]
        assert_eq!(host_errno(&std::io::Error::from_raw_os_error(104)), ECONNRESET);
    }
}
