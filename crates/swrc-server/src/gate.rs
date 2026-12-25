//! Who may sign in. Two questions, asked at every sign-in (Animal
//! Crossing's island service and the NEX game servers):
//!
//! - Has this player the host's invite? The invite holds a random key made
//!   at the server's first start (`join-key` in the data folder); games
//!   send it with their sign-in.
//! - Is it the same player as last time? Every player's computers send a
//!   proof of their own (see `swrc_profiles::online_id`). The first one
//!   seen for an account is kept (as a hash, in `players.json`), and from
//!   then on nobody signs in as that player without it.
//!
//! A host from before 0.4.4 has friends without a key. For them the file
//! `accept-old-invites` is made when such a server first starts in this
//! version: while it's there, players without the key get in too, but never
//! as a player who has a proof on record. Homeport's window shows it as a
//! switch. New hosts start without it.
//!
//! The files are read at each sign-in, so Homeport can change them while
//! the server runs: deleting `players.json` lets every player sign in anew
//! (someone who lost their settings).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use swrc_profiles::online_id::{KEY_LEN, Token, valid_key};

pub const KEY_FILE: &str = "join-key";
pub const OLD_INVITES_FILE: &str = "accept-old-invites";
pub const PLAYERS_FILE: &str = "players.json";

/// Players kept on record (a host's friends: far fewer).
const MAX_PLAYERS: usize = 2000;

pub struct Gate {
    dir: PathBuf,
    key: String,
    /// One sign-in at a time looks at players.json.
    one: Mutex<()>,
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn new_key() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz012345";
    crate::nex::crypto::random(KEY_LEN).iter().map(|b| CHARS[(*b & 31) as usize] as char).collect()
}

impl Gate {
    /// The gate of the server in `dir`. Call it before anything else makes
    /// files there: that's how a server from before 0.4.4 is told apart.
    pub fn open(dir: &Path) -> anyhow::Result<Gate> {
        let file = dir.join(KEY_FILE);
        let key = std::fs::read_to_string(&file).map(|k| k.trim().to_owned()).unwrap_or_default();
        let key = if valid_key(&key) {
            key
        } else {
            let older = !file.exists() && dir.join("server-cert.der").exists();
            if older {
                std::fs::write(dir.join(OLD_INVITES_FILE), b"")?;
                crate::log("friends who joined before 0.4.4 can still sign in (see Play online with friends in Homeport)");
            }
            let key = new_key();
            std::fs::write(&file, &key)?;
            private(&file);
            key
        };
        Ok(Gate { dir: dir.to_path_buf(), key, one: Mutex::new(()) })
    }

    /// The invite's key.
    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn old_invites(&self) -> bool {
        self.dir.join(OLD_INVITES_FILE).exists()
    }

    pub fn right_key(&self, key: &str) -> bool {
        same(key, &self.key)
    }

    /// The account signing in with `token`, or why not (for the log).
    pub fn check(&self, token: Option<&Token>) -> Result<u64, &'static str> {
        let Some(t) = token.filter(|t| t.account != 0) else { return Err("it shows no Homeport player") };
        let invited = self.right_key(&t.key);
        if !invited && !self.old_invites() {
            return Err("it hasn't the key of this server's invite (Homeport 0.4.4 or newer and a new invite are needed)");
        }
        let _one = self.one.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.dir.join(PLAYERS_FILE);
        let mut players: BTreeMap<String, String> = match std::fs::read(&file) {
            // A damaged file must not let everyone sign in as anyone.
            Ok(b) => serde_json::from_slice(&b).map_err(|_| "players.json can't be read")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err("players.json can't be read"),
        };
        let who = format!("{:016x}", t.account);
        let proof = if t.proof.is_empty() { String::new() } else { crate::tls::fingerprint(t.proof.as_bytes()) };
        match players.get(&who) {
            Some(known) if same(known, &proof) => {}
            Some(_) => return Err("another computer signed in as this player before (two players need two profiles; one player's computers have to be linked)"),
            // Without the key nobody can keep a player's place for himself.
            None if invited && !proof.is_empty() => {
                if players.len() >= MAX_PLAYERS {
                    return Err("too many players are on record");
                }
                players.insert(who, proof);
                let tmp = file.with_extension("json.tmp");
                let text = serde_json::to_vec_pretty(&players).unwrap_or_default();
                if std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &file)).is_err() {
                    return Err("players.json can't be written");
                }
            }
            None => {}
        }
        Ok(t.account)
    }
}

/// The owner's eyes only (Linux; on Windows the settings folder already is).
fn private(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An empty folder for one test.
    pub fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    pub fn token(account: u64, who: &str, key: &str) -> Token {
        let proof = if who.is_empty() { String::new() } else { crate::tls::fingerprint(who.as_bytes()) };
        Token { account, proof, key: key.into() }
    }

    #[test]
    fn a_new_server_needs_the_invite() {
        let d = folder("gate-new");
        let g = Gate::open(&d).unwrap();
        assert!(valid_key(&g.key) && !g.old_invites());
        assert!(g.check(None).is_err());
        assert!(g.check(Some(&token(7, "", ""))).is_err(), "Homeport 0.4.0");
        assert!(g.check(Some(&token(7, "ann", ""))).is_err());
        assert!(g.check(Some(&token(7, "ann", &new_key()))).is_err());
        assert!(g.check(Some(&token(0, "ann", &g.key))).is_err());
        assert_eq!(g.check(Some(&token(7, "ann", &g.key))), Ok(7));
        // The same key at the next start.
        assert_eq!(Gate::open(&d).unwrap().key, g.key);
        assert!(!g.old_invites());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nobody_signs_in_as_another_player() {
        let d = folder("gate-who");
        let g = Gate::open(&d).unwrap();
        let k = g.key.clone();
        assert_eq!(g.check(Some(&token(7, "ann", &k))), Ok(7));
        assert!(g.check(Some(&token(7, "bob", &k))).is_err());
        assert!(g.check(Some(&token(7, "", &k))).is_err());
        assert_eq!(g.check(Some(&token(8, "bob", &k))), Ok(8));
        // After a restart too, and whatever the host allows.
        std::fs::write(d.join(OLD_INVITES_FILE), b"").unwrap();
        let g = Gate::open(&d).unwrap();
        assert!(g.check(Some(&token(7, "", ""))).is_err());
        assert!(g.check(Some(&token(7, "bob", ""))).is_err());
        assert_eq!(g.check(Some(&token(7, "ann", &k))), Ok(7));
        // The host lets everyone sign in anew.
        std::fs::remove_file(d.join(PLAYERS_FILE)).unwrap();
        assert_eq!(g.check(Some(&token(7, "new pc", &k))), Ok(7));
        std::fs::write(d.join(PLAYERS_FILE), b"{ half").unwrap();
        assert!(g.check(Some(&token(9, "eve", &k))).is_err(), "damaged: nobody gets in by it");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A host who updates: friends with 0.4.0, and with the old invite, go
    /// on playing until the host switches that off.
    #[test]
    fn a_host_from_before_keeps_its_friends() {
        let d = folder("gate-old");
        std::fs::write(d.join("server-cert.der"), b"x").unwrap();
        let g = Gate::open(&d).unwrap();
        assert!(g.old_invites());
        assert_eq!(g.check(Some(&token(7, "", ""))), Ok(7));
        assert_eq!(g.check(Some(&token(7, "ann", ""))), Ok(7), "updated, with the old invite");
        assert_eq!(g.check(Some(&token(7, "bob", &g.key))), Ok(7), "nobody without the key had taken the place");
        std::fs::remove_file(d.join(OLD_INVITES_FILE)).unwrap();
        assert!(g.check(Some(&token(8, "", ""))).is_err());
        assert!(!Gate::open(&d).unwrap().old_invites(), "off stays off");
        let _ = std::fs::remove_dir_all(&d);
    }
}
