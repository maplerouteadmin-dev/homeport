//! Local wireless play over the LAN: what `ldn:u` (the Switch's local
//! wireless network) and `bsd:u` (the game's own sockets on it) are
//! carried on.
//!
//! The design follows ldn_mitm and Project Dodo (MIT, docs/LOCAL_PLAY.md):
//! each machine keeps its real LAN address; networks are found and joined
//! with ldn_mitm's LAN protocol on port 11452 (`lan_proto`, `lan`); the
//! game's sockets become host sockets (`vsock`), and its broadcasts go to
//! each other node by unicast. Nothing of ldn_mitm's code (GPLv2) is used,
//! only its protocol as described.
//!
//! Off unless switched on (`SWRC_LDN=1`): with it off `ldn:u` and `bsd`
//! answer as a console with no wireless and no network, as before.
//!
//! Settings (environment, read once):
//! - `SWRC_LDN=1`: local play on.
//! - `SWRC_LDN_IP=a.b.c.d`: this machine's address, and the one sockets bind
//!   to (two copies on one PC: 127.0.0.1 and 127.0.0.2).
//! - `SWRC_LDN_PEERS=a.b.c.d[:port],...`: addresses a scan also asks by
//!   unicast (a VPN that carries no broadcast; the loopback test).
//! - `SWRC_LDN_PORT`: the discovery port (default 11452, ldn_mitm's).

pub mod guard;
pub mod lan;
pub mod lan_proto;
pub mod ldn_types;
mod ready;
pub mod vsock;

use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::{Arc, Mutex};

/// Local play settings.
#[derive(Clone, Debug, Default)]
pub struct NetSettings {
    pub enabled: bool,
    /// This machine's address (and what sockets bind to), when set.
    pub ip: Option<Ipv4Addr>,
    /// Addresses a scan asks by unicast besides the broadcast.
    pub peers: Vec<SocketAddrV4>,
    pub port: u16,
}

/// The `[network]` table of the settings file (input.toml):
///
/// ```toml
/// [network]
/// address = "192.168.1.5"      # optional: this machine's address
/// peers = ["192.168.1.20"]     # optional: friends' addresses to search
/// ```
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NetworkFile {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub address: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<String>,
}

impl NetSettings {
    /// From the settings file's `[network]`, overridden by `SWRC_LDN`,
    /// `SWRC_LDN_IP`, `SWRC_LDN_PEERS`, `SWRC_LDN_PORT`.
    pub fn from_env() -> Self {
        let file = crate::devices::InputSettings::default_path()
            .map(|p| crate::devices::InputSettings::load(&p).network)
            .unwrap_or_default();
        Self::from(&file, |n| std::env::var(n).ok())
    }

    /// `file` overridden by the variables `var` gives.
    pub fn from(file: &NetworkFile, var: impl Fn(&str) -> Option<String>) -> Self {
        let var = |n: &str| var(n).filter(|v| !v.trim().is_empty());
        // Always on, as on a console (SWRC_LDN=0 turns it off for tests).
        // An old `local_play = false` in the file is ignored.
        let enabled = var("SWRC_LDN").map(|v| v.trim() != "0").unwrap_or(true);
        let port = var("SWRC_LDN_PORT").and_then(|v| v.trim().parse().ok()).unwrap_or(lan_proto::PORT);
        let ip = var("SWRC_LDN_IP").or_else(|| Some(file.address.clone())).and_then(|v| v.trim().parse().ok());
        let peers = parse_peers(&var("SWRC_LDN_PEERS").unwrap_or_else(|| file.peers.join(",")), port);
        NetSettings { enabled, ip, peers, port }
    }
    /// Two copies on one machine: everything stays on 127.x.
    pub fn loopback(&self) -> bool {
        self.ip.is_some_and(|ip| ip.is_loopback())
    }
}

/// `a.b.c.d[:port],...`; items that are not an address are skipped (logged).
pub fn parse_peers(list: &str, port: u16) -> Vec<SocketAddrV4> {
    let mut out = Vec::new();
    for item in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = item
            .parse::<SocketAddrV4>()
            .ok()
            .or_else(|| item.parse::<Ipv4Addr>().ok().map(|ip| SocketAddrV4::new(ip, port)));
        match parsed {
            Some(a) => out.push(a),
            None => log(format!("ldn: peer \"{item}\" is not an IPv4 address, skipped")),
        }
    }
    out
}

/// Private, link-local, CGNAT (Tailscale) or loopback: the only sources
/// local play answers or takes datagrams from.
pub fn is_local_address(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private() || ip.is_link_local() || ip.is_loopback() || (o[0] == 100 && (o[1] & 0xC0) == 64)
}

/// The mask given to the game: /24, /10 for CGNAT, /8 for loopback,
/// widened until it holds every address in `nodes`.
pub fn mask_for(own: u32, nodes: &[u32]) -> u32 {
    let o = Ipv4Addr::from(own).octets();
    let mut bits = if o[0] == 127 {
        8
    } else if o[0] == 100 && (o[1] & 0xC0) == 64 {
        10
    } else {
        24
    };
    while bits > 0 {
        let m = u32::MAX << (32 - bits);
        if nodes.iter().all(|&n| n & m == own & m) {
            break;
        }
        bits -= 1;
    }
    if bits == 0 { 0 } else { u32::MAX << (32 - bits) }
}

/// This machine's LAN address: the route towards the first peer, else the
/// default route's (a UDP connect sends nothing), else loopback.
pub fn local_ipv4(settings: &NetSettings) -> Ipv4Addr {
    if let Some(ip) = settings.ip {
        return ip;
    }
    let route = |to: SocketAddrV4| -> Option<Ipv4Addr> {
        let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
        s.connect(to).ok()?;
        match s.local_addr().ok()? {
            std::net::SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
            _ => None,
        }
    };
    // Online play: the address towards the server (a player reached over
    // a VPN such as Tailscale hands out that network's address).
    let online = std::env::var("SWRC_ONLINE_SERVER")
        .ok()
        .and_then(|v| v.trim().parse::<Ipv4Addr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified());
    online
        .and_then(|ip| route(SocketAddrV4::new(ip, 9)))
        .or_else(|| settings.peers.iter().find_map(|p| route(*p)))
        .or_else(|| route(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, 1), 9)))
        .or_else(|| route(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 9)))
        .filter(|ip| is_local_address(*ip))
        .unwrap_or(Ipv4Addr::LOCALHOST)
}

static LOG_TAIL: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A local play log line: to stderr (the run log) and the last few kept
/// for the F1 menu.
pub fn log(line: String) {
    // (Never the OpenCourse World token.)
    let line = crate::services::ocw::redact(line);
    eprintln!("[swrc] {line}");
    let mut t = LOG_TAIL.lock().unwrap_or_else(|e| e.into_inner());
    if t.len() >= 40 {
        t.remove(0);
    }
    t.push(line);
}

/// The last local play log lines, oldest first.
pub fn log_tail() -> Vec<String> {
    LOG_TAIL.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What this game is, for the version guard (`guard`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameVersion {
    pub title: u64,
    /// The update version (`meta.json`), when known.
    pub version: Option<u32>,
    /// Add-on content ids, sorted.
    pub dlc: Vec<u64>,
}

/// Local play state shared by `ldn:u` and `bsd` (one per process).
pub struct Net {
    pub settings: NetSettings,
    /// The update version from `meta.json` beside the RomFS, and the DLC.
    pub version: Option<u32>,
    pub dlc: Vec<u64>,
    /// The running ldn session (between Initialize and Finalize).
    pub lan: Mutex<Option<lan::Lan>>,
    pub socks: vsock::Sockets,
}

impl Net {
    pub fn new(settings: NetSettings, version: Option<u32>, dlc: Vec<u64>) -> Arc<Net> {
        Arc::new(Net {
            settings,
            version,
            dlc,
            lan: Mutex::new(None),
            socks: vsock::Sockets::default(),
        })
    }
    /// The ldn session, when there is one.
    pub fn lan(&self) -> Option<lan::Lan> {
        self.lan.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The update version in `meta.json` (as `swrc extract` writes it) beside
/// the RomFS image.
pub fn title_version(romfs: Option<&std::path::Path>) -> Option<u32> {
    let path = romfs?.parent()?.join("meta.json");
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("version")?.as_u64().map(|v| v as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A port nothing holds on 127.0.0.1-3 (UDP and TCP), below the range
    /// systems hand out themselves; each process starts at another one, so
    /// test runs side by side do not meet.
    pub fn free_port() -> u16 {
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        loop {
            let n = (std::process::id() / 4).wrapping_mul(8).wrapping_add(NEXT.fetch_add(1, Ordering::SeqCst));
            let port = 21452 + (n % 10000) as u16;
            let free = (1..=3).all(|i| {
                let a = (Ipv4Addr::new(127, 0, 0, i), port);
                UdpSocket::bind(a).is_ok() && TcpListener::bind(a).is_ok()
            });
            if free {
                return port;
            }
        }
    }

    #[test]
    fn address_classes() {
        for a in ["192.168.1.5", "10.1.2.3", "172.20.0.1", "169.254.3.4", "100.100.1.1", "127.0.0.2"] {
            assert!(is_local_address(a.parse().unwrap()), "{a}");
        }
        for a in ["8.8.8.8", "100.128.0.1", "172.32.0.1", "1.1.1.1"] {
            assert!(!is_local_address(a.parse().unwrap()), "{a}");
        }
    }

    #[test]
    fn masks() {
        let ip = |s: &str| u32::from(s.parse::<Ipv4Addr>().unwrap());
        assert_eq!(mask_for(ip("192.168.1.5"), &[ip("192.168.1.9")]), 0xFFFF_FF00);
        assert_eq!(mask_for(ip("192.168.1.5"), &[ip("192.168.2.9")]), 0xFFFF_FC00);
        assert_eq!(mask_for(ip("100.64.1.1"), &[]), 0xFFC0_0000);
        assert_eq!(mask_for(ip("127.0.0.1"), &[ip("127.0.0.2")]), 0xFF00_0000);
    }

    /// Two machines on loopback: a network over the LAN protocol, then the
    /// game's datagrams: a broadcast reaches the other node by unicast, and
    /// a socket of no node is not heard.
    #[test]
    fn game_traffic_between_two_nodes() {
        use super::lan::{Lan, LanConfig};
        use super::ldn_types::*;
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;
        let port = free_port();
        let game = GameVersion {
            title: 0x0100_6F80_0232_6000,
            version: Some(1),
            dlc: vec![],
        };
        let node = |ip: [u8; 4], peers: Vec<SocketAddrV4>| {
            let settings = NetSettings {
                enabled: true,
                ip: Some(Ipv4Addr::from(ip)),
                peers: peers.clone(),
                port,
            };
            let net = Net::new(settings, Some(1), vec![]);
            let lan = Lan::open(
                LanConfig {
                    address: Ipv4Addr::from(ip),
                    bind: Ipv4Addr::from(ip),
                    port,
                    peers,
                    loopback: true,
                    game: game.clone(),
                },
                Arc::new(crate::kernel::Event::default()),
            )
            .unwrap();
            *net.lan.lock().unwrap() = Some(lan);
            net
        };
        let a = node([127, 0, 0, 1], vec![]);
        let b = node([127, 0, 0, 2], vec![SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)]);
        let (la, lb) = (a.lan().unwrap(), b.lan().unwrap());
        la.set_state(ldn_types::State::AccessPoint);
        let mut cfg = vec![0u8; CREATE_NETWORK_CONFIG_SIZE];
        cfg[0x78..0x80].copy_from_slice(&game.title.to_le_bytes());
        cfg[0x8A] = 4;
        la.create_network(&cfg, None).unwrap();
        lb.set_state(ldn_types::State::Station);
        let exit = AtomicBool::new(false);
        let found = lb.scan(&ScanFilter([0; SCAN_FILTER_SIZE]), 4, &exit);
        assert_eq!(found.len(), 1);
        lb.connect(&found[0], b"B", 0).unwrap();
        // Game sockets on the same port on both machines.
        let game_port = free_port();
        let any = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, game_port);
        let sa = a.socks.socket(2, vsock::SOCK_DGRAM, 17).unwrap();
        a.socks.bind(&a, sa, any).unwrap();
        let sb = b.socks.socket(2, vsock::SOCK_DGRAM, 17).unwrap();
        b.socks.bind(&b, sb, any).unwrap();
        let wait = Some(Duration::from_secs(2));
        // B broadcasts: A hears it from B's address, and B hears itself.
        let bcast = SocketAddrV4::new(Ipv4Addr::BROADCAST, game_port);
        assert_eq!(b.socks.send(&b, sb, b"hello all", Some(bcast)), Ok(9));
        let (d, from) = a.socks.wait_recv(sa, 64, 0, wait, &exit).unwrap();
        assert_eq!((d.as_slice(), *from.ip()), (&b"hello all"[..], Ipv4Addr::new(127, 0, 0, 2)));
        let (d, _) = b.socks.wait_recv(sb, 64, 0, wait, &exit).unwrap();
        assert_eq!(d, b"hello all");
        // A answers to the network's broadcast address (from its mask).
        let (ip, mask) = la.ipv4();
        let net_bcast = SocketAddrV4::new(Ipv4Addr::from(ip | !mask), game_port);
        a.socks.send(&a, sa, b"hi B", Some(net_bcast)).unwrap();
        let (d, from) = b.socks.wait_recv(sb, 64, 0, wait, &exit).unwrap();
        assert_eq!((d.as_slice(), *from.ip()), (&b"hi B"[..], Ipv4Addr::LOCALHOST));
        let _ = a.socks.wait_recv(sa, 64, 0, wait, &exit);
        // A socket that is no node's is not heard.
        let stranger = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 9), 0)).unwrap();
        stranger.send_to(b"let me in", (Ipv4Addr::LOCALHOST, game_port)).unwrap();
        assert!(a.socks.wait_recv(sa, 64, 0, Some(Duration::from_millis(150)), &exit).is_err());
        a.socks.reset();
        b.socks.reset();
        la.close();
        lb.close();
    }

    #[test]
    fn settings_file_and_overrides() {
        let file: crate::devices::InputSettings = toml::from_str(
            "[network]
local_play = true
peers = [\"192.168.1.20\"]
",
        )
        .unwrap();
        let s = NetSettings::from(&file.network, |_| None);
        assert!(s.enabled);
        assert_eq!(s.peers, vec!["192.168.1.20:11452".parse::<SocketAddrV4>().unwrap()]);
        assert_eq!(s.ip, None);
        let s = NetSettings::from(&file.network, |n| match n {
            "SWRC_LDN" => Some("0".into()),
            "SWRC_LDN_IP" => Some("127.0.0.2".into()),
            _ => None,
        });
        assert!(!s.enabled);
        assert_eq!(s.ip, Some(Ipv4Addr::new(127, 0, 0, 2)));
        assert!(NetSettings::from(&NetworkFile::default(), |_| None).enabled);
        let old: crate::devices::InputSettings = toml::from_str("[network]
local_play = false
").unwrap();
        assert!(NetSettings::from(&old.network, |_| None).enabled);
    }

    #[test]
    fn peers() {
        let p = parse_peers("127.0.0.1, 192.168.1.4:5000,bad", 11452);
        assert_eq!(p, vec!["127.0.0.1:11452".parse::<SocketAddrV4>().unwrap(), "192.168.1.4:5000".parse().unwrap()]);
    }
}
