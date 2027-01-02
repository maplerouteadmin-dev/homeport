//! Homeport-to-Homeport save sync: no account, no other app. Two machines
//! are linked once with an 8-digit code; after that, whenever they can reach
//! each other they swap whichever copy of each save is newer (the older one
//! goes to save_backups first).
//!
//! - Finding each other: where the other one was last, its VPN address (it
//!   says so itself, see `vpn_ip`), addresses typed for it, then a UDP
//!   broadcast on port 47820 ("who's there?"). Away from home that takes a
//!   VPN; nothing here opens a router's port.
//! - Exchange: TCP on port 47821. Linking: a key exchange that only works
//!   out when both sides have the same code gives a shared secret (pake.rs).
//!   Homeport before 0.4.4 linked in an older way: it isn't linked with any
//!   more, but links made then go on working.
//!   Syncing: each side proves it has the secret, and everything after that
//!   is encrypted with keys made for that connection (seal.rs).
//! - Homeport 0.2.0 knew no encryption: its messages carry an HMAC-SHA256
//!   (checked, readable). It is still spoken to, at home addresses only.
//!   Two newer Homeports can't be talked down to it (`CAN_SEAL`).

use crate::games::{Slots, title_id};
use crate::pake::{Showing, Typing};
use crate::seal::{Offer, Sealed, random};
use crate::sync::{Fate, Remote, bring_in, fate};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use swrc_recomp::remote::{Door, Guest};

const MAX_FRAME: usize = 256 << 20;
/// Before the other side has proved who it is.
const MAX_HELLO: usize = 64 << 10;

/// The discovery (UDP) and exchange (TCP) ports: 47820 and 47821.
/// SWRC_SYNC_PORT=N makes them N and N+1 (tests beside a running Homeport).
fn ports() -> (u16, u16) {
    static P: std::sync::OnceLock<u16> = std::sync::OnceLock::new();
    let udp = *P.get_or_init(|| std::env::var("SWRC_SYNC_PORT").ok().and_then(|v| v.trim().parse().ok()).filter(|p| *p < u16::MAX).unwrap_or(47820));
    (udp, udp + 1)
}

fn settings_dir() -> Option<PathBuf> {
    crate::settings_path()?.parent().map(Path::to_path_buf)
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
    let text = path.as_deref().map(swrc_profiles::read_text);
    // Not to be read just now: a new id written over it would break the
    // links with the other computers. This one is for the moment only.
    if let Some(Err(_)) = text {
        return (hex(&random::<32>()[..16]), crate::sync::device_name());
    }
    if let Some(Ok(Some(text))) = text
        && let Some(id) = Some(text)
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("id")?.as_str().map(str::to_owned))
    {
        return (id, crate::sync::device_name());
    }
    let id = hex(&random::<32>()[..16]);
    if let Some(p) = &path {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = swrc_profiles::write_atomic(p, serde_json::json!({ "id": id }).to_string().as_bytes());
    }
    (id, crate::sync::device_name())
}

/// A machine this one is linked with.
#[derive(Clone, Debug, PartialEq)]
pub struct Peer {
    pub id: String,
    pub name: String,
    secret: Vec<u8>,
    /// Where it was last seen, and when it last synced.
    pub addr: String,
    pub last_sync: u64,
    /// Addresses typed for it, and the VPN addresses it told itself.
    pub typed: Vec<String>,
    told: Vec<String>,
    /// When every save here and there last matched, and what the saves here
    /// were then (`stamp`).
    in_step: u64,
    stamp: String,
    /// How the link was made (`LINK`); 0: before 0.4.4.
    made: u64,
}

/// The way of linking this Homeport knows (0.4.4 and newer).
const LINK: u64 = 3;

/// Shown beside a link made before 0.4.4.
pub const LINK_AGAIN: &str = "Link again for a safer connection";
pub const HOW_TO_LINK_AGAIN: &str = "This link was made by an older Homeport. It goes on working. For a safer one, update Homeport on both computers, then link them again: Link another computer on both, with a new code. Nothing else changes, and your saves stay as they are.";

impl Peer {
    /// The link was made before 0.4.4: better made anew.
    pub fn older_link(&self) -> bool {
        self.made < LINK
    }

    fn new(id: String, name: String, secret: Vec<u8>, addr: String) -> Peer {
        Peer { id, name, secret, addr, last_sync: 0, typed: Vec::new(), told: Vec::new(), in_step: 0, stamp: String::new(), made: LINK }
    }

    /// Where it may be, each address once.
    fn places(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for a in std::iter::once(&self.addr).chain(&self.told).chain(&self.typed) {
            if !a.trim().is_empty() && !all.contains(a) {
                all.push(a.clone());
            }
        }
        all
    }
}

pub fn peers() -> Vec<Peer> {
    read_peers().unwrap_or_default()
}

/// The links; None when the file is there but can't be read or is damaged.
fn read_peers() -> Option<Vec<Peer>> {
    let p = settings_dir()?.join("peers.json");
    let Some(t) = swrc_profiles::read_text(&p).ok()? else { return Some(Vec::new()) };
    Some(peers_in(&serde_json::from_str::<serde_json::Value>(&t).ok()?))
}

fn peers_in(v: &serde_json::Value) -> Vec<Peer> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| {
            let text = |k: &str| x.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let num = |k: &str| x.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
            let list = |k: &str| strings(x.get(k));
            Some(Peer {
                id: text("id"),
                name: text("name"),
                secret: unhex(&text("secret"))?,
                addr: text("addr"),
                last_sync: num("last_sync"),
                typed: list("typed"),
                told: list("told"),
                in_step: num("in_step"),
                stamp: text("stamp"),
                made: num("made"),
            })
        })
        .filter(|p| !p.id.is_empty() && p.secret.len() == 32)
        .collect()
}

fn strings(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|v| v.as_array()).into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect()
}

/// peers.json is read, changed and written by several threads.
static PEERS: Mutex<()> = Mutex::new(());

fn save_peers(list: &[Peer]) {
    let Some(dir) = settings_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let v: Vec<serde_json::Value> = list
        .iter()
        .map(|p| serde_json::json!({ "id": p.id, "name": p.name, "secret": hex(&p.secret), "addr": p.addr, "last_sync": p.last_sync, "typed": p.typed, "told": p.told, "in_step": p.in_step, "stamp": p.stamp, "made": p.made }))
        .collect();
    // The list there couldn't be read just now: `list` comes from none.
    if swrc_profiles::read_text(&dir.join("peers.json")).is_err() {
        return;
    }
    // Never half a file: it holds the links.
    let tmp = dir.join(format!("peers.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, serde_json::Value::from(v).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join("peers.json"));
    }
}

/// Keeps a new link (in place of an old one with the same machine, whose
/// typed addresses stay).
/// The lock on peers.json for its read-change-write: in-process, then
/// between Homeport and its sync helper (two programs).
fn lock_peers() -> (std::sync::MutexGuard<'static, ()>, Option<swrc_profiles::FileLock>) {
    let one = PEERS.lock().unwrap_or_else(|e| e.into_inner());
    let file = settings_dir().and_then(|d| swrc_profiles::FileLock::acquire(&d.join("peers.json"), swrc_profiles::LOCK_WAIT));
    (one, file)
}

fn add_peer(mut p: Peer) {
    let _one = lock_peers();
    let mut all = peers();
    // Never set, but on because of a link from before the switch: it stays
    // on when that link is made anew.
    if compile_choice().is_none() && compiled_before(&all) {
        let _ = set_let_compile(true);
    }
    if let Some(old) = all.iter().find(|o| o.id == p.id) {
        (p.typed, p.told) = (old.typed.clone(), old.told.clone());
    }
    all.retain(|o| o.id != p.id);
    all.push(p);
    save_peers(&all);
}

fn update_peer(id: &str, f: impl FnOnce(&mut Peer)) {
    let _one = lock_peers();
    let mut all = peers();
    if let Some(p) = all.iter_mut().find(|p| p.id == id) {
        f(p);
        save_peers(&all);
    }
}

/// Keeps the addresses typed for a linked machine (none: an empty text).
pub fn set_addresses(id: &str, text: &str) -> Result<(), String> {
    let list: Vec<String> = text.split([',', ' ', ';']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
    if let Some(bad) = list.iter().find(|a| !a.chars().all(|c| c.is_ascii_alphanumeric() || ".-:_[]".contains(c))) {
        return Err(format!("\"{bad}\" isn't an address. It looks like 100.101.102.103, or a computer's name."));
    }
    update_peer(id, |p| p.typed = list);
    Ok(())
}

/// Ends a link: from now on, also for what is connected already (in the
/// sync helper, another process, within a second or two).
pub fn unlink(id: &str) {
    let all = {
        let _one = lock_peers();
        let mut all = peers();
        all.retain(|p| p.id != id);
        save_peers(&all);
        all
    };
    cut_unlinked(&OPEN_LINKS, &all);
}

// --- Open connections with linked computers ------------------------------------------------

/// A connection that proved a link's secret, whichever side opened it.
struct OpenLink {
    number: u64,
    id: String,
    secret: Vec<u8>,
    s: TcpStream,
}

/// The open ones of this process.
#[derive(Default)]
struct OpenLinks {
    list: Vec<OpenLink>,
    next: u64,
    watched: bool,
}

static OPEN_LINKS: Mutex<OpenLinks> = Mutex::new(OpenLinks { list: Vec::new(), next: 0, watched: false });

/// Whether `links` still has this link: the same computer with the same
/// secret (linked anew, it has another one).
fn has_link(links: &[Peer], id: &str, secret: &[u8]) -> bool {
    links.iter().any(|p| p.id == id && same(&p.secret, secret))
}

/// Closes the connections whose link is no more in `links`. Whoever waits
/// on one, here or on the other computer, gets an error at once.
fn cut_unlinked(open: &Mutex<OpenLinks>, links: &[Peer]) {
    guard(open).list.retain(|o| {
        let keep = has_link(links, &o.id, &o.secret);
        if !keep {
            let _ = o.s.shutdown(std::net::Shutdown::Both);
        }
        keep
    });
}

/// Keeps a connection on the list while it lives.
struct Listed(&'static Mutex<OpenLinks>, u64);

impl Drop for Listed {
    fn drop(&mut self) {
        guard(self.0).list.retain(|o| o.number != self.1);
    }
}

/// Lists the connection `s` with `peer`, to be closed when the link ends
/// (perhaps in another process: peers.json is looked at every second while
/// a connection is open). None: it can't be listed, so don't go on with it.
fn list_open(peer: &Peer, s: &TcpStream) -> Option<Listed> {
    let s = s.try_clone().ok()?;
    let mut o = guard(&OPEN_LINKS);
    o.next += 1;
    let number = o.next;
    o.list.push(OpenLink { number, id: peer.id.clone(), secret: peer.secret.clone(), s });
    if !std::mem::replace(&mut o.watched, true) {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                {
                    let mut o = guard(&OPEN_LINKS);
                    if o.list.is_empty() {
                        o.watched = false;
                        return;
                    }
                }
                // (Not when the file can't be read just now.)
                if let Some(links) = read_peers() {
                    cut_unlinked(&OPEN_LINKS, &links);
                }
            }
        });
    }
    Some(Listed(&OPEN_LINKS, number))
}

/// Whether the link is still there, asked before anything is given out or
/// taken in. Can't be told: no.
fn still_linked(peer: &Peer) -> bool {
    read_peers().is_some_and(|l| has_link(&l, &peer.id, &peer.secret))
}

// --- Compiling for linked computers ---------------------------------------------------------

fn compile_file() -> Option<PathBuf> {
    settings_dir().map(|d| d.join("compile-for-others.json"))
}

/// What this computer's owner chose; None: never asked. (A file of its own:
/// the sync helper, another process, looks at it for every request.)
fn compile_choice() -> Option<bool> {
    let t = std::fs::read_to_string(compile_file()?).ok()?;
    serde_json::from_str::<serde_json::Value>(&t).ok()?.get("allow")?.as_bool()
}

/// Links from before the switch came (0.4.4) could compile here.
fn compiled_before(links: &[Peer]) -> bool {
    links.iter().any(|p| p.made == 0)
}

/// "Let linked computers compile on this PC". Until it's set: off, except
/// where a computer was linked before there was a switch, so that a Steam
/// Deck that compiles here goes on doing so.
pub fn let_compile() -> bool {
    compile_choice().unwrap_or_else(|| compiled_before(&peers()))
}

pub fn set_let_compile(on: bool) -> Result<(), String> {
    let p = compile_file().ok_or("No settings folder.")?;
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    std::fs::write(p, serde_json::json!({ "allow": on }).to_string()).map_err(|e| e.to_string())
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

/// How a connection's messages are protected.
enum Guard {
    /// Encrypted (seal.rs).
    Sealed(Box<Sealed>),
    /// With Homeport 0.2.0: each frame carries an HMAC over a counter and
    /// its bytes, so frames can't be changed, replayed or reordered.
    Checked { key: [u8; 32], sent: u64, got: u64 },
}

/// A connection with a linked machine that has proved itself.
struct Conn {
    s: TcpStream,
    guard: Guard,
}

impl Conn {
    fn checked(s: TcpStream, key: [u8; 32]) -> Conn {
        Conn { s, guard: Guard::Checked { key, sent: 0, got: 0 } }
    }
    fn sealed(&self) -> bool {
        matches!(self.guard, Guard::Sealed(_))
    }
    fn send(&mut self, data: &[u8]) -> std::io::Result<()> {
        let f = match &mut self.guard {
            Guard::Sealed(g) => g.seal(data)?,
            Guard::Checked { key, sent, .. } => {
                let mut f = hmac(key, &[b"s", &sent.to_le_bytes(), data]).to_vec();
                *sent += 1;
                f.extend_from_slice(data);
                f
            }
        };
        send_raw(&mut self.s, &f)
    }
    fn recv(&mut self) -> std::io::Result<Vec<u8>> {
        let f = recv_raw(&mut self.s, MAX_FRAME)?;
        match &mut self.guard {
            Guard::Sealed(g) => g.open(f),
            Guard::Checked { key, got, .. } => {
                if f.len() < 32 || !same(&f[..32], &hmac(key, &[b"s", &got.to_le_bytes(), &f[32..]])) {
                    return Err(std::io::Error::other("message failed its check"));
                }
                *got += 1;
                Ok(f[32..].to_vec())
            }
        }
    }
    fn send_json(&mut self, v: serde_json::Value) -> std::io::Result<()> {
        self.send(v.to_string().as_bytes())
    }
    fn recv_json(&mut self) -> std::io::Result<serde_json::Value> {
        serde_json::from_slice(&self.recv()?).map_err(std::io::Error::other)
    }
}

/// Sends the files under `dir` (relative paths), then the picture. Err, and
/// the other side takes nothing, when one can't be read or `still` says at
/// the end that the save isn't what it was.
fn send_files(c: &mut Conn, dir: &Path, thumb: &Path, still: &dyn Fn() -> bool) -> std::io::Result<()> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            if p.is_dir() {
                walk(base, &p, out)?;
            } else if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), p));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    for (rel, p) in files {
        c.send_json(serde_json::json!({ "file": rel }))?;
        c.send(&std::fs::read(p)?)?;
    }
    if let Ok(png) = std::fs::read(thumb) {
        c.send_json(serde_json::json!({ "thumb": true }))?;
        c.send(&png)?;
    }
    if !still() {
        return Err(std::io::Error::other("the save changed while it was sent"));
    }
    c.send_json(serde_json::json!({ "end": true }))
}

/// Whether the game in `g` still isn't played, and its save is as in `s`.
fn as_it_was(g: &Path, s: &crate::games::Slot) -> bool {
    !in_use(g) && Slots::load(g).slots.iter().any(|n| (&n.uid, n.last_played, n.saved_at) == (&s.uid, s.last_played, s.saved_at))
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

/// Where Homeport's sockets listen: every network of this computer. In a
/// test only this computer itself: Windows' firewall asks the user about
/// each new program that listens to others, and every test build is one.
/// `SWRC_LOCAL_ONLY=1`: the same for a test of the finished program.
pub fn any_address() -> Ipv4Addr {
    static LOCAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let local = cfg!(test) || *LOCAL.get_or_init(|| std::env::var_os("SWRC_LOCAL_ONLY").is_some_and(|v| v == "1"));
    if local { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED }
}

/// Where a "who's there?" goes: everyone (255.255.255.255), and each
/// network's own broadcast address. Windows sends 255.255.255.255 out of
/// one adapter only, so with Ethernet and Wi-Fi, a VPN or a virtual
/// adapter (Hyper-V, WSL, VirtualBox) it can miss the Wi-Fi entirely.
pub fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if any_address().is_loopback() {
        return targets;
    }
    for (ip, mask) in ipv4_interfaces() {
        if let Some(b) = directed_broadcast(ip, mask)
            && !targets.contains(&b)
        {
            targets.push(b);
        }
    }
    targets
}

/// The broadcast address of the network `ip`/`mask` is on. None for
/// loopback, link-local (169.254, no real network), and /31, /32 or /0.
fn directed_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let m = u32::from(mask);
    if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || m == 0 || m.count_ones() >= 31 {
        return None;
    }
    Some(Ipv4Addr::from(u32::from(ip) | !m))
}

/// This machine's IPv4 addresses with their netmasks (connected ones).
#[cfg(windows)]
fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE};
    // MIB_IPADDR_DISCONNECTED, MIB_IPADDR_DELETED.
    const GONE: u16 = 0x0008 | 0x0040;
    let mut size = 0u32;
    // SAFETY: a null table asks for the size needed.
    unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut size, 0) };
    if size == 0 {
        return Vec::new();
    }
    // u32s: the table's alignment.
    let mut buf = vec![0u32; (size as usize).div_ceil(4) + 1];
    let table = buf.as_mut_ptr() as *mut MIB_IPADDRTABLE;
    // SAFETY: buf holds `size` bytes, aligned for the table.
    if unsafe { GetIpAddrTable(table, &mut size, 0) } != 0 {
        return Vec::new();
    }
    // SAFETY: filled in above; dwNumEntries rows follow the count.
    let rows = unsafe {
        let n = (*table).dwNumEntries as usize;
        let first = std::ptr::addr_of!((*table).table) as *const MIB_IPADDRROW_XP;
        if std::mem::size_of::<u32>() + n * std::mem::size_of::<MIB_IPADDRROW_XP>() > buf.len() * 4 {
            return Vec::new();
        }
        std::slice::from_raw_parts(first, n)
    };
    rows.iter()
        .filter(|r| r.wType & GONE == 0)
        // In network order in memory.
        .map(|r| (Ipv4Addr::from(r.dwAddr.to_ne_bytes()), Ipv4Addr::from(r.dwMask.to_ne_bytes())))
        .collect()
}

/// This machine's IPv4 addresses with their netmasks (interfaces that are up).
#[cfg(unix)]
fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, freed below; entries are read only.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut at = list;
        while !at.is_null() {
            let i = &*at;
            let v4 = |a: *mut libc::sockaddr| {
                (!a.is_null() && (*a).sa_family as i32 == libc::AF_INET)
                    .then(|| Ipv4Addr::from(u32::from_be((*(a as *const libc::sockaddr_in)).sin_addr.s_addr)))
            };
            if i.ifa_flags & libc::IFF_UP as u32 != 0
                && let (Some(ip), Some(mask)) = (v4(i.ifa_addr), v4(i.ifa_netmask))
            {
                out.push((ip, mask));
            }
            at = i.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out
}

#[cfg(not(any(windows, unix)))]
fn ipv4_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    Vec::new()
}

/// In a game's folder while it's played or moved.
pub const PLAYING: &str = ".homeport_playing";
/// In a game's folder while a portable copy is made of it (`copying`).
pub const COPYING: &str = ".homeport_copying";

/// In a game's folder while the game itself (swrc, 0.4.1 and later) runs:
/// it holds the file locked (swrc_runtime::playlock).
pub const RUNNING: &str = ".homeport_running";

/// The markers this process holds locked, by game folder. A lock goes with
/// its process, so one that was cut off holds nothing up; and it has no age
/// (a game left asleep for days is still being played).
static HELD: Mutex<Vec<(PathBuf, std::fs::File)>> = Mutex::new(Vec::new());

/// Whether some process holds the file `p` locked.
pub fn locked(p: &Path) -> bool {
    std::fs::File::open(p).is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Whether a process holds the game in `folder` right now.
fn held(folder: &Path) -> bool {
    let marker = folder.join(PLAYING);
    // A swrc from before RUNNING whose Homeport is gone: on Windows its log is
    // still open to it (on Linux it has the marker's lock: `pass_on`).
    locked(&marker) || locked(&folder.join(RUNNING)) || (marker.exists() && writes_its_log(folder))
}

fn writes_its_log(folder: &Path) -> bool {
    crate::games::log_written(&folder.join("last_run.log"))
}

/// Lets the game about to be started by `cmd` hold the marker's lock along
/// with this process, so it stays held when this one is gone (Linux; for a
/// swrc that doesn't hold RUNNING itself).
#[cfg(unix)]
pub fn pass_on(folder: &Path, cmd: &mut std::process::Command) {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, f)) = held.iter().find(|(g, _)| g == folder) else { return };
    write_marker(folder, f, "own");
    let fd = f.as_raw_fd();
    // In the child alone: every other program this one runs doesn't get it.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
        });
    }
}

/// What an unlocked marker in `folder` says: when it was made (seconds),
/// and whether the game may still run although nothing holds it: a game
/// played by a swrc from before RUNNING whose Homeport is gone, or one
/// started by Homeport 0.4.0 or before. Those count for 12 hours, as they
/// did then.
fn marker(folder: &Path) -> Option<(u64, bool)> {
    let p = folder.join(PLAYING);
    let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?;
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let mut words = text.split_whitespace();
    // On Windows a game started by this version has its log open for as long
    // as it runs (`held` looks), so without that it has ended.
    let what = words.next();
    let holds_its_own = what == Some("own") || (cfg!(windows) && what == Some("game"));
    let fresh = modified.elapsed().map_or(true, |e| e < Duration::from_secs(12 * 3600));
    let at = words.next().and_then(|w| w.parse().ok()).unwrap_or_else(|| modified.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    Some((at, fresh && !holds_its_own))
}

/// Whether the game in `folder` is being played here (or moved).
pub fn playing(folder: &Path) -> bool {
    held(folder) || marker(folder).is_some_and(|(_, may)| may)
}

/// `on`: marks the game as Homeport 0.4.0 did, with nothing held (tests).
/// Off: the game isn't played any more; a marker someone else holds stays.
pub fn set_playing(folder: &Path, on: bool) {
    let f = folder.join(PLAYING);
    if on {
        let _ = std::fs::write(f, b"");
        return;
    }
    let mut all = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let mine = all.iter().position(|(g, _)| g == folder).map(|i| all.remove(i));
    if mine.is_some() || !locked(&f) {
        let _ = std::fs::remove_file(f);
    }
    // (After Switch profile, the game started again holds it.)
    let running = folder.join(RUNNING);
    if running.exists() && !locked(&running) {
        let _ = std::fs::remove_file(running);
    }
}

/// Whether the game in `folder` is being prepared right now, by any
/// Homeport (which holds the marker locked meanwhile: `start` in main.rs).
/// The marker alone may be from one that stopped part way.
pub fn preparing(folder: &Path) -> bool {
    locked(&folder.join(crate::games::PREPARING))
}

/// Err while the game in `folder` runs here (also one started from Steam,
/// or by a Homeport that was closed since): nothing changes its files or
/// its saves under it. Only what is held counts, so a crash blocks nothing.
pub fn not_running(folder: &Path) -> Result<(), String> {
    if held(folder) { Err("This game is being played. Close it first.".into()) } else { Ok(()) }
}

/// `not_running` for the screens, which ask every frame (looked at every
/// second): the game may be one started by a Homeport closed since.
pub fn being_played(folder: &Path) -> bool {
    type Seen = std::collections::HashMap<PathBuf, (Instant, bool)>;
    static SEEN: Mutex<Option<Seen>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_default();
    if let Some((at, on)) = seen.get(folder)
        && at.elapsed() < Duration::from_secs(1)
    {
        return *on;
    }
    let on = held(folder);
    seen.insert(folder.to_path_buf(), (Instant::now(), on));
    on
}

pub const PLAYING_WORDS: &str = "This game is being played already. Close it first.";

/// Marks the game in `folder` as played, unless it is already, or a
/// portable copy of it is being made (Err: the words for the player).
pub fn start_playing(folder: &Path) -> Result<(), String> {
    settle(folder);
    let p = folder.join(PLAYING);
    // A session that hasn't ended, or whose end nobody saw.
    let left = p.exists();
    // `held` holds it for a moment as it looks.
    let mut tries = 0;
    let file = loop {
        let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&p) else { break None };
        match f.try_lock() {
            // Still the file of that name: the one who held it before may
            // have removed it just now.
            Ok(()) if locked(&p) => break Some(f),
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
            // A drive without locks: marked as before there were any.
            Err(std::fs::TryLockError::Error(_)) => break None,
        }
        tries += 1;
        if tries == 20 {
            return Err(PLAYING_WORDS.into());
        }
    };
    // The game itself still runs, though the Homeport that started it is gone.
    if locked(&folder.join(RUNNING)) || (left && writes_its_log(folder)) {
        return Err(PLAYING_WORDS.into());
    }
    match file {
        Some(f) => {
            write_marker(folder, &f, "game");
            HELD.lock().unwrap_or_else(|e| e.into_inner()).push((folder.to_path_buf(), f));
        }
        None => set_playing(folder, true),
    }
    // Marked first, then looked: a copy that starts at this moment does the
    // same (portable::make), so one of the two sees the other.
    not_copying(folder).inspect_err(|_| set_playing(folder, false))
}

/// "<what> <when> <save folder>:<sum> ...": the sums say later whether a session
/// nobody saw end wrote any save (Homeport 0.4.1 reads the first two words).
fn write_marker(folder: &Path, mut f: &std::fs::File, what: &str) {
    use std::io::Seek;
    let prints: String = Slots::fingerprints(folder).iter().map(|(dir, sum)| format!(" {dir}:{sum}")).collect();
    let _ = f.set_len(0);
    let _ = f.rewind();
    let _ = writeln!(f, "{what} {}{prints}", crate::games::now_secs());
}

/// The game started in `folder` holds RUNNING itself: once neither that nor
/// the marker is held, it isn't running, whatever happened to Homeport.
pub fn holds_its_own(folder: &Path) {
    if let Some((_, f)) = HELD.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(g, _)| g == folder) {
        write_marker(folder, f, "own");
    }
}

/// Lets go of the lock on `folder`'s marker, which stays (Windows doesn't
/// rename a folder with a file open in it).
pub fn let_go(folder: &Path) {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, _)| g != folder);
}

/// A session that was never recorded (Homeport or the computer stopped
/// while the game was played): recorded now, before sync could take the
/// save for the one from before it.
pub fn settle(folder: &Path) {
    let Some((at, false)) = marker(folder) else { return };
    if held(folder) {
        return;
    }
    // One at a time.
    let p = folder.join(PLAYING);
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&p) else { return };
    if f.try_lock().is_err() || !locked(&p) {
        return;
    }
    // (Through the file that is locked: Windows lets no other read it.)
    let mut text = String::new();
    let _ = (&f).read_to_string(&mut text);
    let prints: Vec<(String, String)> = text.split_whitespace().skip(2).filter_map(|w| w.rsplit_once(':')).map(|(id, sum)| (id.to_owned(), sum.to_owned())).collect();
    // The list can't be read just now: recorded another time, and until then
    // sync finds no list to decide by either.
    if Slots::load(folder).known().is_err() {
        return;
    }
    crate::games::Slots::interrupted(folder, at, &prints);
    let _ = std::fs::remove_file(&p);
    let _ = std::fs::remove_file(folder.join(RUNNING));
}

/// A portable copy of a game being made: its marker, held locked. The lock
/// goes with the process, so a copy that was cut off blocks nothing.
pub struct Copying(PathBuf, #[allow(dead_code)] std::fs::File);

impl Copying {
    pub fn start(folder: &Path) -> Result<Copying, String> {
        let p = folder.join(COPYING);
        let fail = |e: std::io::Error| format!("could not write in {}: {e}", folder.display());
        let f = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&p).map_err(fail)?;
        // `copying` holds it for a moment as it looks.
        for _ in 0..20 {
            match f.try_lock() {
                Ok(()) => return Ok(Copying(p, f)),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
                Err(std::fs::TryLockError::Error(e)) => return Err(fail(e)),
            }
        }
        Err("A portable copy of this game is being made already.".into())
    }
}

impl Drop for Copying {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Whether a portable copy of the game in `folder` is being made, by any
/// Homeport.
pub fn copying(folder: &Path) -> bool {
    std::fs::File::open(folder.join(COPYING)).is_ok_and(|f| matches!(f.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
}

/// Err while a portable copy of the game is being made: the words for the
/// player.
pub fn not_copying(folder: &Path) -> Result<(), String> {
    if copying(folder) { Err(COPYING_WORDS.into()) } else { Ok(()) }
}

pub const COPYING_WORDS: &str = "A portable copy of this game is being made. Try again when it's done.";

/// Whether save sync leaves the game's saves alone: it's being played,
/// moved or copied.
fn in_use(folder: &Path) -> bool {
    settle(folder);
    playing(folder) || copying(folder)
}

/// A sync lock for this machine (Homeport, its helper and a game launch
/// may all try at once).
struct Lock(PathBuf);

impl Lock {
    /// Still in use (see `stale`).
    fn touch(&self) {
        let _ = std::fs::write(&self.0, b"");
    }
}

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
            // (Or from the future: the clock was put back since.)
            .is_ok_and(|t| t.elapsed().unwrap_or_else(|e| e.duration()) > Duration::from_secs(300));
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

/// The code on screen while waiting to be linked.
struct Shown {
    code: Showing,
    until: Instant,
    /// Answers given: each lets the other side check one guess.
    tries: u32,
    /// Which code this is (the next one shown has another number).
    number: u64,
}

/// Tries at one code, from anyone: then it's withdrawn.
const MAX_TRIES: u32 = 5;
/// Computers a typed code is tried with: each could be a false one with a
/// guess of its own.
const MAX_ASKED: usize = 3;
/// Numbers in a code. (Up to 0.4.3 there were 6, and those versions take no
/// other, so a new code is never typed into one.)
pub const CODE_LEN: usize = 8;

static PAIRING: Mutex<Option<Shown>> = Mutex::new(None);
/// The name of a machine that just linked with this one (Homeport shows it).
pub static LINKED: Mutex<Option<String>> = Mutex::new(None);
/// Why the code on screen won't link, in words for the player.
pub static LINK_TROUBLE: Mutex<Option<String>> = Mutex::new(None);

const TOO_MANY: &str = "Wrong numbers were tried five times, so that code no longer works. Show a new one.";
const OLDER_TRIED: &str = "The other computer has an older Homeport, which links in an older way. Update Homeport on both computers to 0.4.4 or newer, then link them.";

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A random code. (Taking 64 random bits by the remainder favours none by
/// more than one part in a hundred thousand million.)
fn new_code() -> String {
    let n = 10u64.pow(CODE_LEN as u32);
    format!("{:0w$}", u64::from_le_bytes(random::<8>()) % n, w = CODE_LEN)
}

/// The code in two halves, for the screen.
pub fn code_words(code: &str) -> String {
    let (a, b) = code.split_at(code.len() / 2);
    format!("{a} {b}")
}

fn show(code: &str) -> Option<Shown> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    Some(Shown {
        code: Showing::new(code)?,
        until: Instant::now() + Duration::from_secs(300),
        tries: 0,
        number: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    })
}

/// Shows an 8-digit code for 5 minutes; the other machine types it in.
pub fn start_pairing() -> String {
    let code = new_code();
    *guard(&PAIRING) = show(&code);
    *guard(&LINKED) = None;
    *guard(&LINK_TROUBLE) = None;
    serve();
    if !answering()
        && let Some(d) = settings_dir()
    {
        share_code(&d, &code, crate::games::now_secs() + 300);
        *guard(&SHARED) = true;
    }
    code
}

/// Whether the code last shown can still be typed.
pub fn showing_code() -> bool {
    guard(&PAIRING).as_ref().is_some_and(|p| p.until > Instant::now())
}

pub fn stop_pairing() {
    *guard(&PAIRING) = None;
    if std::mem::take(&mut *guard(&SHARED))
        && let Some(d) = settings_dir()
    {
        let _ = std::fs::remove_file(d.join(CODE_FILE));
    }
}

// The sync helper (or another Homeport) usually holds the ports, so it is
// the one the other computer talks to, not the window that shows the code.
// The window then leaves the code in a file for it, and it leaves word of
// what came of it.

const CODE_FILE: &str = "linking.json";
const RESULT_FILE: &str = "linking-result.json";
/// This process left its code in the file.
static SHARED: Mutex<bool> = Mutex::new(false);

fn share_code(dir: &Path, code: &str, until: u64) {
    let _ = std::fs::remove_file(dir.join(RESULT_FILE));
    let number = u64::from_le_bytes(random::<8>()) >> 1;
    let p = dir.join(CODE_FILE);
    let _ = std::fs::write(&p, serde_json::json!({ "code": code, "until": until, "number": number }).to_string());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

fn file_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// The answering side: takes on the code a window left in `dir` (once), or
/// drops it when the window has taken it away. `last`: the number of the
/// one taken on (0: none).
fn adopt_code(dir: &Path, shown: &Mutex<Option<Shown>>, last: &Mutex<u64>, now: u64) {
    let there = file_json(&dir.join(CODE_FILE)).and_then(|v| Some((v.get("code")?.as_str()?.to_owned(), v.get("until")?.as_u64()?, v.get("number")?.as_u64()?)));
    let mut last = guard(last);
    match there {
        Some((code, until, number)) if number != *last && until > now && until <= now + 300 => {
            *last = number;
            *guard(shown) = show(&code).map(|s| Shown { until: Instant::now() + Duration::from_secs(until - now), ..s });
        }
        Some(_) => {}
        // (Only one that came from a file; a window's own stays.)
        None if *last != 0 => {
            *last = 0;
            *guard(shown) = None;
        }
        None => {}
    }
}

/// The answering side leaves word for the window: a new link, or trouble.
fn tell_window(dir: &Path, shown: &Mutex<Option<Shown>>, what: &str, words: &str) {
    if guard(shown).is_none() {
        let _ = std::fs::remove_file(dir.join(CODE_FILE));
    }
    let tmp = dir.join("linking-result.tmp");
    if std::fs::write(&tmp, serde_json::json!({ what: words }).to_string()).is_ok() {
        let _ = std::fs::rename(tmp, dir.join(RESULT_FILE));
    }
}

static ADOPTED: Mutex<u64> = Mutex::new(0);

fn adopt() {
    if let Some(d) = settings_dir() {
        adopt_code(&d, &PAIRING, &ADOPTED, crate::games::now_secs());
    }
}

/// After something happened to the code: said to the window that showed
/// it, if that's another process.
fn tell_if_adopted() {
    let Some(d) = settings_dir().filter(|_| *guard(&ADOPTED) != 0) else { return };
    if let Some(name) = guard(&LINKED).take() {
        tell_window(&d, &PAIRING, "linked", &name);
    } else if let Some(words) = guard(&LINK_TROUBLE).take() {
        tell_window(&d, &PAIRING, "trouble", &words);
    }
}

/// The window that shows a code looks for word of it (every frame: cheap
/// while no code is shown).
pub fn poll_linking() {
    if !*guard(&SHARED) {
        return;
    }
    let Some(d) = settings_dir() else { return };
    let Some(v) = file_json(&d.join(RESULT_FILE)) else { return };
    let _ = std::fs::remove_file(d.join(RESULT_FILE));
    let text = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
    if !d.join(CODE_FILE).exists() {
        *guard(&PAIRING) = None;
        *guard(&SHARED) = false;
    }
    if let Some(name) = text("linked") {
        *guard(&LINKED) = Some(name);
    }
    if let Some(words) = text("trouble") {
        *guard(&LINK_TROUBLE) = Some(words);
    }
}

/// Answers other machines (discovery, linking, syncing) from now on, on
/// background threads. When another Homeport on this machine already
/// answers, that one does (called again, this one takes over when that one
/// is gone).
pub fn serve() {
    let mut up = guard(&ANSWERING);
    let (udp, tcp) = ports();
    if !up.0
        && let Ok(u) = UdpSocket::bind((any_address(), udp))
    {
        up.0 = true;
        std::thread::spawn(move || udp_loop(u));
    }
    if !up.1
        && let Ok(l) = TcpListener::bind((any_address(), tcp))
    {
        up.1 = true;
        std::thread::spawn(move || answer_all(l));
    }
}

/// Which of the two ports (discovery, exchange) this process answers on.
static ANSWERING: Mutex<(bool, bool)> = Mutex::new((false, false));

fn answering() -> bool {
    *guard(&ANSWERING) == (true, true)
}

fn answer_all(l: TcpListener) {
    let door = Door::default();
    for s in l.incoming().flatten() {
        let Some(mut guest) = door.enter(&s) else { continue };
        std::thread::spawn(move || {
            let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
            let _ = handle(s, &mut guest);
        });
    }
}

fn udp_loop(u: UdpSocket) {
    let mut buf = [0u8; 512];
    loop {
        let (n, from) = match u.recv_from(&mut buf) {
            Ok(x) => x,
            // Windows reports here that an earlier answer found nobody (the
            // one who asked had stopped looking): carry on.
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        if &buf[..n.min(9)] != b"HOMEPORT?" {
            continue;
        }
        let (id, name) = me();
        adopt();
        let showing = guard(&PAIRING).as_ref().is_some_and(|p| p.until > Instant::now());
        let reply = here_i_am(&id, &name, showing).to_string();
        let _ = u.send_to(reply.as_bytes(), from);
    }
}

/// The answer to "who's there?". "pairing" is what versions before 0.4.4
/// look at; they link in another way, so it stays false.
fn here_i_am(id: &str, name: &str, showing: bool) -> serde_json::Value {
    let mut v = serde_json::json!({ "homeport": 1, "id": id, "name": name, "pairing": false });
    if showing {
        v["linking"] = LINK.into();
    }
    v
}

fn handle(mut s: TcpStream, guest: &mut Guest) -> std::io::Result<()> {
    let hello = json_raw(&mut s)?;
    match hello.get("kind").and_then(|k| k.as_str()) {
        Some("link") => handle_link(s, &hello),
        // Homeport before 0.4.4: its way of linking isn't answered. (It
        // looks for "error"; what it shows is its own.)
        Some("pair") => {
            if guard(&PAIRING).is_some() {
                *guard(&LINK_TROUBLE) = Some(OLDER_TRIED.into());
                tell_if_adopted();
            }
            send_raw(&mut s, br#"{"error":"update Homeport"}"#)
        }
        Some("sync") => handle_sync(s, &hello, guest),
        Some("compile") => {
            let id = hello.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            let Some(peer) = peers().into_iter().find(|p| p.id == id) else {
                return swrc_recomp::remote::serve(s, None, guest, &|| false);
            };
            let Some(_open) = list_open(&peer, &s) else { return Ok(()) };
            // Asked again for every file: the switch, and the link.
            swrc_recomp::remote::serve(s, Some(&peer.secret), guest, &|| let_compile() && still_linked(&peer))
        }
        _ => Ok(()),
    }
}

/// Linking, on the machine that shows the code.
fn handle_link(s: TcpStream, hello: &serde_json::Value) -> std::io::Result<()> {
    let (my_id, my_name) = me();
    adopt();
    if let Some(p) = answer_link(s, hello, (&my_id, &my_name), &PAIRING)? {
        let name = p.name.clone();
        add_peer(p);
        *guard(&LINKED) = Some(name);
    }
    tell_if_adopted();
    Ok(())
}

/// The first `n` characters of a name (it comes from another machine).
fn short(name: &str, n: usize) -> String {
    name.chars().take(n).collect()
}

/// Answers a "link" hello with the code in `shown`: the new link, if the
/// other side had the same code.
fn answer_link(mut s: TcpStream, hello: &serde_json::Value, me: (&str, &str), shown: &Mutex<Option<Shown>>) -> std::io::Result<Option<Peer>> {
    let text = |k: &str| hello.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let (their_id, their_name) = (text("id"), text("name"));
    let answered = match guard(shown).as_mut() {
        _ if their_id.is_empty() || their_id.len() > 64 => None,
        Some(p) if p.until > Instant::now() && p.tries < MAX_TRIES => {
            let a = p.code.answer(&field(hello, "ke1"), (&their_id, &their_name), me).map(|a| (a, p.number));
            p.tries += a.is_some() as u32;
            a
        }
        _ => None,
    };
    let Some(((waiting, answer), number)) = answered else {
        send_raw(&mut s, br#"{"error":"not linking"}"#)?;
        return Ok(None);
    };
    send_raw(&mut s, serde_json::json!({ "id": me.0, "name": me.1, "ke2": hex(&answer) }).to_string().as_bytes())?;
    // Nothing comes (the other side saw it was the wrong code) or it's
    // wrong: that try is gone.
    let secret = json_raw(&mut s).ok().and_then(|last| waiting.finish(&field(&last, "ke3")));
    let taken = {
        let mut p = guard(shown);
        let current = p.as_ref().is_some_and(|p| p.number == number && p.until > Instant::now());
        // One link for one code; none left for more wrong ones.
        let out = p.as_ref().is_some_and(|p| p.tries >= MAX_TRIES);
        if current && (secret.is_some() || out) {
            *p = None;
            if secret.is_none() {
                *guard(&LINK_TROUBLE) = Some(TOO_MANY.into());
            }
        }
        current
    };
    let Some(secret) = secret else { return Ok(None) };
    if !taken {
        // Cancelled, or used by another one, in the meantime.
        send_raw(&mut s, br#"{"error":"not linking"}"#)?;
        return Ok(None);
    }
    send_raw(&mut s, br#"{"ok":true}"#)?;
    let addr = s.peer_addr().map(|a| a.ip().to_canonical().to_string()).unwrap_or_default();
    Ok(Some(Peer::new(their_id, short(&their_name, 60), secret, addr)))
}

/// Linking, on the machine where `code` is typed.
fn ask_link(mut s: TcpStream, code: &str, me: (&str, &str)) -> Result<Peer, NoLink> {
    let gone = |_| NoLink::Gone;
    let (typing, hello) = Typing::new(code).ok_or(NoLink::Gone)?;
    send_raw(&mut s, serde_json::json!({ "kind": "link", "id": me.0, "name": me.1, "ke1": hex(&hello) }).to_string().as_bytes()).map_err(gone)?;
    let r = json_raw(&mut s).map_err(gone)?;
    if r.get("error").is_some() {
        return Err(NoLink::Withdrawn);
    }
    let text = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let (their_id, their_name) = (text("id"), text("name"));
    if their_id.is_empty() || their_id.len() > 64 {
        return Err(NoLink::Gone);
    }
    let (last, secret) = typing.finish(&field(&r, "ke2"), me, (&their_id, &their_name)).ok_or(NoLink::WrongCode)?;
    send_raw(&mut s, serde_json::json!({ "ke3": hex(&last) }).to_string().as_bytes()).map_err(gone)?;
    let done = json_raw(&mut s).map_err(gone)?;
    if done.get("ok").is_none() {
        return Err(NoLink::Withdrawn);
    }
    let addr = s.peer_addr().map(|a| a.ip().to_canonical().to_string()).unwrap_or_default();
    Ok(Peer::new(their_id, short(&their_name, 60), secret, addr))
}

/// Why a typed code didn't link.
#[derive(Debug, PartialEq, Clone, Copy)]
enum NoLink {
    WrongCode,
    /// The code there ran out, was cancelled or was tried too often.
    Withdrawn,
    /// No sensible answer.
    Gone,
}

/// In place of the last bytes of a nonce when the old, unencrypted way is
/// used by a Homeport that can encrypt. Both sides prove they saw each
/// other's nonces, so if something on the way cut out the offer to encrypt,
/// this gives it away (TLS 1.3 does the same).
const CAN_SEAL: &[u8; 8] = b"can seal";

/// The other side's Homeport is too old for where it is.
const TOO_OLD: &str = "that Homeport is too old";

fn old_way_nonce() -> [u8; 32] {
    let mut n = random::<32>();
    n[24..].copy_from_slice(CAN_SEAL);
    n
}

/// An address inside a home (or this machine). 0.2.0's readable messages
/// go no further.
fn at_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.is_private() || a.is_link_local() || a.is_loopback(),
        IpAddr::V6(a) => a.is_loopback() || a.is_unique_local() || a.is_unicast_link_local(),
    }
}

/// A hash of everything said while opening an encrypted connection.
fn talk(asker: &str, answerer: &str, parts: [&[u8]; 4]) -> Vec<u8> {
    let mut h = Sha256::new();
    for p in [asker.as_bytes(), answerer.as_bytes()].into_iter().chain(parts) {
        h.update((p.len() as u32).to_le_bytes());
        h.update(p);
    }
    h.finalize().to_vec()
}

fn field(v: &serde_json::Value, k: &str) -> Vec<u8> {
    v.get(k).and_then(|v| v.as_str()).and_then(unhex).unwrap_or_default()
}

/// The answering half of the sync handshake: both sides prove they have the
/// link's secret. None: the other side didn't.
fn answer_handshake(mut s: TcpStream, hello: &serde_json::Value, my_id: &str, peer: &Peer) -> std::io::Result<Option<Conn>> {
    let their_key = field(hello, "key");
    if their_key.is_empty() {
        // Homeport 0.2.0.
        if !at_home(s.peer_addr()?.ip()) {
            send_raw(&mut s, br#"{"error":"update Homeport"}"#)?;
            return Ok(None);
        }
        let nonce = old_way_nonce();
        send_raw(&mut s, serde_json::json!({ "nonce": hex(&nonce) }).to_string().as_bytes())?;
        let answer = json_raw(&mut s)?;
        let (theirs, proof) = (field(&answer, "nonce"), field(&answer, "proof"));
        if theirs.len() != 32 || !same(&proof, &hmac(&peer.secret, &[b"sync-a", &nonce, &theirs])) || theirs.ends_with(CAN_SEAL) {
            return Ok(None);
        }
        send_raw(&mut s, hex(&hmac(&peer.secret, &[b"sync-b", &theirs, &nonce])).as_bytes())?;
        return Ok(Some(Conn::checked(s, hmac(&peer.secret, &[b"key", &nonce, &theirs]))));
    }
    let (offer, nonce) = (Offer::new(), random::<32>());
    send_raw(&mut s, serde_json::json!({ "nonce": hex(&nonce), "key": hex(&offer.public) }).to_string().as_bytes())?;
    let answer = json_raw(&mut s)?;
    let about = talk(&peer.id, my_id, [&their_key, &offer.public, &nonce, &field(&answer, "nonce")]);
    if !same(&field(&answer, "proof"), &hmac(&peer.secret, &[b"sync2-a", &about])) {
        return Ok(None);
    }
    send_raw(&mut s, hex(&hmac(&peer.secret, &[b"sync2-b", &about])).as_bytes())?;
    let g = offer.channel(&their_key, &peer.secret, &about, false)?;
    Ok(Some(Conn { s, guard: Guard::Sealed(Box::new(g)) }))
}

/// The asking half.
fn ask_handshake(mut s: TcpStream, my_id: &str, peer: &Peer) -> std::io::Result<Conn> {
    let offer = Offer::new();
    let no = |e: &str| Err(std::io::Error::other(e.to_owned()));
    send_raw(&mut s, serde_json::json!({ "kind": "sync", "id": my_id, "key": hex(&offer.public) }).to_string().as_bytes())?;
    let r = json_raw(&mut s)?;
    let (nonce, their_key) = (field(&r, "nonce"), field(&r, "key"));
    if nonce.len() != 32 {
        return no("not linked there");
    }
    if their_key.is_empty() {
        // Homeport 0.2.0.
        if !at_home(s.peer_addr()?.ip()) {
            return no(TOO_OLD);
        }
        let mine = old_way_nonce();
        let proof = hmac(&peer.secret, &[b"sync-a", &nonce, &mine]);
        send_raw(&mut s, serde_json::json!({ "nonce": hex(&mine), "proof": hex(&proof) }).to_string().as_bytes())?;
        let back = recv_raw(&mut s, MAX_HELLO)?;
        if !same(&back, hex(&hmac(&peer.secret, &[b"sync-b", &mine, &nonce])).as_bytes()) || nonce.ends_with(CAN_SEAL) {
            return no("the other side isn't who it says");
        }
        return Ok(Conn::checked(s, hmac(&peer.secret, &[b"key", &nonce, &mine])));
    }
    let mine = random::<32>();
    let about = talk(my_id, &peer.id, [&offer.public, &their_key, &nonce, &mine]);
    send_raw(
        &mut s,
        serde_json::json!({ "nonce": hex(&mine), "proof": hex(&hmac(&peer.secret, &[b"sync2-a", &about])) }).to_string().as_bytes(),
    )?;
    let back = recv_raw(&mut s, MAX_HELLO)?;
    if !same(&back, hex(&hmac(&peer.secret, &[b"sync2-b", &about])).as_bytes()) {
        return no("the other side isn't who it says");
    }
    let g = offer.channel(&their_key, &peer.secret, &about, true)?;
    Ok(Conn { s, guard: Guard::Sealed(Box::new(g)) })
}

/// This machine's address on a VPN such as Tailscale, if it's on one: the
/// address packets to 100.100.100.100 (Tailscale's own) would leave from,
/// when that is in the VPN's range. Nothing is sent.
pub fn vpn_ip() -> Option<Ipv4Addr> {
    let from = |to: (Ipv4Addr, u16)| {
        let u = UdpSocket::bind((any_address(), 0)).ok()?;
        u.connect(to).ok()?;
        match u.local_addr().ok()?.ip() {
            IpAddr::V4(a) => Some(a),
            _ => None,
        }
    };
    let a = from((Ipv4Addr::new(100, 100, 100, 100), 9))?;
    let o = a.octets();
    // Not when it's simply the way out (some providers use that range too).
    (o[0] == 100 && o[1] & 0xC0 == 64 && from((Ipv4Addr::new(192, 0, 2, 123), 9)) != Some(a)).then_some(a)
}

/// What this machine tells a linked one about where else it can be found.
fn my_places() -> Vec<String> {
    vpn_ip().map(|a| a.to_string()).into_iter().collect()
}

/// Keeps what the other one said about itself.
fn note_places(id: &str, v: &serde_json::Value) {
    let usable = |a: &String| a.parse::<IpAddr>().is_ok_and(|a| !a.is_loopback() && !a.is_unspecified());
    let told: Vec<String> = strings(v.get("places")).into_iter().filter(usable).take(4).collect();
    if !told.is_empty() && peers().iter().any(|p| p.id == id && p.told != told) {
        update_peer(id, |p| p.told = told);
    }
}

/// The answer to a linked machine's `list` of one game (`game`: its folder
/// here, if this machine has it): its saves, or why not. Names it sends
/// along (0.4.20 on) are taken first.
fn list_reply(game: Option<&Path>, req: &serde_json::Value) -> serde_json::Value {
    let Some(g) = game else { return serde_json::json!({ "missing": true }) };
    if in_use(g) {
        return serde_json::json!({ "busy": true });
    }
    take_names(g, req.get("names"));
    let all = Slots::load(g);
    if all.known().is_err() {
        return serde_json::json!({ "busy": true });
    }
    let saves: Vec<serde_json::Value> = all.slots.iter().filter(|s| g.join(&s.dir).is_dir()).map(|s| Remote::of(s).to_json()).collect();
    serde_json::json!({ "saves": saves, "removed": all.removed })
}

/// Answers a linked machine's list/get/put.
fn handle_sync(mut s: TcpStream, hello: &serde_json::Value, guest: &mut Guest) -> std::io::Result<()> {
    let their_id = hello.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let Some(peer) = peers().into_iter().find(|p| p.id == their_id) else {
        return send_raw(&mut s, br#"{"error":"not linked"}"#);
    };
    let Some(mut c) = answer_handshake(s, hello, &me().0, &peer)? else { return Ok(()) };
    guest.proved();
    let Some(_open) = list_open(&peer, &c.s) else { return Ok(()) };
    let addr = c.s.peer_addr().map(|a| a.ip().to_canonical().to_string()).unwrap_or_default();
    let mut noted = false;
    let games = local_games();
    loop {
        let Ok(req) = c.recv_json() else { return Ok(()) };
        if !still_linked(&peer) {
            return Ok(());
        }
        if !noted {
            noted = true;
            update_peer(&their_id, |p| {
                p.addr = addr.clone();
                p.last_sync = crate::games::now_secs();
            });
        }
        let tid = req.get("tid").and_then(|v| v.as_str()).unwrap_or_default();
        let game = games.iter().find(|(t, _)| t == tid).map(|(_, g)| g.clone());
        match req.get("op").and_then(|v| v.as_str()) {
            Some("list") => c.send_json(list_reply(game.as_deref(), &req))?,
            Some("get") => {
                let uid = req.get("uid").and_then(|v| v.as_str()).unwrap_or_default();
                let slot = game
                    .as_ref()
                    // Started since `list`: a save may be half written.
                    .filter(|g| !in_use(g))
                    .and_then(|g| Slots::load(g).slots.into_iter().find(|s| s.uid == uid).map(|s| (g.clone(), s)));
                match slot {
                    Some((g, s)) => {
                        c.send_json(serde_json::json!({ "ok": Remote::of(&s).to_json() }))?;
                        send_files(&mut c, &g.join(&s.dir), &crate::games::thumb_path(&g, &s.id), &|| as_it_was(&g, &s))?;
                    }
                    None => c.send_json(serde_json::json!({ "missing": true }))?,
                }
            }
            // Profiles: theirs merged into ours, and ours (merged) back.
            Some("profiles") => {
                let theirs = swrc_profiles::from_list(req.get("profiles").unwrap_or(&serde_json::Value::Null));
                c.send_json(serde_json::json!({ "profiles": merge_profiles(&theirs) }))?;
            }
            // Where else each of the two can be found.
            Some("places") => {
                note_places(&their_id, &req);
                let mut reply = serde_json::json!({ "places": my_places() });
                // One player on both: online servers know them by a secret
                // both have (from 0.4.4; never sent readable).
                if c.sealed() {
                    crate::online::player_from_link(req.get("player"));
                    reply["player"] = crate::online::player_for_link();
                }
                c.send_json(reply)?;
            }
            // The other side went through every game: whether all matches.
            Some("done") => {
                note_have(&games, req.get("have"));
                if req.get("all").and_then(|v| v.as_bool()) == Some(true) {
                    set_in_step(&their_id);
                }
                c.send_json(serde_json::json!({ "ok": true }))?;
            }
            // From older versions: removals no longer travel.
            Some("forget") => c.send_json(serde_json::json!({ "ok": true }))?,
            Some("put") => {
                let rec = req.get("save").and_then(Remote::from_json);
                let tmp = std::env::temp_dir().join(format!("homeport_in_{}", crate::games::new_uid()));
                let thumb = recv_files(&mut c, &tmp).inspect_err(|_| drop(std::fs::remove_dir_all(&tmp)))?;
                let mut note = None;
                // Whether it's in now (or was removed here, which stands).
                let mut taken = false;
                // Played is checked again once the lock is had: the game may
                // have started during the wait (or the download).
                if let (Some(g), Some(r)) = (&game, rec)
                    && !in_use(g)
                    && let Some(_lock) = lock_for(Duration::from_secs(20))
                    && !in_use(g)
                    // (Unlinked while it came: not taken in.)
                    && still_linked(&peer)
                {
                    let png = tmp.with_extension("png");
                    if let Some(t) = &thumb {
                        let _ = std::fs::write(&png, t);
                    }
                    let _saves = crate::games::lock_saves(g);
                    let mut slots = Slots::load(g);
                    note = bring_in(g, &mut slots, &r, &tmp, &png);
                    taken = slots.removed.contains(&r.uid) || slots.slots.iter().any(|s| s.uid == r.uid && matches!(fate(s, &r), Fate::Same | Fate::Ours));
                    slots.store(g);
                    let _ = std::fs::remove_file(&png);
                }
                let _ = std::fs::remove_dir_all(&tmp);
                if let Some(n) = &note {
                    INCOMING.lock().unwrap().push(n.clone());
                }
                c.send_json(serde_json::json!({ "ok": true, "taken": taken }))?;
            }
            _ => return Ok(()),
        }
    }
}

/// What other machines changed here since Homeport last looked.
pub static INCOMING: Mutex<Vec<String>> = Mutex::new(Vec::new());

// --- Client ------------------------------------------------------------------------------

/// A Homeport answering on this network.
#[derive(Clone, Debug, PartialEq)]
struct Found {
    id: String,
    name: String,
    ip: IpAddr,
    /// It shows a code: the way of linking it knows (1: before 0.4.4).
    linking: Option<u64>,
}

impl Found {
    fn read(v: &serde_json::Value, ip: IpAddr) -> Option<Found> {
        v.get("homeport")?;
        let text = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_owned();
        let old = v.get("pairing").and_then(|p| p.as_bool()).unwrap_or(false).then_some(1);
        Some(Found { id: text("id"), name: short(&text("name"), 60), ip, linking: v.get("linking").and_then(|x| x.as_u64()).or(old) })
    }
}

/// Homeports answering on this network within `wait`.
fn discover(wait: Duration) -> Vec<Found> {
    let Ok(u) = UdpSocket::bind((any_address(), 0)) else { return Vec::new() };
    let _ = u.set_broadcast(true);
    let _ = u.set_read_timeout(Some(crate::ready::FALLBACK));
    let (my_id, _) = me();
    let mut found: Vec<Found> = Vec::new();
    let until = Instant::now() + wait;
    let mut next_ask = Instant::now();
    let mut buf = [0u8; 1024];
    // Answers come back to this one socket whichever network they're on.
    let targets = broadcast_targets();
    while Instant::now() < until {
        if Instant::now() >= next_ask {
            for t in &targets {
                let _ = u.send_to(b"HOMEPORT?", (*t, ports().0));
            }
            next_ask = Instant::now() + Duration::from_millis(700);
        }
        if let Some((n, from)) = crate::ready::receive(&u, &mut buf, Duration::from_millis(200))
            && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n])
            && let Some(f) = Found::read(&v, from.ip())
            && f.id != my_id
            && !found.iter().any(|d| d.id == f.id)
        {
            found.push(f);
        }
    }
    found
}

fn connect(to: SocketAddr) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&to, Duration::from_secs(3))?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    Ok(s)
}

/// "1.2.3.4", "name" or either with ":port".
fn look_up(place: &str) -> Vec<SocketAddr> {
    let port = ports().1;
    if let Ok(ip) = place.parse::<IpAddr>() {
        return vec![SocketAddr::new(ip, port)];
    }
    let found = if place.contains(':') { place.to_socket_addrs() } else { (place, port).to_socket_addrs() };
    found.map(|l| l.take(4).collect()).unwrap_or_default()
}

/// Tries every place at once; the first one that works wins. Err: whether
/// an answer came from a Homeport too old for its place.
fn first_of<T: Send + 'static>(places: Vec<String>, go: impl Fn(SocketAddr) -> std::io::Result<T> + Send + Sync + 'static) -> Result<(SocketAddr, T), bool> {
    let go = std::sync::Arc::new(go);
    let (tx, rx) = std::sync::mpsc::channel();
    for p in places {
        let (go, tx) = (go.clone(), tx.clone());
        std::thread::spawn(move || {
            for at in look_up(&p) {
                let r = go(at);
                let ok = r.is_ok();
                if tx.send(r.map(|t| (at, t))).is_err() || ok {
                    return;
                }
            }
        });
    }
    drop(tx);
    let until = Instant::now() + Duration::from_secs(8);
    let mut old = false;
    while let Ok(r) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        match r {
            Ok(x) => return Ok(x),
            Err(e) => old |= e.to_string() == TOO_OLD,
        }
    }
    Err(old)
}

/// The environment for `swrc build` to compile on `peer` (a linked PC):
/// where it is, this machine's id and the link's secret
/// (swrc_recomp::remote). None when it isn't on the network now.
pub fn compile_helper_env(peer_id: &str) -> Result<Vec<(String, String)>, String> {
    let peer = peers().into_iter().find(|p| p.id == peer_id).ok_or("That PC isn't linked any more.")?;
    let ip = first_of(peer.places(), connect)
        .ok()
        .map(|(at, _)| at.ip())
        .or_else(|| discover(Duration::from_secs(2)).into_iter().find(|d| d.id == peer.id).map(|d| d.ip))
        .ok_or_else(|| {
            format!(
                "{} isn't answering: start Homeport on it (or its save sync helper), on the same network (or VPN).",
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
        // Looked at before and after every file: unlinked here meanwhile,
        // the PC gets no more code and nothing from it is used.
        ("SWRC_HELPER_LINKS".into(), settings_dir().ok_or("No settings folder.")?.join("peers.json").to_string_lossy().into_owned()),
    ])
}

/// The numbers typed, if they can be a code.
fn typed_code(text: &str) -> Result<String, String> {
    let code: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    match code.len() {
        CODE_LEN => Ok(code),
        6 => Err("The code has 8 numbers. If the other computer shows 6, its Homeport is older: update Homeport on both computers to 0.4.4 or newer, then show a new code.".into()),
        _ => Err("The code has 8 numbers.".into()),
    }
}

/// Who to try a typed code with. Err: nobody, in words for the player.
fn who_shows(found: &[Found]) -> Result<Vec<IpAddr>, String> {
    let mut ips: Vec<IpAddr> = Vec::new();
    for f in found.iter().filter(|f| f.linking.is_some_and(|l| l >= LINK)) {
        if !ips.contains(&f.ip) {
            ips.push(f.ip);
        }
    }
    ips.truncate(MAX_ASKED);
    if !ips.is_empty() {
        return Ok(ips);
    }
    if let Some(old) = found.iter().find(|f| f.linking.is_some()) {
        let name = if old.name.is_empty() { "The other computer" } else { &old.name };
        return Err(format!(
            "{name} has an older Homeport, which links in an older way. Update Homeport on both computers to 0.4.4 or newer, then show a new code."
        ));
    }
    let mut no_one = String::from("No other computer is showing a code right now. On the other computer, click \"Show a code\" first, and make sure both are on the same Wi-Fi and have Homeport 0.4.4 or newer.");
    if cfg!(windows) {
        no_one.push_str(" If both are on the same Wi-Fi, set this PC's network to Private in Windows, turn off any VPN, and try again.");
    }
    Err(no_one)
}

/// Links with the machine showing `code`. Returns its name.
pub fn pair_with_code(code: &str) -> Result<String, String> {
    let code = typed_code(code)?;
    serve();
    let (my_id, my_name) = me();
    let mut why = NoLink::Gone;
    for ip in who_shows(&discover(Duration::from_secs(3)))? {
        let Ok(s) = connect(SocketAddr::new(ip, ports().1)) else { continue };
        match ask_link(s, &code, (&my_id, &my_name)) {
            Ok(p) => {
                let name = p.name.clone();
                add_peer(p);
                return Ok(name);
            }
            Err(NoLink::Gone) => {}
            Err(e) => why = e,
        }
    }
    Err(match why {
        NoLink::WrongCode => "That code didn't match. Check the numbers on the other computer and try again.",
        NoLink::Withdrawn => "That code no longer works. Show a new one on the other computer.",
        NoLink::Gone => "The other computer stopped answering. Try again, with a new code if it no longer shows one.",
    }
    .into())
}

/// Opens a connection to a linked machine at `to`, trying for `wait`.
fn open_sync(my_id: &str, peer: &Peer, to: SocketAddr, wait: Duration) -> std::io::Result<Conn> {
    let s = TcpStream::connect_timeout(&to, wait)?;
    // Another machine may be at an old address, and say nothing.
    s.set_read_timeout(Some(Duration::from_secs(6)))?;
    let c = ask_handshake(s, my_id, peer)?;
    c.s.set_read_timeout(Some(Duration::from_secs(60)))?;
    Ok(c)
}

/// What a sync did: changes, and which linked machines answered.
#[derive(Default, Debug)]
pub struct Outcome {
    pub notes: Vec<String>,
    pub reached: Vec<String>,
    pub missed: Vec<String>,
    /// Answered from outside the home network, but too old to encrypt.
    pub old: Vec<String>,
    /// Answered, but some saves have to wait (a game is being played).
    pub waiting: Vec<String>,
}

/// Syncs every game with every linked machine reachable now: each save
/// goes whichever way is newer. Quick and quiet when nothing is linked.
pub fn sync_now() -> Outcome {
    sync_with(None)
}

/// Before a game starts from Steam (`swrc-gui --launch`): only that game's
/// saves, and a short wait for a linked machine that isn't there. Syncing
/// every game, with 3 s to connect and 1.5 s to look on the network, kept a
/// Steam Deck away from its PC about 5 s before the game window opened.
/// The other games sync after the game, as before.
pub fn sync_before_play(folder: &Path) -> Outcome {
    sync_with(Some(folder))
}

/// How long to try a linked machine's address: briefer before a game.
fn connect_wait(only: Option<&Path>) -> Duration {
    if only.is_some() { Duration::from_millis(1500) } else { Duration::from_secs(3) }
}

/// Whether game folders `a` and `b` are the same folder.
fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || std::fs::canonicalize(a).ok().is_some_and(|x| std::fs::canonicalize(b).ok().is_some_and(|y| x == y))
}

fn sync_with(only: Option<&Path>) -> Outcome {
    static BUSY: Mutex<()> = Mutex::new(());
    let mut out = Outcome::default();
    let links = peers();
    if links.is_empty() {
        return out;
    }
    let Ok(_one) = BUSY.try_lock() else { return out };
    let Some(lock) = lock_for(Duration::from_secs(5)) else { return out };
    serve();
    let mut seen: Option<Vec<Found>> = None;
    let my_id = me().0;
    for peer in links {
        // Where it was last or may be, else ask the network.
        let (id, p) = (my_id.clone(), peer.clone());
        let wait = connect_wait(only);
        let mut conn = first_of(peer.places(), move |at| open_sync(&id, &p, at, wait));
        if conn.is_err() {
            let look = if only.is_some() { Duration::from_millis(500) } else { Duration::from_millis(1500) };
            let found = seen.get_or_insert_with(|| discover(look));
            if let Some(d) = found.iter().find(|d| d.id == peer.id) {
                let at = SocketAddr::new(d.ip, ports().1);
                if let Ok(c) = open_sync(&my_id, &peer, at, wait) {
                    conn = Ok((at, c));
                }
            }
        }
        let (at, mut c) = match conn {
            Ok(c) => c,
            Err(old) => {
                if old { &mut out.old } else { &mut out.missed }.push(peer.name.clone());
                continue;
            }
        };
        // Unlinked here while it goes on: closed at once.
        let Some(_open) = list_open(&peer, &c.s) else { continue };
        let ip = at.ip().to_canonical().to_string();
        if at.port() == ports().1 && ip != peer.addr {
            update_peer(&peer.id, |p| p.addr = ip);
        }
        let mut ok = true;
        // Every save here and there matches at the end.
        let mut all = true;
        if c.sealed() {
            ok = c
                .send_json(serde_json::json!({ "op": "places", "places": my_places(), "player": crate::online::player_for_link() }))
                .and_then(|_| c.recv_json())
                .inspect(|r| {
                    note_places(&peer.id, r);
                    crate::online::player_from_link(r.get("player"));
                })
                .is_ok();
        }
        for (tid, game) in local_games() {
            if !ok {
                break;
            }
            // Only the game about to start: the others aren't all matched.
            if only.is_some_and(|f| !same_folder(f, &game)) {
                all = false;
                continue;
            }
            if in_use(&game) {
                all = false;
                continue;
            }
            match sync_game(&mut c, &tid, &game, &peer.name) {
                Ok((n, whole)) => {
                    out.notes.extend(n);
                    all &= whole;
                }
                Err(_) => ok = false,
            }
            // Still at it (a slow connection): not a lock left behind.
            lock.touch();
        }
        // Profiles last: a Homeport from before profiles ends the
        // connection at an op it doesn't know.
        if ok {
            if c.sealed() {
                ok = c.send_json(serde_json::json!({ "op": "done", "all": all, "have": have(only) })).and_then(|_| c.recv_json()).is_ok();
            }
            if ok && let Ok(n) = sync_profiles(&mut c, &peer.name) {
                out.notes.extend(n);
            }
        }
        if ok {
            update_peer(&peer.id, |p| p.last_sync = crate::games::now_secs());
            if all {
                set_in_step(&peer.id);
            } else {
                out.waiting.push(peer.name.clone());
            }
            out.reached.push(peer.name.clone());
        } else {
            out.missed.push(peer.name.clone());
        }
    }
    out
}

/// The saves here that match the other computers': [game, save, last played].
fn have(only: Option<&Path>) -> Vec<serde_json::Value> {
    let games = local_games().into_iter().filter(|(_, g)| only.is_none_or(|f| same_folder(f, g)));
    let saves = games.flat_map(|(tid, g)| Slots::load(&g).slots.into_iter().map(move |s| (tid.clone(), s)));
    saves.filter(|(_, s)| s.synced > 0 && s.synced == s.last_played).map(|(tid, s)| serde_json::json!([tid, s.uid, s.last_played])).collect()
}

/// The other computer has fetched these: ours of the same time match them.
/// (Not knowing, a session here after it looked like one made apart.)
fn note_have(games: &[(String, PathBuf)], have: Option<&serde_json::Value>) {
    for h in have.and_then(|h| h.as_array()).into_iter().flatten() {
        let word = |i: usize| h.get(i).and_then(|v| v.as_str()).unwrap_or_default();
        let last = h.get(2).and_then(|v| v.as_u64()).unwrap_or(0);
        for (_, g) in games.iter().filter(|(t, _)| t == word(0)) {
            if Slots::load(g).slots.iter().any(|s| s.uid == word(1) && s.last_played == last && s.synced != last) {
                crate::sync::mark_synced(g, word(1), last);
            }
        }
    }
}

/// What the saves here are now: which, and when each was last played.
fn stamp() -> String {
    let mut all: Vec<String> = Vec::new();
    for (tid, g) in local_games() {
        all.extend(Slots::load(&g).slots.iter().filter(|s| g.join(&s.dir).is_dir()).map(|s| format!("{tid} {} {}", s.uid, s.last_played)));
    }
    all.sort();
    hex(&Sha256::digest(all.join("\n"))[..8])
}

fn set_in_step(id: &str) {
    let now = stamp();
    update_peer(id, |p| (p.in_step, p.stamp) = (crate::games::now_secs(), now));
}

/// Whether the saves here are in step with the linked machines, in a few
/// words, and whether all is well. None: nothing is linked.
pub fn in_step() -> Option<(String, bool)> {
    // Screens ask every frame.
    type Words = Option<(String, bool)>;
    static LAST: Mutex<Option<(Instant, Words)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, words)) = &*last
        && at.elapsed() < Duration::from_secs(2)
    {
        return words.clone();
    }
    let links = peers();
    let words = (!links.is_empty()).then(|| step_words(&links, &stamp(), crate::games::now_secs()));
    *last = Some((Instant::now(), words.clone()));
    words
}

/// The helper syncs every two minutes: past this, the other one isn't
/// there, and may have been played since.
const FRESH_SECS: u64 = 600;

fn step_words(links: &[Peer], stamp: &str, now: u64) -> (String, bool) {
    let mut bad: Vec<(&str, String)> = Vec::new();
    for p in links {
        let ago = now.saturating_sub(p.in_step);
        let why = if p.in_step == 0 {
            "Not synced yet".to_owned()
        } else if p.stamp != stamp {
            "Not synced since you last played".to_owned()
        } else if ago > FRESH_SECS {
            match ago {
                0..3600 => format!("Not synced for {} minutes", ago / 60),
                3600..7200 => "Not synced for an hour".to_owned(),
                7200..86_400 => format!("Not synced for {} hours", ago / 3600),
                86_400..172_800 => "Not synced since yesterday".to_owned(),
                _ => format!("Not synced for {} days", ago / 86_400),
            }
        } else {
            continue;
        };
        bad.push((&p.name, why));
    }
    match (bad.as_slice(), links.len()) {
        ([], 1) => ("Saves are up to date on both".to_owned(), true),
        ([], n) => (format!("Saves are up to date on all {}", n + 1), true),
        ([(_, why)], 1) => (why.clone(), false),
        ([(name, why), ..], _) => (format!("{name}: {}{}", why[..1].to_lowercase(), &why[1..]), false),
    }
}

/// The records of the saves here renamed by hand, sent along with `list`
/// (Homeport 0.4.19 and before pass over it): the names go there even when
/// no files do.
fn names_of(game: &Path) -> Vec<serde_json::Value> {
    Slots::load(game).slots.iter().filter(|s| s.renamed > 0).map(|s| Remote::of(s).to_json()).collect()
}

/// Takes the names in `names` (save records) that were changed there after
/// here (sync::take_name). Says what changed.
fn take_names(game: &Path, names: Option<&serde_json::Value>) -> Vec<String> {
    let theirs: Vec<Remote> = names.and_then(|v| v.as_array()).into_iter().flatten().filter_map(Remote::from_json).collect();
    if theirs.is_empty() {
        return Vec::new();
    }
    let _saves = crate::games::lock_saves(game);
    let mut slots = Slots::load(game);
    if slots.known().is_err() {
        return Vec::new();
    }
    let (mut notes, mut changed) = (Vec::new(), false);
    for t in &theirs {
        if let Some(i) = slots.slots.iter().position(|s| s.uid == t.uid) {
            let was = slots.slots[i].name.clone();
            if crate::sync::take_name(&mut slots, i, t) {
                changed = true;
                if slots.slots[i].name != was {
                    notes.push(format!("\"{was}\" is now called \"{}\" (renamed on another computer).", slots.slots[i].name));
                }
            }
        }
    }
    if changed {
        slots.store(game);
    }
    notes
}

/// One game, both ways: what changed, and whether all of it matches now.
fn sync_game(c: &mut Conn, tid: &str, game: &Path, peer_name: &str) -> std::io::Result<(Vec<String>, bool)> {
    c.send_json(serde_json::json!({ "op": "list", "tid": tid, "names": names_of(game) }))?;
    let r = c.recv_json()?;
    let Some(theirs) = r.get("saves").and_then(|s| s.as_array()) else {
        // Not there, or being played there.
        return Ok((Vec::new(), r.get("missing").is_some()));
    };
    let mut whole = true;
    // Removed there: it stays removed there, so it isn't sent again.
    let gone = strings(r.get("removed"));
    let theirs: Vec<Remote> = theirs.iter().filter_map(Remote::from_json).collect();
    let mut notes = Vec::new();
    // A save removed here stays removed here; the other computer keeps its
    // copy (removing never deletes anything on another computer).
    let mine = Slots::load(game);
    if mine.known().is_err() {
        return Ok((Vec::new(), false));
    }
    let theirs: Vec<Remote> = theirs.into_iter().filter(|t| !mine.removed.contains(&t.uid)).collect();
    // Renamed there later than here: the name comes, files or not.
    notes.extend(take_names(game, r.get("saves")));
    // Theirs that are newer (or new here): fetch.
    for t in &theirs {
        let saves = crate::games::lock_saves(game);
        let mut here = Slots::load(game);
        if let Some(s) = here.slots.iter_mut().find(|s| s.uid == t.uid && !crate::sync::fetch(s, t)) {
            let players = swrc_profiles::union_players(&s.players, &t.players);
            if (fate(s, t) == Fate::Same && s.synced != t.last_played) || players != s.players {
                if fate(s, t) == Fate::Same {
                    s.synced = t.last_played;
                }
                s.players = players;
                here.store(game);
            }
            continue;
        }
        drop(saves);
        c.send_json(serde_json::json!({ "op": "get", "tid": tid, "uid": t.uid }))?;
        let head = c.recv_json()?;
        let Some(rec) = head.get("ok").and_then(Remote::from_json) else {
            whole = false;
            continue;
        };
        let tmp = std::env::temp_dir().join(format!("homeport_in_{}", crate::games::new_uid()));
        let thumb = recv_files(c, &tmp).inspect_err(|_| drop(std::fs::remove_dir_all(&tmp)))?;
        // The game may have started here while its save came: it waits.
        if in_use(game) {
            let _ = std::fs::remove_dir_all(&tmp);
            whole = false;
            continue;
        }
        let png = tmp.with_extension("png");
        if let Some(b) = &thumb {
            let _ = std::fs::write(&png, b);
        }
        let _saves = crate::games::lock_saves(game);
        let mut slots = Slots::load(game);
        notes.extend(bring_in(game, &mut slots, &rec, &tmp, &png));
        whole &= slots.slots.iter().any(|s| s.uid == rec.uid && matches!(fate(s, &rec), Fate::Same | Fate::Ours));
        slots.store(game);
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&png);
    }
    // Ours that are newer (or new there): send.
    for s in Slots::load(game).slots {
        let here = game.join(&s.dir);
        if !here.is_dir() || s.last_played == 0 || gone.contains(&s.uid) || theirs.iter().any(|t| t.uid == s.uid && t.last_played >= s.last_played) {
            continue;
        }
        c.send_json(serde_json::json!({ "op": "put", "tid": tid, "save": Remote::of(&s).to_json() }))?;
        send_files(c, &here, &crate::games::thumb_path(game, &s.id), &|| as_it_was(game, &s))?;
        // Not taken there (a game or another sync got in between): it goes
        // again next time. Marking it as matching would let a later save
        // from there replace it. (0.2.0 doesn't say.)
        if c.recv_json()?.get("taken").and_then(|v| v.as_bool()) == Some(false) {
            whole = false;
            continue;
        }
        crate::sync::mark_synced(game, &s.uid, s.last_played);
        notes.push(format!("\"{}\" sent to {peer_name}.", s.name));
    }
    Ok((notes, whole))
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

/// A test beside the Homeport that is really used (`ports`): that one's
/// helper is left alone.
fn beside_another() -> bool {
    std::env::var_os("SWRC_SYNC_PORT").is_some()
}

/// Which version's helper started last.
const HELPER_VERSION: &str = "sync-helper.version";

/// The numbers of the helpers in `list` (lines of number and program) that
/// run from the folder `exe` is in. (The program of one from before an
/// update has another name by now, in the same folder.)
#[cfg(any(windows, test))]
fn helpers_beside(list: &str, exe: &Path) -> Vec<String> {
    let folder = |p: &str| {
        let p = p.trim().replace('/', "\\").to_lowercase();
        p.strip_prefix(r"\\?\").unwrap_or(&p).rsplit_once('\\').map(|(d, _)| d.to_owned())
    };
    let ours = folder(&exe.to_string_lossy());
    list.lines()
        .filter_map(|l| l.trim().split_once(' '))
        .filter(|(pid, p)| pid.parse::<u32>().is_ok_and(|n| n > 4) && ours.is_some() && folder(p) == ours)
        .map(|(pid, _)| pid.to_owned())
        .collect()
}

fn helper_is_ours() -> bool {
    settings_dir().is_some_and(|d| std::fs::read_to_string(d.join(HELPER_VERSION)).unwrap_or_default().trim() == env!("CARGO_PKG_VERSION"))
}

fn note_helper_version() {
    if let Some(d) = settings_dir() {
        let _ = std::fs::write(d.join(HELPER_VERSION), env!("CARGO_PKG_VERSION"));
    }
}

/// After an update the helper of the version before goes on running until
/// the computer restarts, and answers other computers in its old way (it
/// links as before 0.4.4, syncs by its own rules, and compiles whatever the
/// switch says). Such a helper is replaced when Homeport starts, and when a
/// game starts from Steam or a shortcut.
/// Only a helper of this same Homeport: one that runs from another folder
/// belongs to another copy, and is left alone.
pub fn replace_old_helper() {
    // (Linux has one service for all copies.)
    if cfg!(not(windows)) && beside_another() {
        return helper_debug("not replaced: Linux beside another copy");
    }
    if helper_is_ours() {
        return helper_debug("not replaced: the helper is this version's already");
    }
    if peers().is_empty() {
        return helper_debug("not replaced: no linked computer");
    }
    // Not in the middle of a sync.
    let Some(_lock) = lock_for(Duration::from_secs(60)) else {
        return helper_debug("not replaced: sync.lock stayed taken for 60 s");
    };
    // The window and a game may both be at this: the second is done.
    if helper_is_ours() {
        return helper_debug("not replaced: another start did it meanwhile");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let shell = |script: &str| std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).creation_flags(0x0800_0000).output();
        let Ok(exe) = std::env::current_exe() else {
            return helper_debug("not replaced: no path of this program");
        };
        let out = match shell("[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-CimInstance Win32_Process -Filter \"Name='swrc-gui.exe'\" | Where-Object { $_.CommandLine -like '*--sync-helper*' } | ForEach-Object { \"$($_.ProcessId) $($_.ExecutablePath)\" }") {
            Ok(o) => o,
            Err(e) => return helper_debug(&format!("not replaced: PowerShell didn't start: {e}")),
        };
        if !out.status.success() {
            return helper_debug(&format!("not replaced: the process list failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let list = String::from_utf8_lossy(&out.stdout);
        let old = helpers_beside(&list, &exe);
        helper_debug(&format!("helpers running: {:?}; this program: {}; from this folder: {old:?}", list.trim(), exe.display()));
        if old.is_empty() {
            // None runs: the next one to start is this version's.
            return note_helper_version();
        }
        // The new one first, outside the job of whoever started this: Steam
        // ends a game's job with the game, and the helper would go with it.
        // Where that isn't allowed the old one stays (tried again the next
        // time) rather than none. It answers once the old one is gone.
        const NO_WINDOW_DETACHED_BREAKAWAY: u32 = 0x0800_0000 | 0x0000_0008 | 0x0100_0000;
        if let Err(e) = std::process::Command::new(&exe).arg("--sync-helper").creation_flags(NO_WINDOW_DETACHED_BREAKAWAY).spawn() {
            // A job that allows no breakaway (a launcher's, a terminal's):
            // Windows' own process service starts it instead, outside every
            // job, with this process's environment.
            helper_debug(&format!("no breakaway from this job ({e}): started through WMI"));
            if !start_outside_job(&exe) {
                return helper_debug("not replaced: the new helper couldn't be started outside this job");
            }
        }
        let _ = shell(&format!("Stop-Process -Id {} -Force", old.join(",")));
        helper_debug(&format!("replaced {old:?}"));
        note_helper_version();
    }
    #[cfg(not(windows))]
    {
        // Only if it runs.
        let done = std::process::Command::new("systemctl").args(["--user", "try-restart", "homeport-sync.service"]).status();
        if done.is_ok_and(|s| s.success()) {
            note_helper_version();
        }
    }
}

/// Starts `exe --sync-helper` through WMI (Win32_Process.Create): the new
/// process belongs to no job of ours, so it outlives a game started from
/// Steam. It gets this process's environment.
#[cfg(windows)]
fn start_outside_job(exe: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    let script = "$e = [string[]](Get-ChildItem env: | ForEach-Object { \"$($_.Name)=$($_.Value)\" }); \
                  $si = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ EnvironmentVariables = $e; ShowWindow = [uint16]0 }; \
                  $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = ('\"' + $env:HP_EXE + '\" --sync-helper'); CurrentDirectory = (Split-Path $env:HP_EXE); ProcessStartupInformation = $si }; \
                  if ($r.ReturnValue -ne 0) { exit 1 }";
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HP_EXE", exe)
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `SWRC_HELPER_DEBUG=1`: why an old helper was or wasn't replaced, into
/// helper-debug.log in the settings folder (and stderr).
fn helper_debug(what: &str) {
    if std::env::var_os("SWRC_HELPER_DEBUG").is_none_or(|v| v != "1") {
        return;
    }
    eprintln!("[helper] {what}");
    if let Some(d) = settings_dir() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("helper-debug.log")) {
            let _ = writeln!(f, "{} {what}", crate::games::now_secs());
        }
    }
}

/// `swrc-gui --sync-helper`: answers, and syncs every two minutes.
pub fn helper() -> ! {
    serve();
    note_helper_version();
    loop {
        let _ = sync_now();
        // Another Homeport may have the ports (the helper this one replaces,
        // a window, a game): taken over soon after it lets go of them.
        for _ in 0..24 {
            if !answering() {
                serve();
            }
            // A game's after-play work its Homeport didn't get to (Steam's
            // Exit game ends it with the game): done here, a sync after.
            if crate::afterplay::finish_left(None, false) > 0 {
                let _ = sync_now();
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    }
}

/// Starts the helper with the computer (Windows: a Startup shortcut, no
/// window; Linux: a systemd user service, so also in a Steam Deck's Game
/// Mode), and now.
pub fn install_helper() -> Result<(), String> {
    if beside_another() {
        return Ok(());
    }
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
    fn directed_broadcasts() {
        let b = |ip: &str, mask: &str| directed_broadcast(ip.parse().unwrap(), mask.parse().unwrap()).map(|a| a.to_string());
        assert_eq!(b("192.168.1.23", "255.255.255.0").as_deref(), Some("192.168.1.255"));
        assert_eq!(b("10.0.5.9", "255.255.0.0").as_deref(), Some("10.0.255.255"));
        assert_eq!(b("172.20.100.7", "255.255.240.0").as_deref(), Some("172.20.111.255"));
        assert_eq!(b("192.168.0.130", "255.255.255.128").as_deref(), Some("192.168.0.255"));
        // Loopback, link-local, no address, no mask, /31 and /32 (VPNs): none.
        assert_eq!(b("127.0.0.1", "255.0.0.0"), None);
        assert_eq!(b("169.254.10.20", "255.255.0.0"), None);
        assert_eq!(b("0.0.0.0", "255.255.255.0"), None);
        assert_eq!(b("192.168.1.2", "0.0.0.0"), None);
        assert_eq!(b("100.101.102.103", "255.255.255.255"), None);
        assert_eq!(b("10.1.1.0", "255.255.255.254"), None);
        // Tests only look on this machine: 255.255.255.255 alone.
        assert_eq!(broadcast_targets(), vec![Ipv4Addr::BROADCAST]);
    }

    /// This machine's networks (run by hand: `-- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn show_interfaces() {
        for (ip, mask) in ipv4_interfaces() {
            println!("{ip} / {mask} -> {:?}", directed_broadcast(ip, mask));
        }
    }

    fn session_game(tag: &str) -> PathBuf {
        let g = std::env::temp_dir().join(format!("hp_session_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        std::fs::create_dir_all(g.join("save")).unwrap();
        std::fs::write(g.join("meta.json"), r#"{"title_id":"0100eb500d92e000"}"#).unwrap();
        std::fs::write(g.join("save/main"), b"old").unwrap();
        g
    }

    fn aged(p: &Path, secs: u64) {
        let t = std::time::SystemTime::now() - Duration::from_secs(secs);
        std::fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn a_game_plays_once_at_a_time() {
        let g = session_game("once");
        start_playing(&g).unwrap();
        assert!(playing(&g));
        assert_eq!(start_playing(&g).unwrap_err(), PLAYING_WORDS);
        // Days later (a computer asleep with the game open) it still plays.
        holds_its_own(&g);
        HELD.lock().unwrap().iter().find(|(f, _)| *f == g).unwrap().1.set_modified(std::time::SystemTime::now() - Duration::from_secs(3 * 86400)).unwrap();
        assert!(playing(&g) && in_use(&g));
        settle(&g);
        assert!(g.join(PLAYING).exists());
        // Homeport is gone, the game isn't: not twice either.
        let game = std::fs::File::create(g.join(RUNNING)).unwrap();
        game.try_lock().unwrap();
        let_go(&g);
        assert!(playing(&g));
        assert_eq!(start_playing(&g).unwrap_err(), PLAYING_WORDS);
        assert!(g.join(PLAYING).exists(), "the session's marker stays");
        // Nor changed under it.
        let no = |r: Result<(), String>| assert!(r.unwrap_err().contains("being played"));
        no(crate::games::delete_build(&g).map(drop));
        let mut all = crate::games::Slots::load(&g);
        let other = all.add(&g, "Other");
        no(all.remove(&g, "1"));
        all.remove(&g, &other).unwrap();
        drop(game);
        assert!(!playing(&g));
        start_playing(&g).unwrap();
        set_playing(&g, false);
        assert!(!playing(&g) && !g.join(PLAYING).exists() && !g.join(RUNNING).exists());
        // Marked by Homeport 0.4.0: counts for 12 hours, as it did.
        set_playing(&g, true);
        assert!(playing(&g));
        aged(&g.join(PLAYING), 13 * 3600);
        assert!(!playing(&g));
        let _ = std::fs::remove_dir_all(&g);
    }

    /// Someone else's marker isn't taken away.
    #[test]
    fn only_the_holder_removes_the_marker() {
        let g = session_game("holder");
        let other = std::fs::File::create(g.join(PLAYING)).unwrap();
        other.try_lock().unwrap();
        assert!(start_playing(&g).is_err());
        set_playing(&g, false);
        assert!(playing(&g));
        drop(other);
        let _ = std::fs::remove_dir_all(&g);
    }

    /// A session nobody saw end counts as played, so sync doesn't take the
    /// other computer's older save for the newer one.
    #[test]
    fn a_cut_off_session_is_recorded() {
        use crate::games::{Slots, now_secs};
        let g = session_game("cut");
        let mut all = Slots::load(&g);
        all.slots[0].last_played = now_secs() - 5000;
        all.slots[0].synced = all.slots[0].last_played;
        all.store(&g);
        aged(&g.join("save/main"), 5000);
        let mark = |ago: u64, what: &str| std::fs::write(g.join(PLAYING), format!("{what} {}\n", now_secs() - ago)).unwrap();
        // Nothing saved in it: nothing to record.
        mark(3000, "own");
        settle(&g);
        assert!(!g.join(PLAYING).exists());
        assert_eq!(Slots::load(&g).slots[0].last_played, all.slots[0].last_played);
        // Saved 1000 seconds ago, 2000 after the start.
        mark(3000, "own");
        aged(&g.join("save/main"), 1000);
        settle(&g);
        let s = Slots::load(&g).slots[0].clone();
        assert!(s.last_played.abs_diff(now_secs() - 1000) < 5 && s.last_played > s.synced, "{s:?}");
        assert!(s.play_secs.abs_diff(2000) < 5);
        // One whose swrc says nothing, and Homeport is gone: it plays on for
        // as long as it writes its log.
        #[cfg(windows)]
        {
            mark(500, "game");
            let log = std::fs::File::create(g.join("last_run.log")).unwrap();
            settle(&g);
            assert!(playing(&g) && start_playing(&g).is_err());
            drop(log);
            assert!(!playing(&g));
            settle(&g);
            assert!(!g.join(PLAYING).exists());
        }
        // One that may still run (Homeport 0.4.0 started it) is left alone.
        set_playing(&g, true);
        settle(&g);
        assert!(playing(&g));
        // Until 12 hours have passed.
        aged(&g.join(PLAYING), 13 * 3600);
        settle(&g);
        assert!(!g.join(PLAYING).exists());
        let _ = std::fs::remove_dir_all(&g);
    }

    /// Cut off, with the clock wrong (a Deck whose battery ran down): what was
    /// saved is told by the files, not by times.
    #[test]
    fn a_cut_off_session_is_recorded_whatever_the_clock_said() {
        use crate::games::{Slots, now_secs};
        for ahead in [true, false] {
            let g = session_game(if ahead { "ahead" } else { "behind" });
            let mut all = Slots::load(&g);
            let last = now_secs() + if ahead { 0 } else { 86400 };
            (all.slots[0].last_played, all.slots[0].synced) = (last, last);
            all.store(&g);
            let cut = |write: bool| {
                start_playing(&g).unwrap();
                holds_its_own(&g);
                let_go(&g);
                let text = std::fs::read_to_string(g.join(PLAYING)).unwrap();
                let mut words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
                if ahead {
                    // The clock was a day ahead at the start, and put right.
                    words[1] = (now_secs() + 86400).to_string();
                }
                std::fs::write(g.join(PLAYING), words.join(" ")).unwrap();
                if write {
                    std::fs::write(g.join("save/main"), b"saved since").unwrap();
                }
                settle(&g);
                assert!(!g.join(PLAYING).exists());
                Slots::load(&g).slots[0].clone()
            };
            assert_eq!(cut(false).last_played, last, "nothing saved");
            let s = cut(true);
            assert!(s.last_played > last && s.synced == last && s.base == last, "{s:?}");
            let _ = std::fs::remove_dir_all(&g);
        }
    }

    /// A save isn't sent (nor put in the sync folder) while the game plays,
    /// and one played again since stays marked as not sent.
    #[test]
    fn a_save_that_changes_is_not_sent() {
        use crate::games::Slots;
        let g = session_game("sent");
        let s = Slots::load(&g).slots[0].clone();
        assert!(as_it_was(&g, &s));
        let send = || {
            let (a, b) = ends();
            let (g2, s2) = (g.clone(), s.clone());
            let t = std::thread::spawn(move || send_files(&mut Conn::checked(a, [7; 32]), &g2.join("save"), Path::new("none"), &|| as_it_was(&g2, &s2)).is_ok());
            let got = recv_files(&mut Conn::checked(b, [7; 32]), &g.join("got")).is_ok();
            (t.join().unwrap(), got)
        };
        assert_eq!(send(), (true, true));
        start_playing(&g).unwrap();
        assert_eq!(send(), (false, false));
        let root = g.join("root");
        std::fs::create_dir_all(&root).unwrap();
        assert!(crate::sync::push(&g, &root, "1").is_err());
        assert!(std::fs::read_dir(&root).unwrap().next().is_none());
        set_playing(&g, false);
        let mut all = Slots::load(&g);
        (all.slots[0].last_played, all.slots[0].synced) = (300, 100);
        all.store(&g);
        // 200 was sent, 300 came after.
        crate::sync::mark_synced(&g, &s.uid, 200);
        assert_eq!(Slots::load(&g).slots[0].synced, 200);
        // The other computer says what it has.
        let games = [("t".to_owned(), g.clone())];
        note_have(&games, Some(&serde_json::json!([["t", s.uid, 299], ["t", "other", 300]])));
        assert_eq!(Slots::load(&g).slots[0].synced, 200);
        note_have(&games, Some(&serde_json::json!([["t", s.uid, 300]])));
        assert_eq!(Slots::load(&g).slots[0].synced, 300);
        let _ = std::fs::remove_dir_all(&g);
    }

    /// Nothing comes in from the sync folder while the game plays.
    #[test]
    fn the_sync_folder_waits_for_the_game() {
        use crate::games::Slots;
        let g = session_game("folder");
        let root = g.with_extension("sync");
        let _ = std::fs::remove_dir_all(&root);
        let mut all = Slots::load(&g);
        all.slots[0].last_played = 100;
        all.store(&g);
        std::fs::create_dir_all(&root).unwrap();
        crate::sync::push(&g, &root, "1").unwrap();
        // The other computer's: newer.
        let there = root.join("0100eb500d92e000");
        std::fs::write(there.join(&all.slots[0].uid).join("main"), b"new").unwrap();
        for f in std::fs::read_dir(&there).unwrap().flatten().filter(|f| f.path().extension().is_some_and(|x| x == "json")) {
            let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
            fn newer(v: &mut serde_json::Value) {
                match v {
                    serde_json::Value::Object(o) => {
                        // Listed without sums, as an older Homeport does.
                        o.remove("manifest");
                        o.iter_mut().for_each(|(k, v)| if k == "last_played" { *v = 200.into() } else { newer(v) });
                    }
                    serde_json::Value::Array(a) => a.iter_mut().for_each(newer),
                    _ => {}
                }
            }
            newer(&mut v);
            std::fs::write(f.path(), v.to_string()).unwrap();
        }
        start_playing(&g).unwrap();
        assert!(crate::sync::pull(&g, &root).is_empty());
        assert_eq!(std::fs::read(g.join("save/main")).unwrap(), b"old");
        set_playing(&g, false);
        assert_eq!(crate::sync::pull(&g, &root).len(), 1, "it comes in once the game has closed");
        assert_eq!(std::fs::read(g.join("save/main")).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&g);
        let _ = std::fs::remove_dir_all(&root);
    }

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
            let mut c = Conn::checked(s, key);
            send_files(&mut c, &s2, &b2.join("t.png"), &|| true).unwrap();
        });
        let mut c = Conn::checked(TcpStream::connect(addr).unwrap(), key);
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
        let mut c = Conn::checked(TcpStream::connect(addr).unwrap(), key);
        assert!(c.recv().is_err());
        t.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    fn peer(id: &str, secret: &[u8]) -> Peer {
        Peer::new(id.into(), id.to_uppercase(), secret.to_vec(), "127.0.0.1".into())
    }

    /// Two ends of a connection on this machine.
    fn ends() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    /// Homeport 0.2.0's halves of the handshake, as they were.
    fn old_asks(mut s: TcpStream, my_id: &str, secret: &[u8]) -> std::io::Result<Conn> {
        send_raw(&mut s, serde_json::json!({ "kind": "sync", "id": my_id }).to_string().as_bytes())?;
        let nonce = field(&json_raw(&mut s)?, "nonce");
        let mine = random::<32>();
        send_raw(&mut s, serde_json::json!({ "nonce": hex(&mine), "proof": hex(&hmac(secret, &[b"sync-a", &nonce, &mine])) }).to_string().as_bytes())?;
        if !same(&recv_raw(&mut s, MAX_HELLO)?, hex(&hmac(secret, &[b"sync-b", &mine, &nonce])).as_bytes()) {
            return Err(std::io::Error::other("no"));
        }
        Ok(Conn::checked(s, hmac(secret, &[b"key", &nonce, &mine])))
    }

    fn old_answers(mut s: TcpStream, secret: &[u8]) -> std::io::Result<Conn> {
        json_raw(&mut s)?;
        let nonce = random::<32>();
        send_raw(&mut s, serde_json::json!({ "nonce": hex(&nonce) }).to_string().as_bytes())?;
        let answer = json_raw(&mut s)?;
        let theirs = field(&answer, "nonce");
        if !same(&field(&answer, "proof"), &hmac(secret, &[b"sync-a", &nonce, &theirs])) {
            return Err(std::io::Error::other("no"));
        }
        send_raw(&mut s, hex(&hmac(secret, &[b"sync-b", &theirs, &nonce])).as_bytes())?;
        Ok(Conn::checked(s, hmac(secret, &[b"key", &nonce, &theirs])))
    }

    fn new_answers(mut s: TcpStream, peer: Peer) -> std::thread::JoinHandle<std::io::Result<Option<Conn>>> {
        std::thread::spawn(move || {
            let hello = json_raw(&mut s)?;
            answer_handshake(s, &hello, "pc", &peer)
        })
    }

    fn talk_both_ways(mut a: Conn, mut b: Conn) {
        a.send(b"to b").unwrap();
        assert_eq!(b.recv().unwrap(), b"to b");
        b.send(b"to a").unwrap();
        assert_eq!(a.recv().unwrap(), b"to a");
    }

    /// One address can't keep more than its share open on the real port, and
    /// gets in again once those are closed.
    #[test]
    fn answers_a_limited_number_of_strangers() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        std::thread::spawn(move || answer_all(l));
        // Whether the other side closed it (it says nothing to a stranger
        // that says nothing).
        let closed = |s: &mut TcpStream| {
            s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            match std::io::Read::read(s, &mut [0u8; 1]) {
                Ok(n) => n == 0,
                Err(e) => !matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut),
            }
        };
        let mut open: Vec<TcpStream> = (0..20).map(|_| TcpStream::connect(at).unwrap()).collect();
        assert_eq!(open.iter_mut().map(closed).filter(|c| *c).count(), 4);
        drop(open);
        let until = Instant::now() + Duration::from_secs(20);
        while closed(&mut TcpStream::connect(at).unwrap()) {
            assert!(Instant::now() < until, "nobody gets in any more");
        }
    }

    const DECK: (&str, &str) = ("deck-id", "Deck");
    const PC: (&str, &str) = ("pc-id", "PC");
    type Code = std::sync::Arc<Mutex<Option<Shown>>>;

    /// The machine showing a code answers one connection.
    fn shows(mut s: TcpStream, shown: Code) -> std::thread::JoinHandle<Option<Peer>> {
        std::thread::spawn(move || {
            let hello = json_raw(&mut s).unwrap();
            answer_link(s, &hello, PC, &shown).ok().flatten()
        })
    }

    fn try_code(shown: &Code, code: &str) -> (Result<Peer, NoLink>, Option<Peer>) {
        let (a, b) = ends();
        let t = shows(b, shown.clone());
        let r = ask_link(a, code, DECK);
        (r, t.join().unwrap())
    }

    #[test]
    fn a_code_links_two_computers_once() {
        let shown = Code::new(Mutex::new(show("12345678")));
        let (wrong, none) = try_code(&shown, "12345670");
        assert_eq!((wrong.err(), none), (Some(NoLink::WrongCode), None));
        let (deck, pc) = try_code(&shown, "12345678");
        let (deck, pc) = (deck.unwrap(), pc.unwrap());
        assert_eq!((deck.id.as_str(), deck.name.as_str(), pc.id.as_str(), pc.name.as_str()), ("pc-id", "PC", "deck-id", "Deck"));
        assert_eq!(deck.secret, pc.secret);
        assert!(deck.secret.len() == 32 && deck.made == LINK);
        // The secret works for syncing.
        let (a, b) = ends();
        let t = new_answers(b, Peer { id: "deck".into(), ..pc });
        let a = ask_handshake(a, "deck", &Peer { id: "pc".into(), ..deck }).unwrap();
        talk_both_ways(a, t.join().unwrap().unwrap().unwrap());
        assert_eq!(try_code(&shown, "12345678").0, Err(NoLink::Withdrawn), "one link for one code");
    }

    /// Five guesses, also when they come all at once or are broken off.
    #[test]
    fn guesses_are_counted() {
        let shown = Code::new(Mutex::new(show("12345678")));
        let mut open = Vec::new();
        for _ in 0..MAX_TRIES {
            let (mut a, b) = ends();
            let t = shows(b, shown.clone());
            let (_, hello) = Typing::new("00000000").unwrap();
            send_raw(&mut a, serde_json::json!({ "kind": "link", "id": "x", "name": "x", "ke1": hex(&hello) }).to_string().as_bytes()).unwrap();
            assert!(json_raw(&mut a).unwrap().get("ke2").is_some());
            open.push((a, t));
        }
        assert_eq!(try_code(&shown, "12345678").0, Err(NoLink::Withdrawn), "even the right one, now");
        for (a, t) in open {
            drop(a);
            assert!(t.join().unwrap().is_none());
        }
        assert!(shown.lock().unwrap().is_none(), "the code is withdrawn");
    }

    /// A code that was taken off the screen meanwhile makes no link.
    #[test]
    fn a_cancelled_code_makes_no_link() {
        let shown = Code::new(Mutex::new(show("12345678")));
        let (mut a, b) = ends();
        let t = shows(b, shown.clone());
        let (typing, hello) = Typing::new("12345678").unwrap();
        send_raw(&mut a, serde_json::json!({ "kind": "link", "id": DECK.0, "name": DECK.1, "ke1": hex(&hello) }).to_string().as_bytes()).unwrap();
        let r = json_raw(&mut a).unwrap();
        *shown.lock().unwrap() = show("87654321");
        let (last, _) = typing.finish(&field(&r, "ke2"), DECK, PC).unwrap();
        send_raw(&mut a, serde_json::json!({ "ke3": hex(&last) }).to_string().as_bytes()).unwrap();
        assert!(json_raw(&mut a).unwrap().get("error").is_some());
        assert!(t.join().unwrap().is_none());
        assert!(shown.lock().unwrap().is_some(), "the new one stays");
    }

    /// The window shows the code, the helper (another process) links.
    #[test]
    fn the_helper_links_for_the_window() {
        let dir = std::env::temp_dir().join(format!("hp_linking_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (helper, last) = (Code::new(Mutex::new(None)), Mutex::new(0));
        adopt_code(&dir, &helper, &last, 1000);
        assert!(helper.lock().unwrap().is_none(), "no code anywhere");
        share_code(&dir, "12345678", 1300);
        adopt_code(&dir, &helper, &last, 1100);
        assert!(try_code(&helper, "12345678").0.is_ok());
        adopt_code(&dir, &helper, &last, 1100);
        assert_eq!(try_code(&helper, "12345678").0, Err(NoLink::Withdrawn), "not taken on a second time");
        tell_window(&dir, &helper, "linked", "Deck");
        assert_eq!(file_json(&dir.join(RESULT_FILE)).unwrap()["linked"], "Deck");
        assert!(!dir.join(CODE_FILE).exists());
        // A new code; cancelled in the window; one that ran out.
        share_code(&dir, "87654321", 1300);
        assert!(!dir.join(RESULT_FILE).exists());
        adopt_code(&dir, &helper, &last, 1100);
        assert!(helper.lock().unwrap().is_some());
        std::fs::remove_file(dir.join(CODE_FILE)).unwrap();
        adopt_code(&dir, &helper, &last, 1100);
        assert!(helper.lock().unwrap().is_none());
        share_code(&dir, "87654321", 1300);
        adopt_code(&dir, &helper, &last, 1300);
        assert!(helper.lock().unwrap().is_none());
        // A code of the process's own isn't touched.
        let (own, none) = (Code::new(Mutex::new(show("12345678"))), Mutex::new(0));
        std::fs::remove_file(dir.join(CODE_FILE)).unwrap();
        adopt_code(&dir, &own, &none, 1100);
        assert!(own.lock().unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 0.4.0 shows a code and this version is asked to type it: told to
    /// update, and nothing is sent.
    #[test]
    fn linking_with_an_older_homeport_says_to_update_both() {
        let ip: IpAddr = "192.168.1.5".parse().unwrap();
        // As 0.4.0 answers "who's there?" while it shows a code.
        let old = serde_json::json!({ "homeport": 1, "id": "a", "name": "PC", "pairing": true });
        let idle = serde_json::json!({ "homeport": 1, "id": "b", "name": "Laptop", "pairing": false });
        let read = |v: &serde_json::Value| Found::read(v, ip).unwrap();
        let e = who_shows(&[read(&idle), read(&old)]).unwrap_err();
        assert!(e.starts_with("PC has an older Homeport") && e.contains("both") && e.contains("0.4.4"), "{e}");
        assert!(who_shows(&[read(&idle)]).unwrap_err().contains("No other computer is showing a code"));
        assert!(typed_code("123 456").unwrap_err().contains("update Homeport on both"));
        assert_eq!(typed_code("1234 5678").as_deref(), Ok("12345678"));
        // With a new one there too, that one is asked; at most three are.
        let new = here_i_am("c", "Deck", true);
        assert_eq!(who_shows(&[read(&old), read(&new)]), Ok(vec![ip]));
        let many: Vec<Found> = (1..9).map(|n| Found::read(&new, IpAddr::from([10, 0, 0, n])).unwrap()).collect();
        assert_eq!(who_shows(&many).unwrap().len(), MAX_ASKED);
    }

    /// This version shows a code and 0.4.0 is asked to type it: 0.4.0 takes
    /// 6 numbers only, isn't told that a code is shown here, and if it
    /// connects all the same it's refused.
    #[test]
    fn an_older_homeport_cannot_link_here() {
        assert_eq!(new_code().len(), CODE_LEN);
        assert_ne!(CODE_LEN, 6);
        assert_eq!(here_i_am("a", "PC", true)["pairing"], false);
        let (mut a, b) = ends();
        let t = std::thread::spawn(move || {
            let mut guest = Door::default().enter(&b).unwrap();
            handle(b, &mut guest)
        });
        let old = serde_json::json!({ "kind": "pair", "id": "a", "name": "Deck", "half": hex(&[1; 32]), "key": hex(&[2; 32]), "proof": hex(&[3; 32]), "proof2": hex(&[4; 32]) });
        send_raw(&mut a, old.to_string().as_bytes()).unwrap();
        let r = json_raw(&mut a).unwrap();
        assert_eq!(r["error"], "update Homeport");
        assert!(r.get("proof").is_none() && r.get("half").is_none(), "nothing made from the code");
        t.join().unwrap().unwrap();
    }

    /// The helper that is replaced is this copy's own, never another's.
    #[test]
    fn only_this_copys_helper_is_replaced() {
        let list = "24448 E:\\live\\swrc-gui.exe\r\n5120 D:\\Home port\\swrc-gui.exe\r\n5121 d:\\home port\\SWRC-GUI.exe.old\r\n77 D:\\Home port\\old\\swrc-gui.exe\r\n88 \r\nx D:\\Home port\\swrc-gui.exe\r\n0 D:\\Home port\\swrc-gui.exe\r\n";
        assert_eq!(helpers_beside(list, Path::new("D:\\Home port\\swrc-gui.exe")), ["5120", "5121"]);
        assert_eq!(helpers_beside(list, Path::new("\\\\?\\D:\\Home port\\swrc-gui.exe")), ["5120", "5121"]);
        assert!(helpers_beside(list, Path::new("E:\\x\\swrc-gui.exe")).is_empty());
        assert!(helpers_beside(list, Path::new("swrc-gui.exe")).is_empty());
        // As Windows listed them in a real update test (24 Dec, folders renamed): the old
        // helper's path keeps its name after it was set aside as .old.
        let real = "24448 C:\\Games\\Homeport\\swrc-gui.exe\r\n49696 D:\\Apps\\hp\\bin\\swrc-gui.exe";
        assert_eq!(helpers_beside(real, Path::new("D:\\Apps\\hp\\bin\\swrc-gui.exe")), ["49696"]);
        assert_eq!(helpers_beside(real, Path::new("D:/Apps/hp/bin/swrc-gui.exe")), ["49696"], "forward slashes");
        assert!(helpers_beside(real, Path::new("D:\\Apps\\hp\\swrc-gui.exe")).is_empty(), "the folder above");
    }

    /// A computer that is unlinked is cut off at once, on whichever side it
    /// happens and whoever opened the connection; others aren't.
    #[test]
    fn unlinking_cuts_open_connections() {
        let (lost, kept) = (peer("lost", &[1; 32]), peer("kept", &[2; 32]));
        let open = Mutex::new(OpenLinks::default());
        let mut far = Vec::new();
        for (n, p) in [&lost, &kept, &lost].into_iter().enumerate() {
            let (a, b) = ends();
            guard(&open).list.push(OpenLink { number: n as u64, id: p.id.clone(), secret: p.secret.clone(), s: b.try_clone().unwrap() });
            far.push((a, b));
        }
        cut_unlinked(&open, &[lost.clone(), kept.clone()]);
        assert_eq!(guard(&open).list.len(), 3, "nothing changed");
        // One end waits for the next request, as a server does.
        let (waits, b) = far.remove(0);
        let t = std::thread::spawn(move || Conn::checked(b, [0; 32]).recv().is_err());
        let start = Instant::now();
        cut_unlinked(&open, std::slice::from_ref(&kept));
        assert!(t.join().unwrap(), "the answering side stops waiting");
        assert!(start.elapsed() < Duration::from_secs(5));
        let mut c = Conn::checked(waits, [0; 32]);
        assert!(c.recv().is_err(), "the other computer notices");
        assert_eq!(guard(&open).list.len(), 1);
        let (mut a, mut b) = far.remove(0);
        send_raw(&mut a, b"still here").unwrap();
        assert_eq!(recv_raw(&mut b, 99).unwrap(), b"still here");
        // Linked anew: the connection of the old link doesn't count.
        cut_unlinked(&open, &[peer("kept", &[3; 32])]);
        assert!(guard(&open).list.is_empty());
        assert!(recv_raw(&mut a, 99).is_err());
    }

    #[test]
    fn older_links_are_pointed_out() {
        let list = serde_json::json!([
            { "id": "a", "name": "Deck", "secret": hex(&[1; 32]) },
            { "id": "b", "name": "Laptop", "secret": hex(&[2; 32]), "made": LINK },
        ]);
        let l = peers_in(&list);
        assert_eq!(l.iter().map(|p| p.older_link()).collect::<Vec<_>>(), [true, false]);
    }

    /// Compiling stays on for links from before there was a switch.
    #[test]
    fn compiling_for_others_starts_off_except_for_older_links() {
        let new = peer("a", &[0; 32]);
        assert!(!compiled_before(&[]) && !compiled_before(&[new.clone()]));
        assert!(compiled_before(&[new.clone(), Peer { made: 0, ..new }]));
    }

    #[test]
    fn linked_homeports_encrypt() {
        let secret = [9u8; 32];
        let (a, b) = ends();
        let t = new_answers(b, peer("deck", &secret));
        let a = ask_handshake(a, "deck", &peer("pc", &secret)).unwrap();
        let b = t.join().unwrap().unwrap().unwrap();
        assert!(a.sealed() && b.sealed());
        talk_both_ways(a, b);
        // Someone without the secret gets nowhere, on either side.
        let (a, b) = ends();
        let t = new_answers(b, peer("deck", &secret));
        assert!(ask_handshake(a, "deck", &peer("pc", &[8; 32])).is_err());
        assert!(t.join().unwrap().is_ok_and(|c| c.is_none()));
    }

    #[test]
    fn still_syncs_with_0_2_0_at_home() {
        let secret = [9u8; 32];
        let (a, b) = ends();
        let t = new_answers(b, peer("deck", &secret));
        let a = old_asks(a, "deck", &secret).unwrap();
        talk_both_ways(a, t.join().unwrap().unwrap().unwrap());
        let (a, b) = ends();
        let t = std::thread::spawn(move || old_answers(b, &secret));
        let a = ask_handshake(a, "deck", &peer("pc", &secret)).unwrap();
        assert!(!a.sealed());
        talk_both_ways(a, t.join().unwrap().unwrap());
        for (ip, home) in [("192.168.1.5", true), ("10.1.2.3", true), ("::ffff:192.168.1.5", true), ("100.100.1.2", false), ("203.0.113.5", false), ("2001:db8::1", false)] {
            assert_eq!(at_home(ip.parse().unwrap()), home, "{ip}");
        }
    }

    /// Something in between takes the offer to encrypt out of what either
    /// side says, so each takes the other for 0.2.0: both refuse.
    #[test]
    fn two_new_homeports_are_not_talked_down() {
        let secret = [9u8; 32];
        let ((a, mut to_a), (mut to_b, b)) = (ends(), ends());
        let t = new_answers(b, peer("deck", &secret));
        let asks = std::thread::spawn(move || ask_handshake(a, "deck", &peer("pc", &secret)));
        let strip = |from: &mut TcpStream, to: &mut TcpStream| {
            let mut v = json_raw(from).unwrap();
            v.as_object_mut().unwrap().remove("key");
            send_raw(to, v.to_string().as_bytes()).unwrap();
        };
        strip(&mut to_a, &mut to_b);
        strip(&mut to_b, &mut to_a);
        strip(&mut to_a, &mut to_b);
        assert!(t.join().unwrap().is_ok_and(|c| c.is_none()));
        drop(to_a);
        assert!(asks.join().unwrap().is_err());
    }

    #[test]
    fn says_whether_saves_are_in_step() {
        let at = |in_step, stamp: &str, name: &str| Peer { in_step, stamp: stamp.into(), name: name.into(), ..peer("x", &[0; 32]) };
        let one = |p: Peer| step_words(&[p], "now", 1_000_000);
        assert_eq!(one(at(999_900, "now", "PC")), ("Saves are up to date on both".into(), true));
        assert_eq!(one(at(0, "", "PC")), ("Not synced yet".into(), false));
        assert_eq!(one(at(999_900, "before", "PC")), ("Not synced since you last played".into(), false));
        assert_eq!(one(at(1_000_000 - 3 * 3600, "now", "PC")), ("Not synced for 3 hours".into(), false));
        let two = [at(999_900, "now", "PC"), at(0, "", "Deck")];
        assert_eq!(step_words(&two, "now", 1_000_000), ("Deck: not synced yet".into(), false));
        assert_eq!(step_words(&[two[0].clone(), two[0].clone()], "now", 1_000_000), ("Saves are up to date on all 3".into(), true));
    }

    #[test]
    fn looks_in_every_known_place() {
        let mut p = peer("pc", &[0; 32]);
        (p.told, p.typed) = (vec!["100.100.1.2".into()], vec!["100.100.1.2".into(), "my-pc".into()]);
        assert_eq!(p.places(), ["127.0.0.1", "100.100.1.2", "my-pc"]);
        assert_eq!(look_up("100.100.1.2"), ["100.100.1.2:47821".parse().unwrap()]);
        assert_eq!(look_up("100.100.1.2:9000"), ["100.100.1.2:9000".parse().unwrap()]);
        // The one that answers wins, whichever is first in the list.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let there = l.local_addr().unwrap();
        let (at, _) = first_of(vec!["127.0.0.1:1".into(), there.to_string()], connect).unwrap();
        assert_eq!(at, there);
        assert!(first_of(vec!["127.0.0.1:1".into()], |_| -> std::io::Result<()> { Err(std::io::Error::other(TOO_OLD)) }).is_err_and(|old| old));
    }
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    /// A game folder with one save, the same save (uid, times) in each.
    fn two_games(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("hp_rename_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (pc, deck) = (base.join("pc"), base.join("deck"));
        for g in [&pc, &deck] {
            std::fs::create_dir_all(g.join("save")).unwrap();
            std::fs::write(g.join("meta.json"), r#"{"title_id":"0100eb500d92e000"}"#).unwrap();
            std::fs::write(g.join("save/main"), b"progress").unwrap();
        }
        let mut s = Slots::load(&pc);
        (s.slots[0].last_played, s.slots[0].synced) = (100, 100);
        s.store(&pc);
        std::fs::copy(pc.join("saves.json"), deck.join("saves.json")).unwrap();
        (base, pc, deck)
    }

    fn rename(g: &Path, name: &str, at: u64) {
        let mut s = Slots::load(g);
        assert!(s.rename("1", name));
        s.slots[0].renamed = at;
        s.store(g);
    }

    fn name(g: &Path) -> (String, u64) {
        let s = Slots::load(g);
        (s.slots[0].name.clone(), s.slots[0].renamed)
    }

    /// One sync of `client`'s game with a machine on this one that answers
    /// with `answer` (the real `list_reply`, or an older Homeport's).
    fn sync_once(client: &Path, server: PathBuf, answer: fn(&Path, &serde_json::Value) -> serde_json::Value) -> Vec<String> {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let key = [9u8; 32];
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let mut c = Conn::checked(s, key);
            while let Ok(req) = c.recv_json() {
                match req.get("op").and_then(|v| v.as_str()) {
                    Some("list") => c.send_json(answer(&server, &req)).unwrap(),
                    other => panic!("only a list was needed, not {other:?}"),
                }
            }
        });
        let mut c = Conn::checked(TcpStream::connect(at).unwrap(), key);
        let (notes, whole) = sync_game(&mut c, "0100eb500d92e000", client, "Deck").unwrap();
        drop(c);
        t.join().unwrap();
        assert!(whole);
        notes
    }

    fn new_side(g: &Path, req: &serde_json::Value) -> serde_json::Value {
        list_reply(Some(g), req)
    }

    /// Homeport 0.4.19: `names` passed over, records without `renamed`.
    fn old_side(g: &Path, _req: &serde_json::Value) -> serde_json::Value {
        let mut v = list_reply(Some(g), &serde_json::json!({}));
        for s in v["saves"].as_array_mut().unwrap() {
            s.as_object_mut().unwrap().remove("renamed");
        }
        v
    }

    #[test]
    fn a_rename_goes_both_ways_in_one_sync() {
        let (base, pc, deck) = two_games("both");
        // Renamed on the PC, which syncs: the Deck has the name.
        rename(&pc, "Before the boss", 1000);
        sync_once(&pc, deck.clone(), new_side);
        assert_eq!(name(&deck), ("Before the boss".into(), 1000));
        // Renamed on the Deck, and the PC syncs again: the PC has it.
        rename(&deck, "After the boss", 2000);
        let notes = sync_once(&pc, deck.clone(), new_side);
        assert_eq!(name(&pc), ("After the boss".into(), 2000));
        assert!(notes.iter().any(|n| n.contains("After the boss")), "{notes:?}");
        // Nothing more to do: a third sync changes nothing.
        assert!(sync_once(&pc, deck.clone(), new_side).is_empty());
        assert_eq!((name(&pc), name(&deck)), (("After the boss".into(), 2000), ("After the boss".into(), 2000)));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn both_renamed_the_latest_wins() {
        let (base, pc, deck) = two_games("conflict");
        rename(&pc, "PC name", 3000);
        rename(&deck, "Deck name", 2500);
        sync_once(&pc, deck.clone(), new_side);
        assert_eq!(name(&pc), ("PC name".into(), 3000));
        assert_eq!(name(&deck), ("PC name".into(), 3000));
        // The other way round, from the other side.
        rename(&pc, "PC again", 4000);
        rename(&deck, "Deck later", 4500);
        sync_once(&deck, pc.clone(), new_side);
        assert_eq!(name(&pc), ("Deck later".into(), 4500));
        assert_eq!(name(&deck), ("Deck later".into(), 4500));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_older_homeport_still_syncs() {
        let (base, pc, deck) = two_games("old");
        rename(&pc, "New name", 1000);
        // Answered by 0.4.19: it doesn't take the name, nothing breaks, and
        // its own (untimed) name doesn't replace ours.
        let mut d = Slots::load(&deck);
        d.slots[0].name = "Its own name".into();
        d.store(&deck);
        assert!(sync_once(&pc, deck.clone(), old_side).is_empty());
        assert_eq!(name(&pc), ("New name".into(), 1000));
        assert_eq!(name(&deck).0, "Its own name");
        // Asked by 0.4.19 (a list with no names): answered as before.
        let v = list_reply(Some(&pc), &serde_json::json!({ "op": "list", "tid": "0100eb500d92e000" }));
        assert_eq!(v["saves"][0]["name"], "New name");
        assert_eq!(v["saves"][0]["renamed"], 1000);
        let _ = std::fs::remove_dir_all(&base);
    }
}
