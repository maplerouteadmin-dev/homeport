//! Online play: games reach Homeport's own server (swrc-server) instead of
//! Nintendo's. One computer hosts it; the others join, finding it on the
//! home network (or by an address a friend sent). The choice is kept in
//! online.json beside the settings and passed to every game as it starts.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The server's HTTPS port (443 needs root on Linux).
pub const HTTPS_PORT: u16 = 8443;
/// Where the server's second NAT check listens (its ports plus this).
const NAT2_OFFSET: u16 = 1000;
/// The server's discovery port and question (swrc-server's discover.rs).
const DISCOVER_PORT: u16 = 47822;
const ASK: &[u8] = b"HOMEPORT-ONLINE?";

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Mode {
    #[default]
    Off,
    /// This computer runs the server. `address`: where friends in other
    /// homes reach it (a VPN's address, or the home's internet address);
    /// empty: friends on the home network only.
    Host { address: String },
    /// Another computer's server: its name, address (host[:port]) and
    /// certificate fingerprint (empty, from before they were looked up for
    /// typed addresses too: any is taken).
    Join { name: String, addr: String, pin: String },
}

/// A server found on the home network.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub addr: String,
    pub pin: String,
}

fn file() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(|d| d.join("online.json"))
}

pub fn load() -> Mode {
    let Some(v) = file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    else {
        return Mode::Off;
    };
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    match text("mode").as_str() {
        "host" => Mode::Host { address: text("address") },
        "join" if !text("addr").trim().is_empty() => Mode::Join { name: text("name"), addr: text("addr"), pin: text("pin") },
        _ => Mode::Off,
    }
}

pub fn store(mode: &Mode) {
    let v = match mode {
        Mode::Off => serde_json::json!({ "mode": "off" }),
        Mode::Host { address } => serde_json::json!({ "mode": "host", "address": address }),
        Mode::Join { name, addr, pin } => serde_json::json!({ "mode": "join", "name": name, "addr": addr, "pin": pin }),
    };
    if let Some(p) = file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, v.to_string());
    }
}

/// This computer's address on the home network (the one its default route
/// leaves from; nothing is sent).
pub fn lan_ip() -> Option<Ipv4Addr> {
    let u = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    u.connect(("192.0.2.123", 9)).ok()?;
    match u.local_addr().ok()? {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    }
}

/// "host", "host:port", "1.2.3.4" or "1.2.3.4:port" (port 8443 when left out).
fn resolve(addr: &str) -> Option<SocketAddrV4> {
    let addr = addr.trim();
    let with_port = if addr.contains(':') { addr.to_owned() } else { format!("{addr}:{HTTPS_PORT}") };
    with_port.to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v4) => Some(v4),
        _ => None,
    })
}

/// An invite's two parts: the address, and the start of the server's
/// certificate fingerprint when the invite has it ("address#code").
fn split_invite(text: &str) -> (String, String) {
    let text = text.trim();
    let (addr, code) = text.split_once('#').unwrap_or((text, ""));
    (addr.trim().to_owned(), code.trim().to_ascii_lowercase())
}

/// The ports friends in other homes need to reach on the host's home (with
/// a router: forwarded to the computer that hosts). TCP: signing in. UDP:
/// the check games do of both players' routers before they connect.
pub const UDP_PORTS: [u16; 8] = [10025, 10125, 11025, 11125, 33334, 33335, 34334, 34335];

/// Whether `ip` is this computer's (its VPN address, say).
fn is_mine(ip: Ipv4Addr) -> bool {
    UdpSocket::bind((ip, 0)).is_ok()
}

/// This computer's address for its own games, and the address to tell the
/// server for friends who come in through the router. With a VPN's address
/// the games here use that one too: then every player knows every other by
/// their VPN address.
fn host_addresses(address: &str) -> Result<(Ipv4Addr, Option<String>), String> {
    let address = address.trim();
    if !address.is_empty() {
        let host = address.rsplit_once(':').map_or(address, |(h, _)| h);
        match resolve(address) {
            Some(at) if is_mine(*at.ip()) => return Ok((*at.ip(), None)),
            // A VPN that is off, or a router that is itself behind another
            // one (the provider's): nobody outside reaches either.
            Some(at) if near(*at.ip()) => {
                return Err(format!("{address} isn't this computer's address right now. If it's a VPN's, switch the VPN on. If your router shows it, your provider gives you no address of your own: use a VPN."));
            }
            Some(_) => return Ok((lan_ip().ok_or(NO_NETWORK)?, Some(host.to_owned()))),
            None => return Err(format!("Can't find \"{address}\". Is the VPN on, and the address right?")),
        }
    }
    Ok((lan_ip().ok_or(NO_NETWORK)?, None))
}

/// An address that only means something in one home, at a provider or in a
/// VPN.
fn near(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
}

/// Whether `address` is one of this computer's own: a VPN's. The server
/// then answers on the VPN only.
pub fn is_vpn(address: &str) -> bool {
    address.parse().is_ok_and(is_mine)
}

const NO_NETWORK: &str = "This computer isn't on a network.";

/// This computer's server's fingerprint (its certificate is made at its
/// first start).
fn own_pin() -> Option<String> {
    let cert = std::fs::read(server_dir()?.join("server-cert.der")).ok()?;
    Some(fingerprint(&cert))
}

fn fingerprint(cert: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(cert).iter().map(|b| format!("{b:02x}")).collect()
}

/// What to send a friend: where this computer is, and enough of its
/// server's fingerprint (128 bits) to know it's really this one.
pub fn invite(address: &str) -> Option<String> {
    let at = if address.trim().is_empty() { lan_ip()?.to_string() } else { address.trim().to_owned() };
    Some(format!("{at}#{}", &own_pin()?[..32]))
}

/// What a look at a friend's server found.
#[derive(Debug, Default)]
pub struct Report {
    /// Its certificate's fingerprint.
    pub pin: String,
    /// UDP ports that gave no answer.
    pub closed: Vec<u16>,
    /// The router here gives every destination another port (many phone
    /// hotspots): two players behind such routers can't reach each other.
    pub strict: bool,
}

/// Takes any certificate, and keeps its fingerprint: the caller compares
/// it. (The handshake still proves that the server has the key.)
#[derive(Debug)]
struct Look {
    seen: std::sync::Mutex<String>,
    provider: std::sync::Arc<rustls::crypto::CryptoProvider>,
}

mod look {
    use super::{Look, fingerprint};
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, Error, SignatureScheme, crypto};

    impl ServerCertVerifier for Look {
        fn verify_server_cert(
            &self,
            cert: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            *self.seen.lock().unwrap() = fingerprint(cert);
            Ok(ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            crypto::verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
        }
        fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            crypto::verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider.signature_verification_algorithms.supported_schemes()
        }
    }
}

/// Opens a secure connection to the server at `at`, for its fingerprint.
fn server_pin(at: SocketAddrV4) -> Result<String, String> {
    #[allow(deprecated)] // ring has no post-quantum key exchange; as in the runtime
    let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
    let verifier = std::sync::Arc::new(Look { seen: Default::default(), provider: provider.clone() });
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(verifier.clone())
        .with_no_client_auth();
    let mut s = TcpStream::connect_timeout(&at.into(), Duration::from_secs(3)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(4)));
    let name = "homeport".try_into().expect("a name");
    let mut c = rustls::ClientConnection::new(std::sync::Arc::new(config), name).map_err(|e| e.to_string())?;
    while c.is_handshaking() {
        c.complete_io(&mut s).map_err(|e| e.to_string())?;
    }
    let pin = verifier.seen.lock().unwrap().clone();
    if pin.is_empty() { Err("no certificate".into()) } else { Ok(pin) }
}

/// Looks at a friend's server the way a game will: signs in's port, then
/// the UDP ports.
pub fn look_at(at: SocketAddrV4) -> Result<Report, String> {
    let pin = server_pin(at)?;
    let (mut seen, mut ports) = (Vec::new(), Vec::new());
    if let Ok(u) = UdpSocket::bind(("0.0.0.0", 0)) {
        let _ = u.set_read_timeout(Some(crate::ready::FALLBACK));
        // A NAT check request (type 101: answered from the port asked).
        let ask = [0u32, 0, 0, 0].map(|_| [0u8; 4]).concat();
        let ask = [&101u32.to_be_bytes()[..], &ask[4..]].concat();
        let mut buf = [0u8; 64];
        for _ in 0..3 {
            for p in UDP_PORTS.iter().filter(|p| !seen.contains(*p)) {
                let _ = u.send_to(&ask, (*at.ip(), *p));
            }
            let until = Instant::now() + Duration::from_millis(700);
            while seen.len() < UDP_PORTS.len() && Instant::now() < until {
                if let Some((16, from)) = crate::ready::receive(&u, &mut buf, Duration::from_millis(100))
                    && from.ip() == *at.ip()
                    && UDP_PORTS.contains(&from.port())
                    && !seen.contains(&from.port())
                {
                    seen.push(from.port());
                    ports.push(u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]));
                }
            }
        }
    }
    Ok(Report { pin, closed: UDP_PORTS.into_iter().filter(|p| !seen.contains(p)).collect(), strict: ports.iter().any(|p| *p != ports[0]) })
}

/// Joins the server an invite or address names. It's looked at first, so a
/// wrong address or a closed port is said here and not in the game; its
/// fingerprint is kept, so games take no other server for it. Returns the
/// choice to store, and a warning if something won't work.
pub fn join(text: &str) -> Result<(Mode, String), String> {
    let (addr, code) = split_invite(text);
    if !code.is_empty() && (code.len() < 32 || !code.chars().all(|c| c.is_ascii_hexdigit())) {
        return Err("Part of the invite is missing. Copy all of it, or type just the address before the #.".into());
    }
    let at = resolve(&addr).ok_or_else(|| format!("Can't find \"{addr}\". Is the address right, and this computer online?"))?;
    let r = look_at(at).map_err(|_| {
        format!("No answer from {addr}. Is your friend hosting right now? With a VPN, both need it on. Without one, their router has to pass TCP port {} on.", at.port())
    })?;
    if !r.pin.starts_with(&code) {
        return Err("Another server answered there than the one that made this invite. Ask your friend for a new invite.".into());
    }
    let note = warning(&r);
    Ok((Mode::Join { name: String::new(), addr, pin: r.pin }, note))
}

fn warning(r: &Report) -> String {
    if !r.closed.is_empty() {
        let list = r.closed.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ");
        format!("Signing in works, but playing together won't yet: your friend's router (or firewall) has to pass these UDP ports on too: {list}.")
    } else if r.strict {
        "Signed in, but the network you're on is a strict one (many phone hotspots are): playing together often won't work from it. A VPN on both gets around it.".into()
    } else {
        String::new()
    }
}

/// Whether a server answers at `addr` (its HTTPS port takes connections).
fn answers(addr: SocketAddrV4) -> bool {
    TcpStream::connect_timeout(&addr.into(), Duration::from_millis(400)).is_ok()
}

fn server_exe() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let exe = dir.join(if cfg!(windows) { "swrc-server.exe" } else { "swrc-server" });
    exe.is_file().then_some(exe)
}

fn server_dir() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(|d| d.join("online-server"))
}

/// Starts this computer's server if it isn't running (it keeps running
/// after Homeport closes, so friends can join while a game is played from
/// Steam; Turn off stops it). `address`: see [`Mode::Host`].
pub fn ensure_server(address: &str) -> Result<SocketAddrV4, String> {
    let (ip, public) = host_addresses(address)?;
    // Not offered on the Wi-Fi when friends come by VPN: the addresses
    // players give each other are VPN ones, so everyone joins that way.
    let mut args = vec!["--https".to_owned(), format!("0.0.0.0:{HTTPS_PORT}")];
    if !is_vpn(address) {
        args.extend(["--name".to_owned(), crate::sync::device_name()]);
    }
    if let Some(p) = public {
        args.extend(["--public".to_owned(), p]);
    }
    let at = SocketAddrV4::new(ip, HTTPS_PORT);
    if answers(at) {
        return Ok(at);
    }
    let exe = server_exe().ok_or("swrc-server wasn't found beside Homeport. Reinstall Homeport.")?;
    let dir = server_dir().ok_or("No settings folder.")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Linux: a user service, so it outlives the session or game that
    // started it (a game's process tree ends with the game under Steam).
    #[cfg(target_os = "linux")]
    if systemd_run(&exe, &dir, &args) {
        let _ = std::fs::remove_file(dir.join("server.pid"));
        return wait_for(at);
    }
    let log = std::fs::File::create(dir.join("server.log")).map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.args(&args)
        .arg("--data")
        .arg(&dir)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // Out of the starter's job too (Steam ends a game's job with it), when
    // the job allows that.
    #[cfg(windows)]
    let spawned = {
        use std::os::windows::process::CommandExt;
        const BREAKAWAY: u32 = 0x0100_0000;
        cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200 | BREAKAWAY).spawn().or_else(|_| {
            cmd.creation_flags(0x0800_0000 | 0x0000_0008 | 0x0000_0200);
            cmd.spawn()
        })
    };
    #[cfg(not(windows))]
    let spawned = cmd.spawn();
    let child = spawned.map_err(|e| format!("Could not start the online server: {e}"))?;
    let _ = std::fs::write(dir.join("server.pid"), child.id().to_string());
    wait_for(at)
}

/// The systemd user service running the server (Linux).
#[cfg(target_os = "linux")]
const UNIT: &str = "homeport-online-server";

#[cfg(target_os = "linux")]
fn systemd_run(exe: &std::path::Path, dir: &std::path::Path, args: &[String]) -> bool {
    let log = dir.join("server.log");
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "reset-failed", UNIT])
        .stderr(std::process::Stdio::null())
        .status();
    std::process::Command::new("systemd-run")
        .args(["--user", "--collect", &format!("--unit={UNIT}")])
        .arg(format!("--property=StandardOutput=truncate:{}", log.display()))
        .arg(format!("--property=StandardError=append:{}", log.display()))
        .arg(exe)
        .args(args)
        .arg("--data")
        .arg(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Waits a few seconds for the server to take connections.
fn wait_for(at: SocketAddrV4) -> Result<SocketAddrV4, String> {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if answers(at) {
            return Ok(at);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("The online server didn't start (see server.log in Homeport's settings folder).".into())
}

/// Hosts as `mode` says, and keeps the choice. A server running for another
/// address starts again: it tells players the new one from now on.
pub fn host(mode: &Mode) -> Result<(), String> {
    let Mode::Host { address } = mode else { return Ok(()) };
    host_addresses(address)?;
    if load() != *mode {
        stop_server();
        // Until its port is free.
        let until = Instant::now() + Duration::from_secs(3);
        while lan_ip().is_some_and(|ip| answers(SocketAddrV4::new(ip, HTTPS_PORT))) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    ensure_server(address)?;
    store(mode);
    Ok(())
}

/// Stops the server this computer started.
pub fn stop_server() {
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("systemctl")
        .args(["--user", "stop", UNIT])
        .stderr(std::process::Stdio::null())
        .status();
    let Some(dir) = server_dir() else { return };
    let Some(pid) = std::fs::read_to_string(dir.join("server.pid")).ok().and_then(|t| t.trim().parse::<u32>().ok()) else {
        return;
    };
    // Only if that process is still the server (a number left from before
    // a restart may be another program's now).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/FI", &format!("PID eq {pid}"), "/FI", "IMAGENAME eq swrc-server.exe"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    if std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "swrc-server") {
        let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
    }
    let _ = std::fs::remove_file(dir.join("server.pid"));
}

/// Servers answering on the home network within `wait`.
pub fn discover(wait: Duration) -> Vec<Found> {
    let Ok(u) = UdpSocket::bind(("0.0.0.0", 0)) else { return Vec::new() };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(crate::ready::FALLBACK));
    // Broadcasts, and every address of this /24 asked directly too (many
    // routers don't pass broadcasts between wired and Wi-Fi).
    let mut targets: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST];
    if let Some(ip) = lan_ip() {
        let o = ip.octets();
        targets.push(Ipv4Addr::new(o[0], o[1], o[2], 255));
        targets.extend((1..=254).map(|h| Ipv4Addr::new(o[0], o[1], o[2], h)).filter(|a| *a != ip));
    }
    let mut found: Vec<Found> = Vec::new();
    let until = Instant::now() + wait;
    let mut next_ask = Instant::now();
    let mut buf = [0u8; 2048];
    while Instant::now() < until {
        if Instant::now() >= next_ask {
            for t in &targets {
                let _ = u.send_to(ASK, (*t, DISCOVER_PORT));
            }
            next_ask = Instant::now() + Duration::from_millis(900);
        }
        if let Some((n, from)) = crate::ready::receive(&u, &mut buf, Duration::from_millis(200))
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
            && v.get("homeport_online").is_some()
        {
            let port = v.get("port").and_then(|p| p.as_u64()).unwrap_or(HTTPS_PORT as u64);
            let addr = format!("{}:{port}", from.ip());
            if !found.iter().any(|f| f.addr == addr) {
                let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
                found.push(Found { name: text("name"), addr, pin: text("pin") });
            }
        }
    }
    found
}

/// The environment a game starts with: online play on, and where the
/// server is (hosting: this computer's server, started if needed). Empty
/// when online play is off or the server can't be reached (the game then
/// plays offline, as before).
pub fn game_env() -> Vec<(String, String)> {
    let (at, pin) = match load() {
        Mode::Off => return Vec::new(),
        Mode::Host { address } => match ensure_server(&address) {
            Ok(at) => (at, own_pin().unwrap_or_default()),
            Err(e) => {
                eprintln!("[online] {e}");
                return Vec::new();
            }
        },
        Mode::Join { addr, pin, .. } => match resolve(&addr) {
            Some(at) => (at, pin),
            None => {
                eprintln!("[online] can't find the server {addr}");
                return Vec::new();
            }
        },
    };
    let mut env = vec![
        ("SWRC_NIFM_ONLINE".to_owned(), "1".to_owned()),
        ("SWRC_ONLINE_SERVER".to_owned(), at.ip().to_string()),
        ("SWRC_ONLINE_HTTPS_PORT".to_owned(), at.port().to_string()),
        ("SWRC_ONLINE_NAT2_OFFSET".to_owned(), NAT2_OFFSET.to_string()),
    ];
    if !pin.is_empty() {
        env.push(("SWRC_ONLINE_PIN".to_owned(), pin));
    }
    env
}

/// `swrc-gui --online ...`: what the window does, from a command line.
/// Returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let say = |m: &Mode| match m {
        Mode::Off => println!("Online play: off"),
        Mode::Host { address } => {
            let ip = host_addresses(address).map(|a| a.0).ok();
            println!(
                "Online play: hosting on {}:{HTTPS_PORT} (server {})",
                ip.map(|ip| ip.to_string()).unwrap_or_else(|| "no network".into()),
                if ip.is_some_and(|ip| answers(SocketAddrV4::new(ip, HTTPS_PORT))) { "running" } else { "not running" }
            );
            if let Some(i) = invite(address) {
                println!("Invite for friends: {i}");
            }
        }
        Mode::Join { name, addr, .. } => println!("Online play: joined {} ({addr})", if name.is_empty() { addr } else { name }),
    };
    match args.first().map(String::as_str) {
        Some("host") => {
            let mode = Mode::Host { address: args.get(1).cloned().unwrap_or_default() };
            match host(&mode) {
                Ok(()) => {
                    say(&mode);
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        // What a game would meet at a friend's server, without joining it.
        Some("check") => {
            let (addr, code) = match (args.get(1), load()) {
                (Some(a), _) => split_invite(a),
                (None, Mode::Join { addr, pin, .. }) => (addr, pin),
                _ => {
                    eprintln!("check needs an address or an invite");
                    return 2;
                }
            };
            match resolve(&addr).ok_or_else(|| "no such address".to_owned()).and_then(look_at) {
                Ok(r) => {
                    println!("sign-in (TCP): answers{}", if r.pin.starts_with(&code) { "" } else { ", but it is NOT the server of this invite" });
                    println!("UDP ports without an answer: {}", if r.closed.is_empty() { "none".into() } else { format!("{:?}", r.closed) });
                    println!("this network: {}", if r.strict { "strict (another outside port for each destination)" } else { "fine" });
                    (!r.closed.is_empty() || !r.pin.starts_with(&code)) as i32
                }
                Err(e) => {
                    println!("sign-in (TCP): no answer ({e})");
                    1
                }
            }
        }
        Some("off") => {
            if matches!(load(), Mode::Host { .. }) {
                stop_server();
            }
            store(&Mode::Off);
            say(&Mode::Off);
            0
        }
        Some("join") => {
            let Some(addr) = args.get(1) else {
                eprintln!("join needs an address (or a name found on this network)");
                return 2;
            };
            // A name or address found on this network gets its pin.
            let found = discover(Duration::from_millis(2500));
            let mode = match found.into_iter().find(|f| &f.name == addr || f.addr.starts_with(addr.as_str())) {
                Some(f) => Mode::Join { name: f.name, addr: f.addr, pin: f.pin },
                None => match join(addr) {
                    Ok((m, note)) => {
                        if !note.is_empty() {
                            println!("{note}");
                        }
                        m
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        return 1;
                    }
                },
            };
            store(&mode);
            say(&mode);
            0
        }
        Some("find") => {
            for f in discover(Duration::from_millis(2500)) {
                println!("{}  {}", f.addr, f.name);
            }
            0
        }
        _ => {
            say(&load());
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_have_an_address_and_a_code() {
        assert_eq!(split_invite(" 203.0.113.5#ABCD "), ("203.0.113.5".into(), "abcd".into()));
        assert_eq!(split_invite("203.0.113.5:9000"), ("203.0.113.5:9000".into(), String::new()));
        assert!(join("203.0.113.5#abcd").is_err_and(|e| e.contains("missing")));
    }

    #[test]
    fn says_what_is_wrong_with_a_server() {
        assert_eq!(warning(&Report::default()), "");
        assert!(warning(&Report { closed: vec![33334], ..Default::default() }).contains("33334"));
        assert!(warning(&Report { strict: true, ..Default::default() }).contains("strict"));
    }

    #[test]
    fn a_vpn_address_is_used_here_too() {
        assert_eq!(host_addresses("127.0.0.1").unwrap(), (Ipv4Addr::LOCALHOST, None));
        assert!(is_vpn("127.0.0.1") && !is_vpn("") && !is_vpn("203.0.113.5"));
        // A VPN that's off isn't taken for the home's internet address.
        assert!(host_addresses("100.127.255.254").is_err());
        if let Some(ip) = lan_ip() {
            assert_eq!(host_addresses("203.0.113.5").unwrap(), (ip, Some("203.0.113.5".into())));
            assert_eq!(host_addresses("").unwrap(), (ip, None));
        }
    }

    #[test]
    fn resolves_addresses() {
        assert_eq!(resolve("10.0.0.5"), Some(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 5), HTTPS_PORT)));
        assert_eq!(resolve(" 10.0.0.5:9000 "), Some(SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 5), 9000)));
        assert_eq!(resolve("localhost:8443").map(|a| a.port()), Some(8443));
    }
}
