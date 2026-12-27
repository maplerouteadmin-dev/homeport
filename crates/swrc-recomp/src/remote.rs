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
//! The PC's owner allows it with a switch of its own ("Let linked computers
//! compile on this PC"), apart from save sync, and a source that could make
//! the compiler read files on the PC is refused (source_check.rs).
//!
//! Homeport passes the helper to `swrc build` in the environment:
//! SWRC_HELPER (the PC's address), SWRC_HELPER_ID (this machine's link
//! id), SWRC_HELPER_SECRET (the link's secret, hex) and SWRC_HELPER_LINKS
//! (Homeport's list of links, where the secret stands as long as the two
//! are linked).

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47821;
/// One message, after the secret is proved: a packed file. The biggest real
/// ones (a table of Smash's functions as an object file, an Animal Crossing
/// file of 354 MB of C) are 73 to 84 MB packed.
const MAX_FRAME: usize = 256 << 20;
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
/// How long a machine may take to prove itself, or to link (both take a
/// moment). After that its connection is closed as soon as another one
/// comes, however often it sends a byte.
const MAX_HANDSHAKE: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Open {
    all: usize,
    unproved: Vec<Stranger>,
    next: u64,
}

/// A connection that hasn't proved itself yet.
struct Stranger {
    number: u64,
    from: IpAddr,
    since: Instant,
    /// To close it (None in tests).
    s: Option<TcpStream>,
}

/// Counts the open connections of a port that answers other machines.
#[derive(Clone, Default)]
pub struct Door(Arc<Mutex<Open>>);

/// One open connection; counted until dropped.
pub struct Guest {
    door: Door,
    number: u64,
}

impl Door {
    /// None: too many are open, this one is to be closed.
    pub fn enter(&self, s: &TcpStream) -> Option<Guest> {
        self.enter_at(s.peer_addr().ok()?.ip().to_canonical(), s.try_clone().ok(), Instant::now())
    }

    fn enter_at(&self, from: IpAddr, s: Option<TcpStream>, now: Instant) -> Option<Guest> {
        let mut o = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // Those that took too long make room.
        o.unproved.retain(|u| {
            let late = now.saturating_duration_since(u.since) > MAX_HANDSHAKE;
            if late && let Some(s) = &u.s {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            !late
        });
        let same = o.unproved.iter().filter(|u| u.from == from).count();
        if o.all >= MAX_OPEN || o.unproved.len() >= MAX_UNPROVED || same >= MAX_UNPROVED_EACH {
            return None;
        }
        o.all += 1;
        o.next += 1;
        let number = o.next;
        o.unproved.push(Stranger { number, from, since: now, s });
        Some(Guest { door: self.clone(), number })
    }

    #[cfg(test)]
    fn enter_from(&self, from: IpAddr) -> Option<Guest> {
        self.enter_at(from, None, Instant::now())
    }
}

impl Guest {
    /// The other side proved it knows the link's secret.
    pub fn proved(&mut self) {
        let mut o = self.door.0.lock().unwrap_or_else(|e| e.into_inner());
        o.unproved.retain(|u| u.number != self.number);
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
    // Memory is set aside as the bytes come, not for what was announced.
    let mut b = Vec::with_capacity(n.min(1 << 20));
    if s.take(n as u64).read_to_end(&mut b)? < n {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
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
    /// The helper says how each file is getting on while it waits or
    /// compiles (0.4.10 and later; see HEARTBEAT).
    heartbeats: bool,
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

/// The most a file may be unpacked: a few packed bytes can stand for
/// thousands. The biggest real ones are 320 to 400 MB (Smash's table with
/// its 190 MB header; see MAX_FRAME).
const MAX_FILE: usize = 1 << 30;

fn unpack(data: &[u8], most: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(6).min(most).min(64 << 20));
    flate2::read::DeflateDecoder::new(data).take(most as u64 + 1).read_to_end(&mut out)?;
    if out.len() > most {
        return Err(std::io::Error::other("file too large"));
    }
    Ok(out)
}

// --- The machine that asks (the Deck) -----------------------------------------------------

/// The linked machine `swrc build` may hand files to (from the environment).
#[derive(Clone, Debug)]
pub struct Helper {
    pub addr: String,
    id: String,
    secret: Vec<u8>,
    links: Option<PathBuf>,
}

impl Helper {
    /// Whether this machine is still linked with the PC. (Without a list, as
    /// with `swrc compile-helper`: yes. A list that can't be read: no.)
    pub fn still_linked(&self) -> bool {
        let Some(p) = &self.links else { return true };
        // (Homeport replaces the file by renaming: tried again for a moment.)
        for _ in 0..5 {
            match std::fs::read_to_string(p) {
                Ok(t) => return t.contains(&hex(&self.secret)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        false
    }

    pub fn from_env() -> Option<Helper> {
        let addr = std::env::var("SWRC_HELPER").ok().filter(|a| !a.trim().is_empty())?;
        let id = std::env::var("SWRC_HELPER_ID").ok()?;
        let secret = unhex(std::env::var("SWRC_HELPER_SECRET").ok()?.trim()).filter(|s| s.len() == 32)?;
        Some(Helper {
            addr: addr.trim().to_owned(),
            id,
            secret,
            links: std::env::var_os("SWRC_HELPER_LINKS").filter(|p| !p.is_empty()).map(PathBuf::from),
        })
    }

    pub fn new(addr: &str, id: &str, secret_hex: &str) -> Option<Helper> {
        let secret = unhex(secret_hex).filter(|s| s.len() == 32)?;
        Some(Helper {
            addr: addr.to_owned(),
            id: id.to_owned(),
            secret,
            links: None,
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
            heartbeats: false,
        };
        let hello = c.recv_json()?;
        if let Some(e) = hello.get("error").and_then(|e| e.as_str()) {
            return Err(std::io::Error::other(e.to_owned()));
        }
        let slots = hello.get("slots").and_then(|v| v.as_u64()).unwrap_or(1).clamp(1, 64) as usize;
        c.heartbeats = hello.get("heartbeats").and_then(|v| v.as_bool()) == Some(true);
        Ok((c, slots))
    }
}

/// How a helper's answer starts when it won't compile a file at all (0.4.0
/// and before too).
const REFUSED: &str = "the helper doesn't take the flag";

/// How a file sent to the helper is getting on there (from its heartbeats).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum There {
    /// Waiting for its turn: for memory, or behind the PC's own build.
    Waiting,
    /// Its compiler is running.
    Compiling,
}

/// A helper that sends heartbeats sends one this often while a file waits
/// or compiles there...
const HEARTBEAT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// ... and the asking machine gives up on it when none came for this long
/// (the PC went away, or its network did).
const HEARTBEAT_WAIT: Duration = Duration::from_secs(120);
/// A helper from before heartbeats (0.4.9 and earlier) says nothing until
/// the file is done, and the time limit only starts once its compiler
/// runs: the time a file may wait there for its turn on top.
const OLD_HELPER_QUEUE: Duration = Duration::from_secs(45 * 60);

/// How long to wait for a helper's next message about a file.
fn answer_wait(heartbeats: bool, limit: Option<crate::compile::Limit>) -> Duration {
    if heartbeats {
        return HEARTBEAT_WAIT;
    }
    limit.map_or(Duration::from_secs(3 * 3600), |l| l.wall + Duration::from_secs(120) + OLD_HELPER_QUEUE)
}

/// Compiles one preprocessed file there with `flags`: Some((succeeded,
/// compiler output, object file)), or None when it was still compiling
/// after `limit` (the PC's own compiler time, counted from when its
/// compiler started: waiting for its turn there doesn't count). An error
/// when the connection broke or the helper refused the file
/// (ErrorKind::Unsupported): it can still be compiled here. `there`: told
/// how the file is getting on, when the helper says (heartbeats).
pub fn compile(
    c: &mut Conn,
    flags: &[String],
    source: &[u8],
    limit: Option<crate::compile::Limit>,
    there: &dyn Fn(There),
) -> std::io::Result<Option<(bool, String, Vec<u8>)>> {
    c.s.set_read_timeout(Some(answer_wait(c.heartbeats, limit)))?;
    let mut job = job_message(flags, limit);
    if c.heartbeats {
        job["heartbeats"] = serde_json::Value::Bool(true);
    }
    c.send_json(job)?;
    c.send(&pack(source))?;
    let r = loop {
        let r = c.recv_json()?;
        match r.get("state").and_then(|v| v.as_str()) {
            Some("waiting") => there(There::Waiting),
            Some("compiling") => there(There::Compiling),
            Some(_) => {}
            None => break r,
        }
    };
    if r.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
        return Ok(None);
    }
    let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let out = r.get("out").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    // A refused file has no object behind it. (One from 0.4.1 or before
    // sends an empty one; the connection isn't used again.)
    if r.get("refused").and_then(|v| v.as_bool()) == Some(true) || (!ok && out.starts_with(REFUSED)) {
        let out = if out.starts_with(REFUSED) { format!("{out}; its Homeport may be older") } else { out };
        return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, out));
    }
    let obj = unpack(&c.recv()?, MAX_FILE)?;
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
        // Homeport's own, set up by a Prepare on this PC (crate::fastcc).
        if let Some(p) = crate::fastcc::installed_clang() {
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
                let _ = serve(s, Some(&secret), &mut guest, &|| true);
            }
        });
    }
    Ok(())
}

/// What a linked machine is told when the switch is off (any version shows
/// it, after "<this PC> can't compile for this machine:").
pub const SWITCHED_OFF: &str = "compiling for linked computers is switched off there. In Homeport on that PC, open Link another computer and switch on \"Let linked computers compile on this PC\"";

/// Settings of clang that come from the environment: none of them for
/// another machine's file.
const CLANG_ENV: &[&str] = &[
    "CPATH",
    "C_INCLUDE_PATH",
    "INCLUDE",
    "CCC_OVERRIDE_OPTIONS",
    "CCC_ADD_ARGS",
    "CL",
    "_CL_",
    "DEPENDENCIES_OUTPUT",
    "SUNPRO_DEPENDENCIES",
    "CC_PRINT_OPTIONS",
    "CC_PRINT_HEADERS",
    "CC_LOG_DIAGNOSTICS",
];

/// Answers a "compile" connection (its hello already read) from the
/// linked machine whose secret is `secret`; None when it isn't linked.
/// `guest`: told when the other side has proved the secret.
/// `allowed_here`: whether the PC's owner lets linked machines compile here
/// (asked again for every file).
pub fn serve(s: TcpStream, secret: Option<&[u8]>, guest: &mut Guest, allowed_here: &dyn Fn() -> bool) -> std::io::Result<()> {
    serve_with(s, secret, guest, allowed_here, allowed)
}

/// Refuses a file, and ends the connection without sending an object: this
/// version reads why, and compiles the file itself. 0.4.0 to 0.4.3 take it
/// for a PC that went away, and do the same (an object, even an empty one,
/// would be a compile error to them, which stops Prepare).
fn refuse(c: &mut Conn, why: String) -> std::io::Result<()> {
    c.send_json(serde_json::json!({ "ok": false, "refused": true, "out": why }))
}

/// `serve`, taking the flags `allowed` does.
fn serve_with(mut s: TcpStream, secret: Option<&[u8]>, guest: &mut Guest, allowed_here: &dyn Fn() -> bool, allowed: fn(&str) -> bool) -> std::io::Result<()> {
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
        heartbeats: false,
    };
    if !allowed_here() {
        return c.send_json(serde_json::json!({ "error": SWITCHED_OFF }));
    }
    let Some(clang) = helper_clang() else {
        return c.send_json(serde_json::json!({ "error": "this PC has no clang yet: prepare a game on it once, and Homeport sets up its compiler" }));
    };
    c.send_json(serde_json::json!({ "slots": helper_slots(), "heartbeats": true }))?;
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
            // Switched off since: the other machine compiles the rest.
            if !allowed_here() {
                return Ok(());
            }
            let source = unpack(&c.recv()?, MAX_FILE)?;
            if let Some(bad) = flags.iter().find(|f| !allowed(f)) {
                return refuse(&mut c, format!("{REFUSED} {bad}"));
            }
            if let Err(why) = crate::source_check::check(&source) {
                return refuse(&mut c, why);
            }
            // Nothing else is in the folder clang works in.
            let src = dir.join("job.i");
            let obj = dir.join("job.o");
            let _ = std::fs::remove_file(&obj);
            std::fs::write(&src, &source)?;
            let mut cmd = crate::compile::quiet(std::process::Command::new(&clang));
            for v in CLANG_ENV {
                cmd.env_remove(v);
            }
            cmd.current_dir(&dir).args(&flags).args(["-x", "cpp-output", "-o"]).arg(&obj).arg(&src);
            // This PC's memory too (its own builds share the check). The
            // time limit starts when the compiler does: a file that waited
            // here for its turn isn't made lighter for it.
            let gate = crate::compile::mem_gate();
            let est = gate.estimate(source.len() as u64);
            let started = std::sync::atomic::AtomicBool::new(false);
            let work = || {
                let _room = gate.acquire("a linked machine's file", est);
                crate::compile::refresh_helper_job_limit();
                started.store(true, std::sync::atomic::Ordering::Relaxed);
                crate::compile::run_limited(cmd, limit)
            };
            // An asking machine of 0.4.10 or later hears every HEARTBEAT
            // how the file is getting on, so it waits as long as this PC
            // is there, however long the queue here.
            let wants_heartbeats = job.get("heartbeats").and_then(|v| v.as_bool()) == Some(true);
            let result = if wants_heartbeats {
                std::thread::scope(|sc| -> std::io::Result<_> {
                    let h = sc.spawn(work);
                    let mut last = Instant::now();
                    let mut said: Option<bool> = None;
                    loop {
                        if h.is_finished() {
                            return h.join().unwrap_or_else(|_| Err(std::io::Error::other("the compiler's thread failed")));
                        }
                        let now = started.load(std::sync::atomic::Ordering::Relaxed);
                        if said != Some(now) || last.elapsed() >= HEARTBEAT {
                            said = Some(now);
                            last = Instant::now();
                            // The other side gone: the compile still ends
                            // (by its limit at most), its answer unsent.
                            let _ = c.send_json(serde_json::json!({ "state": if now { "compiling" } else { "waiting" } }));
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                })?
            } else {
                work()?
            };
            match result {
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
                    let _ = serve_with(s, Some(&key), &mut guest, &|| true, takes);
                });
            }
        });
        Helper::new(&format!("127.0.0.1:{port}"), "test", &secret).unwrap()
    }

    /// How 0.4.0 asks for a file (its `compile`, as it was): an error means
    /// "compile here instead", (false, ..) stops Prepare.
    fn ask_0_4_0(c: &mut Conn, flags: &[String], source: &[u8]) -> std::io::Result<(bool, String, Vec<u8>)> {
        c.send_json(job_message(flags, None))?;
        c.send(&pack(source))?;
        let r = c.recv_json()?;
        let ok = r.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let out = r.get("out").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
        let obj = unpack(&c.recv()?, MAX_FILE)?;
        Ok((ok, out, obj))
    }

    /// 0.4.1's: the same, and a refused flag is an error too.
    fn ask_0_4_1(c: &mut Conn, flags: &[String], source: &[u8]) -> std::io::Result<(bool, String, Vec<u8>)> {
        let (ok, out, obj) = ask_0_4_0(c, flags, source)?;
        if !ok && out.starts_with(REFUSED) {
            return Err(std::io::Error::new(std::io::ErrorKind::Unsupported, out));
        }
        Ok((ok, out, obj))
    }

    /// The switch goes off during a build: files that come after are left
    /// to the asking machine, of any version.
    #[test]
    fn switched_off_in_the_middle_of_a_build() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        if helper_clang().is_none() {
            eprintln!("no clang here: skipped");
            return;
        }
        let key = nonce();
        type Ask = fn(&mut Conn, &[String], &[u8]) -> std::io::Result<(bool, String, Vec<u8>)>;
        let asks: [Ask; 3] = [ask_0_4_0, ask_0_4_1, |c, f, s| compile(c, f, s, None, &|_| {}).map(|r| r.unwrap())];
        for ask in asks {
            let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let at = l.local_addr().unwrap().to_string();
            ASKED.store(0, Ordering::SeqCst);
            // On for the connection and the first file.
            let t = std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                let _ = json_raw(&mut s);
                let mut guest = Door::default().enter(&s).unwrap();
                serve(s, Some(&key), &mut guest, &|| ASKED.fetch_add(1, Ordering::SeqCst) < 2)
            });
            let (mut c, _) = Helper::new(&at, "test", &hex(&key)).unwrap().connect().unwrap();
            let flags = ["-c".to_string(), "--target=x86_64-unknown-linux-gnu".to_string()];
            assert!(ask(&mut c, &flags, b"int a;\n").unwrap().0);
            assert!(ask(&mut c, &flags, b"int b;\n").is_err());
            t.join().unwrap().unwrap();
        }
    }

    /// A helper of this version says how a file is getting on (waiting,
    /// compiling) to an asking machine of this version, so it waits as
    /// long as the PC is there; one from before heartbeats gets one answer,
    /// as before (the 0.4.x asks above), and is given the time its queue
    /// may take on top of the limit.
    #[test]
    fn heartbeats_while_a_file_waits_and_compiles() {
        if helper_clang().is_none() {
            eprintln!("no clang here: skipped");
            return;
        }
        let h = test_helper(false);
        let (mut c, _) = h.connect().unwrap();
        assert!(c.heartbeats);
        let seen = Mutex::new(Vec::new());
        let flags = ["-c".to_string(), "-O2".to_string(), "--target=x86_64-unknown-linux-gnu".to_string()];
        let (ok, out, obj) = compile(&mut c, &flags, b"int a(int x) { return x + 1; }\n", Some(crate::compile::Limit::cpu(Duration::from_secs(60))), &|t| {
            seen.lock().unwrap().push(t)
        })
        .unwrap()
        .unwrap();
        assert!(ok, "{out}");
        assert_eq!(&obj[..4], b"\x7fELF");
        let seen = seen.into_inner().unwrap();
        assert_eq!(seen.first(), Some(&There::Waiting), "{seen:?}");
        assert!(seen.contains(&There::Compiling), "{seen:?}");
        // The same connection goes on with the next file.
        assert!(compile(&mut c, &flags, b"int b;\n", None, &|_| {}).unwrap().unwrap().0);
        // Waiting for the next message: a beat's worth with heartbeats; the
        // limit, a reply's time and the PC's queue without.
        let l = crate::compile::Limit::cpu(Duration::from_secs(300));
        assert_eq!(answer_wait(true, Some(l)), HEARTBEAT_WAIT);
        assert!(HEARTBEAT_WAIT >= HEARTBEAT * 6);
        assert_eq!(answer_wait(false, Some(l)), Duration::from_secs(1200 + 120) + OLD_HELPER_QUEUE);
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

    /// Strangers that send a byte now and then to stay can't keep others out
    /// for longer than a handshake may take.
    #[test]
    fn slow_strangers_are_put_out() {
        let door = Door::default();
        let start = Instant::now();
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        a.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let (b, _) = l.accept().unwrap();
        let slow = door.enter_at(IpAddr::from([10, 0, 0, 1]), Some(b.try_clone().unwrap()), start).unwrap();
        let mut proved = door.enter_at(IpAddr::from([10, 0, 0, 1]), None, start).unwrap();
        proved.proved();
        let _rest: Vec<Guest> = (1..MAX_UNPROVED).map(|i| door.enter_at(IpAddr::from([10, 0, 1, i as u8]), None, start).unwrap()).collect();
        let you = IpAddr::from([10, 0, 0, 2]);
        assert!(door.enter_at(you, None, start + Duration::from_secs(5)).is_none(), "full");
        assert!(door.enter_at(you, None, start + MAX_HANDSHAKE + Duration::from_secs(1)).is_some());
        // Its connection was closed, though its thread still holds it.
        assert_eq!(a.read(&mut [0u8; 1]).unwrap(), 0);
        drop(slow);
        assert_eq!(door.0.lock().unwrap().unproved.len(), 0);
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
        let t = std::thread::spawn(move || serve(b, Some(&[1; 32]), &mut guest, &|| true));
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

    /// The owner's switch is off: the asking machine (of any version) gets
    /// the reason, after both sides proved the link. One that isn't linked
    /// learns nothing about it.
    #[test]
    fn switched_off_says_so() {
        let key = nonce();
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let at = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let _ = json_raw(&mut s);
                let mut guest = Door::default().enter(&s).unwrap();
                let _ = serve(s, Some(&key), &mut guest, &|| false);
            }
        });
        let said = |secret: &[u8]| Helper::new(&at, "test", &hex(secret)).unwrap().connect().err().unwrap().to_string();
        assert!(said(&key).contains("switched off"));
        assert!(!said(&nonce()).contains("switched off"));
    }

    /// This machine's owner unlinks the PC while a build runs.
    #[test]
    fn notices_that_the_pc_was_unlinked() {
        let p = std::env::temp_dir().join(format!("swrc-links-{}.json", std::process::id()));
        let mut h = Helper::new("127.0.0.1", "deck", &hex(&[7; 32])).unwrap();
        assert!(h.still_linked(), "no list to look at");
        h.links = Some(p.clone());
        assert!(!h.still_linked(), "no links at all");
        std::fs::write(&p, format!("[{{\"id\":\"pc\",\"secret\":\"{}\"}}]", hex(&[7; 32]))).unwrap();
        assert!(h.still_linked());
        // Linked anew: another secret.
        std::fs::write(&p, format!("[{{\"id\":\"pc\",\"secret\":\"{}\"}}]", hex(&[8; 32]))).unwrap();
        assert!(!h.still_linked());
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_small_packet_cannot_fill_the_memory() {
        let z = pack(&vec![0u8; 3 << 20]);
        assert!(z.len() < 64 << 10);
        assert!(unpack(&z, 2 << 20).is_err());
        assert_eq!(unpack(&z, 3 << 20).unwrap().len(), 3 << 20);
        // The biggest real files (measured, see MAX_FRAME) fit twice over.
        assert!(MAX_FRAME >= 2 * (84 << 20) && MAX_FILE >= 2 * (400 << 20));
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
        let (ok, out, obj) = compile(&mut c, &flags, src, None, &|_| {}).unwrap().unwrap();
        assert!(ok, "{out}");
        assert_eq!(&obj[..4], b"ELF");
        // Refused (flags, and sources that would read a file here): not a
        // compile error, so the asking machine compiles the file itself.
        let private = std::env::temp_dir().join(format!("homeport-private-{}", std::process::id()));
        std::fs::write(&private, b"PRIVATE TEXT").unwrap();
        let name = private.to_string_lossy().replace('\\', "/");
        let refused = |flags: &[String], source: &str, why: &str| {
            let (mut c, _) = h.connect().unwrap();
            let e = compile(&mut c, flags, source.as_bytes(), None, &|_| {}).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
            assert!(e.to_string().contains(why) && !e.to_string().contains("PRIVATE"), "{source}: {e}");
            for old in [ask_0_4_0, ask_0_4_1] {
                let (mut c, _) = h.connect().unwrap();
                assert!(old(&mut c, flags, source.as_bytes()).is_err(), "an error of the connection, not of the code");
                let (mut c, _) = h.connect().unwrap();
                assert!(old(&mut c, &["-c".to_string(), "--target=x86_64-unknown-linux-gnu".to_string()], b"int a;\n").unwrap().0, "others go on");
            }
        };
        refused(&["-fplugin=evil.so".to_string()], "int a;\n", "-fplugin=evil.so");
        for bad in [
            format!("__asm__(\".incbin \\\"{name}\\\"\");\n"),
            format!("__asm__(\"\\056incbin \\\"{name}\\\"\");\n"),
            format!("#include \"{name}\"\n"),
            format!("const char a[] = {{\n#embed \"{name}\"\n}};\n"),
            format!("__asm__\u{a0}(\".incbin \\\"{name}\\\"\");\n"),
            format!("\u{feff}__asm__(\".incbin \\\"{name}\\\"\");\n"),
            format!("static void d(void) __attribute__((weakref(\".incbin\")));\nstatic void n(void) __attribute__((weakref(\"{name}\")));\nvoid f(void) {{ __asm__(\"%P0 %P1\" :: \"s\"(d), \"s\"(n)); }}\n"),
        ] {
            refused(&flags, &bad, "doesn't compile for linked computers");
        }
        let _ = std::fs::remove_file(&private);
        // The wrong secret gets nothing.
        let wrong = Helper::new(&h.addr, "test", &hex(&nonce())).unwrap();
        assert!(wrong.connect().is_err());
    }
}
