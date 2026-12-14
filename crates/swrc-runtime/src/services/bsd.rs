//! BSD sockets (`bsd:u` / `bsd:s`).
//!
//! With local play off (the default), as on a console with no network: the
//! client registers and every socket call fails with ENETDOWN (as nifm
//! reports offline, titles only touch sockets at startup). With it on, the
//! game's sockets become host sockets while an ldn session is up
//! (`net::vsock`); before that, Socket still fails with ENETDOWN.
//!
//! Every socket command replies `s32 ret, u32 errno` (errno in Linux
//! numbering, switchbrew "Sockets services"), some with one more u32.
//! Argument shapes: switchbrew and yuzu's `bsd.cpp`.

use super::{Ctx, Reply, Service, write_out};
use crate::ipc::Request;
use crate::net::Net;
use crate::net::vsock::{self, PollFd, errno};
use std::sync::Arc;

pub struct Bsd {
    pub name: &'static str,
    pub net: Arc<Net>,
    /// How often each command was seen (for the log).
    pub seen: std::collections::BTreeMap<u32, u32>,
}

/// `ret, errno` from a result.
fn ret(r: Result<i32, i32>) -> Reply {
    match r {
        Ok(v) => Reply::ok().u32(v as u32).u32(0),
        Err(e) => Reply::ok().u32(u32::MAX).u32(e as u32),
    }
}

fn read_in(ctx: &mut Ctx, req: &Request, i: usize) -> Vec<u8> {
    match req.in_buffer(i) {
        Some(b) if b.size > 0 => ctx.mem.read_vec(b.addr, b.size as usize).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn out_size(req: &Request, i: usize) -> usize {
    req.out_buffer(i).map(|b| b.size as usize).unwrap_or(0)
}

fn pollfds(b: &[u8]) -> Vec<PollFd> {
    b.as_chunks::<8>()
        .0
        .iter()
        .map(|c| PollFd {
            fd: i32::from_le_bytes(c[0..4].try_into().unwrap()),
            events: u16::from_le_bytes([c[4], c[5]]),
            revents: 0,
        })
        .collect()
}

fn pollfd_bytes(p: &[PollFd]) -> Vec<u8> {
    let mut out = Vec::with_capacity(p.len() * 8);
    for f in p {
        out.extend_from_slice(&f.fd.to_le_bytes());
        out.extend_from_slice(&f.events.to_le_bytes());
        out.extend_from_slice(&f.revents.to_le_bytes());
    }
    out
}

/// A receive's reply: the data in buffer 0, for RecvFrom the source in
/// buffer 1 and its length.
fn recv_reply(ctx: &mut Ctx, req: &Request, r: Result<vsock::Received, i32>) -> Reply {
    let from = req.cmd == 9;
    match r {
        Ok((data, src)) => {
            let _ = write_out(ctx, req, 0, &data);
            let mut rep = ret(Ok(data.len() as i32));
            if from {
                let _ = write_out(ctx, req, 1, &vsock::sockaddr(src));
                rep = rep.u32(16);
            }
            rep
        }
        Err(e) => {
            let rep = ret(Err(e));
            if from { rep.u32(0) } else { rep }
        }
    }
}

impl Bsd {
    fn call_on(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let net = self.net.clone();
        let s = &net.socks;
        let fd = req.arg_u32(0) as i32;
        match req.cmd {
            // Socket / SocketExempt(domain, type, protocol)
            2 | 3 => {
                // Sockets work during local play, and online.
                if net.lan().is_none() && !super::sdk::online() {
                    return ret(Err(errno::ENETDOWN));
                }
                ret(s.socket(req.arg_u32(0), req.arg_u32(4), req.arg_u32(8)))
            }
            // Poll(nfds, timeout; in pollfd[]) -> out pollfd[]
            6 => {
                let n = req.arg_u32(0) as usize;
                let timeout = req.arg_u32(4) as i32;
                let mut fds = pollfds(&read_in(ctx, req, 0));
                fds.truncate(n);
                let ready = s.poll_now(&mut fds);
                if ready > 0 || timeout == 0 {
                    let _ = write_out(ctx, req, 0, &pollfd_bytes(&fds));
                    return ret(Ok(ready));
                }
                let net2 = net.clone();
                Reply::block(
                    move |exit| net2.socks.wait_poll(fds, timeout, exit),
                    |ctx, (n, fds): (i32, Vec<PollFd>), req| {
                        let _ = write_out(ctx, req, 0, &pollfd_bytes(&fds));
                        ret(Ok(n))
                    },
                )
            }
            // Recv / RecvFrom(fd, flags) -> data (, address) / Read(fd)
            8 | 9 | 25 => {
                let flags = if req.cmd == 25 { 0 } else { req.arg_u32(4) };
                let max = out_size(req, 0);
                match s.try_recv(fd, max, flags) {
                    Ok(Some(d)) => recv_reply(ctx, req, Ok(d)),
                    Err(e) => recv_reply(ctx, req, Err(e)),
                    Ok(None) => match s.recv_mode(fd, flags) {
                        Ok((true, timeout)) => {
                            let net2 = net.clone();
                            Reply::block(
                                move |exit| net2.socks.wait_recv(fd, max, flags, timeout, exit),
                                |ctx, r, req| recv_reply(ctx, req, r),
                            )
                        }
                        Ok((false, _)) => recv_reply(ctx, req, Err(errno::EAGAIN)),
                        Err(e) => recv_reply(ctx, req, Err(e)),
                    },
                }
            }
            // Send / SendTo(fd, flags; data (, address)) / Write(fd; data)
            10 | 11 | 24 => {
                let data = read_in(ctx, req, 0);
                let to = if req.cmd == 11 { vsock::parse_sockaddr(&read_in(ctx, req, 1)) } else { None };
                ret(s.send(&net, fd, &data, to))
            }
            // Accept(fd) -> address, length
            12 => {
                let reply = |ctx: &mut Ctx, req: &Request, r: Result<(i32, std::net::SocketAddrV4), i32>| match r {
                    Ok((new, peer)) => {
                        let _ = write_out(ctx, req, 0, &vsock::sockaddr(peer));
                        ret(Ok(new)).u32(16)
                    }
                    Err(e) => ret(Err(e)).u32(0),
                };
                match s.try_accept(&net, fd) {
                    Ok(Some(a)) => reply(ctx, req, Ok(a)),
                    Err(e) => reply(ctx, req, Err(e)),
                    Ok(None) => match s.accept_mode(fd) {
                        Ok(true) => {
                            let net2 = net.clone();
                            Reply::block(move |exit| net2.socks.wait_accept(&net2, fd, exit), move |ctx, r, req| reply(ctx, req, r))
                        }
                        Ok(false) => reply(ctx, req, Err(errno::EAGAIN)),
                        Err(e) => reply(ctx, req, Err(e)),
                    },
                }
            }
            // Bind(fd; address)
            13 => match vsock::parse_sockaddr(&read_in(ctx, req, 0)) {
                Some(a) => ret(s.bind(&net, fd, a)),
                None => ret(Err(errno::EINVAL)),
            },
            // Connect(fd; address)
            14 => match vsock::parse_sockaddr(&read_in(ctx, req, 0)) {
                Some(a) => match s.connect(&net, fd, a) {
                    Ok(Some(v)) => ret(Ok(v)),
                    Err(e) => ret(Err(e)),
                    Ok(None) => {
                        let net2 = net.clone();
                        Reply::block(move |exit| net2.socks.wait_connected(fd, exit), |_ctx, r: Result<i32, i32>, _req| ret(r))
                    }
                },
                None => ret(Err(errno::EINVAL)),
            },
            // GetPeerName / GetSockName(fd) -> address, length
            15 | 16 => {
                let r = if req.cmd == 15 { s.peername(fd) } else { s.sockname(fd) };
                match r {
                    Ok(a) => {
                        let _ = write_out(ctx, req, 0, &vsock::sockaddr(a));
                        ret(Ok(0)).u32(16)
                    }
                    Err(e) => ret(Err(e)).u32(0),
                }
            }
            // GetSockOpt(fd, level, option) -> value, length
            17 => match s.getsockopt(fd, req.arg_u32(4), req.arg_u32(8)) {
                Ok(v) => {
                    let _ = write_out(ctx, req, 0, &v.to_le_bytes());
                    ret(Ok(0)).u32(4)
                }
                Err(e) => ret(Err(e)).u32(0),
            },
            // Listen(fd, backlog)
            18 => ret(s.listen(&net, fd)),
            // Ioctl(fd, request, buffer count): FIONREAD only.
            19 => {
                if req.arg_u32(4) == vsock::FIONREAD {
                    match s.pending(fd) {
                        Ok(n) => {
                            let _ = write_out(ctx, req, 0, &n.to_le_bytes());
                            ret(Ok(0))
                        }
                        Err(e) => ret(Err(e)),
                    }
                } else {
                    crate::net::log(format!("vsock: Ioctl(fd {fd}, 0x{:x}) not supported", req.arg_u32(4)));
                    ret(Err(errno::EINVAL))
                }
            }
            // Fcntl(fd, cmd, arg)
            20 => ret(s.fcntl(fd, req.arg_u32(4) as i32, req.arg_u32(8))),
            // SetSockOpt(fd, level, option; value)
            21 => {
                let v = read_in(ctx, req, 0);
                ret(s.setsockopt(fd, req.arg_u32(4), req.arg_u32(8), &v))
            }
            // Shutdown(fd, how)
            22 => ret(s.shutdown(fd, req.arg_u32(4) as i32)),
            // ShutdownAllSockets(how)
            23 => ret(Ok(0)),
            // Close(fd)
            26 => ret(s.close(fd)),
            c => {
                crate::net::log(format!(
                    "vsock: {} command {c} not supported (arguments {:02x?})",
                    self.name,
                    &req.args[..req.args.len().min(32)]
                ));
                ret(Err(errno::ENOSYS))
            }
        }
    }
}

impl Service for Bsd {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // RegisterClient(config, pid, transfer memory size; transfer memory) -> u64
            0 => Reply::ok().u64(0),
            // StartMonitoring(pid)
            1 => Reply::ok(),
            _ if self.net.settings.enabled => {
                let r = self.call_on(ctx, req);
                // The first few of each command, for bringing games up.
                let n = self.seen.entry(req.cmd).or_default();
                *n += 1;
                if *n <= 3 {
                    let what = match (&r.blocking, r.data.get(..8)) {
                        (Some(_), _) => "waits".to_string(),
                        (None, Some(d)) => format!(
                            "ret {} errno {}",
                            i32::from_le_bytes(d[..4].try_into().unwrap()),
                            u32::from_le_bytes(d[4..8].try_into().unwrap())
                        ),
                        (None, None) => format!("0x{:x}", r.result),
                    };
                    crate::net::log(format!(
                        "vsock: {} cmd {} ({:02x?}) -> {what}",
                        self.name,
                        req.cmd,
                        &req.args[..req.args.len().min(12)]
                    ));
                }
                r
            }
            // Socket and the rest: (ret = -1, errno ENETDOWN)
            _ => ret(Err(errno::ENETDOWN)),
        }
    }
}
