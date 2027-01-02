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
    /// typed addresses too: any is taken), and the invite's key (empty: from
    /// before 0.4.4, or just an address).
    Join { name: String, addr: String, pin: String, key: String },
}

/// A server found on the home network.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub addr: String,
    pub pin: String,
    pub key: String,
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
        "join" if !text("addr").trim().is_empty() => Mode::Join { name: text("name"), addr: text("addr"), pin: text("pin"), key: text("key") },
        _ => Mode::Off,
    }
}

pub fn store(mode: &Mode) {
    let v = match mode {
        Mode::Off => serde_json::json!({ "mode": "off" }),
        Mode::Host { address } => serde_json::json!({ "mode": "host", "address": address }),
        Mode::Join { name, addr, pin, key } => serde_json::json!({ "mode": "join", "name": name, "addr": addr, "pin": pin, "key": key }),
    };
    if let Some(p) = file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, v.to_string());
    }
}

/// This computer's address on the home network (the one its default route
/// leaves from; nothing is sent).
pub fn lan_ip() -> Option<Ipv4Addr> {
    let u = UdpSocket::bind((crate::net::any_address(), 0)).ok()?;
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

/// An invite's parts: "address#fingerprint-key". The fingerprint: the start
/// of the server's certificate's; the key: what the server signs players in
/// with (none in invites from before 0.4.4; none of either in an address
/// typed by itself).
fn split_invite(text: &str) -> (String, String, String) {
    let text = text.trim();
    let (addr, code) = text.split_once('#').unwrap_or((text, ""));
    let (pin, key) = code.split_once('-').unwrap_or((code, ""));
    let tidy = |s: &str| s.trim().to_ascii_lowercase();
    (addr.trim().to_owned(), tidy(pin), tidy(key))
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

/// The key of this computer's server's invites (it makes one at its first
/// start).
fn own_key() -> Option<String> {
    let k = std::fs::read_to_string(server_dir()?.join("join-key")).ok()?.trim().to_owned();
    swrc_profiles::online_id::valid_key(&k).then_some(k)
}

/// What to send a friend: where this computer is, enough of its server's
/// fingerprint (128 bits) to know it's really this one, and the key.
pub fn invite(address: &str) -> Option<String> {
    let at = if address.trim().is_empty() { lan_ip()?.to_string() } else { address.trim().to_owned() };
    Some(format!("{at}#{}-{}", &own_pin()?[..32], own_key()?))
}

/// In the server's folder while friends without the key may sign in (the
/// server makes it when it was there before 0.4.4; see its gate.rs).
fn old_invites_file() -> Option<PathBuf> {
    server_dir().map(|d| d.join("accept-old-invites"))
}

/// Whether friends who joined before 0.4.4 may still sign in here.
pub fn old_invites() -> bool {
    old_invites_file().is_some_and(|f| f.exists())
}

pub fn set_old_invites(on: bool) {
    let Some(f) = old_invites_file() else { return };
    let _ = if on { std::fs::write(f, b"") } else { std::fs::remove_file(f) };
}

/// Lets every player sign in anew here: a friend with a new computer, say,
/// isn't known by the server any more.
pub fn forget_players() -> Result<(), String> {
    let f = server_dir().ok_or("No settings folder.")?.join("players.json");
    match std::fs::remove_file(f) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

// --- This player, to the servers ------------------------------------------------------------

/// The secret of this player's computers: servers know a player again by it.
/// Linked computers share it (net.rs, when they sync).
#[derive(Clone, Debug, PartialEq)]
struct PlayerKey {
    key: String,
    /// When it was made: of two, the older one stays (it's the one servers
    /// are likelier to know).
    made: u64,
}

impl PlayerKey {
    fn read(v: &serde_json::Value) -> Option<PlayerKey> {
        let key = v.get("key")?.as_str()?.to_owned();
        let good = key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit());
        good.then_some(PlayerKey { key, made: v.get("made")?.as_u64()? })
    }

    fn json(&self) -> serde_json::Value {
        serde_json::json!({ "key": self.key, "made": self.made })
    }

    /// Which of two linked computers' secrets both go on with.
    fn older(self, other: PlayerKey) -> PlayerKey {
        if (other.made, &other.key) < (self.made, &self.key) { other } else { self }
    }
}

fn player_file() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(|d| d.join("online-player.json"))
}

fn keep_player(k: &PlayerKey) {
    if let Some(p) = player_file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(&p, k.json().to_string());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn player_key() -> PlayerKey {
    let there = player_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| PlayerKey::read(&v));
    there.unwrap_or_else(|| {
        let key = crate::seal::random::<32>().iter().map(|b| format!("{b:02x}")).collect();
        let k = PlayerKey { key, made: crate::games::now_secs() };
        keep_player(&k);
        k
    })
}

/// For a linked computer (sent encrypted only).
pub fn player_for_link() -> serde_json::Value {
    player_key().json()
}

/// From a linked computer.
pub fn player_from_link(v: Option<&serde_json::Value>) {
    let Some(theirs) = v.and_then(PlayerKey::read) else { return };
    let mine = player_key();
    let k = mine.clone().older(theirs);
    if k != mine {
        keep_player(&k);
    }
}

/// What the game proves itself with to the server whose fingerprint is
/// `pin`: made from the secret, another one for every server, so that no
/// server's host can pass for the player on another.
fn player_at(key: &str, pin: &str) -> String {
    let k = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key.as_bytes());
    ring::hmac::sign(&k, format!("homeport online 1 {pin}").as_bytes()).as_ref().iter().map(|b| format!("{b:02x}")).collect()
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
    /// Whether the server signs in players with this invite. None: it
    /// doesn't say (before 0.4.4: it signs in anyone).
    pub welcome: Option<bool>,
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

/// Reads the server's answer to "is this invite good?".
fn read_welcome(answer: &[u8]) -> Option<bool> {
    let text = String::from_utf8_lossy(answer);
    let (head, body) = text.split_once("\r\n\r\n")?;
    head.split(' ').nth(1).filter(|s| *s == "200")?;
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let yes = |k: &str| v.get(k).and_then(|x| x.as_bool());
    Some(yes("invite")? || yes("old_invites").unwrap_or(false))
}

/// Opens a secure connection to the server at `at`, for its fingerprint,
/// and if that starts with `pin`, asks whether `key` is good there.
fn server_pin(at: SocketAddrV4, pin: &str, key: &str) -> Result<(String, Option<bool>), String> {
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
    let seen = verifier.seen.lock().unwrap().clone();
    if seen.is_empty() {
        return Err("no certificate".into());
    }
    // (Not told to another server.)
    let mut welcome = None;
    if seen.starts_with(pin) {
        use std::io::{Read, Write};
        let mut tls = rustls::Stream::new(&mut c, &mut s);
        let ask = format!("GET /homeport/invite HTTP/1.1\r\nHost: homeport\r\nX-Homeport-Key: {key}\r\n\r\n");
        let mut got = Vec::new();
        if tls.write_all(ask.as_bytes()).is_ok() {
            let mut chunk = [0u8; 2048];
            // One small answer; the connection stays open after it.
            while welcome.is_none() && got.len() < 8192 {
                match tls.read(&mut chunk) {
                    Ok(n) if n > 0 => got.extend_from_slice(&chunk[..n]),
                    _ => break,
                }
                if got.starts_with(b"HTTP/1.1 404") {
                    break;
                }
                welcome = read_welcome(&got);
            }
        }
    }
    Ok((seen, welcome))
}

/// Looks at a friend's server the way a game will: signs in's port, then
/// the UDP ports.
/// `pin`, `key`: the invite's.
pub fn look_at(at: SocketAddrV4, pin: &str, key: &str) -> Result<Report, String> {
    let (pin, welcome) = server_pin(at, pin, key)?;
    let (mut seen, mut ports) = (Vec::new(), Vec::new());
    if let Ok(u) = UdpSocket::bind((crate::net::any_address(), 0)) {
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
    Ok(Report { pin, closed: UDP_PORTS.into_iter().filter(|p| !seen.contains(p)).collect(), strict: ports.iter().any(|p| *p != ports[0]), welcome })
}

/// Joins the server an invite or address names. It's looked at first, so a
/// wrong address or a closed port is said here and not in the game; its
/// fingerprint is kept, so games take no other server for it. Returns the
/// choice to store, and a warning if something won't work.
pub fn join(text: &str) -> Result<(Mode, String), String> {
    let (addr, code, key) = split_invite(text);
    if !code.is_empty() && (code.len() < 32 || !code.chars().all(|c| c.is_ascii_hexdigit())) || !key.is_empty() && !swrc_profiles::online_id::valid_key(&key) {
        return Err("Part of the invite is missing. Copy all of it, or type just the address before the #.".into());
    }
    let at = resolve(&addr).ok_or_else(|| format!("Can't find \"{addr}\". Is the address right, and this computer online?"))?;
    let r = look_at(at, &code, &key).map_err(|_| {
        format!("No answer from {addr}. Is your friend hosting right now? With a VPN, both need it on. Without one, their router has to pass TCP port {} on.", at.port())
    })?;
    if !r.pin.starts_with(&code) {
        return Err("Another server answered there than the one that made this invite. Ask your friend for a new invite.".into());
    }
    if r.welcome == Some(false) {
        return Err(NEEDS_INVITE.into());
    }
    let note = warning(&r);
    Ok((Mode::Join { name: String::new(), addr, pin: r.pin, key }, note))
}

const NEEDS_INVITE: &str = "This server only signs in players with its invite. Ask your friend for a new one: in their Homeport, Play online with friends > Copy invite.";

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

/// What the server is started with. `vpn`: only the VPN's address is
/// listened on, and nobody on the Wi-Fi is told of it.
fn server_args(ip: Ipv4Addr, vpn: bool, public: Option<String>) -> Vec<String> {
    let listen = if vpn { ip } else { Ipv4Addr::UNSPECIFIED };
    let mut args = vec!["--https".to_owned(), format!("{listen}:{HTTPS_PORT}")];
    if !vpn {
        args.extend(["--name".to_owned(), crate::sync::device_name()]);
    }
    if let Some(p) = public {
        args.extend(["--public".to_owned(), p]);
    }
    args
}

/// Starts this computer's server if it isn't running (it keeps running
/// after Homeport closes, so friends can join while a game is played from
/// Steam; Turn off stops it). `address`: see [`Mode::Host`].
pub fn ensure_server(address: &str) -> Result<SocketAddrV4, String> {
    let (ip, public) = host_addresses(address)?;
    // Not offered on the Wi-Fi when friends come by VPN: the addresses
    // players give each other are VPN ones, so everyone joins that way.
    // Then it doesn't even listen there.
    let args = server_args(ip, is_vpn(address), public);
    let at = SocketAddrV4::new(ip, HTTPS_PORT);
    let exe = server_exe();
    let dir = server_dir().ok_or("No settings folder.")?;
    if answers(at) {
        // One from before Homeport was updated goes on running: replaced.
        // (Without this version's server beside us it's left alone.)
        let version = std::fs::read_to_string(dir.join("server.version")).unwrap_or_default();
        if version.trim() == env!("CARGO_PKG_VERSION") || exe.is_none() {
            return Ok(at);
        }
        stop_server();
        let until = Instant::now() + Duration::from_secs(3);
        while answers(at) {
            // Not one of ours to stop (started by hand).
            if Instant::now() > until {
                return Ok(at);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    } else {
        // One that listens at an address this computer no longer has.
        stop_server();
    }
    let exe = exe.ok_or("swrc-server wasn't found beside Homeport. Reinstall Homeport.")?;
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
    let before = load();
    if before != *mode {
        let old = match &before {
            Mode::Host { address } => host_addresses(address).ok().map(|a| a.0),
            _ => None,
        };
        stop_server();
        // Until its port is free.
        let until = Instant::now() + Duration::from_secs(3);
        while lan_ip().into_iter().chain(old).any(|ip| answers(SocketAddrV4::new(ip, HTTPS_PORT))) && Instant::now() < until {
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
    let Ok(u) = UdpSocket::bind((crate::net::any_address(), 0)) else { return Vec::new() };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(crate::ready::FALLBACK));
    // Broadcasts, and every address of this /24 asked directly too (many
    // routers don't pass broadcasts between wired and Wi-Fi).
    // Each network's own broadcast address too (Windows sends
    // 255.255.255.255 out of one adapter only).
    let mut targets: Vec<Ipv4Addr> = crate::net::broadcast_targets();
    if let Some(ip) = lan_ip() {
        let o = ip.octets();
        let b = Ipv4Addr::new(o[0], o[1], o[2], 255);
        if !targets.contains(&b) {
            targets.push(b);
        }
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
                found.push(Found { name: text("name"), addr, pin: text("pin"), key: text("key") });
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
    let (at, pin, key) = match load() {
        Mode::Off => return Vec::new(),
        Mode::Host { address } => match ensure_server(&address) {
            Ok(at) => (at, own_pin().unwrap_or_default(), own_key().unwrap_or_default()),
            Err(e) => {
                eprintln!("[online] {e}");
                return Vec::new();
            }
        },
        Mode::Join { addr, pin, key, .. } => match resolve(&addr) {
            Some(at) => (at, pin, key),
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
        // Only for a server that is really the one: the pin sees to that.
        env.push(("SWRC_ONLINE_PLAYER".to_owned(), player_at(&player_key().key, &pin)));
        env.push(("SWRC_ONLINE_KEY".to_owned(), key));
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
            println!("Friends without the invite's key (joined before 0.4.4): {}", if old_invites() { "let in" } else { "not let in" });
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
            let (addr, code, key) = match (args.get(1), load()) {
                (Some(a), _) => split_invite(a),
                (None, Mode::Join { addr, pin, key, .. }) => (addr, pin, key),
                _ => {
                    eprintln!("check needs an address or an invite");
                    return 2;
                }
            };
            match resolve(&addr).ok_or_else(|| "no such address".to_owned()).and_then(|at| look_at(at, &code, &key)) {
                Ok(r) => {
                    println!("sign-in (TCP): answers{}", if r.pin.starts_with(&code) { "" } else { ", but it is NOT the server of this invite" });
                    println!(
                        "this invite: {}",
                        match r.welcome {
                            Some(true) => "good",
                            Some(false) => "not enough, ask for a new one",
                            None => "the server doesn't say (before 0.4.4)",
                        }
                    );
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
        // Whether friends who joined before 0.4.4 are still let in.
        Some("old-friends") => {
            match args.get(1).map(String::as_str) {
                Some("on") => set_old_invites(true),
                Some("off") => set_old_invites(false),
                _ => {}
            }
            println!("{}", if old_invites() { "let in" } else { "not let in" });
            0
        }
        Some("forget-players") => match forget_players() {
            Ok(()) => {
                println!("Every player can sign in anew.");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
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
                Some(f) => Mode::Join { name: f.name, addr: f.addr, pin: f.pin, key: f.key },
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
        let parts = |a: &str, p: &str, k: &str| (a.to_owned(), p.to_owned(), k.to_owned());
        assert_eq!(split_invite(" 203.0.113.5#ABCD "), parts("203.0.113.5", "abcd", ""), "from 0.4.0");
        assert_eq!(split_invite("203.0.113.5:9000"), parts("203.0.113.5:9000", "", ""));
        assert_eq!(split_invite("host.example#abcd-Key1"), parts("host.example", "abcd", "key1"));
        assert!(join("203.0.113.5#abcd").is_err_and(|e| e.contains("missing")));
        assert!(join(&format!("203.0.113.5#{}-short", "ab".repeat(16))).is_err_and(|e| e.contains("missing")));
    }

    /// Homeport 0.4.0 given a new invite: it says part of it is missing and
    /// offers the address alone (its own check, as it was).
    #[test]
    fn an_older_homeport_refuses_a_new_invite_by_itself() {
        let invite = format!("203.0.113.5#{}-abcdefghijkl012345678901", "ab".repeat(16));
        let (_, code) = invite.split_once('#').unwrap();
        assert!(code.len() < 32 || !code.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn a_vpn_host_listens_on_the_vpn_only() {
        let ip = Ipv4Addr::new(100, 100, 1, 2);
        let vpn = server_args(ip, true, None);
        assert_eq!(vpn, ["--https", "100.100.1.2:8443"]);
        let wifi = server_args(Ipv4Addr::new(192, 168, 1, 5), false, Some("203.0.113.5".into()));
        assert_eq!(wifi[..3], ["--https", "0.0.0.0:8443", "--name"]);
        assert_eq!(wifi[4..], ["--public", "203.0.113.5"]);
    }

    #[test]
    fn linked_computers_agree_on_one_player_secret() {
        let k = |c: &str, made| PlayerKey { key: c.repeat(64), made };
        let (a, b, c) = (k("a", 5), k("b", 3), k("c", 3));
        assert_eq!(a.clone().older(b.clone()), b);
        assert_eq!(b.clone().older(a), b);
        assert_eq!((b.clone().older(c.clone()), c.older(b.clone())), (b.clone(), b.clone()));
        assert_eq!(PlayerKey::read(&b.json()), Some(b));
        assert_eq!(PlayerKey::read(&serde_json::json!({ "key": "zz", "made": 1 })), None);
        assert_ne!(player_at("k", "one"), player_at("k", "two"), "another proof for every server");
    }

    /// Against the real server: an invite with its key is good, one without
    /// is not, and a server that gives no answer (0.4.0) is taken as before.
    #[test]
    fn asks_the_server_whether_the_invite_is_good() {
        let dir = std::env::temp_dir().join(format!("hp-online-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let at = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
        let config = swrc_server::Config { https: at.into(), data: dir.clone(), nat2: None, name: None, public: None };
        std::thread::spawn(move || swrc_server::run(config));
        let until = Instant::now() + Duration::from_secs(10);
        while !answers(at) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let key = std::fs::read_to_string(dir.join("join-key")).unwrap();
        let pin = fingerprint(&std::fs::read(dir.join("server-cert.der")).unwrap());
        assert_eq!(server_pin(at, &pin, &key), Ok((pin.clone(), Some(true))));
        assert_eq!(server_pin(at, &pin, ""), Ok((pin.clone(), Some(false))));
        assert_eq!(server_pin(at, "00", &key), Ok((pin.clone(), None)), "the key isn't told to another server");
        std::fs::write(dir.join("accept-old-invites"), b"").unwrap();
        assert_eq!(server_pin(at, &pin, ""), Ok((pin, Some(true))));
        assert_eq!(read_welcome(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"), None);
        // (The server's files stay open on Windows: left in the temp folder.)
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
