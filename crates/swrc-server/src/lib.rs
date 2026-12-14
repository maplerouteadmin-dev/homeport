//! Homeport's online play server: one self-hosted program standing in for the
//! game servers a console reaches online. Games in Homeport resolve Nintendo's
//! host names to it (see the runtime's `services::online`).
//!
//! Layers: [`tls`] (its own key, made once; games pin its fingerprint),
//! [`http`] (HTTPS requests), and per-game APIs ([`acnh`]: Animal Crossing:
//! New Horizons' island service). Everything it knows lives in one data
//! folder ([`store`]).
//!
//! Written from public protocol documentation (Kinnay's NintendoClients
//! wiki); no server code was copied.

pub mod acnh;
pub mod discover;
pub mod http;
pub mod nex;
pub mod natcheck;
pub mod store;
pub mod tls;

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
}

/// Logs a line with the time of day (UTC).
pub fn log(line: impl AsRef<str>) {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("{:02}:{:02}:{:02} {}", t / 3600 % 24, t / 60 % 60, t % 60, line.as_ref());
}

/// Runs the server (until the process ends).
pub fn run(config: Config) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data)?;
    let identity = tls::Identity::load_or_create(&config.data)?;
    log(format!("certificate fingerprint (pin): {}", identity.fingerprint));
    if let Some(name) = &config.name {
        discover::start(name.clone(), config.https.port(), identity.fingerprint.clone());
    }
    let tls = identity.server_config()?;
    let store = Arc::new(store::Store::open(&config.data)?);
    let secure_key = Arc::new(nex::crypto::random(16));
    if let Err(e) = natcheck::start(config.https.ip(), config.nat2) {
        log(format!("NAT check not started: {e}"));
    }
    let listener = TcpListener::bind(config.https)?;
    log(format!("HTTPS on {}", config.https));
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let tls = tls.clone();
        let store = store.clone();
        let secure_key = secure_key.clone();
        std::thread::spawn(move || {
            let peer = conn.peer_addr().ok();
            let peer_text = peer.map(|p| p.to_string()).unwrap_or_default();
            let upgrade = |s: &mut dyn http::Duplex, leftover: Vec<u8>, req: &http::Request| {
                let host = req.header("host").unwrap_or_default();
                let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
                log(format!("websocket to {host}{} (protocol {:?})", req.path, req.header("sec-websocket-protocol")));
                // NEX game servers: g<id>-lp1.s.n.srv.nintendo.net
                let game = host.strip_prefix('g').and_then(|h| h.split('-').next()).unwrap_or("?").to_string();
                let server = nex::GameServer { secure_key: (*secure_key).clone(), host: host.clone(), store: store.clone(), game };
                nex::serve(s, leftover, &server, peer_text.clone())
            };
            if let Err(e) = http::serve(conn, tls, &|req| route(&store, req), &upgrade) {
                log(format!("{peer:?}: {e}"));
            }
        });
    }
    Ok(())
}

/// Picks the API for a request by its host.
fn route(store: &store::Store, req: &http::Request) -> http::Response {
    let host = req.header("host").unwrap_or_default().to_ascii_lowercase();
    if host.contains(".acbaa.") {
        return acnh::handle(store, req);
    }
    log(format!("no API for host {host}: {} {}", req.method, req.path));
    http::Response::status(404)
}
