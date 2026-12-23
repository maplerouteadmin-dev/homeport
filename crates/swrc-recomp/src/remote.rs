//! Compiling on another machine: a Steam Deck's build hands its C files to
//! a linked PC, which compiles them for the Deck many times faster.
//!
//! The Deck preprocesses each file itself (so the PC needs no Linux
//! headers, only clang, which builds for any target), sends it, and gets
//! the object file back; it still links the module itself. The two
//! machines are the ones Homeport linked for save sync (`swrc-gui`'s
//! `net.rs`): the same port, and a connection proves both sides know the
//! link's secret, then every message carries an HMAC-SHA256, so nobody
//! else on the network can send a file to compile or change an object
//! file on its way back.
//!
//! Homeport passes the helper to `swrc build` in the environment:
//! SWRC_HELPER (the PC's address), SWRC_HELPER_ID (this machine's link
//! id) and SWRC_HELPER_SECRET (the link's secret, hex).

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PORT: u16 = 47821;
const MAX_FRAME: usize = 1 << 30;
/// Before the other side has proved it knows the link's secret.
const MAX_HELLO: usize = 64 << 10;

/// Connections open at once: from machines that haven't proved they are
/// linked, in all and from one address (one that has several addresses may
/// be tried on all of them together), and in all. A linked machine holds
/// one for each file compiled at once (at most 64), most of them for as
/// long as its build runs.
const MAX_UNPROVED: usize = 64;
const MAX_UNPROVED_EACH: usize = 16;
const MAX_OPEN: usize = 256;

#[derive(Default)]
struct Open {
    all: usize,
    unproved: Vec<IpAddr>,
}

/// Counts the open connections of a port that answers other machines.
#[derive(Clone, Default)]
pub struct Door(Arc<Mutex<Open>>);

/// One open connection; counted until dropped.
pub struct Guest {
    door: Door,
    unproved: Option<IpAddr>,
}

impl Door {
    /// None: too many are open, this one is to be closed.
    pub fn enter(&self, s: &TcpStream) -> Option<Guest> {
        self.enter_from(s.peer_addr().ok()?.ip().to_canonical())
    }

    fn enter_from(&self, from: IpAddr) -> Option<Guest> {
        let mut o = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let same = o.unproved.iter().filter(|a| **a == from).count();
        if o.all >= MAX_OPEN || o.unproved.len() >= MAX_UNPROVED || same >= MAX_UNPROVED_EACH {
            return None;
        }
        o.all += 1;
        o.unproved.push(from);
        Some(Guest { door: self.clone(), unproved: Some(from) })
    }
}

impl Guest {
    /// The other side proved it knows the link's secret.
    pub fn proved(&mut self) {
        if let Some(from) = self.unproved.take() {
            let mut o = self.door.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = o.unproved.iter().position(|a| *a == from) {
                o.unproved.swap_remove(i);
            }
        }
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.proved();
        self.door.0.lock().unwrap_or_else(|e| e.into_inner()).all -= 1;
    }
}

pub fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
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

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn nonce() -> [u8; 32] {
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

fn send_raw(s: &mut TcpStream, data: &[u8]) -> std::io::Result<()> {
    s.write_all(&(data.len() as u32).to_le_bytes())?;
    s.write_all(data)
}

fn recv_raw(s: &mut TcpStream, most: usize) -> std::io::Result<Vec<u8>> {
    let mut n = [0u8; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    if n > most {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut b = vec![0u8; n];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn json_raw(s: &mut TcpStream) -> std::io::Result<serde_json::Value> {
    serde_json::from_slice(&recv_raw(s, MAX_HELLO)?).map_err(std::io::Error::other)
}

/// An authenticated connection (as in net.rs): each frame carries an HMAC
/// over a counter and its bytes.
pub struct Conn {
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
        let f = recv_raw(&mut self.s, MAX_FRAME)?;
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

fn pack(data: &[u8]) -> Vec<u8> {
    use flate2::write::DeflateEncoder;
    let mut e = DeflateEncoder::new(Vec::with_capacity(data.len() / 6), flate2::Compression::fast());
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

fn unpack(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 6);
    flate2::read::DeflateDecoder::new(data).read_to_end(&mut out)?;
    Ok(out)
}

// --- The machine that asks (the Deck) -----------------------------------------------------

/// The linked machine `swrc build` may hand files to (from the environment).
#[derive(Clone, Debug)]
pub struct Helper {
    pub addr: String,
    id: String,
    secret: Vec<u8>,
}

impl Helper {
    pub fn from_env() -> Option<Helper> {
        let addr = std::env::var("SWRC_HELPER").ok().filter(|a| !a.trim().is_empty())?;
        let id = std::env::var("SWRC_HELPER_ID").ok()?;
        let secret = unhex(std::env::var("SWRC_HELPER_SECRET").ok()?.trim()).filter(|s| s.len() == 32)?;
        Some(Helper {
            addr: addr.trim().to_owned(),
            id,
            secret,
        })
    }

    pub fn new(addr: &str, id: &str, secret_hex: &str) -> Option<Helper> {
        let secret = unhex(secret_hex).filter(|s| s.len() == 32)?;
        Some(Helper {
            addr: addr.to_owned(),
            id: id.to_owned(),
            secret,
        })
    }

    /// Opens a connection; the helper answers with how many files it
    /// compiles at once.
    pub fn connect(&self) -> std::io::Result<(Conn, usize)> {
        // "ip", or "ip:port" (a helper on another port: `swrc compile-helper`).
        let at: SocketAddr = match self.addr.parse::<std::net::IpAddr>() {
            Ok(ip) => SocketAddr::new(ip, PORT),
            Err(_) => self.addr.parse().map_err(std::io::Error::other)?,
        };
        let mut s = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
        s.set_read_timeout(Some(Duration::from_secs(60)))?;
        s.set_nodelay(true)?;
        send_raw(&mut s, serde_json::json!({ "kind": "compile", "id": self.id }).to_string().as_bytes())?;
        let r = json_raw(&mut s)?;
        if let Some(e) = r.get("error").and_then(|e| e.as_str()) {
            return Err(std::io::Error::other(e.to_owned()));
        }
        let theirs = r
            .get("nonce")
            .and_then(|v| v.as_str())
            .and_then(unhex)
            .filter(|n| n.len() == 32)
            .ok_or_else(|| std::io::Error::other("not linked there"))?;
        let mine = nonce();
        let proof = hmac(&self.secret, &[b"compile-a", &theirs, &mine]);
        send_raw(&mut s, serde_json::json!({ "nonce": hex(&mine), "proof": hex(&proof) }).to_string().as_bytes())?;
        let back = recv_raw(&mut s, MAX_HELLO)?;
        if !same(&back, hex(&hmac(&self.secret, &[b"compile-b", &mine, &theirs])).as_bytes()) {
            return Err(std::io::Error::other("the other side isn't who it says"));
        }
        let mut c = Conn {
            s,
            key: hmac(&self.secret, &[b"compile-key", &theirs, &mine]),
            sent: 0,
            got: 0,
        };
        let hello = c.recv_json()?;
        if let Some(e) = hello.get("error").and_then(|e| e.as_str()) {
            return Err(std::io::Error::other(e.to_owned()));
        }
        let slots = hello.get("slots").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 64) as usize;
        Ok((c, slots))
    }
}

/// How a helper's answer starts when it won't compile a file at all (0.4.0
/// and before too).
const REFUSED: &str = "the helper doesn't take the flag";

/// Compiles one preprocessed file there with `flags`: Some((succeeded,
/// compiler output, object file)), or None when it was still compiling
/// after `limit`. An error when the connection broke or the helper refused
/// the file (ErrorKind::Unsupported): it can still be compiled here.
pub fn compile(c: &mut Conn, flags: &[String], source: &[u8], limit: Option<crate::compile::Limit>) -> std::io::Result<Option<(bool, String, Vec<u8>)>> {
    // Generous: a big file can take minutes, and the limit runs there.
    let wait = limit.map_or(Duration::from_secs(3 * 3600), |l| l.wall + Duration::from_secs(120));
    c.s.set_read_timeout(Some(wait))?;
    c.send_json(job_message(flags, limit))?;
    c.send(&pack(source))?;
    let r = c.recv_json()?;
    if r.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(None);
    }
    let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let out = r.get("out").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let obj = unpack(&c.recv()?)?;
    if !ok && out.starts_with(REFUSED) {
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, out));
    }
    Ok(Some((ok, out, obj)))
}

/// The request for one file. "limit" is the time on the clock (all a
/// helper from before CPU limits looks at), "cpu_limit" the compiler's own
/// time (see compile::over_limit).
fn job_message(flags: &[String], limit: Option<crate::compile::Limit>) -> serde_json::Value {
    serde_json::json!({
        "flags": flags,
        "limit": limit.map(|l| l.wall.as_secs()),
        "cpu_limit": limit.map(|l| l.cpu.as_secs()),
    })
}

/// The limit a request asks for; a build from before CPU limits sends only
/// the clock, and gets the clock.
fn job_limit(job: &serde_json::Value) -> Option<crate::compile::Limit> {
    let wall = Duration::from_secs(job.get("limit")?.as_u64()?);
    Some(match job.get("cpu_limit").and_then(|v| v.as_u64()) {
        Some(cpu) => crate::compile::Limit { cpu: Duration::from_secs(cpu), wall },
        None => crate::compile::Limit::wall(wall),
    })
}

// --- The machine that helps (the PC) ------------------------------------------------------

/// Flags a helper accepts: the ones `swrc build` uses. Anything else (an
/// output path, a plugin to load) is refused.
fn allowed(flag: &str) -> bool {
    const EXACT: &[&str] = &[
        "-c",
        "-w",
        "-Wall",
        "-Wextra",
        "-fPIC",
        "-fpic",
        "-m64",
        "-ffunction-sections",
        "-fdata-sections",
        "-std=c11",
        "-O0",
        "-O1",
        "-O2",
        "-O3",
        "-Os",
        "-g",
        "-g0",
        "-mllvm",
        "-enable-misched=false",
        "-gdwarf-4",
        "-fno-omit-frame-pointer",
        // A game's second module (game_late; see swrc build).
        "-fno-asynchronous-unwind-tables",
    ];
    EXACT.contains(&flag) || flag == "--target=x86_64-unknown-linux-gnu" || flag.starts_with("-march=") || flag.starts_with("-mtune=")
}

/// clang on this machine (it compiles for any target): SWRC_HELPER_CC, then
/// PATH, then LLVM's own folder (registry, then the default on Windows).
pub fn helper_clang() -> Option<PathBuf> {
    if let Some(cc) = std::env::var_os("SWRC_HELPER_CC") {
        return Some(PathBuf::from(cc));
    }
    let exe = if cfg!(windows) { "clang.exe" } else { "clang" };
    if let Some(p) = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())) {
        return Some(p);
    }
    #[cfg(windows)]
    {
        for key in [r"HKLM\SOFTWARE\LLVM\LLVM", r"HKLM\SOFTWARE\WOW6432Node\LLVM\LLVM"] {
            let Ok(out) = crate::compile::quiet(std::process::Command::new("reg")).args(["query", key, "/ve"]).output() else {
                continue;
            };
            let text = String::from_utf8_lossy(&out.stdout);
            if let Some(dir) = text.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string())) {
                let p = std::path::Path::new(&dir).join("bin").join(exe);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        let p = PathBuf::from(r"C:\Program Files\LLVM\bin").join(exe);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// How many files this machine compiles for a helper connection's owner
/// at once: its threads, less two left for the desktop.
pub fn helper_slots() -> usize {
    std::env::var("SWRC_HELPER_JOBS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(2).max(1))
}

/// A helper on its own, without Homeport (`swrc compile-helper`: a Linux
/// PC with no desktop, or testing): answers on `port` anyone who knows
/// `secret_hex`, until stopped.
pub fn listen(port: u16, secret_hex: &str) -> std::io::Result<()> {
    let secret = unhex(secret_hex.trim())
        .filter(|s| s.len() == 32)
        .ok_or_else(|| std::io::Error::other("the secret is 64 hex digits"))?;
    let l = std::net::TcpListener::bind(("0.0.0.0", port))?;
    eprintln!(
        "compiling for linked machines on port {port}, clang: {:?}, {} at once",
        helper_clang(),
        helper_slots()
    );
    let door = Door::default();
    for s in l.incoming().flatten() {
        let Some(mut guest) = door.enter(&s) else { continue };
        let secret = secret.clone();
        std::thread::spawn(move || {
            let mut s = s;
            let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
            if json_raw(&mut s).is_ok_and(|h| h.get("kind").and_then(|k| k.as_str()) == Some("compile")) {
                let _ = serve(s, Some(&secret), &mut guest);
            }
        });
    }
    Ok(())
}

/// Answers a "compile" connection (its hello already read) from the
/// linked machine whose secret is `secret`; None when it isn't linked.
/// `guest`: told when the other side has proved the secret.
pub fn serve(s: TcpStream, secret: Option<&[u8]>, guest: &mut Guest) -> std::io::Result<()> {
    serve_with(s, secret, guest, allowed)
}

/// `serve`, taking the flags `allowed` does.
fn serve_with(mut s: TcpStream, secret: Option<&[u8]>, guest: &mut Guest, allowed: fn(&str) -> bool) -> std::io::Result<()> {
    let Some(secret) = secret else {
        return send_raw(&mut s, br#"{"error":"not linked"}"#);
    };
    let mine = nonce();
    send_raw(&mut s, serde_json::json!({ "nonce": hex(&mine) }).to_string().as_bytes())?;
    let answer = json_raw(&mut s)?;
    let theirs = answer.get("nonce").and_then(|v| v.as_str()).and_then(unhex).unwrap_or_default();
    let proof = answer.get("proof").and_then(|v| v.as_str()).and_then(unhex).unwrap_or_default();
    if theirs.len() != 32 || !same(&proof, &hmac(secret, &[b"compile-a", &mine, &theirs])) {
        return Ok(());
    }
    guest.proved();
    send_raw(&mut s, hex(&hmac(secret, &[b"compile-b", &theirs, &mine])).as_bytes())?;
    let mut c = Conn {
        s,
        key: hmac(secret, &[b"compile-key", &mine, &theirs]),
        sent: 0,
        got: 0,
    };
    let Some(clang) = helper_clang() else {
        return c.send_json(serde_json::json!({ "error": "this PC has no clang: install LLVM (winget install LLVM.LLVM)" }));
    };
    c.send_json(serde_json::json!({ "slots": helper_slots() }))?;
    let dir = std::env::temp_dir().join(format!("homeport-compile-{}", hex(&nonce()[..6])));
    std::fs::create_dir_all(&dir)?;
    let result = (|| -> std::io::Result<()> {
        // Waits for the next file as long as the build on the other side runs.
        c.s.set_read_timeout(Some(Duration::from_secs(4 * 3600)))?;
        loop {
            let job = match c.recv_json() {
                Ok(j) => j,
                Err(_) => return Ok(()),
            };
            let flags: Vec<String> = job
                .get("flags")
                .and_then(|f| f.as_array())
                .into_iter()
                .flatten()
                .filter_map(|f| f.as_str().map(str::to_owned))
                .collect();
            let limit = job_limit(&job);
            let source = unpack(&c.recv()?)?;
            if let Some(bad) = flags.iter().find(|f| !allowed(f)) {
                c.send_json(serde_json::json!({ "ok": false, "out": format!("{REFUSED} {bad}") }))?;
                c.send(&pack(&[]))?;
                continue;
            }
            let src = dir.join("job.i");
            let obj = dir.join("job.o");
            let _ = std::fs::remove_file(&obj);
            std::fs::write(&src, &source)?;
            let mut cmd = crate::compile::quiet(std::process::Command::new(&clang));
            cmd.current_dir(&dir).args(&flags).args(["-x", "cpp-output", "-o"]).arg(&obj).arg(&src);
            // This PC's memory too (its own builds share the check).
            let gate = crate::compile::mem_gate();
            let _room = gate.acquire("a linked machine's file", gate.estimate(source.len() as u64));
            match crate::compile::run_limited(cmd, limit)? {
                None => c.send_json(serde_json::json!({ "timed_out": true }))?,
                Some((ok, out)) => {
                    let bytes = if ok { std::fs::read(&obj).unwrap_or_default() } else { Vec::new() };
                    c.send_json(serde_json::json!({ "ok": ok && !bytes.is_empty(), "out": out }))?;
                    c.send(&pack(&bytes))?;
                }
            }
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A helper on this machine, on a free port; `old`: one from 0.4.0,
    /// which doesn't take the second module's flag.
    pub(crate) fn test_helper(old: bool) -> Helper {
        let secret = hex(&nonce());
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let key = unhex(&secret).unwrap();
        let takes: fn(&str) -> bool = if old { |f| f != "-fno-asynchronous-unwind-tables" && allowed(f) } else { allowed };
        std::thread::spawn(move || {
            let door = Door::default();
            for s in l.incoming().flatten() {
                let mut guest = door.enter(&s).unwrap();
                let key = key.clone();
                std::thread::spawn(move || {
                    let mut s = s;
                    let _ = json_raw(&mut s);
                    let _ = serve_with(s, Some(&key), &mut guest, takes);
                });
            }
        });
        Helper::new(&format!("127.0.0.1:{port}"), "test", &secret).unwrap()
    }

    /// The CPU limit goes to the helper beside the clock; an older build's
    /// request (the clock only) keeps meaning the clock.
    #[test]
    fn limits_travel_to_the_helper() {
        let l = crate::compile::Limit::cpu(Duration::from_secs(300));
        let msg = job_message(&["-O2".to_string()], Some(l));
        assert_eq!(msg["limit"], 1200);
        assert_eq!(job_limit(&msg), Some(l));
        assert_eq!(job_limit(&job_message(&[], None)), None);
        let old = serde_json::json!({ "flags": [], "limit": 300 });
        assert_eq!(job_limit(&old), Some(crate::compile::Limit::wall(Duration::from_secs(300))));
    }

    #[test]
    fn strangers_are_limited_and_linked_machines_are_not_in_their_way() {
        let door = Door::default();
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        // One address: its share only, and others still get in.
        let mut one: Vec<Guest> = (0..MAX_UNPROVED_EACH).map(|_| door.enter_from(ip(1)).unwrap()).collect();
        assert!(door.enter_from(ip(1)).is_none() && door.enter_from(ip(2)).is_some());
        // A place is free again when one ends or proves itself.
        one.pop();
        one.push(door.enter_from(ip(1)).unwrap());
        one[0].proved();
        one[0].proved();
        one.push(door.enter_from(ip(1)).unwrap());
        assert!(door.enter_from(ip(1)).is_none());
        drop(one);
        // All strangers together.
        let many: Vec<Guest> = (0..MAX_UNPROVED).map(|i| door.enter_from(ip(i as u8)).unwrap()).collect();
        assert!(door.enter_from(ip(200)).is_none());
        drop(many);
        // A linked machine with a connection for each of 64 files, twice over.
        let linked = |_| {
            let mut g = door.enter_from(ip(3)).unwrap();
            g.proved();
            g
        };
        let mut all: Vec<Guest> = (0..128).map(linked).collect();
        assert!(door.enter_from(ip(4)).is_some());
        all.extend((128..MAX_OPEN).map(linked));
        assert!(door.enter_from(ip(4)).is_none());
        drop(all);
        let o = door.0.lock().unwrap();
        assert!(o.all == 0 && o.unproved.is_empty());
    }

    /// A message larger than any handshake's is refused by its announced
    /// size, before the secret is proved, by both sides.
    #[test]
    fn nothing_large_before_the_secret_is_proved() {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let at = l.local_addr().unwrap();
        let wait = Some(Duration::from_secs(20));
        let mut a = TcpStream::connect(at).unwrap();
        a.set_read_timeout(wait).unwrap();
        let (b, _) = l.accept().unwrap();
        b.set_read_timeout(wait).unwrap();
        let mut guest = Door::default().enter(&b).unwrap();
        let t = std::thread::spawn(move || serve(b, Some(&[1; 32]), &mut guest));
        json_raw(&mut a).unwrap();
        a.write_all(&(MAX_HELLO as u32 + 1).to_le_bytes()).unwrap();
        assert!(t.join().unwrap().unwrap_err().to_string().contains("too large"));
        // The machine that asks.
        let h = Helper::new(&at.to_string(), "test", &hex(&[1; 32])).unwrap();
        let t = std::thread::spawn(move || h.connect().map(|_| ()));
        let (mut b, _) = l.accept().unwrap();
        json_raw(&mut b).unwrap();
        b.write_all(&(MAX_HELLO as u32 + 1).to_le_bytes()).unwrap();
        assert!(t.join().unwrap().unwrap_err().to_string().contains("too large"));
    }

    /// A helper on this machine compiles a preprocessed file for Linux and
    /// sends the object back; a flag it doesn't take is refused.
    #[test]
    fn compiles_for_another_machine() {
        if helper_clang().is_none() {
            eprintln!("no clang here: skipped");
            return;
        }
        let h = test_helper(false);
        let (mut c, slots) = h.connect().unwrap();
        assert!(slots >= 1);
        let flags: Vec<String> = ["-O1", "-fPIC", "-m64", "--target=x86_64-unknown-linux-gnu", "-std=c11", "-w", "-c"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let src = b"int add(int a, int b) { return a + b; }
";
        let (ok, out, obj) = compile(&mut c, &flags, src, None).unwrap().unwrap();
        assert!(ok, "{out}");
        assert_eq!(&obj[..4], b"ELF");
        let bad = vec!["-fplugin=evil.so".to_string()];
        let refused = compile(&mut c, &bad, src, None).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported);
        assert!(refused.to_string().contains("-fplugin=evil.so"));
        // The wrong secret gets nothing.
        let wrong = Helper::new(&h.addr, "test", &hex(&nonce())).unwrap();
        assert!(wrong.connect().is_err());
    }
}
