//! A small HTTP/1.1 server over TLS (keep-alive, Content-Length bodies): what
//! the games' libcurl sends.

use rustls::{ServerConfig, ServerConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    }
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Response {
    pub fn status(status: u16) -> Self {
        Response {
            status,
            content_type: "application/x-msgpack",
            body: Vec::new(),
        }
    }
    pub fn msgpack(status: u16, value: &rmpv::Value) -> Self {
        let mut body = Vec::new();
        let _ = rmpv::encode::write_value(&mut body, value);
        Response {
            status,
            content_type: "application/x-msgpack",
            body,
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        413 => "Payload Too Large",
        507 => "Insufficient Storage",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}

/// Limits, so nobody who reaches the port can fill this computer's memory:
/// far above what games send.
const MAX_HEAD: usize = 64 << 10;
/// (Animal Crossing's biggest, a passport with its picture: about 41 KB.)
const MAX_BODY: usize = 512 << 10;
/// A request that has begun must be all here within this: a sender of a
/// byte now and then can't hold a connection.
const REQUEST_TIME: Duration = Duration::from_secs(30);
/// How long a connection may wait for its next request.
const IDLE_TIME: Duration = Duration::from_secs(60);

/// Serves one connection until the client closes it.
/// Something to read and write (the TLS stream), for upgraded connections.
pub trait Duplex: Read + Write {}
impl<T: Read + Write> Duplex for T {}

/// Takes over a connection the client upgraded to a WebSocket: gets the
/// stream, the bytes already read past the request, and the request.
pub type Upgrade<'a> = &'a dyn Fn(&mut dyn Duplex, Vec<u8>, &Request) -> anyhow::Result<()>;

pub fn serve(tcp: TcpStream, tls: Arc<ServerConfig>, handler: &dyn Fn(&Request) -> Response, upgrade: Upgrade) -> anyhow::Result<()> {
    tcp.set_read_timeout(Some(IDLE_TIME))?;
    tcp.set_write_timeout(Some(REQUEST_TIME))?;
    let conn = ServerConnection::new(tls)?;
    let mut s = StreamOwned::new(conn, tcp);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        // Headers.
        let mut begun = (!buf.is_empty()).then(Instant::now);
        let late = |begun: &Option<Instant>| begun.is_some_and(|t| t.elapsed() > REQUEST_TIME);
        let head_end = loop {
            anyhow::ensure!(!late(&begun), "request took too long");
            anyhow::ensure!(buf.len() <= MAX_HEAD, "request headers too large");
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p;
            }
            let mut chunk = [0u8; 8192];
            let n = match s.read(&mut chunk) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(e)
                    if buf.is_empty()
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                        ) =>
                {
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            buf.extend_from_slice(&chunk[..n]);
            begun.get_or_insert_with(Instant::now);
        };
        anyhow::ensure!(head_end <= MAX_HEAD, "request headers too large");
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let mut lines = head.split("\r\n");
        let first = lines.next().unwrap_or_default();
        let mut parts = first.split(' ');
        let method = parts.next().unwrap_or_default().to_string();
        let target = parts.next().unwrap_or_default().to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
            .collect();
        let len = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse::<usize>().ok())
            .unwrap_or(0);
        anyhow::ensure!(len <= MAX_BODY, "request too large ({len} bytes)");
        let start = head_end + 4;
        while buf.len() < start + len {
            anyhow::ensure!(!late(&begun), "request took too long");
            let mut chunk = [0u8; 8192];
            let n = s.read(&mut chunk)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let body = buf[start..start + len].to_vec();
        buf.drain(..start + len);
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (target.clone(), String::new()),
        };
        let req = Request {
            method,
            path,
            query,
            headers,
            body,
        };
        if req.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")) {
            let accept = crate::nex::websocket_accept(&req.header("sec-websocket-key").unwrap_or_default());
            let mut head = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
            );
            if let Some(p) = req.header("sec-websocket-protocol") {
                let first = p.split(',').next().unwrap_or_default().trim().to_string();
                head.push_str(&format!("Sec-WebSocket-Protocol: {first}\r\n"));
            }
            head.push_str("\r\n");
            s.write_all(head.as_bytes())?;
            s.flush()?;
            // Short: the game server wakes to send notifications.
            s.sock.set_read_timeout(Some(Duration::from_millis(200)))?;
            return upgrade(&mut s, std::mem::take(&mut buf), &req);
        }
        let resp = handler(&req);
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
            resp.status,
            reason(resp.status),
            resp.content_type,
            resp.body.len()
        )
        .into_bytes();
        out.extend_from_slice(&resp.body);
        s.write_all(&out)?;
        s.flush()?;
    }
}
