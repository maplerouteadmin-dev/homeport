//! OpenCourse World (OCW) for Super Mario Maker 2: Course World, Endless and
//! uploads against opencourse.world, a fan-run server not tied to Nintendo
//! or Homeport. Off unless Homeport starts SMM2 with the option on
//! (`SWRC_OCW_CONFIG`: the path of the player's own `ocw-config.json`, never
//! the token itself), and only for SMM2's program ID. Nothing in the game's
//! code changes; it is all done in the network services:
//!
//! - Names (`online.rs`): the game's Course World host
//!   (`g22306d00-lp1.s.n.srv.nintendo.net`) resolves to OCW's address; the
//!   OCW domain (and names under it) resolve as usual; every other name,
//!   Nintendo's included, resolves to nothing.
//! - Sockets (`vsock.rs`): only OCW's addresses (and the local network, as
//!   offline) may be reached.
//! - TLS (`ssl.rs`): the Course World connection is made to the OCW domain
//!   (SNI and the certificate check), with REAL certificate checks against
//!   Mozilla's roots and the host name: no pin, no "any certificate". Any
//!   other TLS connection is refused.
//! - The first thing the game writes on that connection is its WebSocket
//!   upgrade request. It is rebuilt in the form OCW's server expects: the
//!   game's own path and `Sec-WebSocket-Key` (so the server's
//!   `Sec-WebSocket-Accept` still matches), `Host:` the OCW domain, the token
//!   in a header named after the game's `Sec-WebSocket-Protocol` value, then
//!   `Mod-Version` and `Game-Version`.
//!
//! The token never goes into a log: `redact` takes it out of every network
//! log line, and Homeport takes it out of problem reports.

use parking_lot::Mutex;
use rustls::RootCertStore;
use std::net::Ipv4Addr;
use std::sync::{Arc, OnceLock};

/// Super Mario Maker 2.
pub const SMM2: u64 = 0x0100_9B90_006D_C000;

/// What Homeport says it is in the handshake's `Mod-Version` header.
/// Honest: Homeport, not OCW's own client mod (which sends its version
/// number, "0.3" in its v0.3 package). The one place to change it if OCW's
/// server wants something else.
pub const MOD_VERSION: &str = concat!("Homeport-", env!("CARGO_PKG_VERSION"));

/// The network service account ID the game is given in OCW mode. OCW's own
/// console client answers this one value for every player (OCW tells players
/// apart by the token); the game keys "this is my Maker" on it.
pub const ACCOUNT_ID: u64 = 0xCAFE;

/// The game version the handshake reports (Homeport supports 3.0.3 only).
pub const GAME_VERSION: &str = "3.0.3";

/// The game's Course World host: `g22306d00-%.s.n.srv.nintendo.net`, `%`
/// made `lp1` by nsd.
const COURSE_HOST_PREFIX: &str = "g22306d00-";
const COURSE_HOST_SUFFIX: &str = ".s.n.srv.nintendo.net";

/// What the player's `ocw-config.json` holds.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    /// The server's host name, lower case (`server.opencourse.world`).
    pub domain: String,
    token: String,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config").field("domain", &self.domain).field("token", &"<set>").finish()
    }
}

/// A host name as DNS has it: letters, digits, dashes, dots, two labels at
/// least.
pub fn valid_domain(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 253
        && d.split('.').count() >= 2
        && d.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// A token that can go into a header line as it is: visible ASCII, no
/// spaces or line breaks (nothing that could add a header of its own).
fn valid_token(t: &str) -> bool {
    (8..=256).contains(&t.len()) && t.bytes().all(|c| c.is_ascii_graphic())
}

impl Config {
    /// Reads `{"domain": "...", "token": "..."}`. An error never holds the
    /// token.
    pub fn parse(text: &str) -> Result<Config, String> {
        let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|_| "it isn't an ocw-config.json file (not JSON)".to_owned())?;
        let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.trim().to_owned());
        let domain = field("domain").ok_or("it has no \"domain\"")?.to_ascii_lowercase();
        let token = field("token").ok_or("it has no \"token\"")?;
        if !valid_domain(&domain) {
            return Err("its \"domain\" isn't a server name".into());
        }
        if !valid_token(&token) {
            return Err("its \"token\" doesn't look like one".into());
        }
        Ok(Config { domain, token })
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Whether `host` is the OCW domain or a name under it.
    pub fn is_ocw_name(&self, host: &str) -> bool {
        let h = host.trim_end_matches('.').to_ascii_lowercase();
        h == self.domain || h.ends_with(&format!(".{}", self.domain))
    }

    /// The server name a TLS connection to `host` is made to: the OCW domain
    /// for the game's Course World host, OCW's own names as they are; None
    /// (refused) for everything else.
    pub fn tls_name(&self, host: &str) -> Option<String> {
        if is_course_host(host) {
            Some(self.domain.clone())
        } else if self.is_ocw_name(host) {
            Some(host.trim_end_matches('.').to_ascii_lowercase())
        } else {
            None
        }
    }
}

/// Whether `host` is the game's Course World server name.
pub fn is_course_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.starts_with(COURSE_HOST_PREFIX) && h.ends_with(COURSE_HOST_SUFFIX)
}

/// The game's WebSocket upgrade request, rebuilt for OCW. None when `req`
/// isn't one whole upgrade request (it is then sent as it is, and the
/// server will turn it away for having no token).
pub fn rebuild_upgrade(req: &[u8], domain: &str, token: &str) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(req).ok()?;
    let head = text.strip_suffix("\r\n\r\n")?;
    if head.contains("\r\n\r\n") {
        return None;
    }
    let mut lines = head.split("\r\n");
    let mut parts = lines.next()?.split(' ');
    let (method, path, version) = (parts.next()?, parts.next()?, parts.next()?);
    if method != "GET" || version != "HTTP/1.1" || parts.next().is_some() || !path.starts_with('/') {
        return None;
    }
    let (mut upgrade, mut key, mut protocol) = (false, None, None);
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
            "sec-websocket-key" => key = Some(value),
            "sec-websocket-protocol" => protocol = Some(value),
            _ => {}
        }
    }
    let key = key.filter(|k| !k.is_empty() && k.bytes().all(|c| c.is_ascii_graphic()))?;
    // The token rides in a header named after the protocol (as OCW's own
    // client sends it): that has to be a header name.
    let protocol =
        protocol.filter(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)))?;
    if !upgrade {
        return None;
    }
    Some(
        format!(
            "GET {path} HTTP/1.1\r\nHost: {domain}\r\nUpgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n{protocol}: {token}\r\nMod-Version: {MOD_VERSION}\r\nGame-Version: {GAME_VERSION}\r\n\r\n"
        )
        .into_bytes(),
    )
}

/// The status line of the server's answer to the upgrade, for the log
/// (`HTTP/1.1 101 Switching Protocols`, or why it turned the game away).
pub fn status_line(answer: &[u8]) -> Option<String> {
    let line = answer.split(|&b| b == b'\n').next()?;
    let line = String::from_utf8_lossy(line).trim().to_owned();
    line.starts_with("HTTP/").then(|| line.chars().take(120).collect())
}

/// OCW mode while SMM2 plays.
pub struct Ocw {
    pub config: Config,
    /// The certificates a server's chain must end in.
    pub roots: Arc<RootCertStore>,
    /// Addresses the OCW names resolved to: the ones the game may reach.
    ips: Mutex<Vec<Ipv4Addr>>,
}

impl Ocw {
    pub fn new(config: Config, roots: Arc<RootCertStore>) -> Ocw {
        Ocw { config, roots, ips: Mutex::new(Vec::new()) }
    }

    /// Mozilla's roots (webpki-roots): the same on Windows and Linux.
    pub fn public_roots() -> Arc<RootCertStore> {
        Arc::new(RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() })
    }

    /// Looks `host` up in OCW mode (see the module's text); `lookup` is DNS.
    pub fn resolve(&self, host: &str, lookup: impl Fn(&str) -> Vec<Ipv4Addr>) -> Vec<Ipv4Addr> {
        let name = if is_course_host(host) {
            self.config.domain.clone()
        } else if self.config.is_ocw_name(host) {
            host.trim_end_matches('.').to_ascii_lowercase()
        } else {
            crate::net::log(format!("ocw: {host} is not looked up (OpenCourse World mode: only {} is)", self.config.domain));
            return Vec::new();
        };
        let found: Vec<Ipv4Addr> =
            lookup(&name).into_iter().filter(|ip| !ip.is_unspecified() && !ip.is_broadcast()).collect();
        if found.is_empty() {
            crate::net::log(format!("ocw: {name} has no address (no internet?)"));
        }
        let mut ips = self.ips.lock();
        for ip in &found {
            if !ips.contains(ip) {
                ips.push(*ip);
            }
        }
        // A few old ones stay allowed: a session may still use one.
        let n = ips.len();
        if n > 32 {
            ips.drain(..n - 32);
        }
        found
    }

    /// Whether the game may reach `ip`: an address an OCW name gave.
    pub fn allows(&self, ip: Ipv4Addr) -> bool {
        self.ips.lock().contains(&ip)
    }

    /// `line` without the token.
    pub fn redact(&self, line: &str) -> String {
        line.replace(self.config.token(), "[OCW token removed]")
    }
}

static STATE: OnceLock<Option<Arc<Ocw>>> = OnceLock::new();

/// Turns OCW mode on for this process when the program is SMM2 and Homeport
/// gave a config file that reads (`SWRC_OCW_CONFIG`). Once, after the
/// program is loaded; later calls change nothing.
pub fn init(program_id: u64) {
    STATE.get_or_init(|| {
        let path = std::env::var_os("SWRC_OCW_CONFIG").filter(|p| !p.is_empty())?;
        if program_id != SMM2 {
            crate::net::log("ocw: OpenCourse World is for Super Mario Maker 2 only; left off".into());
            return None;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                crate::net::log(format!("ocw: the ocw-config.json can't be read ({}); playing offline", e.kind()));
                return None;
            }
        };
        match Config::parse(&text) {
            Ok(config) => {
                crate::net::log(format!(
                    "ocw: on: Course World against {} (certificate checked against public roots; Mod-Version {MOD_VERSION}, Game-Version {GAME_VERSION})",
                    config.domain
                ));
                // Course World's Maker avatar is a Mii from the console's
                // database (made in the Mii editor, an applet there is none
                // of here): it holds one made from the Homeport profile
                // playing, as for Mario Golf (mii.rs).
                super::mii::set_profile_mii(true);
                Some(Arc::new(Ocw::new(config, Ocw::public_roots())))
            }
            Err(e) => {
                crate::net::log(format!("ocw: the ocw-config.json can't be used: {e}; playing offline"));
                None
            }
        }
    });
}

/// OCW mode, when on.
pub fn active() -> Option<&'static Arc<Ocw>> {
    STATE.get().and_then(Option::as_ref)
}

/// `line` without the token (unchanged when OCW mode is off).
pub fn redact(line: String) -> String {
    match active() {
        Some(o) if line.contains(o.config.token()) => o.redact(&line),
        _ => line,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    pub(crate) fn config() -> Config {
        Config::parse(&format!(r#"{{ "domain": "Server.Example.test", "token": "{TOKEN}" }}"#)).unwrap()
    }

    #[test]
    fn reads_the_config_and_never_shows_the_token() {
        let c = config();
        assert_eq!(c.domain, "server.example.test");
        assert_eq!(c.token(), TOKEN);
        assert!(!format!("{c:?}").contains(TOKEN));
        for bad in [
            "not json".to_owned(),
            r#"{"domain": "x.test"}"#.to_owned(),
            format!(r#"{{"token": "{TOKEN}"}}"#),
            format!(r#"{{"domain": "https://x.test/", "token": "{TOKEN}"}}"#),
            format!(r#"{{"domain": "localhost", "token": "{TOKEN}"}}"#),
            r#"{"domain": "x.test", "token": "abcdefgh\r\nEvil: 1"}"#.to_owned(),
            r#"{"domain": "x.test", "token": "has space in it"}"#.to_owned(),
        ] {
            let e = Config::parse(&bad).unwrap_err();
            assert!(!e.contains(TOKEN), "{e}");
        }
        // A byte order mark (Notepad) is fine.
        assert!(Config::parse(&format!("\u{feff}{{\"domain\":\"a.b\",\"token\":\"{TOKEN}\"}}")).is_ok());
    }

    #[test]
    fn names_go_to_ocw_only() {
        let o = Ocw::new(config(), Ocw::public_roots());
        let lookup = |n: &str| {
            if n == "server.example.test" { vec![Ipv4Addr::new(203, 0, 113, 7)] } else { vec![Ipv4Addr::new(198, 51, 100, 1)] }
        };
        assert_eq!(o.resolve("g22306d00-lp1.s.n.srv.nintendo.net", lookup), vec![Ipv4Addr::new(203, 0, 113, 7)]);
        assert!(o.allows(Ipv4Addr::new(203, 0, 113, 7)));
        assert!(o.resolve("nncs1-lp1.n.n.srv.nintendo.net", lookup).is_empty());
        assert!(o.resolve("accounts.nintendo.com", lookup).is_empty());
        assert!(o.resolve("example.com", lookup).is_empty());
        assert!(o.resolve("server.example.test.evil.com", lookup).is_empty());
        assert!(!o.allows(Ipv4Addr::new(198, 51, 100, 1)));
        assert_eq!(o.resolve("cdn.server.example.test", lookup), vec![Ipv4Addr::new(198, 51, 100, 1)]);
        assert!(o.allows(Ipv4Addr::new(198, 51, 100, 1)));
    }

    #[test]
    fn tls_goes_to_the_ocw_domain_only() {
        let c = config();
        assert_eq!(c.tls_name("g22306d00-lp1.s.n.srv.nintendo.net").as_deref(), Some("server.example.test"));
        assert_eq!(c.tls_name("server.example.test").as_deref(), Some("server.example.test"));
        assert_eq!(c.tls_name("g1234-lp1.s.n.srv.nintendo.net"), None);
        assert_eq!(c.tls_name("api.accounts.nintendo.com"), None);
    }

    pub(crate) const GAME_REQUEST: &[u8] = b"GET / HTTP/1.1\r\nHost: g22306d00-lp1.s.n.srv.nintendo.net\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: NEX\r\nSec-WebSocket-Protocol: NEX\r\nSec-WebSocket-Version: 13\r\n\r\n";

    #[test]
    fn the_upgrade_request_carries_the_token() {
        let r = String::from_utf8(rebuild_upgrade(GAME_REQUEST, "server.example.test", TOKEN).unwrap()).unwrap();
        assert_eq!(
            r,
            format!(
                "GET / HTTP/1.1\r\nHost: server.example.test\r\nUpgrade: websocket\r\nConnection: upgrade\r\nSec-WebSocket-Key: NEX\r\nSec-WebSocket-Version: 13\r\nNEX: {TOKEN}\r\nMod-Version: {MOD_VERSION}\r\nGame-Version: 3.0.3\r\n\r\n"
            )
        );
        assert!(MOD_VERSION.starts_with("Homeport-"));
    }

    #[test]
    fn other_writes_are_left_alone() {
        for other in [
            &b"\x82\x05hello"[..],
            b"GET / HTTP/1.1\r\nHost: x\r\n",
            b"POST / HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: k\r\nSec-WebSocket-Protocol: NEX\r\n\r\n",
            b"GET / HTTP/1.1\r\nSec-WebSocket-Key: k\r\nSec-WebSocket-Protocol: NEX\r\n\r\n",
            b"GET / HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: k\r\n\r\n",
            b"GET / HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: k\r\nSec-WebSocket-Protocol: a b\r\n\r\n",
            b"GET / HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: k\r\nSec-WebSocket-Protocol: NEX\r\n\r\nGET / HTTP/1.1\r\n\r\n",
        ] {
            assert_eq!(rebuild_upgrade(other, "server.example.test", TOKEN), None, "{}", String::from_utf8_lossy(other));
        }
    }

    #[test]
    fn redacts_the_token_and_reads_status_lines() {
        let o = Ocw::new(config(), Ocw::public_roots());
        let line = o.redact(&format!("sent NEX: {TOKEN} and {TOKEN}"));
        assert!(!line.contains(TOKEN));
        assert!(line.contains("[OCW token removed]"));
        assert_eq!(
            status_line(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n").as_deref(),
            Some("HTTP/1.1 101 Switching Protocols")
        );
        assert_eq!(status_line(b"\x81\x02hi"), None);
    }

    #[test]
    fn mozilla_roots_are_there() {
        assert!(Ocw::public_roots().len() > 100);
    }
}
