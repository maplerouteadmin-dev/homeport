//! What the server remembers, kept as one JSON file in the data folder and
//! written after a change (at most every `WRITE_EVERY`: a flood of changes
//! must not wear out the disk).
//!
//! Everything in it comes from players, so everything has a limit: far more
//! than a host's friends need, far less than would trouble the computer.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Islands and players of one account (a console has 8 users at most).
const PER_ACCOUNT: usize = 16;
/// Islands, players: of everyone.
const MAX_ENTRIES: usize = 2000;
/// Sign-ins one player may have open (a day each).
const MAX_TOKENS: usize = 32;
pub const TOKEN_SECS: i64 = 24 * 3600;
/// Bytes kept for one player or island, and for everyone.
const MAX_BLOBS: usize = 1 << 20;
const MAX_ALL_BLOBS: usize = 16 << 20;
const WRITE_EVERY: Duration = Duration::from_secs(2);

/// An Animal Crossing island ("land").
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Land {
    pub name: String,
    pub display_id: u64,
    pub in_app_id: u64,
    pub region: u64,
    pub hemisphere: u64,
    pub password: String,
    /// The network account that registered it.
    pub account: u64,
}

/// An Animal Crossing player ("user").
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct User {
    pub name: String,
    pub password: String,
    pub land: Option<u64>,
    pub account: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Data {
    pub lands: BTreeMap<u64, Land>,
    pub users: BTreeMap<u64, User>,
    /// Session tokens handed out by auth_token: token -> user id.
    pub tokens: BTreeMap<String, u64>,
    /// Passport profiles as uploaded (msgpack): "users/<id>" or "lands/<id>".
    #[serde(default)]
    pub profiles: BTreeMap<String, Vec<u8>>,
    /// Smash's fighter records (GSP), as posted: "<game>/<player>/<fighter>".
    #[serde(default)]
    pub fighter_records: BTreeMap<String, Vec<u8>>,
    /// When each session token was handed out (0.4.4 and newer).
    #[serde(default)]
    pub token_times: BTreeMap<String, i64>,
}

/// No more room for something.
#[derive(Debug, PartialEq, Eq)]
pub struct Full;

impl Data {
    /// Whether another island of `account` may be kept.
    pub fn room_for_land(&self, account: u64) -> Result<(), Full> {
        let mine = self.lands.values().filter(|l| l.account == account).count();
        if mine < PER_ACCOUNT && self.lands.len() < MAX_ENTRIES { Ok(()) } else { Err(Full) }
    }

    /// Whether another player of `account` may be kept.
    pub fn room_for_user(&self, account: u64) -> Result<(), Full> {
        let mine = self.users.values().filter(|u| u.account == account).count();
        if mine < PER_ACCOUNT && self.users.len() < MAX_ENTRIES { Ok(()) } else { Err(Full) }
    }

    /// Who a session token was given to, while it lasts.
    pub fn token_user(&self, token: &str, now: i64) -> Option<u64> {
        let given = *self.token_times.get(token)?;
        // (Not from the future either: a clock set back.)
        (now - given <= TOKEN_SECS + 600).then(|| self.tokens.get(token).copied()).flatten()
    }

    /// Keeps a session token for `user`, and drops the ones that are over.
    pub fn add_token(&mut self, token: String, user: u64, now: i64) {
        let times = &self.token_times;
        self.tokens.retain(|t, _| times.get(t).is_some_and(|at| now - at <= TOKEN_SECS + 600));
        let mut mine: Vec<(i64, String)> = self.tokens.iter().filter(|(_, u)| **u == user).map(|(t, _)| (times[t], t.clone())).collect();
        mine.sort();
        for (_, t) in mine.iter().take((mine.len() + 1).saturating_sub(MAX_TOKENS)) {
            self.tokens.remove(t);
        }
        self.tokens.insert(token.clone(), user);
        self.token_times.insert(token, now);
        let tokens = &self.tokens;
        self.token_times.retain(|t, _| tokens.contains_key(t));
    }

    /// Keeps `bytes` as `key` in one of the two blob maps; `owner`: what
    /// the keys of the same owner start with (up to a `/`), or the key.
    pub fn keep_blob(&mut self, records: bool, owner: &str, key: String, bytes: Vec<u8>) -> Result<(), Full> {
        let all: usize = self.profiles.values().chain(self.fighter_records.values()).map(|b| b.len()).sum();
        let map = if records { &mut self.fighter_records } else { &mut self.profiles };
        let before = map.get(&key).map_or(0, |b| b.len());
        let theirs: usize = map.range(owner.to_owned()..).take_while(|(k, _)| k.starts_with(owner)).filter(|(k, _)| owner.ends_with('/') || *k == owner).map(|(_, b)| b.len()).sum();
        if theirs - before + bytes.len() > MAX_BLOBS || all - before + bytes.len() > MAX_ALL_BLOBS {
            return Err(Full);
        }
        map.insert(key, bytes);
        Ok(())
    }
}

fn now() -> i64 {
    crate::nex::stream::now_unix()
}

/// The data, and whether it's newer than the file.
struct Kept {
    data: Data,
    dirty: bool,
    written: Option<Instant>,
}

pub struct Store {
    path: PathBuf,
    kept: Mutex<Kept>,
}

impl Store {
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join("store.json");
        let mut data: Data = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(_) => Data::default(),
        };
        // Tokens from before 0.4.4 have no time: a day from now on (games
        // keep theirs between starts).
        let now = now();
        let Data { tokens, token_times, .. } = &mut data;
        for t in tokens.keys() {
            token_times.entry(t.clone()).or_insert(now);
        }
        Ok(Store { path, kept: Mutex::new(Kept { data, dirty: false, written: None }) })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self, k: &mut Kept) {
        k.written = Some(Instant::now());
        k.dirty = false;
        if let Ok(b) = serde_json::to_vec(&k.data) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, b).is_err() || std::fs::rename(&tmp, &self.path).is_err() {
                k.dirty = true;
            }
        }
    }

    /// Runs `f` on the data and saves it: now, or if it was saved a moment
    /// ago, in a moment (`flush_forever`).
    pub fn change<T>(&self, f: impl FnOnce(&mut Data) -> T) -> T {
        let mut k = self.lock();
        let r = f(&mut k.data);
        if k.written.is_none_or(|t| t.elapsed() >= WRITE_EVERY) {
            self.write(&mut k);
        } else {
            k.dirty = true;
        }
        r
    }

    /// Saves what `change` put off.
    pub fn flush(&self) {
        let mut k = self.lock();
        if k.dirty {
            self.write(&mut k);
        }
    }

    /// Keeps the file up to date, on a thread of its own.
    pub fn flush_forever(self: &Arc<Self>) {
        let s = self.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(WRITE_EVERY);
                s.flush();
            }
        });
    }

    pub fn read<T>(&self, f: impl FnOnce(&Data) -> T) -> T {
        f(&self.lock().data)
    }
}

/// A new random ID (never 0).
pub fn new_id() -> u64 {
    let mut b = [0u8; 8];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    u64::from_le_bytes(b) >> 1 | 1
}

/// A random password or token: `n` letters and digits.
pub fn secret(n: usize) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut b = vec![0u8; n];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| CHARS[*x as usize % CHARS.len()] as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_run_out_and_are_limited() {
        let mut d = Data::default();
        d.add_token("a".into(), 1, 1000);
        assert_eq!(d.token_user("a", 1000 + TOKEN_SECS), Some(1));
        assert_eq!(d.token_user("a", 1000 + TOKEN_SECS + 601), None);
        assert_eq!(d.token_user("b", 1000), None);
        for n in 0..MAX_TOKENS as i64 {
            d.add_token(format!("t{n}"), 1, 2000 + n);
        }
        assert_eq!(d.tokens.len(), MAX_TOKENS, "the oldest one went");
        assert_eq!(d.token_user("a", 2000), None);
        d.add_token("late".into(), 2, 10 * TOKEN_SECS);
        assert_eq!((d.tokens.len(), d.token_times.len()), (1, 1), "the ones that ran out went");
    }

    #[test]
    fn nobody_fills_the_store() {
        let mut d = Data::default();
        let big = || vec![0u8; 400 << 10];
        assert_eq!(d.keep_blob(false, "users/1/", "users/1/a".into(), big()), Ok(()));
        assert_eq!(d.keep_blob(false, "users/1/", "users/1/b".into(), big()), Ok(()));
        assert_eq!(d.keep_blob(false, "users/1/", "users/1/c".into(), big()), Err(Full));
        assert_eq!(d.keep_blob(false, "users/1/", "users/1/a".into(), big()), Ok(()), "in its own place");
        assert_eq!(d.keep_blob(false, "users/2/", "users/2/a".into(), big()), Ok(()), "others aren't in the way");
        let n = (3..1000).filter(|n| d.keep_blob(false, &format!("users/{n}/"), format!("users/{n}/a"), big()).is_ok()).count();
        assert!((n + 3) * (400 << 10) <= MAX_ALL_BLOBS);
        for n in 0..PER_ACCOUNT as u64 {
            assert_eq!(d.room_for_land(5), Ok(()));
            d.lands.insert(n + 1, Land { account: 5, ..Default::default() });
        }
        assert_eq!(d.room_for_land(5), Err(Full));
        assert_eq!(d.room_for_land(6), Ok(()));
    }

    /// The file of a server before 0.4.4 opens, with its sign-ins; and what
    /// this version writes has all that version looks for.
    #[test]
    fn opens_an_older_file() {
        let d = crate::gate::tests::folder("store-old");
        std::fs::write(d.join("store.json"), br#"{"lands":{"5":{"name":"I","display_id":1,"in_app_id":2,"region":0,"hemisphere":0,"password":"p","account":9}},"users":{},"tokens":{"tok":7},"profiles":{"lands/5":[1,2]}}"#).unwrap();
        let s = Store::open(&d).unwrap();
        assert_eq!(s.read(|d| d.token_user("tok", now())), Some(7));
        s.change(|d| d.users.insert(1, User::default()));
        s.change(|d| d.users.insert(2, User::default()));
        s.flush();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join("store.json")).unwrap()).unwrap();
        assert!(v["users"].get("2").is_some() && v["tokens"]["tok"] == 7 && v["lands"]["5"]["password"] == "p");
        let _ = std::fs::remove_dir_all(&d);
    }
}
