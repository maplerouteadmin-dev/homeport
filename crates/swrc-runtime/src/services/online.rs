//! Online play's name services: `nsd` (Nintendo's server names) and
//! `sfdnsres` (DNS). Nintendo's hosts resolve to the Homeport server
//! (`SWRC_ONLINE_SERVER`, by default this machine); every other name
//! resolves as usual. Every lookup is logged while online play is brought up.

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use std::net::{Ipv4Addr, ToSocketAddrs};

/// The Homeport server's address.
pub fn server() -> Ipv4Addr {
    std::env::var("SWRC_ONLINE_SERVER")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(Ipv4Addr::LOCALHOST)
}

/// The second NAT check address: games need the two NAT check servers on
/// different addresses (they compare replies from both). By default the
/// server's address plus one (127.0.0.2 for a server on this machine).
pub fn nat2() -> Ipv4Addr {
    std::env::var("SWRC_ONLINE_NAT2").ok().and_then(|v| v.trim().parse().ok()).unwrap_or_else(|| {
        let o = server().octets();
        Ipv4Addr::new(o[0], o[1], o[2], o[3].wrapping_add(1))
    })
}

/// The virtual NAT check addresses (a LAN server, `SWRC_ONLINE_NAT2_OFFSET`
/// set): games ignore packets from their NAT check servers' addresses, so a
/// server sharing an address with a player would cut that player off. The
/// two checks get addresses no real machine has (TEST-NET-1); the network
/// layer maps them to the server's ports (the second at +offset).
pub const NAT1_VIRTUAL: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
pub const NAT2_VIRTUAL: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 2);

/// The NAT check port offset of the virtual second address, when on.
pub fn nat_virtual_offset() -> Option<u16> {
    static V: std::sync::OnceLock<Option<u16>> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("SWRC_ONLINE_NAT2_OFFSET").ok().and_then(|v| v.trim().parse().ok()))
}

/// Whether a host name is one of Nintendo's (served by Homeport instead).
pub fn is_nintendo(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    ["nintendo.net", "nintendo.com", "nintendowifi.net", "nintendo.co.jp", "nintendo.jp"]
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

/// Resolves a host name to IPv4 addresses.
pub fn resolve(host: &str) -> Vec<Ipv4Addr> {
    // OpenCourse World mode: its names only (ocw.rs).
    if let Some(ocw) = super::ocw::active() {
        return ocw.resolve(host, dns);
    }
    if is_nintendo(host) {
        let h = host.to_ascii_lowercase();
        if nat_virtual_offset().is_some() && h.starts_with("nncs") {
            return vec![if h.starts_with("nncs2") { NAT2_VIRTUAL } else { NAT1_VIRTUAL }];
        }
        if h.starts_with("nncs2") {
            return vec![nat2()];
        }
        return vec![server()];
    }
    dns(host)
}

/// The host's own lookup.
fn dns(host: &str) -> Vec<Ipv4Addr> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return vec![ip];
    }
    (host, 0)
        .to_socket_addrs()
        .map(|it| {
            it.filter_map(|a| match a.ip() {
                std::net::IpAddr::V4(v4) => Some(v4),
                _ => None,
            })
            .collect()
        })
        .unwrap_or_default()
}

fn read_in(ctx: &mut Ctx, req: &Request, i: usize) -> Vec<u8> {
    match req.in_buffer(i) {
        Some(b) if b.size > 0 => ctx.mem.read_vec(b.addr, b.size as usize).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn c_string(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

/// Nintendo's server-name service: turns `%`-names into this
/// environment's ("lp1", the retail one).
pub struct Nsd {
    pub name: &'static str,
}

impl Service for Nsd {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // Resolve / ResolveEx(fqdn) -> fqdn
            20 | 21 => {
                let name = c_string(&read_in(ctx, req, 0)).replace('%', "lp1");
                ctx.log.push(format!("[online] nsd: {name}"));
                let mut out = name.into_bytes();
                out.resize(0x100, 0);
                if let Err(e) = write_out(ctx, req, 0, &out) {
                    return Reply::err(e);
                }
                if req.cmd == 21 { Reply::ok().u32(0) } else { Reply::ok() }
            }
            // GetEnvironmentIdentifier -> "lp1"
            11 => {
                let mut out = b"lp1".to_vec();
                out.resize(8, 0);
                match write_out(ctx, req, 0, &out) {
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                }
            }
            c => unknown(ctx, self.name, c),
        }
    }
}

/// The SDK's serialized addrinfo list (big-endian fields, as sfdnsres
/// returns it): one entry per address, then a zero magic.
fn addrinfo_bytes(ips: &[Ipv4Addr], port: u16, socktype: u32, protocol: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for ip in ips {
        for v in [0xBEEF_CAFEu32, 0, 2, socktype, protocol, 16] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out.extend_from_slice(&2u16.to_be_bytes());
        out.extend_from_slice(&port.to_be_bytes());
        // The address is byte-swapped too, like hostent's (Pia's NAT check
        // sent to 1.0.0.127 when it was in network order).
        let mut a = ip.octets();
        a.reverse();
        out.extend_from_slice(&a);
        out.extend_from_slice(&[0; 8]);
        out.push(0); // no canonical name
    }
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

/// The SDK's serialized hostent (as Atmosphere's dns_mitm writes it): the
/// name, an empty alias list, AF_INET and length 4 (big-endian u16s), then
/// the address count (big-endian) and each address as a byte-swapped
/// network-order u32.
fn hostent_bytes(name: &str, ips: &[Ipv4Addr]) -> Vec<u8> {
    let mut out = name.as_bytes().to_vec();
    out.push(0);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&2u16.to_be_bytes());
    out.extend_from_slice(&4u16.to_be_bytes());
    out.extend_from_slice(&(ips.len() as u32).to_be_bytes());
    for ip in ips {
        let mut o = ip.octets();
        o.reverse();
        out.extend_from_slice(&o);
    }
    out
}

/// HOST_NOT_FOUND (h_errno)
const HOST_NOT_FOUND: u32 = 1;

/// EAI_NONAME
const EAI_NONAME: u32 = 8;

pub struct Sfdnsres;

impl Service for Sfdnsres {
    fn name(&self) -> &str {
        "sfdnsres"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // GetHostByNameRequestWithOptions(name) -> hostent; size, h_errno, errno
            10 => {
                let node = c_string(&read_in(ctx, req, 0));
                let ips = resolve(&node);
                ctx.log.push(format!("[online] dns (host): {node} -> {ips:?}"));
                if ips.is_empty() {
                    return Reply::ok().u32(0).u32(HOST_NOT_FOUND).u32(0);
                }
                match write_out(ctx, req, 0, &hostent_bytes(&node, &ips)) {
                    Ok(n) => Reply::ok().u32(n as u32).u32(0).u32(0),
                    Err(e) => Reply::err(e),
                }
            }
            // GetAddrInfoRequest / GetAddrInfoRequestWithOptions
            6 | 12 => {
                let node = c_string(&read_in(ctx, req, 0));
                let service = c_string(&read_in(ctx, req, 1));
                let hints = read_in(ctx, req, 2);
                let field = |i: usize| {
                    hints.get(i * 4..i * 4 + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap())).unwrap_or(0)
                };
                // Hints are serialized like the answer: magic, flags, family, socktype, protocol.
                let (socktype, protocol) = (field(3), field(4));
                let ips = resolve(&node);
                ctx.log.push(format!("[online] dns: {node}:{service} -> {ips:?}"));
                let port = service.parse().unwrap_or(0);
                let (size, gai) = if ips.is_empty() {
                    (0, EAI_NONAME)
                } else {
                    match write_out(ctx, req, 0, &addrinfo_bytes(&ips, port, socktype, protocol)) {
                        Ok(n) => (n as u32, 0),
                        Err(e) => return Reply::err(e),
                    }
                };
                if req.cmd == 6 {
                    // errno, retval, size
                    Reply::ok().u32(0).u32(gai).u32(size)
                } else {
                    // size, retval, h_errno, errno
                    Reply::ok().u32(size).u32(gai).u32(0).u32(0)
                }
            }
            c => unknown(ctx, "sfdnsres", c),
        }
    }
}

/// Push notifications (`npns:u`): listening works, a token is handed out,
/// nothing ever arrives (Homeport sends no pushes yet).
pub struct Npns {
    pub receive: std::sync::Arc<crate::kernel::Event>,
    pub state: std::sync::Arc<crate::kernel::Event>,
}

impl Npns {
    pub fn new() -> Self {
        Npns { receive: Default::default(), state: Default::default() }
    }
}

impl Service for Npns {
    fn name(&self) -> &str {
        "npns:u"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let event = |e: &std::sync::Arc<crate::kernel::Event>| {
            let mut r = Reply::ok();
            r.copy.push(crate::kernel::Object::Event(e.clone()));
            r
        };
        if req.cmd != 3 {
            ctx.log.push(format!("[online] npns: cmd {}", req.cmd));
        }
        match req.cmd {
            // GetReceiveEvent / GetStateChangeEvent / GetPlayReportRequestEvent
            5 => event(&self.receive),
            7 | 111 => event(&self.state),
            // CreateToken / CreateTokenWithApplicationId -> NotificationToken (0x28)
            21 | 22 => {
                let acct = super::sdk::network_account_id();
                let mut token = format!("homeport-npns-{acct:016x}").into_bytes();
                token.resize(0x28, 0);
                // Returned in the reply (raw data), or older SDKs: a buffer.
                if req.out_buffer(0).is_some() {
                    let _ = write_out(ctx, req, 0, &token);
                }
                Reply::ok().with_data(&token)
            }
            // Receive / ReceiveRaw: nothing to receive (0x69a), which ends
            // the game's read loop; other failures make it abort.
            3 | 4 => Reply::err(154 | (3 << 9)),
            // QueryIsTokenValid -> true
            25 => Reply::ok().u32(1),
            // GetState: connected (5)
            103 => Reply::ok().u32(5),
            // Listen*, DestroyToken*, Suspend/Resume and the rest.
            _ => Reply::ok().u64(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nintendo_hosts_go_to_homeport() {
        assert!(is_nintendo("g1234-lp1.s.n.srv.nintendo.net"));
        assert!(is_nintendo("nncs1-lp1.n.n.srv.nintendo.net."));
        assert!(!is_nintendo("example.com"));
        assert!(!is_nintendo("notnintendo.net"));
    }

    #[test]
    fn hostent_layout() {
        let b = hostent_bytes("a.b", &[Ipv4Addr::new(10, 0, 0, 5)]);
        assert_eq!(&b[..4], b"a.b\0");
        assert_eq!(&b[4..8], &[0, 0, 0, 0]);
        assert_eq!(&b[8..12], &[0, 2, 0, 4]);
        assert_eq!(&b[12..16], &[0, 0, 0, 1]);
        assert_eq!(&b[16..20], &[5, 0, 0, 10]);
    }

    #[test]
    fn addrinfo_layout() {
        let b = addrinfo_bytes(&[Ipv4Addr::new(10, 0, 0, 5)], 443, 1, 6);
        assert_eq!(&b[0..4], &0xBEEF_CAFEu32.to_be_bytes());
        assert_eq!(&b[24..26], &2u16.to_be_bytes());
        assert_eq!(&b[26..28], &443u16.to_be_bytes());
        assert_eq!(&b[28..32], &[5, 0, 0, 10]);
        assert_eq!(b.len(), 24 + 16 + 1 + 4);
    }
}
