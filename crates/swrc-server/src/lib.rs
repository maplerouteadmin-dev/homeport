//! Homeport's online play server: one self-hosted program standing in for the
//! game servers a console reaches online. Games in Homeport resolve Nintendo's
//! host names to it (see the runtime's `services::online`).
//!
//! Layers: [`tls`] (its own key, made once; games pin its fingerprint),
//! [`http`] (HTTPS requests), and per-game APIs ([`acnh`]: Animal Crossing:
//! New Horizons' island service). Everything it knows lives in one data
//! folder ([`store`]). Who may sign in: [`gate`].
//!
//! Written from public protocol documentation (Kinnay's NintendoClients
//! wiki); no server code was copied.

pub mod acnh;
pub mod discover;
pub mod gate;
pub mod gamestats;
pub mod http;
pub mod nex;
pub mod natcheck;
pub mod outside;
pub mod store;
pub mod tls;
pub mod warmshare;

use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;

/// Where the server listens and keeps its data.
pub struct Config {
    pub https: SocketAddr,
    pub data: PathBuf,
    /// The NAT check's second address (games need two).
    pub nat2: Option<std::net::IpAddr>,
    /// The name shown to launchers looking for a server (None: not shown).
    pub name: Option<String>,
    /// The address friends in other homes reach this one at (see
    /// [`outside`]); None: everyone is on one network.
    pub public: Option<String>,
}

/// Logs a line with the time of day (UTC). The log is a file on the host's
/// disk that strangers can make grow: it ends at `MAX_LOG` until the next
/// start.
pub fn log(line: impl AsRef<str>) {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static WRITTEN: AtomicUsize = AtomicUsize::new(0);
    const MAX_LOG: usize = 32 << 20;
    let line = line.as_ref();
    let before = WRITTEN.fetch_add(line.len() + 10, Relaxed);
    if before > MAX_LOG {
        WRITTEN.fetch_sub(line.len() + 10, Relaxed);
        return;
    }
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("{:02}:{:02}:{:02} {}", t / 3600 % 24, t / 60 % 60, t % 60, line);
    if before + line.len() + 10 > MAX_LOG {
        println!("(the log is full: nothing more until the server starts again)");
    }
}

/// Whether the log may have what players send and session codes in it:
/// `SWRC_NEX_TRACE=1`, for finding out what a game asks. Off otherwise, so
/// that a log can be shared.
pub fn trace() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("SWRC_NEX_TRACE").is_ok_and(|v| !matches!(v.trim(), "" | "0")))
}

/// Something for the log that's only there while tracing.
pub fn traced(s: impl std::fmt::Display) -> String {
    if trace() { plain(&s.to_string()) } else { "(...)".into() }
}

/// Text from a request as it may stand in the log: one line, not long.
pub fn plain(s: &str) -> String {
    s.chars().take(200).map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// Open connections by address, counted down at the end.
struct Open(std::net::IpAddr);
static OPEN: std::sync::Mutex<Option<HashMap<std::net::IpAddr, usize>>> = std::sync::Mutex::new(None);
/// In all, and from one address (a home full of players; games open a
/// handful each).
const MAX_CONNECTIONS: usize = 256;
const MAX_PER_ADDRESS: usize = 64;

impl Open {
    fn one(ip: std::net::IpAddr) -> Option<Self> {
        let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let m = g.get_or_insert_with(HashMap::new);
        if m.values().sum::<usize>() >= MAX_CONNECTIONS || m.get(&ip).is_some_and(|n| *n >= MAX_PER_ADDRESS) {
            return None;
        }
        *m.entry(ip).or_insert(0) += 1;
        Some(Open(ip))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = g.as_mut()
            && let Some(n) = m.get_mut(&self.0)
        {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

/// Written at each start: Homeport sees by it whether the server that runs
/// is the one it came with (one from before an update goes on running).
pub const VERSION_FILE: &str = "server.version";

/// Runs the server (until the process ends).
pub fn run(config: Config) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data)?;
    // First: it looks at whether a server was here before.
    let gate = Arc::new(gate::Gate::open(&config.data)?);
    let identity = tls::Identity::load_or_create(&config.data)?;
    log(format!("certificate fingerprint (pin): {}", identity.fingerprint));
    if let Some(name) = &config.name {
        discover::start(name.clone(), config.https.port(), identity.fingerprint.clone(), gate.key().to_owned());
    }
    let tls = identity.server_config()?;
    if let Some(p) = &config.public {
        log("players in this home are known to others by its internet address");
        outside::set_public(Some(p.clone()));
    }
    let store = Arc::new(store::Store::open(&config.data)?);
    store.flush_forever();
    let secure_key = Arc::new(nex::crypto::random(16));
    if let Err(e) = natcheck::start(config.https.ip(), config.nat2, config.public.is_some()) {
        log(format!("NAT check not started: {e}"));
    }
    let listener = TcpListener::bind(config.https)?;
    log(format!("HTTPS on {}", config.https));
    if trace() {
        log("SWRC_NEX_TRACE is on: this log has session codes and players' messages in it");
    }
    let _ = std::fs::write(config.data.join(VERSION_FILE), env!("CARGO_PKG_VERSION"));
    for conn in listener.incoming() {
        let Ok(conn) = conn else {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        };
        // A flood gets no more.
        let Some(open) = conn.peer_addr().ok().and_then(|a| Open::one(a.ip().to_canonical())) else { continue };
        let tls = tls.clone();
        let store = store.clone();
        let secure_key = secure_key.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _open = open;
            let peer = conn.peer_addr().ok();
            // What other players are told (this home's players: its internet
            // address, when friends join from other homes).
            let peer_text = peer.map(|p| SocketAddr::new(outside::known_as(p.ip()), p.port()).to_string()).unwrap_or_default();
            let upgrade = |s: &mut dyn http::Duplex, leftover: Vec<u8>, req: &http::Request| {
                let host = req.header("host").unwrap_or_default();
                let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
                log(format!("websocket to {}", plain(&format!("{host}{} (protocol {:?})", req.path, req.header("sec-websocket-protocol")))));
                // NEX game servers: g<id>-lp1.s.n.srv.nintendo.net
                let game = host.strip_prefix('g').and_then(|h| h.split('-').next()).unwrap_or("?").to_string();
                // (It's part of what is stored and logged.)
                anyhow::ensure!(game == "?" || (game.len() <= 16 && game.bytes().all(|b| b.is_ascii_alphanumeric())), "no such game server");
                let server = nex::GameServer { secure_key: (*secure_key).clone(), host: host.clone(), store: store.clone(), gate: gate.clone(), game };
                nex::serve(s, leftover, &server, peer_text.clone())
            };
            if let Err(e) = http::serve(conn, tls, &|req| route(&store, &gate, req), &upgrade) {
                log(format!("{peer:?}: {e}"));
            }
        });
    }
    Ok(())
}

/// Picks the API for a request by its host.
fn route(store: &store::Store, gate: &gate::Gate, req: &http::Request) -> http::Response {
    // Homeport, before it joins: is this invite good here?
    if req.path == "/homeport/invite" {
        let good = req.header("x-homeport-key").is_some_and(|k| gate.right_key(&k));
        let body = serde_json::json!({ "homeport": 1, "invite": good, "old_invites": gate.old_invites() }).to_string().into_bytes();
        return http::Response { status: 200, content_type: "application/json", body };
    }
    let host = req.header("host").unwrap_or_default().to_ascii_lowercase();
    if host.contains(".acbaa.") {
        return acnh::handle(store, gate, req);
    }
    log(format!("no API for host {}", plain(&format!("{host}: {} {}", req.method, req.path))));
    http::Response::status(404)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_take_every_connection() {
        let (a, b) = ("198.51.100.1".parse().unwrap(), "198.51.100.2".parse().unwrap());
        let mut held: Vec<Open> = (0..MAX_PER_ADDRESS).filter_map(|_| Open::one(a)).collect();
        assert_eq!(held.len(), MAX_PER_ADDRESS);
        assert!(Open::one(a).is_none());
        assert!(Open::one(b).is_some());
        held.pop();
        assert!(Open::one(a).is_some());
    }

    /// (The tests run without SWRC_NEX_TRACE.)
    #[test]
    fn codes_and_messages_are_logged_only_while_tracing() {
        if !trace() {
            assert!(!traced("AB3DE").contains("AB3DE"));
        }
    }

    #[test]
    fn homeport_can_ask_whether_an_invite_is_good() {
        let d = gate::tests::folder("route");
        let (gate, store) = (gate::Gate::open(&d).unwrap(), store::Store::open(&d).unwrap());
        let ask = |key: &str| {
            let headers = vec![("Host".to_string(), "homeport".to_string()), ("X-Homeport-Key".to_string(), key.to_string())];
            let r = route(&store, &gate, &http::Request { method: "GET".into(), path: "/homeport/invite".into(), query: String::new(), headers, body: Vec::new() });
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()
        };
        assert_eq!(ask(gate.key())["invite"], true);
        assert_eq!(ask("")["invite"], false);
        assert_eq!(ask("")["old_invites"], false);
        let _ = std::fs::remove_dir_all(&d);
    }
}
