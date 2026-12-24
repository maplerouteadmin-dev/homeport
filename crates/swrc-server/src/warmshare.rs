//! The shared warm-up list service (`swrc-warmshare`): players with sharing on
//! (Homeport's default) send the pipeline keys their games built and get back every key other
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
//! A key is served only once that many distinct uploaders sent it, from as
//! many different networks (an IPv4 /24 or IPv6 /48; on this computer or a
//! local network, each address or uploader counts apart), so one broken or
//! junk-sending client, or one person making up uploader ids, can't put keys
//! in everyone's list. No addresses are written anywhere: networks are
//! told apart by a keyed hash whose key is random per run and never stored,
//! held in memory next to the waiting keys only; the rate limiter remembers
//! each address for its window (ten minutes) in memory only; the log never
//! names one.
//!
//! Built for the open internet: requests are size-limited and must arrive
//! within a deadline (a slow sender can't hold a connection), uploads are
//! rate-limited per address and per uploader id and only a few are read at
//! once, each network may have only so many keys waiting per game build,
//! and the whole store has a size limit (`Limits::max_total_bytes`) so the
//! disk and memory never fill.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use swrc_profiles::warmshare::{FORMAT, KeyIn, MAX_UPLOAD_BYTES, Upload, valid_game};

/// How the service runs.
#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    pub data: PathBuf,
    /// Distinct uploaders (from as many networks) a key needs before it is
    /// served.
    pub min_uploaders: usize,
    /// Take the player's address from X-Forwarded-For (only from a proxy
    /// on this computer, or at one of `trusted_proxies`).
    pub behind_proxy: bool,
    /// Proxy addresses besides this computer's own (a proxy in another
    /// container) whose X-Forwarded-For is believed.
    pub trusted_proxies: Vec<IpAddr>,
    pub limits: Limits,
    /// Takes game stats too (`gamestats`): where the webhook's address is.
    /// None: `/v1/stats` isn't there.
    pub stats: Option<Option<PathBuf>>,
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
    /// Per uploader id and rate window.
    pub uploads_per_uploader: u32,
    pub window: Duration,
    /// Waiting keys one network may have per game build (above the biggest
    /// list a game makes, about 13 000): one network can't push everyone
    /// else's waiting keys out.
    pub max_pending_per_source: usize,
    /// Key text kept in all (every game build, waiting and confirmed): the
    /// data folder stays about this size, memory about one and a half times it.
    pub max_total_bytes: usize,
    /// Game builds kept.
    pub max_games: usize,
    /// Addresses and uploader ids the rate limiter remembers at once (past
    /// that, new ones wait for old ones' windows to end).
    pub max_tracked: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_pending: 100_000,
            max_confirmed: 100_000,
            downloads_per_window: 60,
            uploads_per_window: 6,
            uploads_per_uploader: 3,
            window: Duration::from_secs(600),
            max_pending_per_source: 20_000,
            max_total_bytes: 256 << 20,
            max_games: 256,
            max_tracked: 100_000,
        }
    }
}

/// A mutex's data even if a thread panicked holding it (one bad request
/// must not stop the service).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The part of an uploader id kept (64 bits: plenty to tell players apart).
fn short_id(uploader: &str) -> String {
    uploader.get(..16).unwrap_or(uploader).to_string()
}

struct Pending {
    /// Uploader ids, one per network (`sources`, same order).
    ids: Vec<String>,
    sources: Vec<u64>,
    seq: u64,
}

/// A served list, made when first asked after a change (kept compressed
/// only: Homeport always asks for gzip; others get it unpacked).
struct Served {
    gzip: Arc<Vec<u8>>,
    plain_len: usize,
    made: Instant,
}

/// Served lists bigger than this are made again at most every
/// `REBUILD_EVERY` (making one is the costly part of a download).
const REBUILD_ABOVE: usize = 1 << 20;
const REBUILD_EVERY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Game {
    confirmed: Vec<Arc<str>>,
    confirmed_set: HashSet<Arc<str>>,
    pending: HashMap<String, Pending>,
    /// Waiting keys per network.
    per_source: HashMap<u64, usize>,
    seq: u64,
    served: Option<Served>,
    /// The served list is older than the confirmed keys.
    stale: bool,
    dirty: bool,
    /// Key text held (confirmed and waiting).
    bytes: usize,
}

impl Game {
    fn drop_pending(&mut self, key: &str) -> Option<Pending> {
        let p = self.pending.remove(key)?;
        for s in &p.sources {
            if let Some(n) = self.per_source.get_mut(s) {
                *n -= 1;
                if *n == 0 {
                    self.per_source.remove(s);
                }
            }
        }
        Some(p)
    }

    fn served_json(title: &str, build: &str, keys: &[Arc<str>]) -> Vec<u8> {
        let mut s = String::with_capacity(keys.iter().map(|k| k.len() + 1).sum::<usize>() + 128);
        s.push_str(&format!(r#"{{"format":{FORMAT},"title":"{title}","build":"{build}","keys":["#));
        for (i, k) in keys.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(k);
        }
        s.push_str("]}");
        s.into_bytes()
    }

    /// The data file's text (the same form `load` reads).
    fn file_text(&self) -> String {
        let mut pending: Vec<(&String, &Pending)> = self.pending.iter().collect();
        pending.sort_by_key(|(_, p)| p.seq);
        let mut s = String::with_capacity(self.bytes + pending.len() * 24 + 64);
        s.push_str(&format!(r#"{{"format":{FORMAT},"confirmed":["#));
        for (i, k) in self.confirmed.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(k);
        }
        s.push_str(r#"],"pending":["#);
        for (i, (k, p)) in pending.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push('[');
            s.push_str(k);
            s.push_str(",[");
            for (j, id) in p.ids.iter().enumerate() {
                if j > 0 {
                    s.push(',');
                }
                // Ids are 16 hex digits (checked on the way in).
                s.push('"');
                s.push_str(id);
                s.push('"');
            }
            s.push_str("]]");
        }
        s.push_str("]}");
        s
    }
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
    /// Key text held, every game build.
    total_bytes: usize,
    /// The key that tells networks apart: random per run, never stored.
    secret: std::collections::hash_map::RandomState,
    /// Whether "full" was logged (once per run).
    told_full: bool,
}

impl Pool {
    /// A pool; with `data`, every game build's file in it is read now (so
    /// the size limit counts them all).
    pub fn new(min_uploaders: usize, limits: Limits, data: Option<PathBuf>) -> Pool {
        let mut pool = Pool {
            games: HashMap::new(),
            min_uploaders: min_uploaders.max(1),
            limits,
            data,
            total_bytes: 0,
            secret: Default::default(),
            told_full: false,
        };
        if let Some(dir) = pool.data.clone() {
            let mut names: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            names.sort();
            for name in names {
                let Some((title, build)) = name.strip_suffix(".json").and_then(|n| n.split_once('_')) else { continue };
                if !valid_game(title, build) || pool.games.len() >= limits.max_games {
                    continue;
                }
                let g = load(&Self::file(&dir, title, build), &pool.secret);
                pool.total_bytes += g.bytes;
                pool.games.insert((title.to_string(), build.to_string()), g);
            }
        }
        pool
    }

    fn file(data: &Path, title: &str, build: &str) -> PathBuf {
        // Both checked hex (valid_game) before they get here.
        data.join(format!("{title}_{build}.json"))
    }

    /// The network an upload came from, as a keyed hash: an IPv4 /24 or
    /// IPv6 /48 on the internet; each address on a local network; each
    /// uploader on this computer (a player testing their own server, or a
    /// proxy that didn't say whose request it was).
    pub fn source(&self, ip: IpAddr, uploader: &str) -> u64 {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
            v4 => v4,
        };
        let local = match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local() || v4.is_loopback() || v4.is_unspecified(),
            IpAddr::V6(v6) => v6.is_loopback() || v6.is_unspecified() || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80,
        };
        if ip.is_loopback() || ip.is_unspecified() {
            return self.secret.hash_one(("uploader", short_id(uploader)));
        }
        let net = match ip {
            _ if local => ip,
            IpAddr::V4(v4) => {
                let o = v4.octets();
                IpAddr::V4(std::net::Ipv4Addr::new(o[0], o[1], o[2], 0))
            }
            IpAddr::V6(v6) => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], 0, 0, 0, 0, 0))
            }
        };
        self.secret.hash_one(("net", net))
    }

    /// Counts an upload's keys (already checked: `Upload::parse`), sent
    /// from `source` (`Pool::source`).
    pub fn add(&mut self, u: &Upload, source: u64) -> Added {
        let (min, limits) = (self.min_uploaders, self.limits);
        let who = short_id(&u.uploader);
        let mut added = Added { counted: 0, confirmed: 0 };
        let id = (u.title.clone(), u.build.clone());
        if !self.games.contains_key(&id) {
            if self.games.len() >= limits.max_games {
                self.tell_full("game builds");
                return added;
            }
            self.games.insert(id.clone(), Game::default());
        }
        let mut total = self.total_bytes;
        let mut full = false;
        let g = self.games.get_mut(&id).unwrap();
        for k in &u.keys {
            if g.confirmed_set.contains(k.as_str()) {
                continue;
            }
            let quota_left = g.per_source.get(&source).copied().unwrap_or(0) < limits.max_pending_per_source;
            let reached = match g.pending.get_mut(k) {
                Some(p) => {
                    // One uploader, and one per network.
                    if p.ids.contains(&who) || p.sources.contains(&source) || !quota_left {
                        continue;
                    }
                    p.ids.push(who.clone());
                    p.sources.push(source);
                    p.sources.len() >= min
                }
                None => {
                    if !quota_left {
                        continue;
                    }
                    if total + k.len() > limits.max_total_bytes {
                        full = true;
                        continue;
                    }
                    g.seq += 1;
                    g.pending.insert(k.clone(), Pending { ids: vec![who.clone()], sources: vec![source], seq: g.seq });
                    total += k.len();
                    g.bytes += k.len();
                    min <= 1
                }
            };
            *g.per_source.entry(source).or_insert(0) += 1;
            added.counted += 1;
            if reached {
                g.drop_pending(k);
                if g.confirmed.len() < limits.max_confirmed {
                    let k: Arc<str> = k.as_str().into();
                    g.confirmed.push(k.clone());
                    g.confirmed_set.insert(k);
                    added.confirmed += 1;
                } else {
                    total -= k.len();
                    g.bytes -= k.len();
                }
            }
        }
        if g.pending.len() > limits.max_pending {
            // The oldest tenth goes.
            let mut order: Vec<u64> = g.pending.values().map(|p| p.seq).collect();
            let cut = (g.pending.len() - limits.max_pending + limits.max_pending / 10).clamp(1, order.len());
            let (_, newest_gone, _) = order.select_nth_unstable(cut - 1);
            let last = *newest_gone;
            let gone: Vec<String> = g.pending.iter().filter(|(_, p)| p.seq <= last).map(|(k, _)| k.clone()).collect();
            for k in gone {
                g.drop_pending(&k);
                total -= k.len();
                g.bytes -= k.len();
            }
        }
        if added.counted > 0 {
            g.dirty = true;
        }
        if added.confirmed > 0 {
            g.stale = true;
        }
        self.total_bytes = total;
        if full {
            self.tell_full("storage");
        }
        added
    }

    fn tell_full(&mut self, what: &str) {
        if !self.told_full {
            self.told_full = true;
            crate::log(format!("full ({what}): new keys are no longer kept (see --max-storage-mb)"));
        }
    }

    /// Key text held in all (for the size limit).
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// The served list (gzip) if it can be handed out as it is. Otherwise
    /// the confirmed keys to make it from (outside the lock: `make_served`).
    fn served_or_keys(&mut self, title: &str, build: &str, now: Instant) -> Result<Arc<Vec<u8>>, Vec<Arc<str>>> {
        let Some(g) = self.games.get_mut(&(title.to_string(), build.to_string())) else { return Err(Vec::new()) };
        if let Some(s) = &g.served {
            let recent = s.plain_len > REBUILD_ABOVE && now.duration_since(s.made) < REBUILD_EVERY;
            if !g.stale || recent {
                return Ok(s.gzip.clone());
            }
        }
        Err(g.confirmed.clone())
    }

    fn make_served(title: &str, build: &str, keys: &[Arc<str>]) -> (Arc<Vec<u8>>, usize) {
        let plain = Game::served_json(title, build, keys);
        let mut z = flate2::write::GzEncoder::new(Vec::with_capacity(plain.len() / 4), flate2::Compression::default());
        let _ = z.write_all(&plain);
        (Arc::new(z.finish().unwrap_or_default()), plain.len())
    }

    fn store_served(&mut self, title: &str, build: &str, keys: usize, made: Instant, gzip: &Arc<Vec<u8>>, plain_len: usize) {
        if let Some(g) = self.games.get_mut(&(title.to_string(), build.to_string())) {
            // Kept only if no key was confirmed in the meantime.
            if g.confirmed.len() == keys {
                g.served = Some(Served { gzip: gzip.clone(), plain_len, made });
                g.stale = false;
            }
        }
    }

    /// The served list, gzip-compressed.
    pub fn served_gzip(&mut self, title: &str, build: &str) -> Arc<Vec<u8>> {
        let now = Instant::now();
        self.served_or_keys(title, build, now).unwrap_or_else(|keys| {
            let (z, len) = Self::make_served(title, build, &keys);
            self.store_served(title, build, keys.len(), now, &z, len);
            z
        })
    }

    /// The served list: (gzip, plain) JSON.
    pub fn served(&mut self, title: &str, build: &str) -> (Arc<Vec<u8>>, Arc<Vec<u8>>) {
        let z = self.served_gzip(title, build);
        let plain = gunzip(&z);
        (z, plain)
    }

    /// The game builds changed since they were last written.
    fn changed(&self) -> Vec<(String, String)> {
        if self.data.is_none() {
            return Vec::new();
        }
        self.games.iter().filter(|(_, g)| g.dirty).map(|(id, _)| id.clone()).collect()
    }

    /// A changed game build's file as (path, text); it counts as saved from
    /// now (`unsaved` puts it back if writing it failed).
    fn to_save(&mut self, id: &(String, String)) -> Option<(PathBuf, String)> {
        let data = self.data.clone()?;
        let g = self.games.get_mut(id).filter(|g| g.dirty)?;
        g.dirty = false;
        Some((Self::file(&data, &id.0, &id.1), g.file_text()))
    }

    fn unsaved(&mut self, id: &(String, String)) {
        if let Some(g) = self.games.get_mut(id) {
            g.dirty = true;
        }
    }

    /// Writes the game builds that changed.
    pub fn save(&mut self) {
        for id in self.changed() {
            if let Some((path, text)) = self.to_save(&id)
                && !write_file(&path, &text)
            {
                self.unsaved(&id);
            }
        }
    }
}

/// Writes a file whole or not at all (a new file renamed over the old).
fn write_file(path: &Path, text: &str) -> bool {
    let tmp = path.with_extension("json.new");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

/// Saves the pool's changes, one game build at a time (memory: one file's
/// text), writing outside the lock.
pub fn save_now(pool: &Mutex<Pool>) {
    let changed = lock(pool).changed();
    for id in changed {
        let file = lock(pool).to_save(&id);
        if let Some((path, text)) = file
            && !write_file(&path, &text)
        {
            lock(pool).unsaved(&id);
        }
    }
}

fn gunzip(z: &[u8]) -> Arc<Vec<u8>> {
    let mut out = Vec::new();
    let _ = flate2::read::GzDecoder::new(z).read_to_end(&mut out);
    Arc::new(out)
}

#[derive(serde::Deserialize)]
struct SavedIn {
    #[serde(default)]
    confirmed: Vec<KeyIn>,
    #[serde(default)]
    pending: Vec<(KeyIn, Vec<String>)>,
}

/// A game build's file (missing or unreadable: empty). Keys are checked
/// again on the way in. Each uploader id read back counts as its own
/// network (networks aren't stored).
fn load(path: &Path, secret: &std::collections::hash_map::RandomState) -> Game {
    let mut g = Game::default();
    let Ok(text) = std::fs::read(path) else { return g };
    // Typed (memory about the file's size); a file with an odd entry is
    // read again entry by entry.
    let (confirmed, pending): (Vec<String>, Vec<(String, Vec<String>)>) = match serde_json::from_slice::<SavedIn>(&text) {
        Ok(s) => (
            s.confirmed.iter().filter_map(KeyIn::canonical).collect(),
            s.pending.iter().filter_map(|(k, ids)| Some((k.canonical()?, ids.clone()))).collect(),
        ),
        Err(_) => {
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(&text) else { return g };
            let canon = |k: &serde_json::Value| swrc_profiles::warmshare::canonical_key(k).map(|k| k.to_string());
            let confirmed = v.get("confirmed").and_then(|c| c.as_array()).into_iter().flatten().filter_map(canon).collect();
            let pending = v
                .get("pending")
                .and_then(|c| c.as_array())
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    let ids = p.get(1)?.as_array()?.iter().filter_map(|i| i.as_str().map(str::to_owned)).collect();
                    Some((canon(p.get(0)?)?, ids))
                })
                .collect();
            (confirmed, pending)
        }
    };
    drop(text);
    for k in confirmed {
        let k: Arc<str> = k.into();
        if g.confirmed_set.insert(k.clone()) {
            g.bytes += k.len();
            g.confirmed.push(k);
        }
    }
    for (k, ids) in pending {
        if g.confirmed_set.contains(k.as_str()) || g.pending.contains_key(&k) {
            continue;
        }
        let mut p = Pending { ids: Vec::new(), sources: Vec::new(), seq: 0 };
        for id in ids.into_iter().filter(|i| i.len() == 16 && i.bytes().all(|b| b.is_ascii_hexdigit())) {
            if !p.ids.contains(&id) {
                p.sources.push(secret.hash_one(("loaded", &id)));
                p.ids.push(id);
            }
        }
        if p.ids.is_empty() {
            continue;
        }
        for s in &p.sources {
            *g.per_source.entry(*s).or_insert(0) += 1;
        }
        g.seq += 1;
        p.seq = g.seq;
        g.bytes += k.len();
        g.pending.insert(k, p);
    }
    g.stale = true;
    g
}

/// Requests per address and uploads per uploader id, for one window, in
/// memory only.
pub struct RateLimiter {
    seen: HashMap<IpAddr, (Instant, u32, u32)>,
    uploaders: HashMap<String, (Instant, u32)>,
    limits: Limits,
    swept: Option<Instant>,
}

impl RateLimiter {
    pub fn new(limits: Limits) -> Self {
        RateLimiter { seen: HashMap::new(), uploaders: HashMap::new(), limits, swept: None }
    }

    /// IPv6 addresses by their /64 (one home or machine).
    pub(crate) fn bucket(ip: IpAddr) -> IpAddr {
        match ip {
            IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some() => IpAddr::V4(v6.to_ipv4_mapped().unwrap()),
            IpAddr::V6(v6) => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
            v4 => v4,
        }
    }

    /// Forgets windows that are over (at most every few seconds: cheap
    /// however many are remembered).
    fn sweep(&mut self, now: Instant) {
        let window = self.limits.window;
        if self.seen.len() + self.uploaders.len() > 1000 && self.swept.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(5)) {
            self.swept = Some(now);
            self.seen.retain(|_, (start, _, _)| now.duration_since(*start) < window);
            self.uploaders.retain(|_, (start, _)| now.duration_since(*start) < window);
        }
    }

    /// Whether this request may go ahead (and counts it).
    pub fn allow(&mut self, ip: IpAddr, upload: bool, now: Instant) -> bool {
        self.sweep(now);
        let window = self.limits.window;
        let b = Self::bucket(ip);
        if !self.seen.contains_key(&b) && self.seen.len() >= self.limits.max_tracked {
            return false;
        }
        let e = self.seen.entry(b).or_insert((now, 0, 0));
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

    /// Whether this uploader id may send now (and counts it): a client
    /// stuck in a loop is held back whatever its address.
    pub fn allow_uploader(&mut self, uploader: &str, now: Instant) -> bool {
        self.sweep(now);
        let window = self.limits.window;
        let id = short_id(uploader);
        if !self.uploaders.contains_key(&id) && self.uploaders.len() >= self.limits.max_tracked {
            return false;
        }
        let e = self.uploaders.entry(id).or_insert((now, 0));
        if now.duration_since(e.0) >= window {
            *e = (now, 0);
        }
        if e.1 >= self.limits.uploads_per_uploader {
            return false;
        }
        e.1 += 1;
        true
    }

    pub fn remembered(&self) -> usize {
        self.seen.len() + self.uploaders.len()
    }
}

/// An answer: status, body, gzip-compressed or not.
pub struct Reply {
    pub status: u16,
    pub body: Arc<Vec<u8>>,
    pub gzip: bool,
}

impl Reply {
    fn text(status: u16, t: &str) -> Reply {
        Reply { status, body: Arc::new(format!("{t}\n").into_bytes()), gzip: false }
    }
}

/// The game build a path names (`/warm/v1/{title}/{build}`), if valid.
fn game_of(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix(&format!("/warm/v{FORMAT}/"))?;
    let (title, build) = rest.split_once('/')?;
    valid_game(title, build).then(|| (title.to_string(), build.to_string()))
}

/// What a request asks for.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    Root,
    Get(String, String),
    Post(String, String),
}

fn route(method: &str, path: &str) -> Result<Route, Reply> {
    if method == "GET" && path == "/" {
        return Ok(Route::Root);
    }
    let Some((title, build)) = game_of(path) else { return Err(Reply::text(404, "not a supported game build")) };
    match method {
        "GET" => Ok(Route::Get(title, build)),
        "POST" => Ok(Route::Post(title, build)),
        _ => Err(Reply::text(405, "GET or POST")),
    }
}

/// Answers a routed request that the per-address limit let through.
fn answer(pool: &Mutex<Pool>, limiter: &Mutex<RateLimiter>, ip: IpAddr, route: Route, accepts_gzip: bool, body: &[u8]) -> Reply {
    match route {
        Route::Root => Reply::text(200, "swrc-warmshare"),
        Route::Get(title, build) => {
            let now = Instant::now();
            let got = lock(pool).served_or_keys(&title, &build, now);
            let z = got.unwrap_or_else(|keys| {
                // Made outside the lock (a big list takes a moment).
                let (z, len) = Pool::make_served(&title, &build, &keys);
                lock(pool).store_served(&title, &build, keys.len(), now, &z, len);
                z
            });
            if accepts_gzip { Reply { status: 200, body: z, gzip: true } } else { Reply { status: 200, body: gunzip(&z), gzip: false } }
        }
        Route::Post(title, build) => {
            let u = match Upload::parse(body) {
                Ok(u) => u,
                Err(e) => return Reply::text(400, &e),
            };
            if u.title != title || u.build != build {
                return Reply::text(400, "for another game build");
            }
            if !lock(limiter).allow_uploader(&u.uploader, Instant::now()) {
                return Reply::text(429, "too many requests: try later");
            }
            let mut p = lock(pool);
            let source = p.source(ip, &u.uploader);
            let added = p.add(&u, source);
            drop(p);
            crate::log(format!("{title} {build}: {} keys sent, {} counted, {} confirmed", u.keys.len(), added.counted, added.confirmed));
            Reply {
                status: 200,
                body: Arc::new(serde_json::json!({ "counted": added.counted, "confirmed": added.confirmed }).to_string().into_bytes()),
                gzip: false,
            }
        }
    }
}

/// Answers one request (`ip`: whose, for the rate limiter and to tell
/// networks apart only).
pub fn handle(pool: &Mutex<Pool>, limiter: &Mutex<RateLimiter>, ip: IpAddr, method: &str, path: &str, accepts_gzip: bool, body: &[u8]) -> Reply {
    let r = match route(method, path) {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    if r != Route::Root && !lock(limiter).allow(ip, matches!(r, Route::Post(..)), Instant::now()) {
        return Reply::text(429, "too many requests: try later");
    }
    answer(pool, limiter, ip, r, accepts_gzip, body)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

const MAX_HEAD: usize = 16 << 10;
const MAX_CONNECTIONS: usize = 64;
/// Uploads read and checked at once, in all and per address (each can take
/// some tens of MB while it is read).
const MAX_UPLOADS: usize = 4;
const MAX_UPLOADS_PER_ADDRESS: u32 = 2;
/// The request head must arrive within this, the whole request within
/// `REQUEST_TIME`, the answer go out within `REPLY_TIME` (Homeport gives an
/// upload 15 seconds, a download 10).
const HEAD_TIME: Duration = Duration::from_secs(10);
const REQUEST_TIME: Duration = Duration::from_secs(60);
const REPLY_TIME: Duration = Duration::from_secs(60);

/// A request's head: method, path, headers (names lower-case) and the body
/// bytes that came with it.
struct Head {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    /// The body's length: Content-Length (all digits, the same if given
    /// twice), no chunked bodies.
    fn body_len(&self) -> Result<usize, u16> {
        if self.headers.iter().any(|(k, v)| k == "transfer-encoding" && !v.eq_ignore_ascii_case("identity")) {
            return Err(400);
        }
        let mut len = None;
        for (_, v) in self.headers.iter().filter(|(k, _)| k == "content-length") {
            if v.is_empty() || v.len() > 12 || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(400);
            }
            let n: usize = v.parse().map_err(|_| 400u16)?;
            if len.is_some_and(|l| l != n) {
                return Err(400);
            }
            len = Some(n);
        }
        Ok(len.unwrap_or(0))
    }
}

/// Reads with a deadline for the whole of it (not per read: a sender of a
/// byte now and then can't hold the connection).
struct Deadline<'a, R> {
    s: &'a mut R,
    until: Instant,
}

trait Timed {
    fn set_timeout(&mut self, t: Duration);
}

impl Timed for TcpStream {
    fn set_timeout(&mut self, t: Duration) {
        let _ = self.set_read_timeout(Some(t));
        let _ = self.set_write_timeout(Some(t));
    }
}

impl<R: Read + Timed> Read for Deadline<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        self.s.set_timeout(left.max(Duration::from_millis(1)));
        self.s.read(buf)
    }
}

/// Reads a request head (HTTP/1.x), size- and time-limited. Err: the status
/// to refuse it with (0: just close).
fn read_head<R: Read>(s: &mut R) -> Result<Head, u16> {
    let mut buf = Vec::new();
    let mut from = 0;
    let head_end = loop {
        if let Some(p) = buf[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            break from + p;
        }
        from = buf.len().saturating_sub(3);
        if buf.len() > MAX_HEAD {
            return Err(413);
        }
        let mut chunk = [0u8; 4096];
        match s.read(&mut chunk) {
            Ok(0) => return Err(0),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(if buf.is_empty() { 0 } else { 408 });
            }
            Err(_) => return Err(0),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    if head_end > MAX_HEAD {
        return Err(413);
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().split('?').next().unwrap_or_default().to_string();
    let headers = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))).collect();
    Ok(Head { method, path, headers, rest: buf[head_end + 4..].to_vec() })
}

/// Reads the body `head` announces, at most `MAX_UPLOAD_BYTES`.
fn read_body<R: Read>(s: &mut R, head: &mut Head) -> Result<Vec<u8>, u16> {
    let len = head.body_len()?;
    if len > MAX_UPLOAD_BYTES {
        return Err(413);
    }
    let mut body = std::mem::take(&mut head.rest);
    if body.len() > len {
        return Err(400);
    }
    // Grown as the bytes come, not set aside up front for what was announced.
    body.reserve((len - body.len()).min(1 << 20));
    let want = (len - body.len()) as u64;
    let got = Read::take(&mut *s, want).read_to_end(&mut body).map_err(|e| if e.kind() == std::io::ErrorKind::TimedOut || e.kind() == std::io::ErrorKind::WouldBlock { 408u16 } else { 0 })?;
    if (got as u64) < want {
        return Err(0);
    }
    Ok(body)
}

fn write_reply<W: Write + Timed>(s: &mut W, r: &Reply) {
    let until = Instant::now() + REPLY_TIME;
    let enc = if r.gzip { "Content-Encoding: gzip\r\n" } else { "" };
    let ctype = if r.status == 200 { "application/json" } else { "text/plain; charset=utf-8" };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {ctype}\r\n{enc}Content-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        r.status,
        reason(r.status),
        r.body.len()
    );
    for part in std::iter::once(head.as_bytes()).chain(r.body.chunks(64 << 10)) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        s.set_timeout(left.max(Duration::from_millis(1)));
        if s.write_all(part).is_err() {
            return;
        }
    }
    let _ = s.flush();
}

/// The player's address: the connection's, or with `behind_proxy` the last
/// X-Forwarded-For entry a trusted proxy (this computer's, or one of
/// `trusted`) added.
fn client_ip(peer: IpAddr, headers: &[(String, String)], behind_proxy: bool, trusted: &[IpAddr]) -> IpAddr {
    if behind_proxy && (peer.is_loopback() || trusted.contains(&peer)) {
        if let Some(ip) = headers
            .iter()
            .filter(|(k, _)| k == "x-forwarded-for")
            .last()
            .and_then(|(_, v)| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
        {
            return ip;
        }
    }
    peer
}

/// Counts something while alive (connections, uploads being read).
struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    fn take(n: &'a AtomicUsize, most: usize) -> Option<Slot<'a>> {
        if n.fetch_add(1, Ordering::SeqCst) >= most {
            n.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Slot(n))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Uploads being read per address.
struct PerAddress<'a>(&'a Mutex<HashMap<IpAddr, u32>>, IpAddr);

impl<'a> PerAddress<'a> {
    fn take(m: &'a Mutex<HashMap<IpAddr, u32>>, ip: IpAddr, most: u32) -> Option<PerAddress<'a>> {
        let ip = RateLimiter::bucket(ip);
        let mut m_ = lock(m);
        let n = m_.entry(ip).or_insert(0);
        if *n >= most {
            return None;
        }
        *n += 1;
        Some(PerAddress(m, ip))
    }
}

impl Drop for PerAddress<'_> {
    fn drop(&mut self) {
        let mut m = lock(self.0);
        if let Some(n) = m.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.1);
            }
        }
    }
}

/// The kind of address a request came from (never the address): to check
/// that the proxy passes players' addresses on, once per kind and run.
fn address_kind(ip: IpAddr) -> usize {
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    };
    match ip {
        _ if ip.is_loopback() => 0,
        IpAddr::V4(v4) if v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64 => 1,
        IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => 2,
        IpAddr::V6(v6) if (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80 => 2,
        _ => 3,
    }
}

fn note_address_kind(ip: IpAddr) {
    const WORDS: [&str; 4] = [
        "this computer (the proxy passed no player address: every player shares one limit)",
        "a 100.64/10 address (Tailscale's own range: the proxy passed its address, not the player's)",
        "a local network",
        "the internet (the proxy passes players' addresses on)",
    ];
    static SEEN: [std::sync::atomic::AtomicBool; 4] = [const { std::sync::atomic::AtomicBool::new(false) }; 4];
    let k = address_kind(ip);
    if !SEEN[k].swap(true, Ordering::Relaxed) {
        crate::log(format!("first request from {}", WORDS[k]));
    }
}

static OPEN: AtomicUsize = AtomicUsize::new(0);
static UPLOADS: AtomicUsize = AtomicUsize::new(0);

struct State {
    pool: Mutex<Pool>,
    limiter: Mutex<RateLimiter>,
    uploading: Mutex<HashMap<IpAddr, u32>>,
    behind_proxy: bool,
    trusted: Vec<IpAddr>,
    stats: Option<crate::gamestats::Stats>,
}

/// One connection: one request, one answer.
fn serve(conn: &mut TcpStream, sh: &State) {
    let Ok(peer) = conn.peer_addr() else { return };
    let start = Instant::now();
    let mut head = match read_head(&mut Deadline { s: conn, until: start + HEAD_TIME }) {
        Ok(h) => h,
        Err(0) => return,
        Err(status) => return write_reply(conn, &Reply::text(status, "refused")),
    };
    let ip = client_ip(peer.ip(), &head.headers, sh.behind_proxy, &sh.trusted);
    if sh.behind_proxy {
        note_address_kind(ip);
    }
    if let Some(stats) = sh.stats.as_ref().filter(|_| head.path == swrc_profiles::gamestats::PATH) {
        return serve_stats(conn, stats, ip, head, start);
    }
    let gzip = head.header("accept-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("gzip"));
    let r = match route(&head.method, &head.path) {
        Ok(r) => r,
        Err(reply) => return write_reply(conn, &reply),
    };
    // Counted before any body is read: a refused sender costs nothing more.
    if r != Route::Root && !lock(&sh.limiter).allow(ip, matches!(r, Route::Post(..)), Instant::now()) {
        return write_reply(conn, &Reply::text(429, "too many requests: try later"));
    }
    let body = if matches!(r, Route::Post(..)) {
        let Some(_slot) = Slot::take(&UPLOADS, MAX_UPLOADS) else {
            return write_reply(conn, &Reply::text(503, "busy: try later"));
        };
        let Some(_mine) = PerAddress::take(&sh.uploading, ip, MAX_UPLOADS_PER_ADDRESS) else {
            return write_reply(conn, &Reply::text(503, "busy: try later"));
        };
        let body = match read_body(&mut Deadline { s: conn, until: start + REQUEST_TIME }, &mut head) {
            Ok(b) => b,
            Err(0) => return,
            Err(status) => return write_reply(conn, &Reply::text(status, "refused")),
        };
        // Checked while the slot is held (the reading is the costly part).
        let reply = answer(&sh.pool, &sh.limiter, ip, r, gzip, &body);
        drop(body);
        return write_reply(conn, &reply);
    } else {
        match head.body_len() {
            Ok(0) if head.rest.is_empty() => Vec::new(),
            _ => return write_reply(conn, &Reply::text(400, "no body here")),
        }
    };
    let reply = answer(&sh.pool, &sh.limiter, ip, r, gzip, &body);
    write_reply(conn, &reply);
}

/// A game stats report: the answer is a status and nothing else.
fn serve_stats(conn: &mut TcpStream, stats: &crate::gamestats::Stats, ip: IpAddr, mut head: Head, start: Instant) {
    let status = if head.method != "POST" {
        405
    } else if let Some(refused) = stats.refuse(ip) {
        refused
    } else if !head.body_len().is_ok_and(|n| n <= swrc_profiles::gamestats::MAX_BYTES) {
        413
    } else {
        match read_body(&mut Deadline { s: conn, until: start + HEAD_TIME }, &mut head) {
            Ok(body) => stats.take(&body, crate::gamestats::today()),
            Err(0) => return,
            Err(status) => status,
        }
    };
    write_reply(conn, &Reply::text(status, if status == 200 { "ok" } else { "refused" }));
}

/// Runs the service until the process ends.
pub fn run(config: Config) -> anyhow::Result<()> {
    std::fs::create_dir_all(&config.data)?;
    let sh = Arc::new(State {
        pool: Mutex::new(Pool::new(config.min_uploaders, config.limits, Some(config.data.clone()))),
        limiter: Mutex::new(RateLimiter::new(config.limits)),
        uploading: Mutex::new(HashMap::new()),
        behind_proxy: config.behind_proxy,
        trusted: config.trusted_proxies.clone(),
        stats: match &config.stats {
            Some(webhook) => {
                let c = crate::gamestats::Config { dir: config.data.join("stats"), webhook: webhook.clone() };
                Some(crate::gamestats::Stats::open(c, crate::gamestats::today())?)
            }
            None => None,
        },
    });
    if sh.stats.is_some() {
        let sh = sh.clone();
        std::thread::Builder::new().name("stats".into()).spawn(move || {
            if let Some(s) = &sh.stats {
                s.run();
            }
        })?;
        crate::log("game stats are taken too (reports kept 30 days)");
    }
    // Changes are written every few seconds, not per upload.
    {
        let sh = sh.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(10));
                save_now(&sh.pool);
            }
        });
    }
    let listener = TcpListener::bind(config.listen)?;
    {
        let p = lock(&sh.pool);
        crate::log(format!(
            "shared warm-up lists on http://{} (keys served after {} uploaders; {} game builds, {} MB of keys kept, at most {} MB)",
            config.listen,
            config.min_uploaders.max(1),
            p.games.len(),
            p.total_bytes() >> 20,
            config.limits.max_total_bytes >> 20
        ));
    }
    for conn in listener.incoming() {
        let Ok(mut conn) = conn else {
            // Out of file handles or the like: a breath, not a busy loop.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Some(slot) = Slot::take(&OPEN, MAX_CONNECTIONS) else { continue };
        let sh = sh.clone();
        let spawned = std::thread::Builder::new().spawn(move || {
            let _slot = slot;
            serve(&mut conn, &sh);
        });
        if spawned.is_err() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use swrc_profiles::warmshare::Shared;

    const SHIELD: &str = "01008db008c2c000";
    const BUILD: &str = "A16802625E7826BF83B6F9708E475B912A9AB7DF";
    const BASE: &str = "B56CA071216570E8943206F10C3F3F2FC9EEE918";

    fn key(n: u32) -> String {
        json!({"a":[[0,0,106,0]],"atc":false,"b":[[1,2,6,1,2,1,1,15]],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":[format!("vs_{n:024x}")],"sc":129,"st":[[0,false]],"tc":2}).to_string()
    }

    fn upload_for(build: &str, who: char, keys: &[u32]) -> Upload {
        Upload { title: SHIELD.into(), build: build.into(), uploader: who.to_string().repeat(64), keys: keys.iter().map(|n| key(*n)).collect() }
    }

    fn upload(who: char, keys: &[u32]) -> Upload {
        upload_for(BUILD, who, keys)
    }

    /// An upload from its own network (one per uploader letter).
    fn add(p: &mut Pool, who: char, keys: &[u32]) -> Added {
        p.add(&upload(who, keys), who as u64)
    }

    fn served(p: &mut Pool) -> Vec<String> {
        let (_, plain) = p.served(SHIELD, BUILD);
        Shared::parse(&plain, SHIELD, BUILD).unwrap().keys
    }

    fn game(p: &Pool) -> &Game {
        &p.games[&(SHIELD.to_string(), BUILD.to_string())]
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("swrc-warmshare-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn keys_are_served_only_after_two_uploaders() {
        let mut p = Pool::new(2, Limits::default(), None);
        assert_eq!(add(&mut p, 'a', &[1, 2]), Added { counted: 2, confirmed: 0 });
        assert!(served(&mut p).is_empty());
        // The same uploader again counts for nothing.
        assert_eq!(add(&mut p, 'a', &[1, 2]), Added { counted: 0, confirmed: 0 });
        assert!(served(&mut p).is_empty());
        assert_eq!(add(&mut p, 'b', &[2, 3]), Added { counted: 2, confirmed: 1 });
        assert_eq!(served(&mut p), vec![key(2)]);
        // Confirmed keys aren't counted again.
        assert_eq!(add(&mut p, 'c', &[1, 2]), Added { counted: 1, confirmed: 1 });
        assert_eq!(served(&mut p), vec![key(2), key(1)]);
    }

    #[test]
    fn the_threshold_is_configurable() {
        let mut p = Pool::new(3, Limits::default(), None);
        add(&mut p, 'a', &[1]);
        add(&mut p, 'b', &[1]);
        assert!(served(&mut p).is_empty());
        add(&mut p, 'c', &[1]);
        assert_eq!(served(&mut p), vec![key(1)]);
    }

    /// Made-up uploader ids from one network don't make a key confirmed.
    #[test]
    fn one_network_cannot_confirm_keys_alone() {
        let mut p = Pool::new(2, Limits::default(), None);
        for who in ['a', 'b', 'c', 'd'] {
            p.add(&upload(who, &[1]), 7);
        }
        assert!(served(&mut p).is_empty());
        assert_eq!(game(&p).pending[&key(1)].ids.len(), 1, "one id kept per network");
        assert_eq!(p.add(&upload('e', &[1]), 8).confirmed, 1, "another network");
        assert_eq!(served(&mut p), vec![key(1)]);
    }

    #[test]
    fn networks_are_told_apart_by_a_24_or_48_and_locally_by_address() {
        let p = Pool::new(2, Limits::default(), None);
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let s = |ip: &str, who: &str| p.source(ip.parse().unwrap(), who);
        assert_eq!(s("198.51.100.7", &a), s("198.51.100.200", &b), "one /24");
        assert_ne!(s("198.51.100.7", &a), s("198.51.101.7", &a));
        assert_eq!(s("2001:db8:1:2::1", &a), s("2001:db8:1:ffff::9", &b), "one /48");
        assert_ne!(s("2001:db8:1::1", &a), s("2001:db8:2::1", &a));
        assert_eq!(s("::ffff:198.51.100.7", &a), s("198.51.100.9", &b), "IPv4 in IPv6");
        // A local network: each address apart; this computer: each uploader.
        assert_ne!(s("192.168.1.10", &a), s("192.168.1.11", &a));
        assert_ne!(s("fd00::1", &a), s("fd00::2", &a));
        assert_ne!(s("127.0.0.1", &a), s("127.0.0.1", &b));
        assert_eq!(s("127.0.0.1", &a), s("::1", &a));
        // The key is random per run: nothing to look an address up by.
        let q = Pool::new(2, Limits::default(), None);
        assert_ne!(s("198.51.100.7", &a), q.source("198.51.100.7".parse().unwrap(), &a));
    }

    #[test]
    fn served_lists_are_gzip_and_match_the_plain_one() {
        let mut p = Pool::new(1, Limits::default(), None);
        add(&mut p, 'a', &[1, 2, 3]);
        let (z, plain) = p.served(SHIELD, BUILD);
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&z[..]).read_to_end(&mut out).unwrap();
        assert_eq!(out, *plain);
        // A game build nobody sent: an empty list, nothing kept for it.
        let (_, plain) = p.served(SHIELD, BASE);
        assert!(Shared::parse(&plain, SHIELD, BASE).unwrap().keys.is_empty());
        assert_eq!(p.games.len(), 1);
    }

    #[test]
    fn pending_keys_are_capped_oldest_first() {
        let limits = Limits { max_pending: 100, ..Limits::default() };
        let mut p = Pool::new(2, limits, None);
        add(&mut p, 'a', &(0..150).collect::<Vec<_>>());
        let g = game(&p);
        assert!(g.pending.len() <= 100);
        assert!(!g.pending.contains_key(&key(0)), "the oldest went");
        assert!(g.pending.contains_key(&key(149)), "the newest stayed");
        assert_eq!(g.per_source[&('a' as u64)], g.pending.len());
    }

    #[test]
    fn one_network_has_only_so_many_keys_waiting() {
        let limits = Limits { max_pending_per_source: 10, ..Limits::default() };
        let mut p = Pool::new(2, limits, None);
        assert_eq!(add(&mut p, 'a', &(0..50).collect::<Vec<_>>()).counted, 10);
        assert_eq!(add(&mut p, 'a', &(50..60).collect::<Vec<_>>()).counted, 0);
        // Another network still can, and confirming frees the first one's room.
        assert_eq!(add(&mut p, 'b', &[0, 1, 2]), Added { counted: 3, confirmed: 3 });
        assert_eq!(add(&mut p, 'a', &(50..60).collect::<Vec<_>>()).counted, 3);
    }

    #[test]
    fn confirmed_keys_are_capped() {
        let limits = Limits { max_confirmed: 2, ..Limits::default() };
        let mut p = Pool::new(1, limits, None);
        add(&mut p, 'a', &[1, 2, 3]);
        assert_eq!(served(&mut p).len(), 2);
        assert_eq!(p.total_bytes(), key(1).len() * 2, "the key past the cap isn't held");
    }

    #[test]
    fn the_store_has_a_size_limit() {
        let limits = Limits { max_total_bytes: key(1).len() * 5, ..Limits::default() };
        let mut p = Pool::new(2, limits, None);
        assert_eq!(add(&mut p, 'a', &(0..10).collect::<Vec<_>>()).counted, 5);
        assert!(p.total_bytes() <= limits.max_total_bytes);
        // Keys already held can still be confirmed when it is full.
        assert_eq!(add(&mut p, 'b', &(0..10).collect::<Vec<_>>()), Added { counted: 5, confirmed: 5 });
        assert_eq!(p.total_bytes(), key(1).len() * 5);
    }

    #[test]
    fn game_builds_are_capped() {
        let limits = Limits { max_games: 1, ..Limits::default() };
        let mut p = Pool::new(1, limits, None);
        assert_eq!(add(&mut p, 'a', &[1]).counted, 1);
        assert_eq!(p.add(&upload_for(BASE, 'a', &[1]), 1).counted, 0);
        assert_eq!(p.games.len(), 1);
    }

    #[test]
    fn the_pool_survives_a_restart_without_uploader_ids_of_confirmed_keys() {
        let dir = temp_dir("restart");
        let mut p = Pool::new(2, Limits::default(), Some(dir.clone()));
        add(&mut p, 'a', &[1, 2]);
        add(&mut p, 'b', &[2]);
        p.save();
        let text = std::fs::read_to_string(dir.join(format!("{SHIELD}_{BUILD}.json"))).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
        // Key 2 is confirmed: kept without who sent it. Key 1 waits with one id.
        assert_eq!(text.matches(&"a".repeat(16)).count(), 1);
        assert!(!text.contains(&"b".repeat(16)));
        let total = p.total_bytes();
        let mut q = Pool::new(2, Limits::default(), Some(dir.clone()));
        assert_eq!(q.total_bytes(), total, "files are read at the start and counted");
        assert_eq!(served(&mut q), vec![key(2)]);
        assert_eq!(q.add(&upload('a', &[1]), 99).counted, 0, "a's id was kept for key 1");
        assert_eq!(q.add(&upload('c', &[1]), 3).confirmed, 1);
        // A damaged file costs only itself; stray files are left alone.
        std::fs::write(dir.join(format!("{SHIELD}_{BASE}.json")), b"{\"confirmed\":[{\"s\":").unwrap();
        std::fs::write(dir.join("0100000000000000_x.json"), b"{}").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let r = Pool::new(2, Limits::default(), Some(dir.clone()));
        assert_eq!(r.games.len(), 2);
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
    fn the_rate_limiter_counts_per_uploader_and_remembers_only_so_many() {
        let limits = Limits { uploads_per_uploader: 2, max_tracked: 1500, window: Duration::from_secs(60), ..Limits::default() };
        let mut r = RateLimiter::new(limits);
        let t = Instant::now();
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        assert!(r.allow_uploader(&a, t) && r.allow_uploader(&a, t));
        assert!(!r.allow_uploader(&a, t));
        assert!(r.allow_uploader(&b, t));
        assert!(r.allow_uploader(&a, t + Duration::from_secs(61)));
        // A flood of addresses: memory stays bounded, and is freed when
        // their windows end.
        let mut refused = 0;
        for n in 0..5000u32 {
            if !r.allow(IpAddr::V4(n.into()), false, t) {
                refused += 1;
            }
        }
        assert!(r.remembered() <= 1500 + 2 && refused >= 3500 - 2, "{} {refused}", r.remembered());
        assert!(r.allow(IpAddr::V4(9_999_999.into()), false, t + Duration::from_secs(120)));
        assert!(r.remembered() < 10);
    }

    #[test]
    fn requests_are_checked() {
        let pool = Mutex::new(Pool::new(1, Limits::default(), None));
        let limiter = Mutex::new(RateLimiter::new(Limits { uploads_per_uploader: 100, ..Limits::default() }));
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        let path = format!("/warm/v1/{SHIELD}/{BUILD}");
        let h = |m: &str, p: &str, body: &[u8]| handle(&pool, &limiter, ip, m, p, false, body).status;
        assert_eq!(h("GET", &path, b""), 200);
        assert_eq!(h("GET", "/warm/v1/0100000000000000/{BUILD}", b""), 404);
        assert_eq!(h("GET", &format!("/warm/v1/{SHIELD}/0000000000000000000000000000000000000000"), b""), 404);
        assert_eq!(h("GET", "/../../etc/passwd", b""), 404);
        assert_eq!(h("GET", &format!("/warm/v1/{SHIELD}/../{BUILD}"), b""), 404);
        assert_eq!(h("GET", &format!("/warm/v1/{SHIELD}/{BUILD}/x"), b""), 404);
        assert_eq!(h("GET", &format!("/warm/v1/{SHIELD}%2f{BUILD}"), b""), 404);
        assert_eq!(h("DELETE", &path, b""), 405);
        assert_eq!(h("POST", &path, b"junk"), 400);
        let good = upload('a', &[1]).to_json();
        assert_eq!(h("POST", &path, good.as_bytes()), 200);
        // An upload for another build than its address.
        let other = format!("/warm/v1/{SHIELD}/{BASE}");
        assert_eq!(h("POST", &other, good.as_bytes()), 400);
        let r = handle(&pool, &limiter, ip, "GET", &path, false, b"");
        assert_eq!(Shared::parse(&r.body, SHIELD, BUILD).unwrap().keys, vec![key(1)]);
        // Uploads per window run out (6 by default; 3 used above).
        let statuses: Vec<u16> = (0..4).map(|_| h("POST", &path, good.as_bytes())).collect();
        assert_eq!(statuses, vec![200, 200, 200, 429]);
    }

    #[test]
    fn one_uploader_id_is_held_back_from_many_addresses() {
        let pool = Mutex::new(Pool::new(1, Limits::default(), None));
        let limiter = Mutex::new(RateLimiter::new(Limits::default()));
        let path = format!("/warm/v1/{SHIELD}/{BUILD}");
        let good = upload('a', &[1]).to_json();
        let statuses: Vec<u16> =
            (0..4u32).map(|n| handle(&pool, &limiter, IpAddr::V4((0xc633_6400 + n * 256).into()), "POST", &path, false, good.as_bytes()).status).collect();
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
        // Junk in the header: the connection's address.
        let junk = vec![("x-forwarded-for".to_string(), "198.51.100.7, not-an-address".to_string())];
        assert_eq!(client_ip(local, &junk, true, &[]), local);
    }

    #[test]
    fn address_kinds() {
        let k = |ip: &str| address_kind(ip.parse().unwrap());
        assert_eq!([k("127.0.0.1"), k("::1"), k("100.101.102.103"), k("100.128.0.1"), k("10.0.0.5"), k("fd7a::1"), k("198.51.100.7"), k("2001:db8::1")], [0, 0, 1, 3, 2, 2, 3, 3]);
    }

    /// A pretend connection: the bytes given, a few at a time, each read
    /// taking `delay`.
    struct Fake {
        data: Vec<u8>,
        at: usize,
        step: usize,
        delay: Duration,
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(self.delay);
            let n = self.step.min(buf.len()).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Timed for Fake {
        fn set_timeout(&mut self, _: Duration) {}
    }

    fn fake(data: &[u8], step: usize) -> Fake {
        Fake { data: data.to_vec(), at: 0, step, delay: Duration::ZERO }
    }

    fn request(data: &[u8], step: usize) -> Result<(Head, Vec<u8>), u16> {
        let mut f = fake(data, step);
        let mut head = read_head(&mut f)?;
        let body = read_body(&mut f, &mut head)?;
        Ok((head, body))
    }

    #[test]
    fn request_heads_and_bodies_are_read_whatever_the_pieces() {
        let req = b"POST /warm/v1/x/y?q=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nX-Forwarded-For: 198.51.100.7\r\n\r\nhello";
        for step in [1, 2, 3, 7, 4096] {
            let (head, body) = request(req, step).unwrap();
            assert_eq!((head.method.as_str(), head.path.as_str(), body.as_slice()), ("POST", "/warm/v1/x/y", &b"hello"[..]));
            assert_eq!(head.header("x-forwarded-for"), Some("198.51.100.7"));
        }
        let bad = |r: &[u8]| request(r, 4096).err();
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6\r\n\r\nhello!"), Some(400), "two lengths");
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: +5\r\n\r\nhello"), Some(400));
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: -1\r\n\r\n"), Some(400));
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: 99999999999999999999\r\n\r\n"), Some(400));
        assert_eq!(bad(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n"), Some(400));
        assert_eq!(bad(format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_UPLOAD_BYTES + 1).as_bytes()), Some(413));
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: 2\r\n\r\nhello"), Some(400), "more than announced");
        assert_eq!(bad(b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\nhello"), Some(0), "cut short");
        assert_eq!(bad(b"GET / HTTP/1.1\r\nHost: a"), Some(0), "a head cut short");
        let long = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD));
        assert_eq!(bad(long.as_bytes()), Some(413));
    }

    /// Fuzz: random bytes and random changes to a good request never panic
    /// the reader, and what it takes stays within the limits.
    #[test]
    fn fuzz_request_reader() {
        let good = b"POST /warm/v1/01008db008c2c000/A16802625E7826BF83B6F9708E475B912A9AB7DF HTTP/1.1\r\nContent-Length: 4\r\nAccept-Encoding: gzip\r\n\r\nabcd".to_vec();
        let mut x: u64 = 0x1234_5678_9abc_def1;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for round in 0..30_000 {
            let mut b = if round % 10 == 0 { (0..next() % 300).map(|_| next() as u8).collect() } else { good.clone() };
            for _ in 0..1 + next() % 4 {
                if b.is_empty() {
                    break;
                }
                let i = (next() % b.len() as u64) as usize;
                match next() % 5 {
                    0 => b[i] = next() as u8,
                    1 => b.truncate(i),
                    2 => b.insert(i, b"\r\n: 09"[(next() % 6) as usize]),
                    3 => {
                        b.remove(i);
                    }
                    _ => {
                        let piece = b[i..].to_vec();
                        b.extend_from_slice(&piece);
                    }
                }
            }
            let step = 1 + (next() % 64) as usize;
            if let Ok((head, body)) = request(&b, step) {
                assert!(body.len() <= MAX_UPLOAD_BYTES);
                assert_eq!(head.body_len(), Ok(body.len()));
                // Routing and answering junk paths never panics either.
                let _ = route(&head.method, &head.path);
            }
        }
    }

    /// A sender of a byte now and then is cut off at the deadline, not kept.
    #[test]
    fn slow_senders_are_cut_off() {
        let mut f = Fake { data: b"GET / HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(), at: 0, step: 1, delay: Duration::from_millis(20) };
        let t = Instant::now();
        let r = read_head(&mut Deadline { s: &mut f, until: t + Duration::from_millis(150) });
        assert_eq!(r.err(), Some(408));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    /// Property: whatever the uploads (random keys, uploaders, networks and
    /// limits), the store stays within every limit and its counts add up.
    #[test]
    fn property_the_pool_stays_within_its_limits() {
        let mut x: u64 = 0xdead_beef_cafe_f00d;
        let mut next = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n.max(1)
        };
        for _case in 0..60 {
            let min = 1 + next(3) as usize;
            let limits = Limits {
                max_pending: 5 + next(60) as usize,
                max_confirmed: 1 + next(80) as usize,
                max_pending_per_source: 1 + next(40) as usize,
                max_total_bytes: key(0).len() * (1 + next(120) as usize),
                max_games: 1 + next(2) as usize,
                ..Limits::default()
            };
            let mut p = Pool::new(min, limits, None);
            for _ in 0..80 {
                let build = if next(4) == 0 { BASE } else { BUILD };
                let keys: Vec<u32> = (0..next(30)).map(|_| next(150) as u32).collect();
                let who = (b'a' + next(8) as u8) as char;
                let mut u = upload_for(build, who, &keys);
                u.keys.dedup();
                let before = p.games.get(&(SHIELD.to_string(), build.to_string())).map(|g| g.confirmed.len()).unwrap_or(0);
                let added = p.add(&u, next(5));
                let after = p.games.get(&(SHIELD.to_string(), build.to_string())).map(|g| g.confirmed.len()).unwrap_or(0);
                assert_eq!(after - before, added.confirmed);
                assert!(added.counted <= u.keys.len());

                assert!(p.games.len() <= limits.max_games);
                assert!(p.total_bytes() <= limits.max_total_bytes);
                let mut total = 0;
                for g in p.games.values() {
                    assert!(g.pending.len() <= limits.max_pending);
                    assert!(g.confirmed.len() <= limits.max_confirmed);
                    assert_eq!(g.confirmed.len(), g.confirmed_set.len());
                    let mut per: HashMap<u64, usize> = HashMap::new();
                    for (k, e) in &g.pending {
                        assert!(!g.confirmed_set.contains(k.as_str()));
                        assert_eq!(e.ids.len(), e.sources.len());
                        assert!(e.sources.len() < min, "would have been confirmed");
                        assert_eq!(e.sources.iter().collect::<HashSet<_>>().len(), e.sources.len());
                        assert_eq!(e.ids.iter().collect::<HashSet<_>>().len(), e.ids.len());
                        for s in &e.sources {
                            *per.entry(*s).or_insert(0) += 1;
                        }
                    }
                    assert_eq!(per, g.per_source);
                    assert!(per.values().all(|n| *n <= limits.max_pending_per_source));
                    let bytes = g.confirmed.iter().map(|k| k.len()).sum::<usize>() + g.pending.keys().map(String::len).sum::<usize>();
                    assert_eq!(bytes, g.bytes);
                    total += bytes;
                }
                assert_eq!(total, p.total_bytes());
            }
            // And the served list is the confirmed keys.
            let want: Vec<String> = p.games.get(&(SHIELD.to_string(), BUILD.to_string())).map(|g| g.confirmed.iter().map(|k| k.to_string()).collect()).unwrap_or_default();
            assert_eq!(served(&mut p), want);
        }
    }

    /// The real service on a local port: idle and slow connections, a
    /// promised body that never comes, a GET with a body; it keeps
    /// answering.
    #[test]
    fn the_service_shrugs_off_idle_and_broken_connections() {
        use std::net::TcpStream;
        let dir = temp_dir("live");
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let config = Config {
            listen: format!("127.0.0.1:{port}").parse().unwrap(),
            data: dir.clone(),
            min_uploaders: 2,
            behind_proxy: false,
            trusted_proxies: Vec::new(),
            limits: Limits::default(),
            stats: None,
        };
        std::thread::spawn(move || run(config));
        let ask = |req: &[u8]| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            s.write_all(req).unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        };
        let up = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        assert!(up);
        // Let those test connections' slots go.
        std::thread::sleep(Duration::from_millis(200));
        assert!(ask(b"GET / HTTP/1.1\r\n\r\n").ends_with("swrc-warmshare\n"));
        assert!(ask(format!("GET /warm/v1/{SHIELD}/{BUILD} HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc").as_bytes()).starts_with("HTTP/1.1 400"));
        assert!(ask(b"BREW / HTTP/1.1\r\n\r\n").starts_with("HTTP/1.1 404"));
        // Every connection slot taken by senders that never finish...
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS + 4)
            .map(|i| {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                if i % 2 == 0 {
                    let _ = s.write_all(format!("POST /warm/v1/{SHIELD}/{BUILD} HTTP/1.1\r\nContent-Length: 1000000\r\n\r\n{{").as_bytes());
                } else {
                    let _ = s.write_all(b"GET / HT");
                }
                s
            })
            .collect();
        // ...are cut off at the deadline, and the service answers again.
        std::thread::sleep(HEAD_TIME + Duration::from_secs(1));
        let t = Instant::now();
        let mut ok = false;
        while !ok && t.elapsed() < REQUEST_TIME + Duration::from_secs(5) {
            ok = ask(b"GET / HTTP/1.1\r\n\r\n").ends_with("swrc-warmshare\n");
            if !ok {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        assert!(ok, "the service answers again");
        drop(idle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
