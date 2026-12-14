//! What the server remembers, kept as one JSON file in the data folder and
//! written after every change.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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
}

pub struct Store {
    path: PathBuf,
    data: Mutex<Data>,
}

impl Store {
    pub fn open(dir: &Path) -> anyhow::Result<Self> {
        let path = dir.join("store.json");
        let data = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b)?,
            Err(_) => Data::default(),
        };
        Ok(Store { path, data: Mutex::new(data) })
    }

    /// Runs `f` on the data and saves it.
    pub fn change<T>(&self, f: impl FnOnce(&mut Data) -> T) -> T {
        let mut d = self.data.lock().unwrap_or_else(|e| e.into_inner());
        let r = f(&mut d);
        if let Ok(b) = serde_json::to_vec_pretty(&*d) {
            let tmp = self.path.with_extension("json.tmp");
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
            }
        }
        r
    }

    pub fn read<T>(&self, f: impl FnOnce(&Data) -> T) -> T {
        f(&self.data.lock().unwrap_or_else(|e| e.into_inner()))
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
