//! NEX game servers, as Switch games reach them: PRUDP Lite packets over a
//! WebSocket (on HTTPS), carrying RMC calls. One WebSocket serves both the
//! authentication server (PRUDP port 1: the ticket service) and the secure
//! server (port 2: everything else). Formats from the NintendoClients wiki.

pub mod crypto;
pub mod matchmake;
pub mod protocols;
pub mod stream;

use crate::log;
use std::collections::HashMap;
use std::io::{Read, Write};
use stream::Out;

// PRUDP packet types and flags.
const SYN: u16 = 0;
const CONNECT: u16 = 1;
const DATA: u16 = 2;
const DISCONNECT: u16 = 3;
const PING: u16 = 4;
const FLAG_ACK: u16 = 0x001;
const FLAG_RELIABLE: u16 = 0x002;
const FLAG_NEED_ACK: u16 = 0x004;
const FLAG_HAS_SIZE: u16 = 0x008;
const FLAG_MULTI_ACK: u16 = 0x200;

/// Largest message taken from a game (they send a few kilobytes).
const MAX_MESSAGE: usize = 512 << 10;
/// Port pairs on one WebSocket (games use two).
const MAX_CONNS: usize = 16;

/// Largest payload in one packet; bigger messages are split.
const FRAGMENT: usize = 1300;

#[derive(Clone)]
struct Packet {
    stream_types: u8,
    src: u8,
    dst: u8,
    fragment: u8,
    kind: u16,
    flags: u16,
    seq: u16,
    options: Vec<(u8, Vec<u8>)>,
    payload: Vec<u8>,
}

impl Packet {
    fn encode(&self) -> Vec<u8> {
        let mut opts = Vec::new();
        for (id, v) in &self.options {
            opts.push(*id);
            opts.push(v.len() as u8);
            opts.extend_from_slice(v);
        }
        let mut o = Out::default();
        o.u8(0x80).u8(opts.len() as u8).u16(self.payload.len() as u16);
        o.u8(self.stream_types).u8(self.src).u8(self.dst).u8(self.fragment);
        o.u16(self.kind | (self.flags << 4)).u16(self.seq);
        o.bytes(&opts).bytes(&self.payload);
        o.0
    }

    /// Takes whole packets off the front of `buf`.
    fn decode_all(buf: &mut Vec<u8>) -> anyhow::Result<Vec<Packet>> {
        let mut out = Vec::new();
        loop {
            if buf.len() < 12 {
                return Ok(out);
            }
            anyhow::ensure!(buf[0] == 0x80, "not a PRUDP Lite packet (0x{:02x})", buf[0]);
            let opt_len = buf[1] as usize;
            let pay_len = u16::from_le_bytes([buf[2], buf[3]]) as usize;
            if buf.len() < 12 + opt_len + pay_len {
                return Ok(out);
            }
            let tf = u16::from_le_bytes([buf[8], buf[9]]);
            let mut options = Vec::new();
            let o = &buf[12..12 + opt_len];
            let mut i = 0;
            while i + 2 <= o.len() {
                let (id, n) = (o[i], o[i + 1] as usize);
                options.push((id, o.get(i + 2..i + 2 + n).unwrap_or_default().to_vec()));
                i += 2 + n;
            }
            out.push(Packet {
                stream_types: buf[4],
                src: buf[5],
                dst: buf[6],
                fragment: buf[7],
                kind: tf & 0xf,
                flags: tf >> 4,
                seq: u16::from_le_bytes([buf[10], buf[11]]),
                options,
                payload: buf[12 + opt_len..12 + opt_len + pay_len].to_vec(),
            });
            buf.drain(..12 + opt_len + pay_len);
        }
    }

    fn option(&self, id: u8) -> Option<&[u8]> {
        self.options.iter().find(|(i, _)| *i == id).map(|(_, v)| v.as_slice())
    }

    /// A reply header: ports and stream types swapped.
    fn reply(&self, kind: u16, flags: u16, seq: u16) -> Packet {
        Packet {
            stream_types: self.stream_types.rotate_left(4),
            src: self.dst,
            dst: self.src,
            fragment: 0,
            kind,
            flags,
            seq,
            options: Vec::new(),
            payload: Vec::new(),
        }
    }
}

/// One PRUDP connection (a port pair) on the WebSocket.
#[derive(Default)]
pub struct Conn {
    /// Our next reliable sequence id.
    next_seq: u16,
    /// Fragments of the message being received.
    partial: Vec<u8>,
    /// Who is logged in (secure server), after CONNECT.
    pub pid: u64,
    pub cid: u32,
    /// Sign-in server: the players whose token was checked on this
    /// connection (it hands out tickets for no others).
    pub proved: Vec<u64>,
    /// This login's number (see [`CURRENT`]).
    login: u64,
    /// The peer's address as the server sees it.
    pub peer: String,
    /// Server-to-game RMC requests (notifications) to send after the reply.
    pub outbox: Vec<Vec<u8>>,
    /// The game's last secure packet (where our own requests are addressed).
    last: Option<Packet>,
    next_call: u32,
}

/// Each player's newest login, by game server. A game whose connection
/// broke signs in again while the old connection still looks open here
/// (over the internet nobody says it's gone, for up to an hour): only the
/// newest one gets what's posted, and only its end takes the player out.
static CURRENT: std::sync::Mutex<Option<HashMap<(String, u64), u64>>> = std::sync::Mutex::new(None);

/// A player signed in on `conn`.
fn signed_in(game: &str, conn: &mut Conn) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    conn.login = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let old = {
        let mut g = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new).insert((game.to_owned(), conn.pid), conn.login)
    };
    if old.is_some() {
        log(format!("nex {game}: {} signed in again", conn.pid));
        matchmake::leave_all(conn.pid);
        take_posted(conn.pid);
    }
}

fn is_current(game: &str, conn: &Conn) -> bool {
    let g = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
    g.as_ref().and_then(|m| m.get(&(game.to_owned(), conn.pid))) == Some(&conn.login)
}

/// The connection ended.
fn signed_out(game: &str, conn: &Conn) {
    if conn.pid != 0 && is_current(game, conn) {
        let mut g = CURRENT.lock().unwrap_or_else(|e| e.into_inner());
        g.as_mut().map(|m| m.remove(&(game.to_owned(), conn.pid)));
        drop(g);
        matchmake::forget_station(conn.pid);
        matchmake::leave_all(conn.pid);
    }
}

/// Requests for players on other connections: pid -> (protocol, method,
/// parameters). Each connection delivers its own.
static HUB: std::sync::Mutex<Option<HashMap<u64, Vec<(u8, u32, Vec<u8>)>>>> = std::sync::Mutex::new(None);

/// Queues a request (a notification) for whoever is logged in as `pid`.
pub fn post(pid: u64, proto: u8, method: u32, params: Vec<u8>) {
    // Nobody signed in by that number: nothing is kept for them.
    if !CURRENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.keys().any(|(_, p)| *p == pid)) {
        return;
    }
    let mut g = HUB.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = g.get_or_insert_with(HashMap::new).entry(pid).or_default();
    // (A player who left takes none: kept small.)
    if waiting.len() < 256 {
        waiting.push((proto, method, params));
    }
}

fn take_posted(pid: u64) -> Vec<(u8, u32, Vec<u8>)> {
    let mut g = HUB.lock().unwrap_or_else(|e| e.into_inner());
    g.as_mut().and_then(|m| m.remove(&pid)).unwrap_or_default()
}

/// Sends what was posted for the players on this connection.
fn deliver(game: &str, conns: &mut HashMap<u8, Conn>, out: &mut Vec<Packet>) {
    for conn in conns.values_mut().filter(|c| c.pid != 0 && is_current(game, c)) {
        let Some(to) = conn.last.clone() else { continue };
        for (proto, method, params) in take_posted(conn.pid) {
            log(format!("nex: delivered {proto}.{method} ({} bytes) to {}", params.len(), conn.pid));
            conn.request(proto, method, &params);
        }
        for m in std::mem::take(&mut conn.outbox) {
            send_reliable(conn, &to, &m, out);
        }
    }
}

impl Conn {
    /// Queues an RMC request from us to the game (no reply expected).
    pub fn request(&mut self, proto: u8, method: u32, params: &[u8]) {
        self.next_call = self.next_call.wrapping_add(1);
        let mut m = Vec::with_capacity(13 + params.len());
        m.extend_from_slice(&((9 + params.len()) as u32).to_le_bytes());
        m.push(proto | 0x80);
        m.extend_from_slice(&(0x8000_0000 | self.next_call).to_le_bytes());
        m.extend_from_slice(&method.to_le_bytes());
        m.extend_from_slice(params);
        self.outbox.push(m);
    }
}

/// What a game server knows: its name and the shared login state.
pub struct GameServer {
    /// Shared secret for internal tickets (the "Quazal Rendez-Vous" key).
    pub secure_key: Vec<u8>,
    /// Host name the game used (secure server location).
    pub host: String,
    pub store: std::sync::Arc<crate::store::Store>,
    pub gate: std::sync::Arc<crate::gate::Gate>,
    /// The game's server id (e.g. 2ee2e300).
    pub game: String,
}

/// Serves NEX on an upgraded WebSocket until it closes.
pub fn serve<S: Read + Write + ?Sized>(s: &mut S, leftover: Vec<u8>, server: &GameServer, peer: String) -> anyhow::Result<()> {
    let mut conns = HashMap::new();
    let end = serve_until_closed(s, leftover, server, peer, &mut conns);
    // However it ended, its players are gone.
    for c in conns.values() {
        signed_out(&server.game, c);
    }
    log(format!("nex {}: websocket closed", server.game));
    end
}

fn serve_until_closed<S: Read + Write + ?Sized>(
    s: &mut S,
    leftover: Vec<u8>,
    server: &GameServer,
    peer: String,
    conns: &mut HashMap<u8, Conn>,
) -> anyhow::Result<()> {
    let mut ws = WebSocket { buf: leftover };
    let mut prudp: Vec<u8> = Vec::new();
    let mut last_rx = std::time::Instant::now();
    loop {
        let msg = match ws.read_message(s) {
            Ok(Some(m)) => {
                last_rx = std::time::Instant::now();
                m
            }
            // Read timeouts (short, so posted notifications go out soon).
            Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
                && last_rx.elapsed() < std::time::Duration::from_secs(3600) =>
            {
                let mut out = Vec::new();
                deliver(&server.game, conns, &mut out);
                let mut bytes = Vec::new();
                for o in out {
                    bytes.extend_from_slice(&o.encode());
                }
                if !bytes.is_empty() {
                    WebSocket::write_binary(s, &bytes)?;
                }
                continue;
            }
            end => return end.map(|_| ()),
        };
        prudp.extend_from_slice(&msg);
        for p in Packet::decode_all(&mut prudp)? {
            let mut out: Vec<Packet> = Vec::new();
            anyhow::ensure!(conns.len() < MAX_CONNS || conns.contains_key(&p.src), "too many ports on one connection");
            let conn = conns.entry(p.src).or_insert_with(|| Conn { next_seq: 1, peer: peer.clone(), ..Default::default() });
            if p.kind == DATA && p.dst != 1 && p.flags & FLAG_ACK == 0 {
                conn.last = Some(p.clone());
            }
            handle(server, conn, &p, &mut out);
            deliver(&server.game, conns, &mut out);
            if p.kind == DISCONNECT && p.flags & FLAG_ACK == 0 {
                if let Some(c) = conns.remove(&p.src) {
                    signed_out(&server.game, &c);
                }
            }
            let mut bytes = Vec::new();
            for o in out {
                bytes.extend_from_slice(&o.encode());
            }
            if !bytes.is_empty() {
                WebSocket::write_binary(s, &bytes)?;
            }
        }
    }
}

fn handle(server: &GameServer, conn: &mut Conn, p: &Packet, out: &mut Vec<Packet>) {
    if crate::trace() {
        log(format!(
            "nex {} [{}]: packet type {} flags {:#x} {}->{} seq {} frag {} ({} bytes)",
            server.game, conn.pid, p.kind, p.flags, p.src, p.dst, p.seq, p.fragment, p.payload.len()
        ));
    }
    if p.flags & FLAG_ACK != 0 || p.flags & FLAG_MULTI_ACK != 0 {
        return; // the game acknowledging us
    }
    let port = p.dst;
    match p.kind {
        SYN => {
            let mut r = p.reply(SYN, FLAG_ACK, 0);
            r.options.push((0, p.option(0).unwrap_or(&[0, 0, 0, 0]).to_vec()));
            r.options.push((1, crypto::random(16)));
            out.push(r);
        }
        CONNECT => {
            let mut r = p.reply(CONNECT, FLAG_ACK | FLAG_HAS_SIZE, 1);
            r.options.push((0, p.option(0).unwrap_or(&[0, 0, 0, 0]).to_vec()));
            if port != 1 {
                match protocols::secure_login(server, conn, &p.payload) {
                    Some(check) => {
                        signed_in(&server.game, conn);
                        let mut o = Out::default();
                        o.u32(4).u32(check.wrapping_add(1));
                        r.payload = o.0;
                    }
                    None => {
                        log(format!("nex {}: secure login refused", server.game));
                        return;
                    }
                }
            }
            log(format!("nex {}: port {port} connected (pid {})", server.game, conn.pid));
            out.push(r);
        }
        DATA => {
            if p.flags & FLAG_NEED_ACK != 0 {
                out.push(p.reply(DATA, FLAG_ACK, p.seq));
            }
            // The game server talks to players who signed in, nobody else.
            if port != 1 && conn.pid == 0 {
                return;
            }
            conn.partial.extend_from_slice(&p.payload);
            if conn.partial.len() > MAX_MESSAGE {
                log(format!("nex {}: message too large", server.game));
                conn.partial = Vec::new();
                return;
            }
            if p.fragment != 0 {
                return; // more fragments follow
            }
            let msg = std::mem::take(&mut conn.partial);
            let mut rest = &msg[..];
            // A payload may hold more than one RMC message.
            while rest.len() >= 4 {
                let n = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
                let Some(one) = rest.get(..4 + n) else { break };
                if let Some(reply) = protocols::call(server, conn, port, one) {
                    send_reliable(conn, p, &reply, out);
                }
                for m in std::mem::take(&mut conn.outbox) {
                    send_reliable(conn, p, &m, out);
                }
                rest = &rest[4 + n..];
            }
        }
        DISCONNECT => {
            for _ in 0..3 {
                out.push(p.reply(DISCONNECT, FLAG_ACK, p.seq));
            }
        }
        PING => {
            if p.flags & FLAG_NEED_ACK != 0 {
                out.push(p.reply(PING, FLAG_ACK, p.seq));
            }
        }
        // Smash sends this every 3 seconds once signed in, wanting an
        // acknowledgement (a keep-alive, like a ping).
        8 => {
            if p.flags & FLAG_NEED_ACK != 0 {
                out.push(p.reply(8, FLAG_ACK, p.seq));
            }
        }
        k => log(format!("nex {}: unexpected packet type {k}", server.game)),
    }
}

/// Sends a message reliably, split into fragments.
fn send_reliable(conn: &mut Conn, to: &Packet, data: &[u8], out: &mut Vec<Packet>) {
    let chunks: Vec<&[u8]> = data.chunks(FRAGMENT).collect();
    let n = chunks.len();
    for (i, c) in chunks.into_iter().enumerate() {
        let mut r = to.reply(DATA, FLAG_RELIABLE | FLAG_NEED_ACK | FLAG_HAS_SIZE, conn.next_seq);
        conn.next_seq = conn.next_seq.wrapping_add(1);
        r.fragment = if i + 1 == n { 0 } else { (i + 1) as u8 };
        r.payload = c.to_vec();
        out.push(r);
    }
}

/// Minimal WebSocket framing (RFC 6455): the client masks, we don't.
struct WebSocket {
    buf: Vec<u8>,
}

impl WebSocket {
    fn fill<S: Read + ?Sized>(&mut self, s: &mut S, n: usize) -> anyhow::Result<bool> {
        while self.buf.len() < n {
            let mut chunk = [0u8; 16384];
            let k = match s.read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(k) => k,
                Err(e) if matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => return Ok(false),
                Err(e) => return Err(e.into()),
            };
            self.buf.extend_from_slice(&chunk[..k]);
        }
        Ok(true)
    }

    /// The next data message (binary or text), answering pings meanwhile.
    fn read_message<S: Read + Write + ?Sized>(&mut self, s: &mut S) -> anyhow::Result<Option<Vec<u8>>> {
        let mut message = Vec::new();
        loop {
            if !self.fill(s, 2)? {
                return Ok(None);
            }
            let (b0, b1) = (self.buf[0], self.buf[1]);
            let (fin, op, masked) = (b0 & 0x80 != 0, b0 & 0xf, b1 & 0x80 != 0);
            let mut len = (b1 & 0x7f) as usize;
            let mut head = 2;
            if len == 126 {
                if !self.fill(s, 4)? {
                    return Ok(None);
                }
                len = u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize;
                head = 4;
            } else if len == 127 {
                if !self.fill(s, 10)? {
                    return Ok(None);
                }
                len = u64::from_be_bytes(self.buf[2..10].try_into().unwrap()) as usize;
                head = 10;
            }
            let mask_at = head;
            if masked {
                head += 4;
            }
            anyhow::ensure!(len <= MAX_MESSAGE && message.len() <= MAX_MESSAGE, "WebSocket message too large");
            if !self.fill(s, head + len)? {
                return Ok(None);
            }
            let mut payload = self.buf[head..head + len].to_vec();
            if masked {
                let m: [u8; 4] = self.buf[mask_at..mask_at + 4].try_into().unwrap();
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i % 4];
                }
            }
            self.buf.drain(..head + len);
            match op {
                0x8 => return Ok(None),
                0x9 => Self::write_frame(s, 0xA, &payload)?,
                0xA => {}
                _ => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return Ok(Some(message));
                    }
                }
            }
        }
    }

    fn write_frame<S: Write + ?Sized>(s: &mut S, op: u8, data: &[u8]) -> anyhow::Result<()> {
        let mut f = vec![0x80 | op];
        match data.len() {
            n if n < 126 => f.push(n as u8),
            n if n < 65536 => {
                f.push(126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(data);
        s.write_all(&f)?;
        s.flush()?;
        Ok(())
    }

    fn write_binary<S: Write + ?Sized>(s: &mut S, data: &[u8]) -> anyhow::Result<()> {
        Self::write_frame(s, 0x2, data)
    }
}

/// The `Sec-WebSocket-Accept` value for a client's key.
pub fn websocket_accept(key: &str) -> String {
    let mut data = key.trim().as_bytes().to_vec();
    data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &data).as_ref())
}

fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_accept_matches_rfc_example() {
        assert_eq!(websocket_accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    /// A broken connection that ends late doesn't take out the player who
    /// signed in again meanwhile.
    #[test]
    fn an_old_connection_ending_late_changes_nothing() {
        let conn = || Conn { pid: 0x5eed_7001, ..Default::default() };
        let (mut old, mut new) = (conn(), conn());
        signed_in("login-test", &mut old);
        assert!(is_current("login-test", &old));
        signed_in("login-test", &mut new);
        assert!(!is_current("login-test", &old));
        signed_out("login-test", &old);
        assert!(is_current("login-test", &new));
        signed_out("login-test", &new);
        assert!(!is_current("login-test", &new));
    }

    #[test]
    fn packets_round_trip() {
        let p = Packet {
            stream_types: 0xaa,
            src: 0x1f,
            dst: 1,
            fragment: 0,
            kind: SYN,
            flags: FLAG_NEED_ACK,
            seq: 0,
            options: vec![(0, vec![4, 0, 0, 0])],
            payload: vec![],
        };
        let mut b = p.encode();
        let back = Packet::decode_all(&mut b).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].option(0), Some(&[4u8, 0, 0, 0][..]));
        assert!(b.is_empty());
    }
}
