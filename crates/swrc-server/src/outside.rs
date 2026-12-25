//! The addresses players give each other. A player in the server's own home
//! arrives from a home address (192.168.x.x), which a friend in another home
//! can't reach: friends reach that home at its internet address, which the
//! host typed (`--public`). So such a player is known by that address, as
//! it would be to a server out on the internet. Everyone else is known by
//! the address they arrive from.

use std::net::{IpAddr, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The server home's internet address, as typed (an address or a name),
/// and what it resolved to last.
struct Public {
    text: String,
    ip: Option<IpAddr>,
    asked: Option<Instant>,
}

static PUBLIC: Mutex<Option<Public>> = Mutex::new(None);

/// A name may move to another address (dynamic DNS): asked again after this.
const KEEP: Duration = Duration::from_secs(60);

pub fn set_public(text: Option<String>) {
    *PUBLIC.lock().unwrap_or_else(|e| e.into_inner()) = text.map(|text| Public { text, ip: None, asked: None });
}

/// The server home's internet address now, if one was given.
fn public() -> Option<IpAddr> {
    let mut g = PUBLIC.lock().unwrap_or_else(|e| e.into_inner());
    let p = g.as_mut()?;
    if p.asked.is_none_or(|t| t.elapsed() > KEEP) {
        p.asked = Some(Instant::now());
        // A failed lookup keeps the last answer.
        if let Some(a) = (p.text.as_str(), 0).to_socket_addrs().ok().and_then(|mut l| l.find(|a| a.is_ipv4())) {
            p.ip = Some(a.ip());
        }
    }
    p.ip
}

/// An address inside a home.
fn is_home(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(v4) if v4.is_private() || v4.is_link_local())
}

/// On this computer or on this home's own network (not a provider's or a
/// VPN's shared range, where strangers may be).
pub fn in_this_home(ip: IpAddr) -> bool {
    is_home(ip) || ip.is_loopback()
}

/// On this computer, in this home, or on a VPN such as Tailscale
/// (100.64.0.0/10).
pub fn is_near(ip: IpAddr) -> bool {
    is_home(ip) || matches!(ip, IpAddr::V4(v4) if v4.is_loopback() || (v4.octets()[0] == 100 && v4.octets()[1] & 0xc0 == 64))
}

fn pick(ip: IpAddr, public: Option<IpAddr>) -> IpAddr {
    match public {
        Some(p) if is_home(ip) => p,
        _ => ip,
    }
}

/// The address other players reach a player at, who arrives from `ip`.
pub fn known_as(ip: IpAddr) -> IpAddr {
    let ip = crate::natcheck::alias(ip);
    if is_home(ip) { pick(ip, public()) } else { ip }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_home_addresses_become_the_public_one() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let p = Some(ip("203.0.113.5"));
        assert_eq!(pick(ip("192.168.1.10"), p), ip("203.0.113.5"));
        assert_eq!(pick(ip("10.0.0.7"), p), ip("203.0.113.5"));
        // A friend from another home, a VPN's address, copies on one PC.
        for other in ["198.51.100.7", "100.100.1.2", "127.0.0.3"] {
            assert_eq!(pick(ip(other), p), ip(other));
        }
        // Nothing typed: the home network, as it was.
        assert_eq!(pick(ip("192.168.1.10"), None), ip("192.168.1.10"));
    }
}
