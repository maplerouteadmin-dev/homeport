//! `nn::ssl` (the `ssl` / `ssl:s` services): TLS on the game's own sockets,
//! with rustls. Offline (no online play), contexts are refused as before.
//!
//! The server's certificate is not checked against Nintendo's roots (no
//! Homeport server has one): `SWRC_ONLINE_PIN` (the SHA-256 of the server's
//! certificate, hex) pins it; without a pin any certificate is taken and its
//! fingerprint logged (bring-up).
//!
//! OpenCourse World mode (Super Mario Maker 2, `ocw.rs`) is different: the
//! Course World connection goes to the OCW domain and its certificate must
//! chain to a public root and match that name (no pin, no "any"); other
//! TLS connections are refused; the game's WebSocket upgrade request gets
//! the player's token (`ocw::rebuild_upgrade`).

use super::{Ctx, Reply, Service, unknown, write_out};
use crate::ipc::Request;
use crate::net::Net;
use crate::net::vsock::PollFd;
use parking_lot::Mutex;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// ResultNoConnection (module 123 is ssl).
pub const SSL_NO_CONNECTION: u32 = 123 | (208 << 9);
/// ResultIoWouldBlock
const SSL_WOULD_BLOCK: u32 = 123 | (204 << 9);
/// ResultIoTimeout
const SSL_TIMEOUT: u32 = 123 | (205 << 9);
/// Handshake failure (ResultInternalTlsFailure-like).
const SSL_HANDSHAKE_FAILED: u32 = 123 | (301 << 9);

/// How long a blocking handshake or read waits for the server.
const WAIT: Duration = Duration::from_secs(15);

/// Takes the server whose certificate matches the pin (or, unpinned, any).
#[derive(Debug)]
struct PinVerifier {
    pin: Option<String>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl ServerCertVerifier for PinVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        crate::net::log(format!("ssl: {server_name:?} presents certificate {fp}"));
        match &self.pin {
            Some(pin) if !pin.eq_ignore_ascii_case(&fp) => Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn client_config(alpn: Vec<Vec<u8>>) -> Option<Arc<ClientConfig>> {
    #[allow(deprecated)] // ring has no post-quantum key exchange; fine here
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinVerifier {
        pin: std::env::var("SWRC_ONLINE_PIN").ok().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()),
        provider: provider.clone(),
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = alpn;
    Some(Arc::new(config))
}

/// OpenCourse World: real certificate checks (the chain must end in one
/// of `roots`, the name must match), nothing else.
fn ocw_client_config(alpn: Vec<Vec<u8>>, roots: Arc<rustls::RootCertStore>) -> Option<Arc<ClientConfig>> {
    #[allow(deprecated)] // as client_config
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .ok()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn;
    Some(Arc::new(config))
}

fn read_in(ctx: &mut Ctx, req: &Request, i: usize) -> Vec<u8> {
    match req.in_buffer(i) {
        Some(b) if b.size > 0 => ctx.mem.read_vec(b.addr, b.size as usize).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn out_size(req: &Request, i: usize) -> usize {
    req.out_buffer(i).map(|b| b.size as usize).unwrap_or(0)
}

/// The root service.
pub struct Ssl {
    pub name: &'static str,
    pub net: Arc<Net>,
}

impl Service for Ssl {
    fn name(&self) -> &str {
        self.name
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateContext / CreateContextForSystem(SslVersion, pid) -> ISslContext
            0 | 100 if super::sdk::online() => Reply::ok().move_service(Box::new(SslContext {
                net: self.net.clone(),
                next_id: 1,
            })),
            0 | 100 => Reply::err(SSL_NO_CONNECTION),
            // GetContextCount
            1 => Reply::ok().u32(0),
            // GetCertificates / GetCertificateBufSize: no certificate store
            2 | 3 => Reply::err(SSL_NO_CONNECTION),
            // SetInterfaceVersion(u32) / SetDebugOption / ClearTls12FallbackFlag
            5 | 7 | 9 => Reply::ok(),
            // FlushSessionCache -> number of entries flushed
            6 => Reply::ok().u32(0),
            // SetThreadCoreMask
            101 => Reply::ok(),
            c => unknown(ctx, self.name, c),
        }
    }
}

struct SslContext {
    net: Arc<Net>,
    next_id: u64,
}

impl Service for SslContext {
    fn name(&self) -> &str {
        "ssl ISslContext"
    }
    fn call(&mut self, _ctx: &mut Ctx, req: &Request) -> Reply {
        match req.cmd {
            // CreateConnection -> ISslConnection
            2 => Reply::ok().move_service(Box::new(SslConnection {
                tls: Arc::new(Mutex::new(Tls::new(self.net.clone(), super::ocw::active().cloned()))),
            })),
            // GetConnectionCount
            3 => Reply::ok().u32(0),
            // ImportServerPki / ImportClientPki / RegisterInternalPki /
            // ImportCrl / ImportClientCertKeyPki -> an id (the certificates
            // themselves are not used: the server is pinned).
            4 | 5 | 8 | 10 | 12 => {
                self.next_id += 1;
                Reply::ok().u64(self.next_id)
            }
            // GetOption -> 0
            1 => Reply::ok().u32(0),
            // SetOption, removals, AddPolicyOid and the rest.
            _ => Reply::ok(),
        }
    }
}

/// One TLS connection on a guest socket.
struct Tls {
    net: Arc<Net>,
    fd: i32,
    host: String,
    blocking: bool,
    do_not_close: bool,
    verify: u32,
    alpn: Vec<Vec<u8>>,
    conn: Option<ClientConnection>,
    server_cert: Vec<u8>,
    closed: bool,
    /// OpenCourse World mode (SMM2), when on.
    ocw: Option<Arc<super::ocw::Ocw>>,
    /// OCW: the next write is the WebSocket upgrade request; the next read
    /// the server's answer to it (its status line is logged).
    ocw_upgrade: bool,
    ocw_answer: bool,
}

impl Tls {
    fn new(net: Arc<Net>, ocw: Option<Arc<super::ocw::Ocw>>) -> Self {
        Tls {
            net,
            fd: -1,
            host: String::new(),
            blocking: true,
            do_not_close: false,
            verify: 0,
            alpn: Vec::new(),
            conn: None,
            server_cert: Vec::new(),
            closed: false,
            ocw,
            ocw_upgrade: false,
            ocw_answer: false,
        }
    }

    /// Sends whatever rustls has to send.
    fn flush(&mut self) -> Result<(), u32> {
        let Some(conn) = self.conn.as_mut() else { return Err(SSL_NO_CONNECTION) };
        while conn.wants_write() {
            let mut out = Vec::new();
            conn.write_tls(&mut out).map_err(|_| SSL_NO_CONNECTION)?;
            let mut sent = 0;
            while sent < out.len() {
                match self.net.socks.send(&self.net, self.fd, &out[sent..], None) {
                    Ok(n) if n > 0 => sent += n as usize,
                    Ok(_) => return Err(SSL_NO_CONNECTION),
                    Err(e) if e == crate::net::vsock::errno::EAGAIN => std::thread::sleep(Duration::from_millis(2)),
                    Err(_) => return Err(SSL_NO_CONNECTION),
                }
            }
        }
        Ok(())
    }

    /// Feeds bytes from the socket to rustls: waits up to `wait` (None:
    /// only what is there). Ok(false) when nothing arrived.
    fn pump(&mut self, wait: Option<Duration>, exit: &AtomicBool) -> Result<bool, u32> {
        let data = match self.net.socks.try_recv(self.fd, 0x4000, 0) {
            Ok(Some((d, _))) => d,
            Ok(None) => match wait {
                None => return Ok(false),
                Some(t) => match self.net.socks.wait_recv(self.fd, 0x4000, 0, Some(t), exit) {
                    Ok((d, _)) => d,
                    Err(e) if e == crate::net::vsock::errno::EAGAIN || e == crate::net::vsock::errno::ETIMEDOUT => {
                        return Ok(false);
                    }
                    Err(_) => return Err(SSL_NO_CONNECTION),
                },
            },
            Err(e) if e == crate::net::vsock::errno::EAGAIN => return Ok(false),
            Err(_) => return Err(SSL_NO_CONNECTION),
        };
        if data.is_empty() {
            self.closed = true;
            return Ok(false);
        }
        let conn = self.conn.as_mut().ok_or(SSL_NO_CONNECTION)?;
        let mut rd = &data[..];
        while !rd.is_empty() {
            conn.read_tls(&mut rd).map_err(|_| SSL_NO_CONNECTION)?;
            if let Err(e) = conn.process_new_packets() {
                crate::net::log(format!("ssl: {}: {e}", self.host));
                let _ = self.flush();
                return Err(SSL_HANDSHAKE_FAILED);
            }
        }
        Ok(true)
    }

    fn handshake(&mut self, exit: &AtomicBool) -> Result<(), u32> {
        if self.conn.is_none() {
            let (name, config) = match &self.ocw {
                Some(ocw) => {
                    let Some(to) = ocw.config.tls_name(&self.host) else {
                        crate::net::log(format!("ssl: {}: refused (OpenCourse World mode: only {})", self.host, ocw.config.domain));
                        return Err(SSL_NO_CONNECTION);
                    };
                    crate::net::log(format!("ssl: {}: to {to}, certificate checked against public roots", self.host));
                    self.ocw_upgrade = true;
                    let name = ServerName::try_from(to).map_err(|_| SSL_NO_CONNECTION)?;
                    (name, ocw_client_config(self.alpn.clone(), ocw.roots.clone()).ok_or(SSL_NO_CONNECTION)?)
                }
                None => (
                    ServerName::try_from(self.host.clone()).map_err(|_| SSL_NO_CONNECTION)?,
                    client_config(self.alpn.clone()).ok_or(SSL_NO_CONNECTION)?,
                ),
            };
            self.conn = Some(ClientConnection::new(config, name).map_err(|_| SSL_NO_CONNECTION)?);
        }
        loop {
            self.flush()?;
            if !self.conn.as_ref().is_some_and(|c| c.is_handshaking()) {
                break;
            }
            if !self.pump(Some(WAIT), exit)? {
                crate::net::log(format!("ssl: {}: no answer during the handshake", self.host));
                return Err(if self.closed { SSL_NO_CONNECTION } else { SSL_TIMEOUT });
            }
        }
        if let Some(c) = self.conn.as_ref().and_then(|c| c.peer_certificates()).and_then(|c| c.first()) {
            self.server_cert = c.as_ref().to_vec();
        }
        crate::net::log(format!("ssl: {}: secure connection up", self.host));
        Ok(())
    }

    /// Plaintext ready now, if any.
    fn take(&mut self, max: usize) -> Option<Vec<u8>> {
        let conn = self.conn.as_mut()?;
        let mut buf = vec![0u8; max];
        match conn.reader().read(&mut buf) {
            Ok(n) => {
                buf.truncate(n);
                Some(buf)
            }
            Err(_) => None,
        }
    }

    fn read(&mut self, max: usize, exit: &AtomicBool) -> Result<Vec<u8>, u32> {
        loop {
            if let Some(d) = self.take(max) {
                if std::mem::take(&mut self.ocw_answer) {
                    match super::ocw::status_line(&d) {
                        Some(s) => crate::net::log(format!("ocw: the server answered: {s}")),
                        None => crate::net::log("ocw: the server's answer isn't HTTP".into()),
                    }
                }
                return Ok(d);
            }
            if self.closed {
                return Ok(Vec::new());
            }
            let wait = if self.blocking { Some(WAIT) } else { None };
            if !self.pump(wait, exit)? {
                if self.closed {
                    return Ok(Vec::new());
                }
                return Err(if self.blocking { SSL_TIMEOUT } else { SSL_WOULD_BLOCK });
            }
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, u32> {
        // OpenCourse World: the first write is the upgrade request, sent
        // with the token. The game is told its own length was written.
        let rebuilt = match (&self.ocw, std::mem::take(&mut self.ocw_upgrade)) {
            (Some(ocw), true) => match super::ocw::rebuild_upgrade(data, &ocw.config.domain, ocw.config.token()) {
                Some(r) => {
                    crate::net::log(format!(
                        "ocw: WebSocket upgrade sent with the token, Mod-Version {}, Game-Version {}",
                        super::ocw::MOD_VERSION,
                        super::ocw::GAME_VERSION
                    ));
                    self.ocw_answer = true;
                    Some(r)
                }
                None => {
                    crate::net::log(format!("ocw: the game's first write ({} bytes) isn't a WebSocket upgrade; sent as it is", data.len()));
                    None
                }
            },
            _ => None,
        };
        let conn = self.conn.as_mut().ok_or(SSL_NO_CONNECTION)?;
        conn.writer().write_all(rebuilt.as_deref().unwrap_or(data)).map_err(|_| SSL_NO_CONNECTION)?;
        self.flush()?;
        Ok(data.len())
    }
}

impl Drop for Tls {
    fn drop(&mut self) {
        if let Some(c) = self.conn.as_mut() {
            c.send_close_notify();
        }
        let _ = self.flush();
        if !self.do_not_close && self.fd >= 0 {
            let _ = self.net.socks.close(self.fd);
        }
    }
}

struct SslConnection {
    tls: Arc<Mutex<Tls>>,
}

impl Service for SslConnection {
    fn name(&self) -> &str {
        "ssl ISslConnection"
    }
    fn call(&mut self, ctx: &mut Ctx, req: &Request) -> Reply {
        let tls = self.tls.clone();
        match req.cmd {
            // SetSocketDescriptor(fd) -> fd the game keeps (-1: ssl owns it)
            0 => {
                let mut t = tls.lock();
                t.fd = req.arg_u32(0) as i32;
                let keep = if t.do_not_close { t.fd } else { -1 };
                Reply::ok().u32(keep as u32)
            }
            // SetHostName
            1 => {
                let b = read_in(ctx, req, 0);
                let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                let host = String::from_utf8_lossy(&b[..end]).into_owned();
                crate::net::log(format!("ssl: connection to {host}"));
                tls.lock().host = host;
                Reply::ok()
            }
            // SetVerifyOption / SetIoMode (1 blocking, 2 non-blocking)
            2 => {
                tls.lock().verify = req.arg_u32(0);
                Reply::ok()
            }
            3 => {
                tls.lock().blocking = req.arg_u32(0) != 2;
                Reply::ok()
            }
            // GetSocketDescriptor
            4 => Reply::ok().u32(tls.lock().fd as u32),
            // GetHostName
            5 => {
                let mut h = tls.lock().host.clone().into_bytes();
                h.push(0);
                match write_out(ctx, req, 0, &h) {
                    Ok(n) => Reply::ok().u32(n as u32),
                    Err(e) => Reply::err(e),
                }
            }
            // GetVerifyOption / GetIoMode
            6 => Reply::ok().u32(tls.lock().verify),
            7 => Reply::ok().u32(if tls.lock().blocking { 1 } else { 2 }),
            // DoHandshake / DoHandshakeGetServerCert
            8 | 9 => Reply::block(
                move |exit| {
                    let mut t = tls.lock();
                    t.handshake(exit).map(|_| t.server_cert.clone())
                },
                |ctx, r: Result<Vec<u8>, u32>, req| match r {
                    Ok(cert) if req.cmd == 9 => {
                        let n = write_out(ctx, req, 0, &cert).unwrap_or(0);
                        Reply::ok().u32(n as u32).u32(1)
                    }
                    Ok(_) => Reply::ok(),
                    Err(e) => Reply::err(e),
                },
            ),
            // Read(out) -> size (Peek is served as a read)
            10 | 13 => {
                let max = out_size(req, 0);
                Reply::block(
                    move |exit| tls.lock().read(max, exit),
                    |ctx, r: Result<Vec<u8>, u32>, req| match r {
                        Ok(d) => match write_out(ctx, req, 0, &d) {
                            Ok(n) => Reply::ok().u32(n as u32),
                            Err(e) => Reply::err(e),
                        },
                        Err(e) => Reply::err(e),
                    },
                )
            }
            // Write(in) -> size
            11 => {
                let data = read_in(ctx, req, 0);
                match tls.lock().write(&data) {
                    Ok(n) => Reply::ok().u32(n as u32),
                    Err(e) => Reply::err(e),
                }
            }
            // Pending -> bytes of plaintext ready
            12 => {
                let mut t = tls.lock();
                let n = t
                    .conn
                    .as_mut()
                    .and_then(|c| c.process_new_packets().ok())
                    .map(|s| s.plaintext_bytes_to_read())
                    .unwrap_or(0);
                Reply::ok().u32(n as u32)
            }
            // Poll(events, timeout ms) -> revents (POLLIN 1 when there is data)
            14 => {
                let events = req.arg_u32(0);
                let timeout = req.arg_u32(4) as i32;
                Reply::block(
                    move |exit| {
                        let mut t = tls.lock();
                        let ready = |t: &mut Tls| {
                            t.conn
                                .as_mut()
                                .and_then(|c| c.process_new_packets().ok())
                                .is_some_and(|s| s.plaintext_bytes_to_read() > 0)
                        };
                        if !ready(&mut t) {
                            let _ = t.pump(None, exit);
                        }
                        if !ready(&mut t) && timeout != 0 {
                            let fds = vec![PollFd { fd: t.fd, events: 1, revents: 0 }];
                            let net = t.net.clone();
                            drop(t);
                            let _ = net.socks.wait_poll(fds, timeout, exit);
                            t = tls.lock();
                            let _ = t.pump(None, exit);
                        }
                        let mut r = 0;
                        if ready(&mut t) || t.closed {
                            r |= events & 1;
                        }
                        r | (events & 4)
                    },
                    |_ctx, r: u32, _req| Reply::ok().u32(r),
                )
            }
            // GetNeededServerCertBufferSize
            16 => Reply::ok().u32(tls.lock().server_cert.len() as u32),
            // SetOption(bool value, u32 option): 0 DoNotCloseSocket
            22 => {
                if req.arg_u32(4) == 0 {
                    tls.lock().do_not_close = req.args.first().is_some_and(|&b| b != 0);
                }
                Reply::ok()
            }
            // GetOption -> bool
            23 => Reply::ok().u32(if req.arg_u32(0) == 0 { tls.lock().do_not_close as u32 } else { 0 }),
            // SetNextAlpnProto(in: length-prefixed list)
            26 => {
                let b = read_in(ctx, req, 0);
                let mut list = Vec::new();
                let mut i = 0;
                while i < b.len() {
                    let n = b[i] as usize;
                    if n == 0 || i + 1 + n > b.len() {
                        break;
                    }
                    list.push(b[i + 1..i + 1 + n].to_vec());
                    i += 1 + n;
                }
                tls.lock().alpn = list;
                Reply::ok()
            }
            // Session cache, renegotiation, cipher info and the rest.
            15 | 17..=21 | 24 | 25 | 27 => Reply::ok().u64(0),
            c => unknown(ctx, "ssl ISslConnection", c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_client_config() {
        assert!(client_config(vec![b"http/1.1".to_vec()]).is_some());
    }

    // ---- OpenCourse World: a fake OCW server with a certificate from a
    // test CA that only these tests trust.

    use crate::services::ocw::{self, Ocw};
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::{RootCertStore, ServerConfig, ServerConnection};

    struct TestPki {
        ca: CertificateDer<'static>,
        /// The server's chain and key, for `name`.
        chain: Vec<CertificateDer<'static>>,
        key: Vec<u8>,
    }

    fn pki(name: &str) -> TestPki {
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.distinguished_name.push(rcgen::DnType::CommonName, "Homeport OCW test CA");
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap().signed_by(&key, &ca, &ca_key).unwrap();
        TestPki { ca: ca.der().clone(), chain: vec![leaf.der().clone(), ca.der().clone()], key: key.serialize_der() }
    }

    fn server_config(p: &TestPki) -> Arc<ServerConfig> {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(p.key.clone()));
        Arc::new(
            ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(p.chain.clone(), key)
                .unwrap(),
        )
    }

    fn roots(ca: &CertificateDer<'static>) -> Arc<RootCertStore> {
        let mut r = RootCertStore::empty();
        r.add(ca.clone()).unwrap();
        Arc::new(r)
    }

    /// A handshake in memory (no sockets): Ok or rustls's complaint.
    fn handshake_in_memory(client: Arc<ClientConfig>, name: &str, server: Arc<ServerConfig>) -> Result<(), String> {
        let mut c = ClientConnection::new(client, ServerName::try_from(name.to_owned()).unwrap()).unwrap();
        let mut s = ServerConnection::new(server).unwrap();
        for _ in 0..20 {
            let mut buf = Vec::new();
            while c.wants_write() {
                c.write_tls(&mut buf).unwrap();
            }
            let mut rd = &buf[..];
            while !rd.is_empty() {
                s.read_tls(&mut rd).unwrap();
            }
            s.process_new_packets().map_err(|e| format!("server: {e}"))?;
            let mut buf = Vec::new();
            while s.wants_write() {
                s.write_tls(&mut buf).unwrap();
            }
            let mut rd = &buf[..];
            while !rd.is_empty() {
                c.read_tls(&mut rd).unwrap();
            }
            c.process_new_packets().map_err(|e| format!("client: {e}"))?;
            if !c.is_handshaking() && !s.is_handshaking() {
                return Ok(());
            }
        }
        Err("no end to the handshake".into())
    }

    #[test]
    fn ocw_certificates_are_really_checked() {
        let good = pki("server.example.test");
        let alpn = vec![b"http/1.1".to_vec()];
        // Trusted CA, right name: fine.
        let trusted = ocw_client_config(alpn.clone(), roots(&good.ca)).unwrap();
        handshake_in_memory(trusted.clone(), "server.example.test", server_config(&good)).unwrap();
        // The public roots don't know the test CA: refused.
        let public = ocw_client_config(alpn.clone(), Ocw::public_roots()).unwrap();
        let e = handshake_in_memory(public, "server.example.test", server_config(&good)).unwrap_err();
        assert!(e.contains("UnknownIssuer") || e.contains("certificate"), "{e}");
        // A trusted CA but another name: refused.
        let other = pki("evil.example.test");
        let e = handshake_in_memory(ocw_client_config(alpn.clone(), roots(&other.ca)).unwrap(), "server.example.test", server_config(&other))
            .unwrap_err();
        assert!(e.contains("NotValidForName") || e.contains("certificate"), "{e}");
        // A self-signed certificate (no CA): refused.
        let selfsigned = rcgen::generate_simple_self_signed(vec!["server.example.test".to_owned()]).unwrap();
        let p = TestPki {
            ca: selfsigned.cert.der().clone(),
            chain: vec![selfsigned.cert.der().clone()],
            key: selfsigned.key_pair.serialize_der(),
        };
        assert!(handshake_in_memory(ocw_client_config(alpn, Ocw::public_roots()).unwrap(), "server.example.test", server_config(&p)).is_err());
    }

    fn test_net() -> Arc<Net> {
        Net::new(
            crate::net::NetSettings { enabled: true, ip: Some(std::net::Ipv4Addr::LOCALHOST), peers: vec![], port: 0 },
            None,
            vec![],
        )
    }

    #[test]
    fn ocw_refuses_other_tls_connections() {
        let p = pki("server.example.test");
        let o = Arc::new(Ocw::new(ocw::tests::config(), roots(&p.ca)));
        for host in ["api.accounts.nintendo.com", "example.com", "g1234-lp1.s.n.srv.nintendo.net"] {
            let mut t = Tls::new(test_net(), Some(o.clone()));
            t.host = host.into();
            assert_eq!(t.handshake(&AtomicBool::new(false)), Err(SSL_NO_CONNECTION));
            assert!(t.conn.is_none());
        }
    }

    /// One connection to a fake OCW server on 127.0.0.1, through the
    /// game's socket layer and this service, as the game makes it. Returns
    /// what the server received (the upgrade request) or the handshake's
    /// result code.
    fn fake_ocw_session(ocw: Option<Arc<Ocw>>, served: &TestPki, host: &str) -> Result<(Vec<u8>, Vec<u8>), u32> {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = server_config(served);
        let thread = std::thread::spawn(move || -> Vec<u8> {
            let Ok((sock, _)) = listener.accept() else { return Vec::new() };
            sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut tls = rustls::StreamOwned::new(ServerConnection::new(server).unwrap(), sock);
            let mut got = Vec::new();
            let mut reader = std::io::BufReader::new(&mut tls);
            loop {
                let mut line = Vec::new();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => return got,
                    Ok(_) => {}
                }
                got.extend_from_slice(&line);
                if line == b"\r\n" {
                    break;
                }
            }
            drop(reader);
            let _ = tls.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n");
            let _ = tls.flush();
            got
        });
        let net = test_net();
        let fd = net.socks.socket(2, crate::net::vsock::SOCK_STREAM, 6).unwrap();
        let exit = AtomicBool::new(false);
        net.socks.connect(&net, fd, std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
        net.socks.wait_connected(fd, &exit).unwrap();
        let mut t = Tls::new(net.clone(), ocw);
        t.fd = fd;
        t.host = host.into();
        if let Err(e) = t.handshake(&exit) {
            drop(t);
            let _ = thread.join();
            return Err(e);
        }
        let game = ocw::tests::GAME_REQUEST;
        assert_eq!(t.write(game), Ok(game.len()));
        let answer = t.read(0x1000, &exit).unwrap_or_default();
        drop(t);
        Ok((thread.join().unwrap(), answer))
    }

    #[test]
    #[cfg_attr(windows, ignore = "opens a local port (firewall prompt on the shared PC): run in WSL")]
    fn fake_ocw_server_gets_the_token_header_over_a_checked_connection() {
        let p = pki("server.example.test");
        let o = Arc::new(Ocw::new(ocw::tests::config(), roots(&p.ca)));
        let (got, answer) = fake_ocw_session(Some(o.clone()), &p, "g22306d00-lp1.s.n.srv.nintendo.net").unwrap();
        let got = String::from_utf8(got).unwrap();
        assert!(got.starts_with("GET / HTTP/1.1\r\nHost: server.example.test\r\n"), "{got}");
        assert!(got.contains(&format!("\r\nNEX: {}\r\n", ocw::tests::TOKEN)));
        assert!(got.contains(&format!("\r\nMod-Version: {}\r\n", ocw::MOD_VERSION)));
        assert!(got.contains("\r\nGame-Version: 3.0.3\r\n"));
        assert!(got.contains("\r\nSec-WebSocket-Key: NEX\r\n"));
        assert!(!got.contains("Sec-WebSocket-Protocol"));
        assert!(answer.starts_with(b"HTTP/1.1 101"));
        // The token is in no log line.
        assert!(crate::net::log_tail().iter().all(|l| !l.contains(ocw::tests::TOKEN)));

        // The same server with a certificate the public roots don't know:
        // refused, nothing sent.
        let o = Arc::new(Ocw::new(ocw::tests::config(), Ocw::public_roots()));
        assert_eq!(fake_ocw_session(Some(o), &p, "g22306d00-lp1.s.n.srv.nintendo.net").unwrap_err(), SSL_HANDSHAKE_FAILED);

        // OCW mode off (any other game, Smash online): as before, the
        // request goes out untouched and no certificate rule changes.
        let (got, _) = fake_ocw_session(None, &p, "server.example.test").unwrap();
        assert_eq!(got, ocw::tests::GAME_REQUEST);
    }
}
