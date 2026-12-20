//! The shared warm-up list service (`swrc-warmshare`): players who opt in
//! send the pipeline keys their games built and get back every key other
//! players' games built for the same game build (the format:
//! `swrc_profiles::warmshare`).
//!
//! Separate from the online play server: that one runs in a player's home
//! for friends, with its own certificate; this one is one service for
//! everyone. It speaks plain HTTP on the address given (by default this
//! computer only) and is meant to sit behind a web server that adds HTTPS
//! (`--behind-proxy`: the player's address is then the proxy's
//! X-Forwarded-For).
//!
//! What it keeps: per game build, the confirmed keys, and the keys seen
//! from fewer than `min_uploaders` players with those players' uploader ids
//! (random numbers, one per install and game) until enough have sent them.
//! A key is served only once that many distinct uploaders sent it, so one
//! broken or junk-sending client can't put keys in everyone's list. No
//! addresses are written anywhere: the rate limiter remembers each address
//! for its window (ten minutes) in memory only, and the log never names one.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swrc_profiles::warmshare::{FORMAT, MAX_UPLOAD_BYTES, Shared, Upload, valid_game};

/// How the service runs.
#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    pub data: PathBuf,
    /// Distinct uploaders a key needs before it is served.
    pub min_uploaders: usize,
    /// Take the player's address from X-Forwarded-For (only from a proxy
    /// on this computer, or at one of `trusted_proxies`).
    pub behind_proxy: bool,
    /// Proxy addresses besides this computer's own (a proxy in another
    /// container) whose X-Forwarded-For is believed.
    pub trusted_proxies: Vec<IpAddr>,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Keys waiting for more uploaders, per game build (the oldest go when
    /// full).
    pub max_pending: usize,
    /// Confirmed keys per game build (no more are added when full).
    pub max_confirmed: usize,
    /// Per address and rate window.
    pub downloads_per_window: u32,
    pub uploads_per_window: u32,
    pub window: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_pending: 100_000,
            max_confirmed: 100_000,
            downloads_per_window: 60,
            uploads_per_window: 6,
            window: Duration::from_secs(600),
        }
    }
}

/// The part of an uploader id kept (64 bits: plenty to tell players apart).
fn short_id(uploader: &str) -> String {
    uploader[..16].to_string()
}

#[derive(Default)]
struct Game {
    confirmed: Vec<String>,
    confirmed_set: HashSet<String>,
    /// Key -> (uploader ids, order seen).
    pending: HashMap<String, (Vec<String>, u64)>,
    seq: u64,
    /// The served list, gzip-compressed and plain, made when first asked.
    served: Option<(Vec<u8>, Vec<u8>)>,
    dirty: bool,
}

/// What an upload did.
#[derive(Debug, PartialEq, Eq)]
pub struct Added {
    /// Keys new to the pending list or given one more uploader.
    pub counted: usize,
    /// Keys that reached the threshold with this upload.
    pub confirmed: usize,
}

/// Every game build's keys.
pub struct Pool {
    games: HashMap<(String, String), Game>,
    min_uploaders: usize,
    limits: Limits,
    data: Option<PathBuf>,
}

impl Pool {
    pub fn new(min_uploaders: usize, limits: Limits, data: Option<PathBuf>) -> Pool {
        Pool { games: HashMap::new(), min_uploaders: min_uploaders.max(1), limits, data }
    }

    fn file(data: &Path, title: &str, build: &str) -> PathBuf {
        // Both checked hex (valid_game) before they get here.
        data.join(format!("{title}_{build}.json"))
    }

    fn game(&mut self, title: &str, build: &str) -> &mut Game {
        let id = (title.to_string(), build.to_string());
        if !self.games.contains_key(&id) {
            let g = self.data.as_deref().map(|d| load(&Self::file(d, title, build))).unwrap_or_default();
            self.games.insert(id.clone(), g);
        }
        self.games.get_mut(&id).unwrap()
    }

    /// Counts an upload's keys (already checked: `Upload::parse`).
    pub fn add(&mut self, u: &Upload) -> Added {
        let (min, limits) = (self.min_uploaders, self.limits);
        let who = short_id(&u.uploader);
        let g = self.game(&u.title, &u.build);
        let mut added = Added { counted: 0, confirmed: 0 };
        for k in &u.keys {
            if g.confirmed_set.contains(k) {
                continue;
            }
            g.seq += 1;
            let seq = g.seq;
            let entry = g.pending.entry(k.clone()).or_insert_with(|| (Vec::new(), seq));
            if entry.0.contains(&who) {
                continue;
            }
            entry.0.push(who.clone());
            added.counted += 1;
            if entry.0.len() >= min {
                g.pending.remove(k);
                if g.confirmed.len() < limits.max_confirmed {
                    g.confirmed.push(k.clone());
                    g.confirmed_set.insert(k.clone());
                    added.confirmed += 1;
                }
            }
        }
        if g.pending.len() > limits.max_pending {
            // The oldest tenth goes.
            let mut order: Vec<u64> = g.pending.values().map(|(_, s)| *s).collect();
            order.sort_unstable();
            let cut = order[(g.pending.len() - limits.max_pending + limits.max_pending / 10).min(order.len() - 1)];
            g.pending.retain(|_, (_, s)| *s > cut);
        }
        if added.counted > 0 {
            g.dirty = true;
        }
        if added.confirmed > 0 {
            g.served = None;
        }
        added
    }

    /// The served list: (gzip, plain) JSON.
    pub fn served(&mut self, title: &str, build: &str) -> (Vec<u8>, Vec<u8>) {
        let g = self.game(title, build);
        if g.served.is_none() {
            let plain = Shared { title: title.into(), build: build.into(), keys: g.confirmed.clone() }.to_json().into_bytes();
            let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            let _ = z.write_all(&plain);
            g.served = Some((z.finish().unwrap_or_default(), plain));
        }
        g.served.clone().unwrap()
    }

    /// Writes the game builds that changed.
    pub fn save(&mut self) {
        let Some(data) = self.data.clone() else { return };
        for ((title, build), g) in self.games.iter_mut().filter(|(_, g)| g.dirty) {
            let mut pending: Vec<(&String, &(Vec<String>, u64))> = g.pending.iter().collect();
            pending.sort_by_key(|(_, (_, s))| *s);
            let v = serde_json::json!({
                "format": FORMAT,
                "confirmed": g.confirmed.iter().filter_map(|k| serde_json::from_str::<serde_json::Value>(k).ok()).collect::<Vec<_>>(),
                "pending": pending.iter().filter_map(|(k, (ids, _))| Some(serde_json::json!([serde_json::from_str::<serde_json::Value>(k).ok()?, ids]))).collect::<Vec<_>>(),
            });
            let path = Self::file(&data, title, build);
            let tmp = path.with_extension("json.new");
            if std::fs::write(&tmp, v.to_string()).is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                g.dirty = false;
            }
        }
    }
}

/// A game build's file (missing or unreadable: empty). Keys are checked
/// again on the way in.
fn load(path: &Path) -> Game {
    let mut g = Game::default();
    let Ok(text) = std::fs::read_to_string(path) else { return g };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { return g };
    let canon = |k: &serde_json::Value| swrc_profiles::warmshare::canonical_key(k).map(|k| k.to_string());
    for k in v.get("confirmed").and_then(|c| c.as_array()).into_iter().flatten().filter_map(canon) {
        if g.confirmed_set.insert(k.clone()) {
            g.confirmed.push(k);
        }
    }
    for p in v.get("pending").and_then(|c| c.as_array()).into_iter().flatten() {
        let (Some(k), Some(ids)) = (p.get(0).and_then(canon), p.get(1).and_then(|i| i.as_array())) else { continue };
        let ids: Vec<String> = ids.iter().filter_map(|i| i.as_str()).filter(|i| i.len() == 16).map(str::to_owned).collect();
        if !g.confirmed_set.contains(&k) {
            g.seq += 1;
            g.pending.insert(k, (ids, g.seq));
        }
    }
    g
}

/// Requests per address, for one window, in memory only.
pub struct RateLimiter {
    seen: HashMap<IpAddr, (Instant, u32, u32)>,
    limits: Limits,
}

impl RateLimiter {
    pub fn new(limits: Limits) -> Self {
        RateLimiter { seen: HashMap::new(), limits }
    }

    /// IPv6 addresses by their /64 (one home or machine).
    fn bucket(ip: IpAddr) -> IpAddr {
        match ip {
            IpAddr::V6(v6) => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
            v4 => v4,
        }
    }

    /// Whether this request may go ahead (and counts it).
    pub fn allow(&mut self, ip: IpAddr, upload: bool, now: Instant) -> bool {
        let window = self.limits.window;
        // Forgotten as soon as their window is over.
        if self.seen.len() > 1000 {
            self.seen.retain(|_, (start, _, _)| now.duration_since(*start) < window);
        }
        let e = self.seen.entry(Self::bucket(ip)).or_insert((now, 0, 0));
        if now.duration_since(e.0) >= window {
            *e = (now, 0, 0);
        }
        let (count, most) = if upload { (&mut e.2, self.limits.uploads_per_window) } else { (&mut e.1, self.limits.downloads_per_window) };
        if *count >= most {
            return false;
        }
        *count += 1;
        true
    }

    pub fn remembered(&self) -> usize {
        self.seen.len()
    }
}

/// An answer: status, body, gzip-compressed or not.
pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub gzip: bool,
}

impl Reply {
    fn text(status: u16, t: &str) -> Reply {
        Reply { status, body: format!("{t}\n").into_bytes(), gzip: false }
    }
}

/// The game build a path names (`/warm/v1/{title}/{build}`), if valid.
fn game_of(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix(&format!("/warm/v{FORMAT}/"))?;
    let (title, build) = rest.split_once('/')?;
    valid_game(title, build).then(|| (title.to_string(), build.to_string()))
}

/// Answers one request (`ip`: whose, for the rate limiter only).
pub fn handle(pool: &Mutex<Pool>, limiter: &Mutex<RateLimiter>, ip: IpAddr, method: &str, path: &str, accepts_gzip: bool, body: &[u8]) -> Reply {
    if method == "GET" && path == "/" {
        return Reply::text(200, "swrc-warmshare");
    }
    let Some((title, build)) = game_of(path) else { return Reply::text(404, "not a supported game build") };
    let upload = match method {
        "GET" => false,
        "POST" => true,
        _ => return Reply::text(405, "GET or POST"),
    };
    if !limiter.lock().unwrap().allow(ip, upload, Instant::now()) {
        return Reply::text(429, "too many requests: try later");
    }
    if !upload {
        let (z, plain) = pool.lock().unwrap().served(&title, &build);
        return if accepts_gzip { Reply { status: 200, body: z, gzip: true } } else { Reply { status: 200, body: plain, gzip: false } };
    }
    let u = match Upload::parse(body) {
        Ok(u) => u,
        Err(e) => return Reply::text(400, &e),
    };
    if u.title != title || u.build != build {
        return Reply::text(400, "for another game build");
    }
    let added = pool.lock().unwrap().add(&u);
    crate::log(format!("{title} {build}: {} keys sent, {} counted, {} confirmed", u.keys.len(), added.counted, added.confirmed));
    Reply {
        status: 200,
        body: serde_json::json!({ "counted": added.counted, "confirmed": added.confirmed }).to_string().into_bytes(),
        gzip: false,
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Error",
    }
}

const MAX_HEAD: usize = 16 << 10;
const MAX_CONNECTIONS: usize = 64;

/// Reads one HTTP/1.1 request (Content-Length bodies, size-limited).
/// Returns (method, path, headers, body) or the status to refuse it with.
fn read_request(s: &mut TcpStream) -> Result<(String, String, Vec<(String, String)>, Vec<u8>), u16> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEAD {
            return Err(413);
        }
        let mut chunk = [0u8; 4096];
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(0),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().split('?').next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))).collect();
    if headers.iter().any(|(k, v)| k == "transfer-encoding" && !v.eq_ignore_ascii_case("identity")) {
        return Err(400);
    }
    let len = match headers.iter().find(|(k, _)| k == "content-length") {
        Some((_, v)) => v.parse::<usize>().map_err(|_| 400u16)?,
        None => 0,
    };
    if len > MAX_UPLOAD_BYTES {
        return Err(413);
    }
    let mut body = buf[head_end + 4..].to_vec();
    if body.len() > len {
        return Err(400);
    }
    let mut rest = vec![0u8; len - body.len()];
    s.read_exact(&mut rest).map_err(|_| 0u16)?;
    body.extend_from_slice(&rest);
    Ok((method, path, headers, body))
}

fn write_reply(s: &mut TcpStream, r: &Reply) {
    let enc = if r.gzip { "Content-Encoding: gzip\r\n" } else { "" };
    let ctype = if r.status == 200 { "application/json" } else { "text/plain; charset=utf-8" };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {ctype}\r\n{enc}Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        r.status,
        reason(r.status),
        r.body.len()
    );
    let _ = s.write_all(head.as_bytes());
    let _ = s.write_all(&r.body);
    let _ = s.flush();
}

/// The player's address: the connection's, or with `behind_proxy` the last
/// X-Forwarded-For entry a trusted proxy (this computer's, or one of
/// `trusted`) added.
fn client_ip(peer: IpAddr, headers: &[(String, String)], behind_proxy: bool, trusted: &[IpAddr]) -> IpAddr {
    if behind_proxy && (peer.is_loopback() || trusted.contains(&peer)) {
        if let Some(ip) = headers
            .iter()
            .find(|(k, _)| k == "x-forwarded-for")
            .and_then(|(_, v)| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
        {
            return ip;
        }
    }
    peer
}

static OPEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Runs the service until the process ends.
pub fn run(config: Config) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data)?;
    let pool = Arc::new(Mutex::new(Pool::new(config.min_uploaders, config.limits, Some(config.data.clone()))));
    let limiter = Arc::new(Mutex::new(RateLimiter::new(config.limits)));
    // Changes are written every few seconds, not per upload.
    {
        let pool = pool.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(10));
                pool.lock().unwrap().save();
            }
        });
    }
    let listener = TcpListener::bind(config.listen)?;
    crate::log(format!("shared warm-up lists on http://{} (keys served after {} uploaders)", config.listen, config.min_uploaders.max(1)));
    for conn in listener.incoming() {
        let Ok(mut conn) = conn else { continue };
        use std::sync::atomic::Ordering;
        if OPEN.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            OPEN.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (pool, limiter, behind_proxy, trusted) = (pool.clone(), limiter.clone(), config.behind_proxy, config.trusted_proxies.clone());
        std::thread::spawn(move || {
            let _ = conn.set_read_timeout(Some(Duration::from_secs(20)));
            let _ = conn.set_write_timeout(Some(Duration::from_secs(20)));
            if let Ok(peer) = conn.peer_addr() {
                match read_request(&mut conn) {
                    Ok((method, path, headers, body)) => {
                        let ip = client_ip(peer.ip(), &headers, behind_proxy, &trusted);
                        let gzip = headers.iter().any(|(k, v)| k == "accept-encoding" && v.to_ascii_lowercase().contains("gzip"));
                        let reply = handle(&pool, &limiter, ip, &method, &path, gzip, &body);
                        write_reply(&mut conn, &reply);
                    }
                    Err(0) => {}
                    Err(status) => write_reply(&mut conn, &Reply::text(status, "refused")),
                }
            }
            OPEN.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SHIELD: &str = "01008db008c2c000";
    const BUILD: &str = "A16802625E7826BF83B6F9708E475B912A9AB7DF";

    fn key(n: u32) -> String {
        json!({"a":[[0,0,106,0]],"atc":false,"b":[[1,2,6,1,2,1,1,15]],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":[format!("vs_{n:024x}")],"sc":129,"st":[[0,false]],"tc":2}).to_string()
    }

    fn upload(who: char, keys: &[u32]) -> Upload {
        Upload { title: SHIELD.into(), build: BUILD.into(), uploader: who.to_string().repeat(64), keys: keys.iter().map(|n| key(*n)).collect() }
    }

    fn served(p: &mut Pool) -> Vec<String> {
        let (_, plain) = p.served(SHIELD, BUILD);
        Shared::parse(&plain, SHIELD, BUILD).unwrap().keys
    }

    #[test]
    fn keys_are_served_only_after_two_uploaders() {
        let mut p = Pool::new(2, Limits::default(), None);
        assert_eq!(p.add(&upload('a', &[1, 2])), Added { counted: 2, confirmed: 0 });
        assert!(served(&mut p).is_empty());
        // The same uploader again counts for nothing.
        assert_eq!(p.add(&upload('a', &[1, 2])), Added { counted: 0, confirmed: 0 });
        assert!(served(&mut p).is_empty());
        assert_eq!(p.add(&upload('b', &[2, 3])), Added { counted: 2, confirmed: 1 });
        assert_eq!(served(&mut p), vec![key(2)]);
        // Confirmed keys aren't counted again.
        assert_eq!(p.add(&upload('c', &[1, 2])), Added { counted: 1, confirmed: 1 });
        assert_eq!(served(&mut p), vec![key(2), key(1)]);
    }

    #[test]
    fn the_threshold_is_configurable() {
        let mut p = Pool::new(3, Limits::default(), None);
        p.add(&upload('a', &[1]));
        p.add(&upload('b', &[1]));
        assert!(served(&mut p).is_empty());
        p.add(&upload('c', &[1]));
        assert_eq!(served(&mut p), vec![key(1)]);
    }

    #[test]
    fn served_lists_are_gzip_and_match_the_plain_one() {
        let mut p = Pool::new(1, Limits::default(), None);
        p.add(&upload('a', &[1, 2, 3]));
        let (z, plain) = p.served(SHIELD, BUILD);
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&z[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, plain);
    }

    #[test]
    fn pending_keys_are_capped_oldest_first() {
        let limits = Limits { max_pending: 100, ..Limits::default() };
        let mut p = Pool::new(2, limits, None);
        p.add(&upload('a', &(0..150).collect::<Vec<_>>()));
        let g = p.game(SHIELD, BUILD);
        assert!(g.pending.len() <= 100);
        assert!(!g.pending.contains_key(&key(0)), "the oldest went");
        assert!(g.pending.contains_key(&key(149)), "the newest stayed");
    }

    #[test]
    fn confirmed_keys_are_capped() {
        let limits = Limits { max_confirmed: 2, ..Limits::default() };
        let mut p = Pool::new(1, limits, None);
        p.add(&upload('a', &[1, 2, 3]));
        assert_eq!(served(&mut p).len(), 2);
    }

    #[test]
    fn the_pool_survives_a_restart_without_uploader_ids_of_confirmed_keys() {
        let dir = std::env::temp_dir().join(format!("swrc-warmshare-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = Pool::new(2, Limits::default(), Some(dir.clone()));
        p.add(&upload('a', &[1, 2]));
        p.add(&upload('b', &[2]));
        p.save();
        let text = std::fs::read_to_string(dir.join(format!("{SHIELD}_{BUILD}.json"))).unwrap();
        // Key 2 is confirmed: kept without who sent it. Key 1 waits with one id.
        assert_eq!(text.matches(&"a".repeat(16)).count(), 1);
        assert!(!text.contains(&"b".repeat(16)));
        let mut q = Pool::new(2, Limits::default(), Some(dir.clone()));
        assert_eq!(served(&mut q), vec![key(2)]);
        assert_eq!(q.add(&upload('a', &[1])).counted, 0, "a's id was kept for key 1");
        assert_eq!(q.add(&upload('c', &[1])).confirmed, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_rate_limiter_counts_per_address_and_forgets() {
        let limits = Limits { uploads_per_window: 2, downloads_per_window: 3, window: Duration::from_secs(60), ..Limits::default() };
        let mut r = RateLimiter::new(limits);
        let (a, b): (IpAddr, IpAddr) = ("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap());
        let t = Instant::now();
        assert!(r.allow(a, true, t) && r.allow(a, true, t));
        assert!(!r.allow(a, true, t), "a third upload");
        assert!(r.allow(a, false, t), "downloads are counted apart");
        assert!(r.allow(b, true, t), "another address");
        assert!(r.allow(a, true, t + Duration::from_secs(61)), "a new window");
        // One IPv6 /64 is one address.
        let (c, d): (IpAddr, IpAddr) = ("2001:db8::1".parse().unwrap(), "2001:db8::2".parse().unwrap());
        assert!(r.allow(c, true, t) && r.allow(d, true, t));
        assert!(!r.allow(c, true, t));
    }

    #[test]
    fn requests_are_checked() {
        let pool = Mutex::new(Pool::new(1, Limits::default(), None));
        let limiter = Mutex::new(RateLimiter::new(Limits::default()));
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let path = format!("/warm/v1/{SHIELD}/{BUILD}");
        let h = |m: &str, p: &str, body: &[u8]| handle(&pool, &limiter, ip, m, p, false, body).status;
        assert_eq!(h("GET", &path, b""), 200);
        assert_eq!(h("GET", "/warm/v1/0100000000000000/{BUILD}", b""), 404);
        assert_eq!(h("GET", &format!("/warm/v1/{SHIELD}/0000000000000000000000000000000000000000"), b""), 404);
        assert_eq!(h("GET", "/../../etc/passwd", b""), 404);
        assert_eq!(h("DELETE", &path, b""), 405);
        assert_eq!(h("POST", &path, b"junk"), 400);
        let good = upload('a', &[1]).to_json();
        assert_eq!(h("POST", &path, good.as_bytes()), 200);
        // An upload for another build than its address.
        let other = format!("/warm/v1/{SHIELD}/B56CA071216570E8943206F10C3F3F2FC9EEE918");
        assert_eq!(h("POST", &other, good.as_bytes()), 400);
        let r = handle(&pool, &limiter, ip, "GET", &path, false, b"");
        assert_eq!(Shared::parse(&r.body, SHIELD, BUILD).unwrap().keys, vec![key(1)]);
        // Uploads per window run out (6 by default; 3 used above).
        let statuses: Vec<u16> = (0..4).map(|_| h("POST", &path, good.as_bytes())).collect();
        assert_eq!(statuses, vec![200, 200, 200, 429]);
    }

    #[test]
    fn the_proxy_address_is_used_only_from_this_computer() {
        let h = vec![("x-forwarded-for".to_string(), "198.51.100.7, 203.0.113.9".to_string())];
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let far: IpAddr = "192.0.2.1".parse().unwrap();
        assert_eq!(client_ip(local, &h, true, &[]), "203.0.113.9".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(local, &h, false, &[]), local);
        assert_eq!(client_ip(far, &h, true, &[]), far);
        // A proxy in another container, named with --trusted-proxy.
        assert_eq!(client_ip(far, &h, true, &[far]), "203.0.113.9".parse::<IpAddr>().unwrap());
    }
}
