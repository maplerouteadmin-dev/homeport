//! One ldn session over the LAN: the `nn::ldn` state machine and ldn_mitm's
//! discovery protocol (`lan_proto`). Reimplemented from the protocol's
//! description; the shape (UDP worker, host accept loop, one TCP link per
//! station) follows Project Dodo's `ldn_link.cpp` (MIT).
//!
//! - UDP port 11452: a station's Scan (broadcast and unicast to the
//!   configured peers) is answered with ScanResp and the host's NetworkInfo
//!   by a node hosting a network; Homeport's version hello rides along
//!   (`guard`).
//! - TCP port 11452: a station connects to the host, sends Connect with its
//!   NodeInfo; the host sends SyncNetwork with the NetworkInfo to every
//!   station at each change.
//!
//! Every mutable field is behind one mutex, never held while waiting on
//! the network; the state-change event is signalled at each change. Only
//! private, link-local, CGNAT and loopback addresses are answered.

use super::guard;
use super::lan_proto::{self, Kind, Next, Stream};
use super::ldn_types::*;
use super::{GameVersion, is_local_address, log, mask_for, ready};
use crate::kernel::Event;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// ldn results (module 203).
pub mod rc {
    const fn ldn(desc: u32) -> u32 {
        203 | (desc << 9)
    }
    pub const ADVERTISE_DATA_TOO_LARGE: u32 = ldn(10);
    pub const DEVICE_DISABLED: u32 = ldn(22);
    pub const AIRPLANE_MODE: u32 = ldn(23);
    pub const CONNECTION_FAILED: u32 = ldn(31);
    pub const BAD_STATE: u32 = ldn(32);
    pub const INVALID_BUFFER_COUNT: u32 = ldn(50);
    pub const VERSION_TOO_LOW: u32 = ldn(113);
    pub const VERSION_TOO_HIGH: u32 = ldn(114);
}

/// How long a scan listens for answers, and how long more for the version
/// hellos of the hosts that answered.
const SCAN_TIME: Duration = Duration::from_millis(500);
const HELLO_TIME: Duration = Duration::from_millis(300);
const CONNECT_TIME: Duration = Duration::from_millis(1500);
const HANDSHAKE_TIME: Duration = Duration::from_millis(3000);
/// How long a socket read waits at a time: how soon worker threads notice
/// they should stop.
const TICK: Duration = Duration::from_millis(50);

/// What a session runs with.
#[derive(Clone, Debug)]
pub struct LanConfig {
    /// This node's address (given to the game, in its NodeInfo).
    pub address: Ipv4Addr,
    /// What the discovery sockets bind to.
    pub bind: Ipv4Addr,
    pub port: u16,
    pub peers: Vec<SocketAddrV4>,
    /// Two copies on one PC (127.x): no broadcasts.
    pub loopback: bool,
    pub game: GameVersion,
}

/// A running ldn session (Initialize to Finalize). Cheap to clone.
#[derive(Clone)]
pub struct Lan(Arc<Shared>);

struct Shared {
    cfg: LanConfig,
    udp: UdpSocket,
    st: Mutex<St>,
    event: Mutex<Arc<Event>>,
    stop: AtomicBool,
    udp_thread: Mutex<Option<JoinHandle<()>>>,
    accept_thread: Mutex<Option<JoinHandle<()>>>,
}

struct St {
    state: State,
    info: NetworkInfo,
    /// This node's address in the network (a host may see it otherwise).
    own_ip: u32,
    reason: u32,
    changes: [u8; NODE_COUNT_MAX],
    accept_policy: u8,
    advertise: Vec<u8>,
    mac: [u8; 6],
    scanning: bool,
    found: Vec<(NetworkInfo, SocketAddrV4)>,
    hellos: Vec<(Ipv4Addr, GameVersion)>,
    hello_sent: Vec<Ipv4Addr>,
    /// Host: each station's connection (its id, its socket) by node slot.
    stations: [Option<(u64, TcpStream)>; NODE_COUNT_MAX],
    next_conn: u64,
    /// Station: the connection to the host.
    link: Option<TcpStream>,
    /// Bumped when a network ends: threads of the old one stop.
    net_gen: u64,
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    h.write_u128(t ^ std::process::id() as u128);
    h.finish()
}

fn random16() -> [u8; 16] {
    let mut r = [0u8; 16];
    r[..8].copy_from_slice(&random_u64().to_le_bytes());
    r[8..].copy_from_slice(&random_u64().to_le_bytes());
    r
}

/// ldn_mitm's fake MAC: 02:00 and the host-order address in memory order.
fn fake_mac(ip: Ipv4Addr) -> [u8; 6] {
    let b = u32::from(ip).to_le_bytes();
    [2, 0, b[0], b[1], b[2], b[3]]
}

fn state_name(s: State) -> &'static str {
    match s {
        State::None => "None",
        State::Initialized => "Initialized",
        State::AccessPoint => "AccessPoint",
        State::AccessPointCreated => "AccessPointCreated",
        State::Station => "Station",
        State::StationConnected => "StationConnected",
        State::Error => "Error",
    }
}

fn v4(a: SocketAddr) -> Option<SocketAddrV4> {
    match a {
        SocketAddr::V4(a) => Some(a),
        SocketAddr::V6(_) => None,
    }
}

impl Lan {
    /// Starts a session: binds the discovery UDP port.
    pub fn open(cfg: LanConfig, event: Arc<Event>) -> std::io::Result<Lan> {
        let udp = UdpSocket::bind((cfg.bind, cfg.port))?;
        udp.set_broadcast(true)?;
        udp.set_read_timeout(Some(ready::FALLBACK))?;
        log(format!(
            "ldn: local play on, this machine {} (discovery port {} on {}{})",
            cfg.address,
            cfg.port,
            cfg.bind,
            if cfg.peers.is_empty() {
                String::new()
            } else {
                format!(", peers {:?}", cfg.peers)
            }
        ));
        let mac = fake_mac(cfg.address);
        let own_ip = u32::from(cfg.address);
        let sh = Arc::new(Shared {
            cfg,
            udp,
            st: Mutex::new(St {
                state: State::Initialized,
                info: NetworkInfo::default(),
                own_ip,
                reason: reason::NONE,
                changes: [0; NODE_COUNT_MAX],
                accept_policy: 0,
                advertise: Vec::new(),
                mac,
                scanning: false,
                found: Vec::new(),
                hellos: Vec::new(),
                hello_sent: Vec::new(),
                stations: Default::default(),
                next_conn: 1,
                link: None,
                net_gen: 1,
            }),
            event: Mutex::new(event),
            stop: AtomicBool::new(false),
            udp_thread: Mutex::new(None),
            accept_thread: Mutex::new(None),
        });
        let w = sh.clone();
        let t = std::thread::Builder::new().name("ldn udp".into()).spawn(move || udp_worker(&w))?;
        *sh.udp_thread.lock().unwrap() = Some(t);
        Ok(Lan(sh))
    }

    fn st(&self) -> MutexGuard<'_, St> {
        self.0.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn config(&self) -> &LanConfig {
        &self.0.cfg
    }

    /// The event signalled at each change of state or membership.
    pub fn set_event(&self, e: Arc<Event>) {
        *self.0.event.lock().unwrap_or_else(|e| e.into_inner()) = e;
    }

    pub fn state(&self) -> State {
        self.st().state
    }

    /// A plain state change (open/close access point or station).
    pub fn set_state(&self, s: State) {
        let mut st = self.st();
        self.0.set_state(&mut st, s);
    }

    /// Ends the session (Finalize): every socket and thread of it.
    pub fn close(&self) {
        {
            let mut st = self.st();
            end_network(&mut st);
            st.state = State::None;
        }
        self.0.stop.store(true, Ordering::SeqCst);
        for t in [&self.0.udp_thread, &self.0.accept_thread] {
            if let Some(t) = t.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = t.join();
            }
        }
        log("ldn: local play session ended".into());
    }

    /// The network this node hosts or joined (None in other states).
    pub fn network_info(&self) -> Option<NetworkInfo> {
        let st = self.st();
        matches!(st.state, State::AccessPointCreated | State::StationConnected).then(|| st.info.clone())
    }

    /// Takes the per-node changes since the last call.
    pub fn take_changes(&self) -> [u8; NODE_COUNT_MAX] {
        std::mem::take(&mut self.st().changes)
    }

    pub fn disconnect_reason(&self) -> u32 {
        self.st().reason
    }

    /// This node's address and the mask given to the game (one that holds
    /// every node).
    pub fn ipv4(&self) -> (u32, u32) {
        let st = self.st();
        let nodes = if matches!(st.state, State::AccessPointCreated | State::StationConnected) {
            st.info.node_addresses()
        } else {
            Vec::new()
        };
        (st.own_ip, mask_for(st.own_ip, &nodes))
    }

    /// The other nodes of the current network (game traffic goes to them).
    pub fn peer_addresses(&self) -> Vec<Ipv4Addr> {
        let st = self.st();
        if !matches!(st.state, State::AccessPointCreated | State::StationConnected) {
            return Vec::new();
        }
        st.info.node_addresses().into_iter().filter(|&a| a != st.own_ip).map(Ipv4Addr::from).collect()
    }

    /// Whether a network is up (hosted or joined).
    pub fn in_network(&self) -> bool {
        matches!(self.st().state, State::AccessPointCreated | State::StationConnected)
    }

    pub fn set_accept_policy(&self, p: u8) {
        let mut st = self.st();
        st.accept_policy = p;
        st.info.set_station_accept_policy(p);
    }

    pub fn set_advertise_data(&self, d: &[u8]) -> Result<(), u32> {
        if d.len() > ADVERTISE_MAX {
            return Err(rc::ADVERTISE_DATA_TOO_LARGE);
        }
        let mut st = self.st();
        if st.advertise != d {
            let head: String = d.iter().take(48).map(|b| format!("{b:02x}")).collect();
            log(format!("ldn: advertise data {} bytes: {head}...", d.len()));
        }
        st.advertise = d.to_vec();
        if st.state == State::AccessPointCreated {
            st.info.set_advertise_data(d);
            self.0.sync_stations(&mut st);
        }
        Ok(())
    }

    /// Hosts a network (CreateNetwork). `config`: a CreateNetworkConfig
    /// (0x98); `security`: CreateNetworkPrivate's SecurityParameter.
    pub fn create_network(&self, config: &[u8], security: Option<&[u8]>) -> Result<(), u32> {
        let cfg = CreateNetworkConfig(config);
        let me = &self.0.cfg;
        let listener = match TcpListener::bind((me.bind, me.port)).and_then(|l| {
            l.set_nonblocking(true)?;
            Ok(l)
        }) {
            Ok(l) => l,
            Err(e) => {
                log(format!("ldn: cannot listen on TCP port {} of {}: {e}", me.port, me.bind));
                return Err(rc::CONNECTION_FAILED);
            }
        };
        let epoch = {
            let mut st = self.st();
            if st.state != State::AccessPoint {
                return Err(rc::BAD_STATE);
            }
            let mut n = NetworkInfo::default();
            n.set_intent_id(cfg.intent_id());
            match security {
                Some(p) if p.len() >= 0x20 => {
                    n.set_server_random(p[..16].try_into().unwrap());
                    n.set_session_id(p[16..32].try_into().unwrap());
                }
                _ => {
                    n.set_server_random(random16());
                    n.set_session_id(random16());
                }
            }
            n.set_bssid(st.mac);
            n.set_ssid(b"12345678123456781234567812345678");
            n.set_channel(if cfg.channel() > 0 { cfg.channel() } else { 6 });
            n.set_link_level(3);
            n.set_network_type(2);
            n.set_security_mode(cfg.security_mode());
            n.set_station_accept_policy(st.accept_policy);
            let max = cfg.node_count_max();
            n.set_node_count_max(if (1..=NODE_COUNT_MAX as u8).contains(&max) { max } else { 8 });
            let mut host = NodeInfo::default();
            host.set_ipv4(u32::from(me.address));
            host.set_mac(st.mac);
            host.set_node_id(0);
            host.set_connected(true);
            host.set_user_name_raw(cfg.user_name());
            host.set_local_communication_version(cfg.local_communication_version());
            n.set_node(0, &host);
            n.set_node_count(1);
            n.set_advertise_data(&st.advertise.clone());
            n.set_authentication_id(random_u64());
            st.info = n;
            st.own_ip = u32::from(me.address);
            st.changes = [0; NODE_COUNT_MAX];
            st.reason = reason::NONE;
            st.net_gen += 1;
            log(format!(
                "ldn: hosting {:016x} scene {} for {} players, version {}, as {} on TCP {}",
                st.info.local_communication_id(),
                st.info.scene_id(),
                st.info.node_count_max(),
                cfg.local_communication_version(),
                me.address,
                me.port
            ));
            self.0.set_state(&mut st, State::AccessPointCreated);
            st.net_gen
        };
        let sh = self.0.clone();
        let t = std::thread::Builder::new()
            .name("ldn accept".into())
            .spawn(move || host_accept(&sh, epoch, listener))
            .map_err(|_| rc::CONNECTION_FAILED)?;
        let old = self.0.accept_thread.lock().unwrap_or_else(|e| e.into_inner()).replace(t);
        if let Some(old) = old {
            let _ = old.join();
        }
        Ok(())
    }

    /// Ends the hosted network (DestroyNetwork, CloseAccessPoint).
    pub fn destroy_network(&self) {
        {
            let mut st = self.st();
            if st.state == State::AccessPointCreated {
                log("ldn: network closed by this host".into());
                end_network(&mut st);
                self.0.set_state(&mut st, State::AccessPoint);
            }
        }
        if let Some(t) = self.0.accept_thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }

    /// Closes one station's connection (Reject).
    pub fn reject(&self, ip: u32) {
        let st = self.st();
        for s in st.stations.iter().flatten() {
            if let Ok(SocketAddr::V4(a)) = s.1.peer_addr()
                && u32::from(*a.ip()) == ip
            {
                log(format!("ldn: rejecting {a}"));
                let _ = s.1.shutdown(Shutdown::Both);
            }
        }
    }

    /// Leaves the joined network (Disconnect, CloseStation).
    pub fn disconnect(&self) {
        let mut st = self.st();
        if st.state == State::StationConnected {
            log("ldn: left the network".into());
            end_network(&mut st);
            st.reason = reason::DISCONNECTED_BY_USER;
            self.0.set_state(&mut st, State::Station);
        }
    }

    /// Finds networks (Scan): asks by broadcast and the configured peers,
    /// waits for answers and the hosts' version hellos. Blocks up to about
    /// 0.8 s; `exit` cuts it short.
    pub fn scan(&self, filter: &ScanFilter, max: usize, exit: &AtomicBool) -> Vec<NetworkInfo> {
        let me = &self.0.cfg;
        {
            let mut st = self.st();
            st.scanning = true;
            st.found.clear();
            st.hellos.clear();
            st.hello_sent.clear();
        }
        let scan = lan_proto::encode(Kind::Scan, &[]);
        let mut targets: Vec<SocketAddrV4> = me.peers.clone();
        // Copies on one PC with no peers named: the other 127.0.0.x copies.
        if me.loopback && targets.is_empty() {
            targets = (1..=8)
                .map(|n| Ipv4Addr::new(127, 0, 0, n))
                .filter(|ip| *ip != me.address)
                .map(|ip| SocketAddrV4::new(ip, me.port))
                .collect();
        }
        if !me.loopback {
            targets.push(SocketAddrV4::new(Ipv4Addr::BROADCAST, me.port));
            let (ip, mask) = self.ipv4();
            let sub = Ipv4Addr::from(ip | !mask);
            if mask != 0 && sub != Ipv4Addr::BROADCAST {
                targets.push(SocketAddrV4::new(sub, me.port));
            }
        }
        let mut errors = Vec::new();
        for t in &targets {
            if let Err(e) = self.0.udp.send_to(&scan, t) {
                errors.push(format!("{t}: {e}"));
            }
        }
        let start = Instant::now();
        let mut resent = false;
        while start.elapsed() < SCAN_TIME && !exit.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
            // Peers that have not answered yet are asked once more (a VPN may
            // drop the first datagram).
            if !resent && start.elapsed() >= SCAN_TIME / 2 {
                resent = true;
                let answered: Vec<Ipv4Addr> = self.st().found.iter().map(|f| *f.1.ip()).collect();
                for p in me.peers.iter().filter(|p| !answered.contains(p.ip())) {
                    let _ = self.0.udp.send_to(&scan, p);
                }
            }
        }
        // The hellos of the hosts that answered.
        let hello_end = Instant::now() + HELLO_TIME;
        while Instant::now() < hello_end && !exit.load(Ordering::SeqCst) {
            {
                let st = self.st();
                if st.found.iter().all(|f| st.hellos.iter().any(|h| h.0 == *f.1.ip())) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (found, hellos) = {
            let mut st = self.st();
            st.scanning = false;
            (std::mem::take(&mut st.found), std::mem::take(&mut st.hellos))
        };
        let mut out: Vec<NetworkInfo> = Vec::new();
        let mut seen = Vec::new();
        let mut notes = Vec::new();
        for (mut n, from) in found {
            if seen.contains(&n.bssid()) || !n.sanitize() {
                continue;
            }
            seen.push(n.bssid());
            if !filter.accepts(&n) {
                notes.push(format!("{from}: another game's or scene's network"));
                continue;
            }
            match hellos.iter().find(|h| h.0 == *from.ip()) {
                Some((_, theirs)) => match guard::compare(&me.game, theirs) {
                    guard::Verdict::Same => notes.push(format!("{from}: Homeport, same version")),
                    guard::Verdict::DlcDiffers => notes.push(format!(
                        "{from}: Homeport, same version, other add-on content (allowed; content only one side has may not show for the other)"
                    )),
                    guard::Verdict::Mismatch(why) => {
                        log(format!(
                            "ldn: found a game on {} but it is running {why}; both sides need the same game and update",
                            from.ip()
                        ));
                        continue;
                    }
                },
                None => notes.push(format!("{from}: no version hello (not Homeport), kept")),
            }
            if out.len() < max {
                out.push(n);
            }
        }
        log(format!(
            "ldn: scan to {}{}: {} network(s){}{}",
            targets.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(", "),
            if errors.is_empty() {
                String::new()
            } else {
                format!(" (send errors: {})", errors.join("; "))
            },
            out.len(),
            if notes.is_empty() { "" } else { ": " },
            notes.join("; ")
        ));
        out
    }

    /// Joins a network found by a scan (Connect). Blocks up to a few
    /// seconds. `user_name`: UserConfig's; `version`: the game's local
    /// communication version.
    pub fn connect(&self, target: &NetworkInfo, user_name: &[u8], version: i32) -> Result<(), u32> {
        let me = &self.0.cfg;
        let host = target.node(0);
        let host_version = host.local_communication_version() as i32;
        if version != host_version {
            log(format!(
                "ldn: not joining {}: its local communication version is {host_version}, this game's {version}",
                ip_text(host.ipv4())
            ));
            return Err(if version < host_version { rc::VERSION_TOO_LOW } else { rc::VERSION_TOO_HIGH });
        }
        let mac = {
            let st = self.st();
            if st.state != State::Station {
                return Err(rc::BAD_STATE);
            }
            st.mac
        };
        let addr = SocketAddrV4::new(super::vsock::alias_real(Ipv4Addr::from(host.ipv4())), me.port);
        let stream = match TcpStream::connect_timeout(&addr.into(), CONNECT_TIME) {
            Ok(s) => s,
            Err(e) => {
                log(format!("ldn: TCP connection to the host at {addr} failed: {e}"));
                return Err(rc::CONNECTION_FAILED);
            }
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = stream.set_read_timeout(Some(ready::FALLBACK));
        let mut node = NodeInfo::default();
        node.set_ipv4(u32::from(me.address));
        node.set_mac(mac);
        node.set_connected(true);
        node.set_user_name_raw(user_name);
        node.set_local_communication_version(version as i16);
        if let Err(e) = (&stream).write_all(&lan_proto::encode(Kind::Connect, &node.0)) {
            log(format!("ldn: Connect not sent to {addr}: {e}"));
            return Err(rc::CONNECTION_FAILED);
        }
        // The first SyncNetwork that holds this node.
        let mut rx = Stream::default();
        let end = Instant::now() + HANDSHAKE_TIME;
        let joined = 'wait: loop {
            if Instant::now() > end || self.0.stop.load(Ordering::SeqCst) {
                break None;
            }
            if !ready::readable(&stream, TICK) {
                continue;
            }
            let mut buf = [0u8; 2048];
            match (&stream).read(&mut buf) {
                Ok(0) => break None,
                Ok(n) => rx.push(&buf[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
                Err(_) => break None,
            }
            loop {
                match rx.next_message() {
                    Next::Message(Kind::SyncNetwork, body) => {
                        let Some(mut info) = NetworkInfo::from_bytes(&body) else { continue };
                        if !info.sanitize() {
                            continue;
                        }
                        if let Some(i) = (1..NODE_COUNT_MAX).find(|&i| info.node(i).mac() == mac) {
                            break 'wait Some((info, i));
                        }
                    }
                    Next::Message(..) => {}
                    Next::Incomplete => break,
                    Next::Invalid => break 'wait None,
                }
            }
        };
        let Some((info, slot)) = joined else {
            log(format!("ldn: the host at {addr} did not take this node (full, closed, or refused it)"));
            let _ = stream.shutdown(Shutdown::Both);
            return Err(rc::CONNECTION_FAILED);
        };
        let epoch = {
            let mut st = self.st();
            if st.state != State::Station {
                let _ = stream.shutdown(Shutdown::Both);
                return Err(rc::BAD_STATE);
            }
            st.own_ip = info.node(slot).ipv4();
            st.info = info;
            st.reason = reason::NONE;
            st.changes = [0; NODE_COUNT_MAX];
            st.net_gen += 1;
            st.link = stream.try_clone().ok();
            log(format!(
                "ldn: joined {} as node {slot} ({}), {} nodes",
                addr.ip(),
                ip_text(st.own_ip),
                st.info.node_count()
            ));
            self.0.set_state(&mut st, State::StationConnected);
            st.net_gen
        };
        let sh = self.0.clone();
        let _ = std::thread::Builder::new()
            .name("ldn link".into())
            .spawn(move || station_link(&sh, epoch, stream, rx));
        Ok(())
    }
}

/// Shuts every connection of the current network and stops its threads.
fn end_network(st: &mut St) {
    for s in st.stations.iter_mut() {
        if let Some((_, c)) = s.take() {
            let _ = c.shutdown(Shutdown::Both);
        }
    }
    if let Some(l) = st.link.take() {
        let _ = l.shutdown(Shutdown::Both);
    }
    st.net_gen += 1;
    st.info = NetworkInfo::default();
    st.own_ip = 0;
}

impl Shared {
    fn signal(&self) {
        self.event.lock().unwrap_or_else(|e| e.into_inner()).signal();
    }

    fn set_state(&self, st: &mut St, s: State) {
        if st.state != s {
            log(format!("ldn: state {} -> {}", state_name(st.state), state_name(s)));
            st.state = s;
        }
        if st.own_ip == 0 {
            st.own_ip = u32::from(self.cfg.address);
        }
        self.signal();
    }

    /// Host: sends the NetworkInfo to every station.
    fn sync_stations(&self, st: &mut St) {
        let p = lan_proto::encode(Kind::SyncNetwork, st.info.bytes());
        for s in st.stations.iter_mut() {
            if let Some((_, c)) = s
                && (&*c).write_all(&p).is_err()
            {
                let _ = c.shutdown(Shutdown::Both);
            }
        }
    }
}

fn udp_worker(sh: &Arc<Shared>) {
    let mut buf = vec![0u8; lan_proto::MAX_PACKET];
    let mut foreign_logged = 0;
    while !sh.stop.load(Ordering::SeqCst) {
        if !ready::readable(&sh.udp, TICK) {
            continue;
        }
        let (n, from) = match sh.udp.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(a))) => (n, a),
            // Windows' report of an earlier datagram nobody took.
            Ok(_) | Err(_) => continue,
        };
        let p = &buf[..n];
        if !is_local_address(*from.ip()) {
            if foreign_logged < 5 {
                foreign_logged += 1;
                log("ldn: ignored a datagram from outside the local network".into());
            }
            continue;
        }
        if let Some((theirs, reply)) = guard::decode(p) {
            if !reply {
                let _ = sh.udp.send_to(&guard::encode(&sh.cfg.game, true), from);
                if let guard::Verdict::Mismatch(why) = guard::compare(&sh.cfg.game, &theirs) {
                    log(format!("ldn: a game on {} looked for this one but is running {why}", from.ip()));
                }
            }
            let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
            if st.scanning && !st.hellos.iter().any(|h| h.0 == *from.ip()) {
                st.hellos.push((*from.ip(), theirs));
            }
            continue;
        }
        let Some((kind, body, _)) = lan_proto::decode(p) else { continue };
        match kind {
            Kind::Scan => {
                let st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
                if st.state != State::AccessPointCreated {
                    continue;
                }
                let resp = lan_proto::encode(Kind::ScanResp, st.info.bytes());
                drop(st);
                if let Err(e) = sh.udp.send_to(&resp, from) {
                    log(format!("ldn: answer to the scan from {from} not sent: {e}"));
                }
            }
            Kind::ScanResp => {
                let Some(info) = NetworkInfo::from_bytes(&body).filter(|_| body.len() == NETWORK_INFO_SIZE) else {
                    continue;
                };
                let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
                if !st.scanning || st.found.len() >= 64 {
                    continue;
                }
                st.found.push((info, from));
                if !st.hello_sent.contains(from.ip()) {
                    st.hello_sent.push(*from.ip());
                    drop(st);
                    let _ = sh.udp.send_to(&guard::encode(&sh.cfg.game, false), from);
                }
            }
            Kind::Connect | Kind::SyncNetwork => {}
        }
    }
}

fn host_accept(sh: &Arc<Shared>, epoch: u64, listener: TcpListener) {
    loop {
        if sh.stop.load(Ordering::SeqCst) || sh.st.lock().unwrap_or_else(|e| e.into_inner()).net_gen != epoch {
            return;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let Some(peer) = v4(peer).filter(|p| is_local_address(*p.ip())) else {
                    log(format!("ldn: TCP connection from {peer} refused: not a local network address"));
                    continue;
                };
                let sh = sh.clone();
                let _ = std::thread::Builder::new()
                    .name("ldn station".into())
                    .spawn(move || host_station(&sh, epoch, stream, peer));
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                log(format!("ldn: TCP accept failed: {e}"));
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Host side of one station: its Connect, then watching for it to leave.
fn host_station(sh: &Arc<Shared>, epoch: u64, stream: TcpStream, peer: SocketAddrV4) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(ready::FALLBACK));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let mut rx = Stream::default();
    let mut buf = [0u8; 2048];
    let end = Instant::now() + HANDSHAKE_TIME;
    let node = 'hs: loop {
        if Instant::now() > end || sh.stop.load(Ordering::SeqCst) {
            break None;
        }
        if !ready::readable(&stream, TICK) {
            continue;
        }
        match (&stream).read(&mut buf) {
            Ok(0) => break None,
            Ok(n) => rx.push(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(_) => break None,
        }
        loop {
            match rx.next_message() {
                Next::Message(Kind::Connect, body) if body.len() == NODE_INFO_SIZE => {
                    break 'hs NodeInfo::from_bytes(&body);
                }
                Next::Message(..) => {}
                Next::Incomplete => break,
                Next::Invalid => break 'hs None,
            }
        }
    };
    let Some(mut node) = node else {
        log(format!("ldn: {peer} connected but sent no Connect"));
        return;
    };
    // Take a slot.
    let (slot, id) = {
        let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
        if st.net_gen != epoch || st.state != State::AccessPointCreated {
            return;
        }
        let host_version = st.info.node(0).local_communication_version();
        if node.local_communication_version() != host_version {
            log(format!(
                "ldn: {peer} refused: its local communication version is {}, this game's {host_version}",
                node.local_communication_version()
            ));
            return;
        }
        if st.accept_policy == 1 {
            log(format!("ldn: {peer} refused: this host takes no one (accept policy)"));
            return;
        }
        let max = (st.info.node_count_max() as usize).min(NODE_COUNT_MAX);
        let Some(slot) = (1..max).find(|&i| !st.info.node(i).is_connected()) else {
            log(format!("ldn: {peer} refused: the network is full"));
            return;
        };
        // (Two copies on one PC connect from 127.0.0.1 whatever their
        // address: std cannot bind a socket before connecting it.)
        if node.ipv4() != u32::from(*peer.ip()) && !peer.ip().is_loopback() {
            log(format!(
                "ldn: {peer} says its address is {}; using the one it connected from",
                ip_text(node.ipv4())
            ));
            node.set_ipv4(u32::from(*peer.ip()));
        }
        node.set_node_id(slot as i8);
        node.set_connected(true);
        node.0[0x2C] = 0;
        st.info.set_node(slot, &node);
        st.info.recount();
        st.changes[slot] |= change::CONNECT;
        let id = st.next_conn;
        st.next_conn += 1;
        match stream.try_clone() {
            Ok(c) => st.stations[slot] = Some((id, c)),
            Err(_) => return,
        }
        log(format!("ldn: node {slot} joined from {peer} ({} nodes)", st.info.node_count()));
        sh.sync_stations(&mut st);
        sh.signal();
        (slot, id)
    };
    // Until it leaves: a station sends nothing more.
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            break;
        }
        if !ready::readable(&stream, TICK) {
            let st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
            if st.net_gen != epoch || !matches!(st.stations[slot], Some((i, _)) if i == id) {
                return;
            }
            continue;
        }
        match (&stream).read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
    if st.net_gen == epoch && matches!(st.stations[slot], Some((i, _)) if i == id) {
        st.stations[slot] = None;
        st.info.set_node(slot, &NodeInfo::default());
        st.info.recount();
        st.changes[slot] |= change::DISCONNECT;
        log(format!("ldn: node {slot} ({peer}) left ({} nodes)", st.info.node_count()));
        sh.sync_stations(&mut st);
        sh.signal();
    }
}

/// Station side: SyncNetwork updates until the host goes away.
fn station_link(sh: &Arc<Shared>, epoch: u64, stream: TcpStream, mut rx: Stream) {
    let mut buf = [0u8; 2048];
    let mut clean = false;
    'run: loop {
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        if !ready::readable(&stream, TICK) {
            if sh.st.lock().unwrap_or_else(|e| e.into_inner()).net_gen != epoch {
                return;
            }
            continue;
        }
        match (&stream).read(&mut buf) {
            Ok(0) => {
                clean = true;
                break;
            }
            Ok(n) => rx.push(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(_) => break,
        }
        loop {
            match rx.next_message() {
                Next::Message(Kind::SyncNetwork, body) => {
                    let Some(mut info) = NetworkInfo::from_bytes(&body) else { continue };
                    if !info.sanitize() {
                        continue;
                    }
                    let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
                    if st.net_gen != epoch {
                        return;
                    }
                    for i in 0..NODE_COUNT_MAX {
                        let (was, is) = (st.info.node(i).is_connected(), info.node(i).is_connected());
                        if was != is {
                            st.changes[i] |= if is { change::CONNECT } else { change::DISCONNECT };
                        }
                    }
                    let mac = st.mac;
                    if !(1..NODE_COUNT_MAX).any(|i| info.node(i).mac() == mac) {
                        // The host dropped this node.
                        break 'run;
                    }
                    st.info = info;
                    sh.signal();
                }
                Next::Message(..) => {}
                Next::Incomplete => break,
                Next::Invalid => break 'run,
            }
        }
    }
    let mut st = sh.st.lock().unwrap_or_else(|e| e.into_inner());
    if st.net_gen == epoch && st.state == State::StationConnected {
        log(format!(
            "ldn: the host {}",
            if clean { "closed the network" } else { "is gone (connection lost)" }
        ));
        end_network(&mut st);
        st.reason = if clean { reason::DESTROYED_BY_USER } else { reason::SIGNAL_LOST };
        sh.set_state(&mut st, State::Station);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> GameVersion {
        GameVersion {
            title: 0x0100_6F80_0232_6000,
            version: Some(0x22_0000),
            dlc: vec![],
        }
    }

    /// Host on 127.0.0.1, station on 127.0.0.2 (scanning by unicast), on a
    /// port of their own.
    fn pair(host_game: GameVersion) -> (Lan, Lan, Arc<Event>, Arc<Event>) {
        let port = crate::net::tests::free_port();
        let cfg = |ip: [u8; 4], peers: Vec<SocketAddrV4>, game: GameVersion| LanConfig {
            address: Ipv4Addr::from(ip),
            bind: Ipv4Addr::from(ip),
            port,
            peers,
            loopback: true,
            game,
        };
        let (eh, es) = (Arc::new(Event::default()), Arc::new(Event::default()));
        let host = Lan::open(cfg([127, 0, 0, 1], vec![], host_game), eh.clone()).unwrap();
        let sta = Lan::open(cfg([127, 0, 0, 2], vec![SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)], game()), es.clone()).unwrap();
        (host, sta, eh, es)
    }

    fn create_config(id: u64, scene: u16, max: u8, version: i16) -> Vec<u8> {
        let mut c = vec![0u8; CREATE_NETWORK_CONFIG_SIZE];
        c[0x44..0x48].copy_from_slice(b"Host");
        c[0x78..0x80].copy_from_slice(&id.to_le_bytes());
        c[0x82..0x84].copy_from_slice(&scene.to_le_bytes());
        c[0x8A] = max;
        c[0x8C..0x8E].copy_from_slice(&version.to_le_bytes());
        c
    }

    fn filter(id: u64, scene: Option<u16>) -> ScanFilter {
        let mut f = [0u8; SCAN_FILTER_SIZE];
        f[0..8].copy_from_slice(&id.to_le_bytes());
        let mut flags = filter::LOCAL_COMMUNICATION_ID;
        if let Some(s) = scene {
            f[0x0A..0x0C].copy_from_slice(&s.to_le_bytes());
            flags |= filter::SCENE_ID;
        }
        f[0x5C..0x60].copy_from_slice(&flags.to_le_bytes());
        ScanFilter(f)
    }

    fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    const ID: u64 = 0x0100_6F80_0232_6000;
    static NO_EXIT: AtomicBool = AtomicBool::new(false);

    #[test]
    fn scan_connect_leave_destroy() {
        let (host, sta, eh, es) = pair(game());
        host.set_state(State::AccessPoint);
        host.set_advertise_data(b"island").unwrap();
        host.create_network(&create_config(ID, 1, 8, 3), None).unwrap();
        assert_eq!(host.state(), State::AccessPointCreated);
        assert!(eh.is_signaled());
        sta.set_state(State::Station);
        // Filtered by game and scene.
        assert!(sta.scan(&filter(ID + 1, None), 8, &NO_EXIT).is_empty());
        assert!(sta.scan(&filter(ID, Some(2)), 8, &NO_EXIT).is_empty());
        let found = sta.scan(&filter(ID, Some(1)), 8, &NO_EXIT);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].advertise_data(), b"island");
        assert_eq!(found[0].node(0).ipv4(), 0x7F00_0001);
        // Wrong version: refused before connecting.
        assert_eq!(sta.connect(&found[0], b"Guest", 4), Err(rc::VERSION_TOO_HIGH));
        assert_eq!(sta.connect(&found[0], b"Guest", 2), Err(rc::VERSION_TOO_LOW));
        es.clear();
        sta.connect(&found[0], b"Guest", 3).unwrap();
        assert_eq!(sta.state(), State::StationConnected);
        assert!(es.is_signaled());
        let si = sta.network_info().unwrap();
        assert_eq!(si.node_count(), 2);
        assert_eq!(si.node(1).user_name(), "Guest");
        assert_eq!(sta.ipv4().0, 0x7F00_0002);
        assert_eq!(sta.peer_addresses(), vec![Ipv4Addr::LOCALHOST]);
        wait_for("the host to see 2 nodes", || host.network_info().unwrap().node_count() == 2);
        assert_eq!(host.peer_addresses(), vec![Ipv4Addr::new(127, 0, 0, 2)]);
        assert_eq!(host.take_changes()[1], change::CONNECT);
        // A change on the host reaches the station.
        host.set_advertise_data(b"island2").unwrap();
        wait_for("SyncNetwork", || sta.network_info().is_some_and(|n| n.advertise_data() == b"island2"));
        // The station leaves: the host sees one node and a Disconnect.
        sta.disconnect();
        assert_eq!(sta.state(), State::Station);
        assert_eq!(sta.disconnect_reason(), reason::DISCONNECTED_BY_USER);
        wait_for("the host to see 1 node", || host.network_info().unwrap().node_count() == 1);
        assert_eq!(host.take_changes()[1], change::DISCONNECT);
        // Join again, then the host closes: the station is back in Station.
        let found = sta.scan(&filter(ID, None), 8, &NO_EXIT);
        assert_eq!(found.len(), 1, "the second scan");
        sta.connect(&found[0], b"Guest", 3).unwrap();
        wait_for("the host to see 2 nodes", || host.network_info().unwrap().node_count() == 2);
        host.destroy_network();
        assert_eq!(host.state(), State::AccessPoint);
        wait_for("the station to lose the network", || sta.state() == State::Station);
        assert_eq!(sta.disconnect_reason(), reason::DESTROYED_BY_USER);
        assert!(sta.network_info().is_none());
        // Nothing hosted: nothing found.
        assert!(sta.scan(&filter(ID, None), 8, &NO_EXIT).is_empty());
        host.close();
        sta.close();
    }

    #[test]
    fn other_update_is_left_out() {
        let other = GameVersion {
            version: Some(0x10_0000),
            ..game()
        };
        let (host, sta, _, _) = pair(other);
        host.set_state(State::AccessPoint);
        host.create_network(&create_config(ID, 0, 8, 3), None).unwrap();
        sta.set_state(State::Station);
        assert!(sta.scan(&filter(ID, None), 8, &NO_EXIT).is_empty());
        host.close();
        sta.close();
    }

    #[test]
    fn full_network_refuses() {
        // A network for two: the second station is refused.
        let (host, sta, _, _) = pair(game());
        host.set_state(State::AccessPoint);
        host.create_network(&create_config(ID, 0, 2, 3), None).unwrap();
        sta.set_state(State::Station);
        let found = sta.scan(&filter(ID, None), 8, &NO_EXIT);
        sta.connect(&found[0], b"One", 3).unwrap();
        let port = sta.config().port;
        let third = Lan::open(
            LanConfig {
                address: Ipv4Addr::new(127, 0, 0, 3),
                bind: Ipv4Addr::new(127, 0, 0, 3),
                port,
                peers: vec![SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)],
                loopback: true,
                game: game(),
            },
            Arc::new(Event::default()),
        )
        .unwrap();
        third.set_state(State::Station);
        let found = third.scan(&filter(ID, None), 8, &NO_EXIT);
        assert_eq!(found.len(), 1);
        assert_eq!(third.connect(&found[0], b"Two", 3), Err(rc::CONNECTION_FAILED));
        assert_eq!(host.network_info().unwrap().node_count(), 2);
        for l in [host, sta, third] {
            l.close();
        }
    }
}
