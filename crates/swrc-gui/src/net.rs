//! Homeport-to-Homeport save sync on the home network: no account, no
//! other app. Two machines are linked once with a 6-digit code; after
//! that, whenever both are on the same network they swap whichever copy
//! of each save is newer (the older one goes to save_backups first).
//!
//! - Discovery: UDP broadcast on port 47820 ("who's there?").
//! - Exchange: TCP on port 47821. Linking: the code proves both sides
//!   typed the same thing, and a shared secret comes out of it. Syncing:
//!   a challenge proves the other side has the secret, and every message
//!   after that carries an HMAC-SHA256 under a key for that connection.
//!   Saves aren't encrypted on the wire (game saves on a home network);
//!   nobody unlinked can change or send them.

use crate::games::{Slots, title_id};
use crate::sync::{Remote, bring_in};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const UDP_PORT: u16 = 47820;
const TCP_PORT: u16 = 47821;
const MAX_FRAME: usize = 256 << 20;

fn settings_dir() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(Path::to_path_buf)
}

fn random32() -> [u8; 32] {
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; 32];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        // RandomState is seeded from the OS's random source.
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_usize(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    Sha256::digest(out).into()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// This machine's id and name.
pub fn me() -> (String, String) {
    let path = settings_dir().map(|d| d.join("device.json"));
    if let Some(p) = &path
        && let Some(id) = std::fs::read_to_string(p)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("id")?.as_str().map(str::to_owned))
    {
        return (id, crate::sync::device_name());
    }
    let id = hex(&random32()[..16]);
    if let Some(p) = &path {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, serde_json::json!({ "id": id }).to_string());
    }
    (id, crate::sync::device_name())
}

/// A machine this one is linked with.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    secret: Vec<u8>,
    /// Where it was last seen (tried first), and when it last synced.
    pub addr: String,
    pub last_sync: u64,
}

pub fn peers() -> Vec<Peer> {
    let Some(p) = settings_dir().map(|d| d.join("peers.json")) else {
        return Vec::new();
    };
    let Some(v) = std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
        return Vec::new();
    };
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let text = |k: &str| x.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            Some(Peer {
                id: text("id"),
                name: text("name"),
                secret: unhex(&text("secret"))?,
                addr: text("addr"),
                last_sync: x.get("last_sync").and_then(|v| v.as_u64()).unwrap_or(0),
            })
        })
        .filter(|p| !p.id.is_empty() && p.secret.len() == 32)
        .collect()
}

fn save_peers(list: &[Peer]) {
    let Some(dir) = settings_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let v: Vec<serde_json::Value> = list
        .iter()
        .map(|p| serde_json::json!({ "id": p.id, "name": p.name, "secret": hex(&p.secret), "addr": p.addr, "last_sync": p.last_sync }))
        .collect();
    let _ = std::fs::write(dir.join("peers.json"), serde_json::Value::from(v).to_string());
}

fn update_peer(id: &str, f: impl FnOnce(&mut Peer)) {
    let mut all = peers();
    if let Some(p) = all.iter_mut().find(|p| p.id == id) {
        f(p);
        save_peers(&all);
    }
}

pub fn unlink(id: &str) {
    let mut all = peers();
    all.retain(|p| p.id != id);
    save_peers(&all);
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    for p in parts {
        inner.update(p);
    }
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn send_raw(s: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    s.write_all(&(data.len() as u32).to_le_bytes())?;
    s.write_all(data)
}

fn recv_raw(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut n = [0u8; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n > MAX_FRAME {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn json_raw(s: &mut TcpStream) -> std::io::Result<serde_json::Value> {
    serde_json::from_slice(&recv_raw(s)?).map_err(std::io::Error::other)
}

/// An authenticated connection: each frame carries an HMAC over a counter
/// and its bytes, so frames can't be changed, replayed or reordered.
struct Conn {
    s: TcpStream,
    key: [u8; 32],
    sent: u64,
    got: u64,
}

impl Conn {
    fn send(&mut self, data: &[u8]) -> std::io::Result<()> {
        let mac = hmac(&self.key, &[b"s", &self.sent.to_le_bytes(), data]);
        self.sent += 1;
        let mut f = mac.to_vec();
        f.extend_from_slice(data);
        send_raw(&mut self.s, &f)
    }
    fn recv(&mut self) -> std::io::Result<Vec<u8>> {
        let f = recv_raw(&mut self.s)?;
        if f.len() < 32 || !same(&f[..32], &hmac(&self.key, &[b"s", &self.got.to_le_bytes(), &f[32..]])) {
            return Err(std::io::Error::other("message failed its check"));
        }
        self.got += 1;
        Ok(f[32..].to_vec())
    }
    fn send_json(&mut self, v: serde_json::Value) -> std::io::Result<()> {
        self.send(v.to_string().as_bytes())
    }
    fn recv_json(&mut self) -> std::io::Result<serde_json::Value> {
        serde_json::from_slice(&self.recv()?).map_err(std::io::Error::other)
    }
}

/// Sends the files under `dir` (relative paths), then the picture.
fn send_files(c: &mut Conn, dir: &Path, thumb: &Path) -> std::io::Result<()> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), p));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    for (rel, p) in files {
        c.send_json(serde_json::json!({ "file": rel }))?;
        c.send(&std::fs::read(p)?)?;
    }
    if let Ok(png) = std::fs::read(thumb) {
        c.send_json(serde_json::json!({ "thumb": true }))?;
        c.send(&png)?;
    }
    c.send_json(serde_json::json!({ "end": true }))
}

/// Receives files into a fresh `dir` (paths checked to stay inside it);
/// returns the picture's bytes, if sent.
fn recv_files(c: &mut Conn, dir: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let mut thumb = None;
    loop {
        let h = c.recv_json()?;
        if h.get("end").is_some() {
            return Ok(thumb);
        }
        let body = c.recv()?;
        if h.get("thumb").is_some() {
            thumb = Some(body);
            continue;
        }
        let rel = h.get("file").and_then(|f| f.as_str()).unwrap_or_default();
        let parts: Vec<&str> = rel.split('/').collect();
        if rel.is_empty() || parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['\\', ':'])) {
            return Err(std::io::Error::other("bad file name"));
        }
        let path = parts.iter().fold(dir.to_path_buf(), |p, part| p.join(part));
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, body)?;
    }
}

/// This machine's prepared games by title id (from Homeport's settings).
fn local_games() -> Vec<(String, PathBuf)> {
    let Some(v) = crate::settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    else {
        return Vec::new();
    };
    v.get("games")
        .and_then(|g| g.as_array())
        .into_iter()
        .flatten()
        .filter_map(|g| g.as_str().map(PathBuf::from))
        // Keyed by title AND update version: a save converted by an update
        // can't be played by the game as released, so folders of the same
        // game at different versions never exchange saves (a 3.0.3 island
        // synced over a 1.0 one read as damaged).
        .filter_map(|g| Some((format!("{}-v{}", title_id(&g)?, crate::games::update_version(&g)), g)))
        .collect()
}

/// Whether the game in `folder` is being played here (its saves are left
/// alone until it closes).
pub fn playing(folder: &Path) -> bool {
    std::fs::metadata(folder.join(".homeport_playing"))
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().map(|e| e < Duration::from_secs(12 * 3600)).unwrap_or(true))
}

pub fn set_playing(folder: &Path, on: bool) {
    let f = folder.join(".homeport_playing");
    if on {
        let _ = std::fs::write(f, b"");
    } else {
        let _ = std::fs::remove_file(f);
    }
}

/// A sync lock for this machine (Homeport, its helper and a game launch
/// may all try at once).
struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock_for(wait: Duration) -> Option<Lock> {
    let p = settings_dir()?.join("sync.lock");
    let until = Instant::now() + wait;
    loop {
        let stale = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(300)));
        if stale {
            let _ = std::fs::remove_file(&p);
        }
        if std::fs::OpenOptions::new().write(true).create_new(true).open(&p).is_ok() {
            return Some(Lock(p));
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// --- Server ------------------------------------------------------------------------------

/// The code on screen while waiting to be linked: (code, until, tries).
static PAIRING: Mutex<Option<(String, Instant, u32)>> = Mutex::new(None);
/// The name of a machine that just linked with this one (Homeport shows it).
pub static LINKED: Mutex<Option<String>> = Mutex::new(None);

/// Shows a 6-digit code for 5 minutes; the other machine types it in.
pub fn start_pairing() -> String {
    let r = random32();
    let n = u32::from_le_bytes(r[..4].try_into().unwrap()) % 1_000_000;
    let code = format!("{n:06}");
    *PAIRING.lock().unwrap() = Some((code.clone(), Instant::now() + Duration::from_secs(300), 0));
    *LINKED.lock().unwrap() = None;
    serve();
    code
}

pub fn stop_pairing() {
    *PAIRING.lock().unwrap() = None;
}

/// Answers other machines (discovery, linking, syncing) from now on, on
/// background threads. When another Homeport on this machine already
/// answers, that one does.
pub fn serve() {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| {
        if let Ok(u) = UdpSocket::bind(("0.0.0.0", UDP_PORT)) {
            std::thread::spawn(move || udp_loop(u));
        }
        if let Ok(l) = TcpListener::bind(("0.0.0.0", TCP_PORT)) {
            std::thread::spawn(move || {
                for s in l.incoming().flatten() {
                    std::thread::spawn(move || {
                        let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
                        let _ = handle(s);
                    });
                }
            });
        }
    });
}

fn udp_loop(u: UdpSocket) {
    let mut buf = [0u8; 512];
    while let Ok((n, from)) = u.recv_from(&mut buf) {
        if &buf[..n.min(9)] != b"HOMEPORT?" {
            continue;
        }
        let (id, name) = me();
        let pairing = PAIRING.lock().unwrap().as_ref().is_some_and(|p| p.1 > Instant::now());
        let reply = serde_json::json!({ "homeport": 1, "id": id, "name": name, "pairing": pairing }).to_string();
        let _ = u.send_to(reply.as_bytes(), from);
    }
}

fn handle(mut s: TcpStream) -> std::io::Result<()> {
    let hello = json_raw(&mut s)?;
    match hello.get("kind").and_then(|k| k.as_str()) {
        Some("pair") => handle_pair(s, &hello),
        Some("sync") => handle_sync(s, &hello),
        Some("compile") => {
            let id = hello.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            let peer = peers().into_iter().find(|p| p.id == id);
            swrc_recomp::remote::serve(s, peer.as_ref().map(|p| &p.secret[..]))
        }
        _ => Ok(()),
    }
}

/// Linking: both sides prove they know the code; each adds a random half;
/// the secret is a hash of the code and both halves.
fn handle_pair(mut s: TcpStream, hello: &serde_json::Value) -> std::io::Result<()> {
    let code = {
        let mut p = PAIRING.lock().unwrap();
        match p.as_mut() {
            Some((code, until, tries)) if *until > Instant::now() && *tries < 5 => {
                *tries += 1;
                code.clone()
            }
            _ => return send_raw(&mut s, br#"{"error":"not linking"}"#),
        }
    };
    let text = |k: &str| hello.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let (their_id, their_name, their_half) = (text("id"), text("name"), unhex(&text("half")).unwrap_or_default());
    let proof = unhex(&text("proof")).unwrap_or_default();
    if their_id.is_empty() || their_half.len() != 32 || !same(&proof, &hmac(code.as_bytes(), &[b"pair-a", their_id.as_bytes(), &their_half])) {
        return send_raw(&mut s, br#"{"error":"wrong code"}"#);
    }
    let (my_id, my_name) = me();
    let half = random32();
    let reply = serde_json::json!({
        "id": my_id, "name": my_name, "half": hex(&half),
        "proof": hex(&hmac(code.as_bytes(), &[b"pair-b", my_id.as_bytes(), &half, &their_half])),
    });
    send_raw(&mut s, reply.to_string().as_bytes())?;
    let secret: Vec<u8> = Sha256::digest([code.as_bytes(), &their_half[..], &half[..]].concat()).to_vec();
    let mut all = peers();
    all.retain(|p| p.id != their_id);
    let addr = s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
    let name: String = their_name.chars().take(60).collect();
    all.push(Peer {
        id: their_id,
        name: name.clone(),
        secret,
        addr,
        last_sync: 0,
    });
    save_peers(&all);
    stop_pairing();
    *LINKED.lock().unwrap() = Some(name);
    Ok(())
}

/// The server half of the sync handshake; then answers list/get/put.
fn handle_sync(mut s: TcpStream, hello: &serde_json::Value) -> std::io::Result<()> {
    let their_id = hello.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let Some(peer) = peers().into_iter().find(|p| p.id == their_id) else {
        return send_raw(&mut s, br#"{"error":"not linked"}"#);
    };
    let nonce = random32();
    send_raw(&mut s, serde_json::json!({ "nonce": hex(&nonce) }).to_string().as_bytes())?;
    let answer = json_raw(&mut s)?;
    let their_nonce = answer.get("nonce").and_then(|v| v.as_str()).and_then(unhex).unwrap_or_default();
    let proof = answer.get("proof").and_then(|v| v.as_str()).and_then(unhex).unwrap_or_default();
    if their_nonce.len() != 32 || !same(&proof, &hmac(&peer.secret, &[b"sync-a", &nonce, &their_nonce])) {
        return Ok(());
    }
    send_raw(&mut s, hex(&hmac(&peer.secret, &[b"sync-b", &their_nonce, &nonce])).as_bytes())?;
    let mut c = Conn {
        s,
        key: hmac(&peer.secret, &[b"key", &nonce, &their_nonce]),
        sent: 0,
        got: 0,
    };
    let addr = c.s.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
    update_peer(&their_id, |p| {
        p.addr = addr;
        p.last_sync = crate::games::now_secs();
    });
    let games = local_games();
    loop {
        let Ok(req) = c.recv_json() else { return Ok(()) };
        let tid = req.get("tid").and_then(|v| v.as_str()).unwrap_or_default();
        let game = games.iter().find(|(t, _)| t == tid).map(|(_, g)| g.clone());
        match req.get("op").and_then(|v| v.as_str()) {
            Some("list") => {
                let reply = match &game {
                    Some(g) if !playing(g) => {
                        let all = Slots::load(g);
                        let saves: Vec<serde_json::Value> = all.slots.iter().filter(|s| g.join(&s.dir).is_dir()).map(|s| Remote::of(s).to_json()).collect();
                        serde_json::json!({ "saves": saves, "removed": all.removed })
                    }
                    Some(_) => serde_json::json!({ "busy": true }),
                    None => serde_json::json!({ "missing": true }),
                };
                c.send_json(reply)?;
            }
            Some("get") => {
                let uid = req.get("uid").and_then(|v| v.as_str()).unwrap_or_default();
                let slot = game
                    .as_ref()
                    .and_then(|g| Slots::load(g).slots.into_iter().find(|s| s.uid == uid).map(|s| (g.clone(), s)));
                match slot {
                    Some((g, s)) => {
                        c.send_json(serde_json::json!({ "ok": Remote::of(&s).to_json() }))?;
                        send_files(&mut c, &g.join(&s.dir), &crate::games::thumb_path(&g, &s.id))?;
                    }
                    None => c.send_json(serde_json::json!({ "missing": true }))?,
                }
            }
            // Profiles: theirs merged into ours, and ours (merged) back.
            Some("profiles") => {
                let theirs = swrc_profiles::from_list(req.get("profiles").unwrap_or(&serde_json::Value::Null));
                c.send_json(serde_json::json!({ "profiles": merge_profiles(&theirs) }))?;
            }
            // From older versions: removals no longer travel.
            Some("forget") => c.send_json(serde_json::json!({ "ok": true }))?,
            Some("put") => {
                let rec = req.get("save").and_then(Remote::from_json);
                let tmp = std::env::temp_dir().join(format!("homeport_in_{}", crate::games::new_uid()));
                let thumb = recv_files(&mut c, &tmp)?;
                let mut note = None;
                if let (Some(g), Some(r)) = (&game, rec)
                    && !playing(g)
                    && let Some(_lock) = lock_for(Duration::from_secs(20))
                {
                    let png = tmp.with_extension("png");
                    if let Some(t) = &thumb {
                        let _ = std::fs::write(&png, t);
                    }
                    let mut slots = Slots::load(g);
                    note = bring_in(g, &mut slots, &r, &tmp, &png);
                    slots.store(g);
                    let _ = std::fs::remove_file(&png);
                }
                let _ = std::fs::remove_dir_all(&tmp);
                if let Some(n) = &note {
                    INCOMING.lock().unwrap().push(n.clone());
                }
                c.send_json(serde_json::json!({ "ok": true }))?;
            }
            _ => return Ok(()),
        }
    }
}

/// What other machines changed here since Homeport last looked.
pub static INCOMING: Mutex<Vec<String>> = Mutex::new(Vec::new());

// --- Client ------------------------------------------------------------------------------

/// Homeports answering on this network: (id, name, address, linking now).
pub fn discover(wait: Duration) -> Vec<(String, String, IpAddr, bool)> {
    let Ok(u) = UdpSocket::bind(("0.0.0.0", 0)) else { return Vec::new() };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(Duration::from_millis(200)));
    let (my_id, _) = me();
    let mut found: Vec<(String, String, IpAddr, bool)> = Vec::new();
    let until = Instant::now() + wait;
    let mut next_ask = Instant::now();
    let mut buf = [0u8; 1024];
    while Instant::now() < until {
        if Instant::now() >= next_ask {
            let _ = u.send_to(b"HOMEPORT?", ("255.255.255.255", UDP_PORT));
            next_ask = Instant::now() + Duration::from_millis(700);
        }
        if let Ok((n, from)) = u.recv_from(&mut buf)
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
            && v.get("homeport").is_some()
        {
            let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
            let id = text("id");
            if id != my_id && !found.iter().any(|d| d.0 == id) {
                found.push((id, text("name"), from.ip(), v.get("pairing").and_then(|p| p.as_bool()).unwrap_or(false)));
            }
        }
    }
    found
}

fn connect(ip: IpAddr) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&SocketAddr::new(ip, TCP_PORT), Duration::from_secs(3))?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    Ok(s)
}

/// The environment for `swrc build` to compile on `peer` (a linked PC):
/// where it is, this machine's id and the link's secret
/// (swrc_recomp::remote). None when it isn't on the network now.
pub fn compile_helper_env(peer_id: &str) -> Result<Vec<(String, String)>, String> {
    let peer = peers().into_iter().find(|p| p.id == peer_id).ok_or("That PC isn't linked any more.")?;
    let ip = peer
        .addr
        .parse::<IpAddr>()
        .ok()
        .filter(|ip| connect(*ip).is_ok())
        .or_else(|| discover(Duration::from_secs(2)).into_iter().find(|d| d.0 == peer.id).map(|d| d.2))
        .ok_or_else(|| {
            format!(
                "{} isn't answering: start Homeport on it (or its save sync helper), on the same network.",
                peer.name
            )
        })?;
    let (my_id, _) = me();
    let h = swrc_recomp::remote::Helper::new(&ip.to_string(), &my_id, &hex(&peer.secret)).ok_or("bad link")?;
    h.connect().map_err(|e| format!("{} can't compile for this machine: {e}", peer.name))?;
    Ok(vec![
        ("SWRC_HELPER".into(), ip.to_string()),
        ("SWRC_HELPER_ID".into(), my_id),
        ("SWRC_HELPER_SECRET".into(), hex(&peer.secret)),
    ])
}

/// Links with the machine showing `code`. Returns its name.
pub fn pair_with_code(code: &str) -> Result<String, String> {
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        return Err("The code has 6 numbers.".into());
    }
    serve();
    let waiting: Vec<_> = discover(Duration::from_secs(3)).into_iter().filter(|d| d.3).collect();
    if waiting.is_empty() {
        return Err(
            "No other computer is showing a code right now. On the other computer, click \"Show a code\" first, and make sure both are on the same Wi-Fi."
                .into(),
        );
    }
    let (my_id, my_name) = me();
    for (_, _, ip, _) in waiting {
        let Ok(mut s) = connect(ip) else { continue };
        let half = random32();
        let hello = serde_json::json!({
            "kind": "pair", "id": my_id, "name": my_name, "half": hex(&half),
            "proof": hex(&hmac(code.as_bytes(), &[b"pair-a", my_id.as_bytes(), &half])),
        });
        if send_raw(&mut s, hello.to_string().as_bytes()).is_err() {
            continue;
        }
        let Ok(r) = json_raw(&mut s) else { continue };
        if r.get("error").is_some() {
            continue;
        }
        let text = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let (their_id, their_name, their_half) = (text("id"), text("name"), unhex(&text("half")).unwrap_or_default());
        let proof = unhex(&text("proof")).unwrap_or_default();
        if their_half.len() != 32 || !same(&proof, &hmac(code.as_bytes(), &[b"pair-b", their_id.as_bytes(), &their_half, &half])) {
            continue;
        }
        let secret: Vec<u8> = Sha256::digest([code.as_bytes(), &half[..], &their_half[..]].concat()).to_vec();
        let mut all = peers();
        all.retain(|p| p.id != their_id);
        let name: String = their_name.chars().take(60).collect();
        all.push(Peer {
            id: their_id,
            name: name.clone(),
            secret,
            addr: ip.to_string(),
            last_sync: 0,
        });
        save_peers(&all);
        return Ok(name);
    }
    Err("That code didn't match. Check the numbers on the other computer and try again.".into())
}

/// The client half of the sync handshake.
fn open_sync(peer: &Peer, ip: IpAddr) -> std::io::Result<Conn> {
    let mut s = connect(ip)?;
    let (my_id, _) = me();
    send_raw(&mut s, serde_json::json!({ "kind": "sync", "id": my_id }).to_string().as_bytes())?;
    let r = json_raw(&mut s)?;
    let nonce = r
        .get("nonce")
        .and_then(|v| v.as_str())
        .and_then(unhex)
        .filter(|n| n.len() == 32)
        .ok_or_else(|| std::io::Error::other("not linked there"))?;
    let mine = random32();
    send_raw(
        &mut s,
        serde_json::json!({ "nonce": hex(&mine), "proof": hex(&hmac(&peer.secret, &[b"sync-a", &nonce, &mine])) })
            .to_string()
            .as_bytes(),
    )?;
    let back = recv_raw(&mut s)?;
    if !same(&back, hex(&hmac(&peer.secret, &[b"sync-b", &mine, &nonce])).as_bytes()) {
        return Err(std::io::Error::other("the other side isn't who it says"));
    }
    Ok(Conn {
        s,
        key: hmac(&peer.secret, &[b"key", &nonce, &mine]),
        sent: 0,
        got: 0,
    })
}

/// What a sync did: changes, and which linked machines answered.
#[derive(Default, Debug)]
pub struct Outcome {
    pub notes: Vec<String>,
    pub reached: Vec<String>,
    pub missed: Vec<String>,
}

/// Syncs every game with every linked machine reachable now: each save
/// goes whichever way is newer. Quick and quiet when nothing is linked.
pub fn sync_now() -> Outcome {
    static BUSY: Mutex<()> = Mutex::new(());
    let mut out = Outcome::default();
    let links = peers();
    if links.is_empty() {
        return out;
    }
    let Ok(_one) = BUSY.try_lock() else { return out };
    let Some(_lock) = lock_for(Duration::from_secs(5)) else { return out };
    serve();
    let mut seen: Option<Vec<(String, String, IpAddr, bool)>> = None;
    for peer in links {
        // Where it was last, else ask the network.
        let mut conn = peer.addr.parse::<IpAddr>().ok().and_then(|ip| open_sync(&peer, ip).ok());
        if conn.is_none() {
            let found = seen.get_or_insert_with(|| discover(Duration::from_millis(1500)));
            if let Some(d) = found.iter().find(|d| d.0 == peer.id)
                && let Ok(c) = open_sync(&peer, d.2)
            {
                update_peer(&peer.id, |p| p.addr = d.2.to_string());
                conn = Some(c);
            }
        }
        let Some(mut c) = conn else {
            out.missed.push(peer.name.clone());
            continue;
        };
        let mut ok = true;
        for (tid, game) in local_games() {
            if playing(&game) {
                continue;
            }
            match sync_game(&mut c, &tid, &game, &peer.name) {
                Ok(n) => out.notes.extend(n),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        // Profiles last: a Homeport from before profiles ends the
        // connection at an op it doesn't know.
        if ok && let Ok(n) = sync_profiles(&mut c, &peer.name) {
            out.notes.extend(n);
        }
        if ok {
            update_peer(&peer.id, |p| p.last_sync = crate::games::now_secs());
            out.reached.push(peer.name.clone());
        } else {
            out.missed.push(peer.name.clone());
        }
    }
    out
}

fn sync_game(c: &mut Conn, tid: &str, game: &Path, peer_name: &str) -> std::io::Result<Vec<String>> {
    c.send_json(serde_json::json!({ "op": "list", "tid": tid }))?;
    let r = c.recv_json()?;
    let Some(theirs) = r.get("saves").and_then(|s| s.as_array()) else {
        return Ok(Vec::new());
    };
    let theirs: Vec<Remote> = theirs.iter().filter_map(Remote::from_json).collect();
    let mut notes = Vec::new();
    // A save removed here stays removed here; the other computer keeps its
    // copy (removing never deletes anything on another computer).
    let mine = Slots::load(game);
    let theirs: Vec<Remote> = theirs.into_iter().filter(|t| !mine.removed.contains(&t.uid)).collect();
    // Theirs that are newer (or new here): fetch.
    for t in &theirs {
        let mut here = Slots::load(game);
        if let Some(s) = here.slots.iter_mut().find(|s| s.uid == t.uid && s.last_played >= t.last_played) {
            let players = swrc_profiles::union_players(&s.players, &t.players);
            if (s.last_played == t.last_played && s.synced != t.last_played) || players != s.players {
                if s.last_played == t.last_played {
                    s.synced = t.last_played;
                }
                s.players = players;
                here.store(game);
            }
            continue;
        }
        c.send_json(serde_json::json!({ "op": "get", "tid": tid, "uid": t.uid }))?;
        let head = c.recv_json()?;
        let Some(rec) = head.get("ok").and_then(Remote::from_json) else { continue };
        let tmp = std::env::temp_dir().join(format!("homeport_in_{}", crate::games::new_uid()));
        let thumb = recv_files(c, &tmp)?;
        let png = tmp.with_extension("png");
        if let Some(b) = &thumb {
            let _ = std::fs::write(&png, b);
        }
        let mut slots = Slots::load(game);
        notes.extend(bring_in(game, &mut slots, &rec, &tmp, &png));
        slots.store(game);
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&png);
    }
    // Ours that are newer (or new there): send.
    for s in Slots::load(game).slots {
        let here = game.join(&s.dir);
        if !here.is_dir() || s.last_played == 0 || theirs.iter().any(|t| t.uid == s.uid && t.last_played >= s.last_played) {
            continue;
        }
        c.send_json(serde_json::json!({ "op": "put", "tid": tid, "save": Remote::of(&s).to_json() }))?;
        send_files(c, &here, &crate::games::thumb_path(game, &s.id))?;
        let _ = c.recv_json()?;
        crate::sync::mark_synced(game, &s.id);
        notes.push(format!("\"{}\" sent to {peer_name}.", s.name));
    }
    Ok(notes)
}

/// Merges another machine's profiles into this one's (see
/// swrc_profiles::Store::merge); this machine's list after.
fn merge_profiles(theirs: &[swrc_profiles::Profile]) -> serde_json::Value {
    let mut store = swrc_profiles::Store::load_default();
    if store.merge(theirs)
        && let Some(p) = swrc_profiles::store_path()
    {
        let _ = store.save(&p);
    }
    store.export()
}

/// Swaps profiles with a linked machine: each side ends up with both
/// lists, merged by id. Says what came in.
fn sync_profiles(c: &mut Conn, peer_name: &str) -> std::io::Result<Vec<String>> {
    let before = swrc_profiles::Store::load_default();
    c.send_json(serde_json::json!({ "op": "profiles", "profiles": before.export() }))?;
    let r = c.recv_json()?;
    let theirs = swrc_profiles::from_list(r.get("profiles").unwrap_or(&serde_json::Value::Null));
    merge_profiles(&theirs);
    let new: Vec<String> = theirs.iter().filter(|t| before.get(&t.id).is_none()).map(|t| t.name.clone()).collect();
    Ok(if new.is_empty() {
        Vec::new()
    } else {
        vec![format!("Profiles from {peer_name}: {}.", new.join(", "))]
    })
}

// --- The helper that keeps saves in sync with Homeport closed ------------------------------

/// `swrc-gui --sync-helper`: answers, and syncs every two minutes.
pub fn helper() -> ! {
    serve();
    loop {
        let _ = sync_now();
        std::thread::sleep(Duration::from_secs(120));
    }
}

/// Starts the helper with the computer (Windows: a Startup shortcut, no
/// window; Linux: a systemd user service, so also in a Steam Deck's Game
/// Mode), and now.
pub fn install_helper() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let script = "$d = [Environment]::GetFolderPath('Startup'); \
                      $s = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $d 'Homeport save sync.lnk')); \
                      $s.TargetPath = $env:HP_EXE; $s.Arguments = '--sync-helper'; $s.WindowStyle = 7; \
                      $s.Description = 'Keeps Homeport saves in sync'; $s.Save()";
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("HP_EXE", &exe)
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        // DETACHED_PROCESS | CREATE_NO_WINDOW: runs on after Homeport closes.
        std::process::Command::new(&exe)
            .arg("--sync-helper")
            .creation_flags(0x0800_0000 | 0x0000_0008)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from).ok_or("no home folder")?;
        let dir = home.join(".config/systemd/user");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let unit = format!(
            "[Unit]\nDescription=Homeport save sync\nAfter=network-online.target\n\n[Service]\nExecStart=\"{}\" --sync-helper\nRestart=on-failure\nRestartSec=30\n\n[Install]\nWantedBy=default.target\n",
            exe.display()
        );
        std::fs::write(dir.join("homeport-sync.service"), unit).map_err(|e| e.to_string())?;
        let run = |args: &[&str]| std::process::Command::new("systemctl").args(args).status().is_ok_and(|s| s.success());
        if !(run(&["--user", "daemon-reload"]) && run(&["--user", "enable", "--now", "homeport-sync.service"])) {
            return Err("couldn't start the sync helper (systemctl --user)".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_known_value() {
        // RFC 4231, test case 2.
        let mac = hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(hex(&mac), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    }

    #[test]
    fn files_round_trip_and_tampering_is_caught() {
        let base = std::env::temp_dir().join(format!("hp_net_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src");
        std::fs::create_dir_all(src.join("a").join("b")).unwrap();
        std::fs::write(src.join("a").join("b").join("main"), b"save data").unwrap();
        std::fs::write(base.join("t.png"), b"png").unwrap();
        let key = [7u8; 32];
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (s2, b2) = (src.clone(), base.clone());
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut c = Conn { s, key, sent: 0, got: 0 };
            send_files(&mut c, &s2, &b2.join("t.png")).unwrap();
        });
        let mut c = Conn {
            s: TcpStream::connect(addr).unwrap(),
            key,
            sent: 0,
            got: 0,
        };
        let thumb = recv_files(&mut c, &base.join("dst")).unwrap();
        t.join().unwrap();
        assert_eq!(thumb.as_deref(), Some(&b"png"[..]));
        assert_eq!(std::fs::read(base.join("dst").join("a").join("b").join("main")).unwrap(), b"save data");
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut f = hmac(&key, &[b"s", &0u64.to_le_bytes(), b"hello"]).to_vec();
            f.extend_from_slice(b"jello");
            send_raw(&mut s, &f).unwrap();
        });
        let mut c = Conn {
            s: TcpStream::connect(addr).unwrap(),
            key,
            sent: 0,
            got: 0,
        };
        assert!(c.recv().is_err());
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
