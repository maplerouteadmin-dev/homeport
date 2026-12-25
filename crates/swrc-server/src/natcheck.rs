//! NAT check (UDP 10025 and 10125): games ask it for their outside address
//! and for how their router treats incoming packets, before peer-to-peer
//! play. Messages are 16 bytes, big-endian: type, port, IP, local IP.

use crate::log;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// (primary, secondary) port pairs: the documented ones, and the pair the
/// Switch's peer-to-peer library was seen using.
pub const PORTS: [(u16, u16); 2] = [(10025, 10125), (33334, 33335)];

/// `SWRC_NEX_ALIAS=real=game,...` (testing several game copies on one PC,
/// with the runtime's `SWRC_ADDR_ALIAS` the other way round): the address
/// a copy is known by to the games, in place of the loopback one it sends
/// from.
pub fn alias(ip: IpAddr) -> IpAddr {
    static A: std::sync::OnceLock<Vec<(IpAddr, IpAddr)>> = std::sync::OnceLock::new();
    let table = A.get_or_init(|| {
        let v = std::env::var("SWRC_NEX_ALIAS").unwrap_or_default();
        v.split(',')
            .filter_map(|e| {
                let (r, g) = e.trim().split_once('=')?;
                Some((r.trim().parse().ok()?, g.trim().parse().ok()?))
            })
            .collect()
    });
    table.iter().find(|(r, _)| *r == ip).map_or(ip, |(_, g)| *g)
}

/// Where recent checks came from: address, port, when.
static SEEN: Mutex<Vec<(IpAddr, u16, Instant)>> = Mutex::new(Vec::new());

fn saw(from: SocketAddr) {
    let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(ip, p, at)| at.elapsed() < Duration::from_secs(60) && (*ip, *p) != (from.ip(), from.port()));
    // (A flood from made-up addresses: the oldest go.)
    if g.len() >= 4096 {
        g.remove(0);
    }
    g.push((from.ip(), from.port(), Instant::now()));
}

/// The port a player's packets come from outside its home, whose game names
/// `port`: that one if checks came from it (most routers keep it), else the
/// one the newest check from that address came from.
pub fn outside_port(ip: IpAddr, port: u16) -> Option<u16> {
    let g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let mine = || g.iter().filter(|(a, _, _)| *a == ip).map(|(_, p, _)| *p);
    mine().find(|p| *p == port).or_else(|| mine().last())
}

/// Fills in what the server sees for a request from `from`.
pub fn answer(req: &[u8], from: SocketAddr, local: IpAddr) -> Option<(u32, [u8; 16])> {
    let from = SocketAddr::new(crate::outside::known_as(from.ip()), from.port());
    if req.len() < 16 {
        return None;
    }
    let kind = u32::from_be_bytes(req[0..4].try_into().ok()?);
    let mut r = [0u8; 16];
    r[0..4].copy_from_slice(&req[0..4]);
    r[4..8].copy_from_slice(&(from.port() as u32).to_be_bytes());
    if let IpAddr::V4(v4) = from.ip() {
        r[8..12].copy_from_slice(&v4.octets());
    }
    if let IpAddr::V4(v4) = local {
        r[12..16].copy_from_slice(&v4.octets());
    }
    Some((kind, r))
}

/// Where a reply goes out from: the same socket, the same address on the
/// other port (3, 102), or the other address and port (2).
fn reply_from(kind: u32, ip: usize, port: usize) -> (usize, usize) {
    match kind {
        2 => (1 - ip, 1 - port),
        3 | 102 => (ip, 1 - port),
        _ => (ip, port),
    }
}

/// The port offset of the virtual second address (a server with one
/// address): games run by Homeport map the second address there
/// (`SWRC_ONLINE_NAT2_OFFSET`).
pub const NAT2_OFFSET: u16 = 1000;

/// The virtual NAT check addresses games run by Homeport use with a LAN
/// server (TEST-NET-1, which no real machine has). Games ignore packets from
/// their NAT check servers' addresses, so checks on the server's own address
/// would cut off a player on the server's machine.
pub const NAT1_VIRTUAL: std::net::Ipv4Addr = std::net::Ipv4Addr::new(192, 0, 2, 1);
pub const NAT2_VIRTUAL: std::net::Ipv4Addr = std::net::Ipv4Addr::new(192, 0, 2, 2);

/// Listens on both ports of both addresses. With no second address, a
/// non-loopback IPv4 server serves two virtual ones (NAT1_VIRTUAL on its own
/// ports, NAT2_VIRTUAL at ports +NAT2_OFFSET), which games map to it;
/// otherwise type 2 replies come from the other port only. `one_address`:
/// the virtual ones on loopback too (tests of a server behind a router).
pub fn start(ip: IpAddr, ip2: Option<IpAddr>, one_address: bool) -> anyhow::Result<()> {
    // (bind address, the address replies report, port offset)
    let sets: Vec<(IpAddr, IpAddr, u16)> = match (ip, ip2) {
        (_, Some(b)) => vec![(ip, ip, 0), (b, b, 0)],
        // One address (or every address, 0.0.0.0): the two checks get
        // virtual addresses.
        (IpAddr::V4(v4), None) if !v4.is_loopback() || one_address => {
            vec![(ip, NAT1_VIRTUAL.into(), 0), (ip, NAT2_VIRTUAL.into(), NAT2_OFFSET)]
        }
        _ => vec![(ip, ip, 0)],
    };
    for (a, b) in PORTS {
        start_pair(&sets, a, b)?;
    }
    Ok(())
}

#[allow(non_snake_case)]
fn start_pair(sets: &[(IpAddr, IpAddr, u16)], PRIMARY: u16, SECONDARY: u16) -> anyhow::Result<()> {
    let mut socks: Vec<Vec<Arc<UdpSocket>>> = Vec::new();
    for (bind, _, off) in sets {
        socks.push(vec![Arc::new(UdpSocket::bind((*bind, PRIMARY + off))?), Arc::new(UdpSocket::bind((*bind, SECONDARY + off))?)]);
    }
    let names: Vec<String> = sets.iter().map(|(b, r, off)| if r == b { b.to_string() } else { format!("{r} (virtual: {b} ports +{off})") }).collect();
    log(format!("NAT check on UDP {PRIMARY} and {SECONDARY} of {}", names.join(" and ")));
    // With one set, the "other address" is the same one.
    if socks.len() == 1 {
        socks.push(socks[0].clone());
    }
    let socks = Arc::new(socks);
    for (i, (_, report, _)) in sets.iter().enumerate() {
        for p in 0..2 {
            let socks = socks.clone();
            let local = *report;
            std::thread::spawn(move || {
                let me = socks[i][p].clone();
                let mut buf = [0u8; 2048];
                loop {
                    let Ok((n, from)) = me.recv_from(&mut buf) else {
                        // (A VPN that was switched off gives errors only.)
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    if n != 16 {
                        // Not a check request: a game's Pia packet. Its
                        // header names the game's station (variable id).
                        if n >= 13 && buf[..4] == [0x32, 0xab, 0x98, 0x64] {
                            let cid = u32::from_be_bytes([buf[9], buf[10], buf[11], buf[12]]);
                            if let Some((pid, url)) = crate::nex::matchmake::learn_from_packet(crate::outside::known_as(from.ip()), from.port(), cid) {
                                log(format!("nat check: {pid} station learned from its packets: {url}"));
                            }
                        }
                        continue;
                    }
                    let Some((kind, reply)) = answer(&buf[..n], from, local) else { continue };
                    saw(SocketAddr::new(crate::outside::known_as(from.ip()), from.port()));
                    let (ri, rp) = reply_from(kind, i, p);
                    let _ = socks[ri][rp].send_to(&reply, from);
                    log(format!("nat check type {kind} from {from} to {local}:{}", me.local_addr().map(|a| a.port()).unwrap_or(0)));
                }
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_outside_port() {
        let ip: IpAddr = "198.51.100.77".parse().unwrap();
        assert_eq!(outside_port(ip, 5), None);
        saw(SocketAddr::new(ip, 26666));
        saw(SocketAddr::new(ip, 49008));
        saw(SocketAddr::new("198.51.100.78".parse().unwrap(), 1));
        assert_eq!(outside_port(ip, 55734), Some(49008), "the router changed it");
        assert_eq!(outside_port(ip, 26666), Some(26666), "the router kept it");
    }

    #[test]
    fn fills_in_the_outside_address() {
        let mut req = [0u8; 16];
        req[3] = 1;
        let (kind, r) = answer(&req, "10.1.2.3:4567".parse().unwrap(), "10.0.0.9".parse().unwrap()).unwrap();
        assert_eq!(kind, 1);
        assert_eq!(&r[4..8], &4567u32.to_be_bytes());
        assert_eq!(&r[8..12], &[10, 1, 2, 3]);
        assert_eq!(&r[12..16], &[10, 0, 0, 9]);
    }
}
