//! Shared warm-up lists, Homeport's side (the format and what a key holds:
//! `swrc_profiles::warmshare`; the game's side: the runtime's `warmshare`).
//! On unless the player turns it off (Set up a game, "Share shader caches
//! with other players", or the full-screen menu's "Shader sharing"); an off
//! chosen since 0.4.0 holds. The server is Homeport's own (`DEFAULT_SERVER`), or
//! another one named in the setting file or, for testing, in
//! `SWRC_WARMSHARE_URL`. When on, a game starts with the server and its
//! title and build id in its environment (it fetches the shared list
//! itself, on its warm-up thread, and checks every key against the GPU
//! before adding it to the local list), and after it closes Homeport sends
//! the keys it built that the server hasn't seen from here: at most once
//! every `UPLOAD_EVERY` per game, in the background, a failure only logged.
//!
//! The setting lives in warmshare.json beside Homeport's settings, with a
//! random secret made the first time; the uploader id sent with a game's
//! keys is a hash of that secret and the game build, so the server can
//! tell players apart without knowing who they are, and ids for two games
//! can't be matched up.

use std::path::{Path, PathBuf};
use std::process::Command;
use swrc_profiles::warmshare::{self as fmt, MAX_KEYS_PER_UPLOAD, Upload};

/// Homeport's shared list server.
pub const DEFAULT_SERVER: &str = "https://homeport-warm.tailc909b0.ts.net";

/// A game's keys go at most this often (a session or two a day is plenty;
/// the server takes 6 uploads per address per 10 minutes).
pub const UPLOAD_EVERY: std::time::Duration = std::time::Duration::from_secs(30 * 60);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// Another server's address (http:// or https://), empty for Homeport's
    /// own. Only set from the command line (`--warmshare on URL`).
    pub server: String,
}

fn path() -> Option<PathBuf> {
    Some(crate::settings_path()?.with_file_name("warmshare.json"))
}

fn read() -> serde_json::Value {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

/// The setting's version: 3 since sharing is on by default (0.4.0). A file
/// that says which way the player chose since then (version 2, the test
/// builds before 0.4.0, or later) holds, off included. No file, or one from
/// 0.3.7 to 0.3.9 (where off was only the default, and on did nothing
/// without a server), is on, as for everyone else; the first start says so
/// once (`notice_due`) and where to turn it off.
const VERSION: u64 = 3;

/// The setting as last changed in this Homeport, the one that counts while
/// it runs: if writing the file fails, turning sharing off still holds
/// (fail-closed) instead of games reading the old "on" from the file.
static SESSION: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

pub fn load() -> Settings {
    if let Some(s) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return s;
    }
    settings_of(&read())
}

fn settings_of(v: &serde_json::Value) -> Settings {
    let server = v.get("server").and_then(|x| x.as_str()).unwrap_or_default().to_owned();
    let chosen = v.get("v").and_then(|x| x.as_u64()).is_some_and(|n| n >= 2);
    let on = if chosen { v.get("on").and_then(|x| x.as_bool()).unwrap_or(true) } else { true };
    Settings { on, server }
}

/// Whether to say, once, that sharing is on and where to turn it off: on,
/// and neither said before nor chosen by the player since 0.4.0.
pub fn notice_due() -> bool {
    notice_due_in(&read(), &load())
}

fn notice_due_in(v: &serde_json::Value, s: &Settings) -> bool {
    let chosen = v.get("v").and_then(|x| x.as_u64()).is_some_and(|n| n >= VERSION);
    s.on && !chosen && v.get("told").and_then(|x| x.as_bool()) != Some(true)
}

/// Notes that the notice was shown (it isn't shown again).
pub fn noticed() {
    let _ = update(|v| {
        v["told"] = true.into();
        true
    });
}

/// Every change to warmshare.json goes through here, one at a time in this
/// Homeport: the file read again under the lock, `change` makes its own
/// change only (true: write it), the file replaced whole. So the upload
/// thread adding the secret can't put back an "on" the player just
/// unticked.
static FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn update(change: impl FnOnce(&mut serde_json::Value) -> bool) -> Result<serde_json::Value, String> {
    let _held = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = path().ok_or("no settings folder")?;
    update_at(&p, change)
}

fn update_at(p: &Path, change: impl FnOnce(&mut serde_json::Value) -> bool) -> Result<serde_json::Value, String> {
    let mut v = std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    if change(&mut v) {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        write_whole(p, &v.to_string()).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(v)
}

/// The one-time words at the first start with sharing on.
pub const NOTICE: &str = "Shader sharing is on: games share the list of shaders they built (no saves, no game files, no names), so new areas stutter less. Turn it off in Set up a game, or Menu > Shader sharing in full screen.";

/// Keeps the setting: at once for this Homeport (see `SESSION`), then in
/// warmshare.json; an error says the file couldn't be written.
pub fn save(s: &Settings) -> Result<(), String> {
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
    update(|v| {
        put_setting(v, s);
        true
    })
    .map(|_| ())
}

fn put_setting(v: &mut serde_json::Value, s: &Settings) {
    v["on"] = s.on.into();
    v["server"] = s.server.trim().into();
    v["v"] = VERSION.into();
    v["told"] = true.into();
}

/// Writes the file whole or not at all (a temp file renamed over it): a
/// write cut short would leave broken JSON, read as no setting and no
/// secret, and a new secret counts this player again on the server.
fn write_whole(p: &Path, text: &str) -> std::io::Result<()> {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    // Unique per write (process and a count), so two writers never share one.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = p.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, p).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The server used when sharing is on: `SWRC_WARMSHARE_URL` (for
/// testing), else the one in the setting, else Homeport's own.
pub fn server_of(s: &Settings, env: Option<&str>) -> Option<String> {
    let web = |u: &str| {
        let u = u.trim().trim_end_matches('/');
        (u.starts_with("http://") || u.starts_with("https://")).then(|| u.to_owned())
    };
    env.and_then(web).or_else(|| web(&s.server)).or_else(|| web(DEFAULT_SERVER))
}

/// The server, when sharing is on.
fn server() -> Option<String> {
    let s = load();
    if !s.on {
        return None;
    }
    server_of(&s, std::env::var("SWRC_WARMSHARE_URL").ok().as_deref())
}

/// This install's secret (made the first time it's needed).
fn secret() -> Option<String> {
    let _held = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    secret_at(&path()?)
}

/// Adds a secret to the file at `p` if it has none (and nothing else:
/// the on/off value is left as the file has it); the caller holds
/// `FILE_LOCK`.
fn secret_at(p: &Path) -> Option<String> {
    let mut made = None;
    let v = update_at(p, |v| {
        if v.get("secret").and_then(|x| x.as_str()).is_some_and(|s| s.len() == 64) {
            return false;
        }
        let mut b = [0u8; 32];
        if ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).is_err() {
            return false;
        }
        let s: String = b.iter().map(|x| format!("{x:02x}")).collect();
        v["secret"] = s.clone().into();
        made = Some(s);
        true
    })
    .ok()?;
    made.or_else(|| v.get("secret").and_then(|x| x.as_str()).filter(|s| s.len() == 64).map(str::to_owned))
}

/// The uploader id for one game build: a hash of the secret and the game.
pub fn uploader_id(secret: &str, title: &str, build: &str) -> String {
    use sha2::Digest;
    let h = sha2::Sha256::digest(format!("homeport warm-up list uploader\n{secret}\n{title}\n{build}").as_bytes());
    h.iter().map(|x| format!("{x:02x}")).collect()
}

/// A prepared game's title id and build id, if it is a supported game
/// build.
pub fn game_of(folder: &Path) -> Option<(String, String)> {
    let title = crate::games::title_id(folder)?;
    let mut head = [0u8; 0x60];
    use std::io::Read;
    std::fs::File::open(folder.join("exefs").join("main.nso")).ok()?.read_exact(&mut head).ok()?;
    let build = fmt::build_from_nso_header(&head)?;
    fmt::valid_game(&title, &build).then_some((title, build))
}

/// What a game starts with when sharing is on (else nothing).
pub fn game_env(folder: &Path) -> Vec<(String, String)> {
    let (Some(url), Some((title, build))) = (server(), game_of(folder)) else { return Vec::new() };
    vec![("SWRC_WARMSHARE_URL".to_owned(), url), ("SWRC_WARMSHARE_GAME".to_owned(), format!("{title}/{build}"))]
}

/// After a game closes: sends what it built that's new (when sharing is
/// on, and not more often than `UPLOAD_EVERY`). Never in the way: a
/// failure is only logged, and the keys go next time.
pub fn after_play(folder: &Path) {
    let (Some(url), Some((title, build))) = (server(), game_of(folder)) else { return };
    let cache = folder.join("shader_cache");
    if !due(&cache, std::time::SystemTime::now()) {
        return;
    }
    match upload(&url, &cache, &title, &build) {
        Ok(0) => {}
        Ok(n) => eprintln!("[warmshare] sent {n} pipeline keys"),
        Err(e) => eprintln!("[warmshare] keys not sent ({e}); they go next time"),
    }
}

/// Whether a send is due for this shader cache (none in the last
/// `UPLOAD_EVERY`); if so, notes the time now, whether the send works or
/// not, so an unreachable server isn't asked after every session either.
/// A send cut off part way (its Homeport killed: Steam's Exit game) left
/// its body behind: that one is due again at once.
pub fn due(cache: &Path, now: std::time::SystemTime) -> bool {
    let stamp = cache.join("pipelines.sent-at");
    let now = now.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let last = std::fs::read_to_string(&stamp).ok().and_then(|t| t.trim().parse::<u64>().ok());
    let cut_off = cache.join(UPLOAD_BODY).is_file();
    // A time ahead of now (a clock put back) doesn't block sending for long.
    if !cut_off
        && let Some(last) = last
        && last <= now
        && now - last < UPLOAD_EVERY.as_secs()
    {
        return false;
    }
    if !cache.is_dir() {
        return false;
    }
    let _ = std::fs::write(stamp, now.to_string());
    true
}

/// Sends the keys in `cache`'s warm-up list that weren't sent or received
/// before; returns how many were sent.
pub fn upload(url: &str, cache: &Path, title: &str, build: &str) -> Result<usize, String> {
    upload_as(url, cache, title, build, || secret().map(|s| uploader_id(&s, title, build)))
}

/// `upload`, with the uploader id from `who` (asked only when there is
/// something to send).
pub fn upload_as(url: &str, cache: &Path, title: &str, build: &str, who: impl FnOnce() -> Option<String>) -> Result<usize, String> {
    let list = std::fs::read_to_string(cache.join("pipelines.list")).unwrap_or_default();
    let known_path = cache.join("pipelines.shared");
    let known = std::fs::read_to_string(&known_path).unwrap_or_default();
    let mut keys = fmt::new_keys(&list, &known);
    keys.truncate(MAX_KEYS_PER_UPLOAD);
    if keys.is_empty() {
        // (One cut off earlier whose keys went since.)
        let _ = std::fs::remove_file(cache.join(UPLOAD_BODY));
        return Ok(0);
    }
    let uploader = who().ok_or("no uploader id")?;
    let u = Upload { title: title.into(), build: build.into(), uploader, keys };
    let body = cache.join(UPLOAD_BODY);
    std::fs::write(&body, u.to_json()).map_err(|e| e.to_string())?;
    let sent = post(&fmt::address(url, title, build), &body);
    let _ = std::fs::remove_file(&body);
    sent?;
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&known_path).map_err(|e| e.to_string())?;
    let mut text = String::new();
    for k in &u.keys {
        text.push_str(k);
        text.push('\n');
    }
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(u.keys.len())
}

/// What is being sent, in the shader cache while it goes.
const UPLOAD_BODY: &str = "pipelines.upload.json";

fn post(url: &str, body: &Path) -> Result<(), String> {
    let mut c = Command::new("curl");
    c.args(["-sS", "-f", "--connect-timeout", "3", "--max-time", "10", "-H", "Content-Type: application/json", "--data-binary"])
        .arg(format!("@{}", body.display()))
        .arg(url)
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    // No curl (a Linux without it): one quiet line in the log, next time.
    let out = c.output().map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "no curl here".to_owned() } else { format!("curl: {e}") })?;
    match out.status.code() {
        Some(0) => Ok(()),
        // Only curl's error number: its words name the server.
        Some(7) => Err("server not reached".into()),
        Some(22) => Err("server refused".into()),
        Some(28) => Err("timed out".into()),
        Some(n) => Err(format!("curl error {n}")),
        None => Err("curl stopped".into()),
    }
}

/// `swrc-gui --warmshare on [URL] | off | status | upload FOLDER`: the
/// setting, and a send (not held back by `UPLOAD_EVERY`), from a command
/// line. `on` alone uses Homeport's server; `on URL` another. Returns the
/// exit code.
pub fn command(args: &[String]) -> i32 {
    let mut s = load();
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("on"), Some(url)) if url.starts_with("http://") || url.starts_with("https://") => {
            s.on = true;
            s.server = url.clone();
            if let Err(e) = save(&s) {
                eprintln!("Couldn't save the setting: {e}");
                return 1;
            }
        }
        (Some("on"), None) => {
            s.on = true;
            s.server.clear();
            if let Err(e) = save(&s) {
                eprintln!("Couldn't save the setting: {e}");
                return 1;
            }
        }
        (Some("off"), _) => {
            s.on = false;
            if let Err(e) = save(&s) {
                eprintln!("Couldn't save the setting: {e}");
                return 1;
            }
        }
        (Some("status"), _) => {}
        (Some("upload"), Some(folder)) => {
            let folder = Path::new(folder);
            let (Some(url), Some((title, build))) = (server(), game_of(folder)) else {
                eprintln!("Sharing is off, or {} isn't a supported game build.", folder.display());
                return 1;
            };
            return match upload(&url, &folder.join("shader_cache"), &title, &build) {
                Ok(n) => {
                    println!("Sent {n} pipeline keys.");
                    0
                }
                Err(e) => {
                    eprintln!("Not sent: {e}");
                    1
                }
            };
        }
        _ => {
            eprintln!("usage: swrc-gui --warmshare on [URL] | off | status | upload FOLDER");
            return 2;
        }
    }
    let url = server_of(&s, std::env::var("SWRC_WARMSHARE_URL").ok().as_deref()).unwrap_or_default();
    println!("Shared shader caches: {} (server {url})", if s.on { "on" } else { "off" });
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploader_ids_differ_per_game_and_install() {
        let a = uploader_id(&"1".repeat(64), "01008db008c2c000", "A");
        assert!(fmt::valid_uploader(&a));
        assert_ne!(a, uploader_id(&"1".repeat(64), "01006f8002326000", "A"));
        assert_ne!(a, uploader_id(&"2".repeat(64), "01008db008c2c000", "A"));
        assert_eq!(a, uploader_id(&"1".repeat(64), "01008db008c2c000", "A"));
    }

    #[test]
    fn an_upload_sends_only_new_keys_and_never_reaches_out_when_there_are_none() {
        let dir = std::env::temp_dir().join(format!("swrc-gui-warmshare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = r#"{"a":[[0,0,106,0]],"atc":false,"b":[],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":["vs_6cfb7899c2f57fa7224e18b4"],"sc":129,"st":[[0,false]],"tc":2}"#;
        std::fs::write(dir.join("pipelines.list"), format!("{line}\n{line}\n")).unwrap();
        std::fs::write(dir.join("pipelines.shared"), format!("{line}\n")).unwrap();
        // Everything is known: nothing to send, and no server is asked (the
        // address can't be reached).
        assert_eq!(upload("http://127.0.0.1:9", &dir, "01008db008c2c000", "A16802625E7826BF83B6F9708E475B912A9AB7DF"), Ok(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_setting_file_is_replaced_whole() {
        let dir = std::env::temp_dir().join(format!("swrc-gui-warmshare-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("warmshare.json");
        write_whole(&p, "{\"on\":true}").unwrap();
        write_whole(&p, "{\"on\":false,\"secret\":\"x\"}").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"on\":false,\"secret\":\"x\"}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn off_holds_for_the_session_even_if_the_file_cant_be_written() {
        // SESSION is what load() answers once save() ran, file or not.
        let before = SESSION.lock().unwrap().clone();
        *SESSION.lock().unwrap() = Some(Settings { on: true, server: String::new() });
        assert!(load().on);
        *SESSION.lock().unwrap() = Some(Settings { on: false, server: String::new() });
        assert!(!load().on);
        assert!(server().is_none(), "no server: games start without sharing");
        *SESSION.lock().unwrap() = before;
    }

    #[test]
    fn on_by_default_and_an_off_chosen_since_holds() {
        use serde_json::json;
        assert!(settings_of(&json!({})).on, "no file: on");
        assert!(settings_of(&json!({"secret": "x"})).on, "only a secret: on");
        assert!(settings_of(&json!({"on": true, "server": ""})).on, "0.3.9 with the box ticked");
        assert!(settings_of(&json!({"on": false, "server": ""})).on, "0.3.9 left at its default (off)");
        assert!(settings_of(&json!({"on": true, "server": "https://other.example"})).on);
        assert_eq!(settings_of(&json!({"on": false, "server": "https://other.example"})).server, "https://other.example");
        assert!(settings_of(&json!({"on": true, "server": "", "v": 3})).on);
        assert!(!settings_of(&json!({"on": false, "server": "", "v": 3})).on, "turned off since 0.4.0: stays off");
        assert!(!settings_of(&json!({"on": false, "server": "", "v": 2})).on, "turned off in a 0.4.0 test build");
        assert!(!settings_of(&json!({"on": false, "v": 7})).on, "a later version's off");
    }

    /// The upload thread adding the secret and the player unticking at the
    /// same moment: the off always survives, and the file stays whole.
    #[test]
    fn adding_the_secret_never_brings_back_an_on_the_player_unticked() {
        let dir = std::env::temp_dir().join(format!("swrc-gui-warmshare-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("warmshare.json");
        let off = Settings { on: false, server: String::new() };
        for round in 0..50 {
            let _ = std::fs::remove_file(&p);
            std::fs::write(&p, r#"{"on":true,"v":3}"#).unwrap();
            let lock = std::sync::Arc::new(std::sync::Mutex::new(()));
            let (l1, p1) = (lock.clone(), p.clone());
            let a = std::thread::spawn(move || {
                let _h = l1.lock().unwrap();
                secret_at(&p1)
            });
            let (l2, p2, s2) = (lock.clone(), p.clone(), off.clone());
            let b = std::thread::spawn(move || {
                let _h = l2.lock().unwrap();
                update_at(&p2, |v| {
                    put_setting(v, &s2);
                    true
                })
            });
            let secret = a.join().unwrap().expect("a secret");
            b.join().unwrap().unwrap();
            let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).expect("whole JSON");
            assert!(!settings_of(&v).on, "round {round}: off held");
            assert_eq!(v["secret"].as_str(), Some(secret.as_str()), "round {round}: secret kept");
        }
        // The real lock: secret() and save() both go through FILE_LOCK;
        // a secret added to a file never changes its on/off value.
        std::fs::write(&p, r#"{"on":false,"v":3}"#).unwrap();
        let s = secret_at(&p).unwrap();
        assert_eq!(secret_at(&p).as_deref(), Some(s.as_str()), "made once");
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(!settings_of(&v).on);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_notice_is_shown_once_and_never_after_a_choice() {
        use serde_json::json;
        let on = Settings { on: true, server: String::new() };
        let off = Settings { on: false, server: String::new() };
        assert!(notice_due_in(&json!({}), &on), "first start");
        assert!(notice_due_in(&json!({"on": false}), &on), "from 0.3.9");
        assert!(!notice_due_in(&json!({"told": true}), &on), "said before");
        assert!(!notice_due_in(&json!({"on": true, "v": 3}), &on), "chose it");
        assert!(!notice_due_in(&json!({}), &off), "off this session: nothing to say");
    }

    #[test]
    fn the_server_is_homeports_unless_another_is_named() {
        let mut s = Settings { on: true, server: String::new() };
        assert_eq!(server_of(&s, None).as_deref(), Some(DEFAULT_SERVER));
        assert_eq!(server_of(&s, Some("")).as_deref(), Some(DEFAULT_SERVER));
        assert_eq!(server_of(&s, Some("not a url")).as_deref(), Some(DEFAULT_SERVER));
        assert_eq!(server_of(&s, Some(" http://127.0.0.1:8787/ ")).as_deref(), Some("http://127.0.0.1:8787"));
        s.server = "https://other.example/".into();
        assert_eq!(server_of(&s, None).as_deref(), Some("https://other.example"));
        assert_eq!(server_of(&s, Some("http://127.0.0.1:1")).as_deref(), Some("http://127.0.0.1:1"));
        assert!(!DEFAULT_SERVER.ends_with('/') && DEFAULT_SERVER.starts_with("https://"));
    }

    #[test]
    fn sends_are_held_back_for_a_while_after_one() {
        let dir = std::env::temp_dir().join(format!("swrc-gui-warmshare-due-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        assert!(!due(&dir, t), "no shader cache: nothing to send");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(due(&dir, t));
        assert!(!due(&dir, t + std::time::Duration::from_secs(60)));
        assert!(!due(&dir, t + UPLOAD_EVERY - std::time::Duration::from_secs(1)));
        assert!(due(&dir, t + UPLOAD_EVERY));
        // A clock put back doesn't hold sends back for good.
        assert!(due(&dir, t));
        std::fs::write(dir.join("pipelines.sent-at"), "junk").unwrap();
        assert!(due(&dir, t + std::time::Duration::from_secs(5)));
        // One cut off while it went: again at once.
        assert!(!due(&dir, t + std::time::Duration::from_secs(10)));
        std::fs::write(dir.join(UPLOAD_BODY), "{}").unwrap();
        assert!(due(&dir, t + std::time::Duration::from_secs(15)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Three players against a local swrc-warmshare (127.0.0.1, a temp data
    /// folder, keys served after 2 uploaders), with the same code Homeport
    /// and the game use: two send, the third gets what both sent.
    #[test]
    fn end_to_end_against_a_local_server() {
        const TITLE: &str = "01008db008c2c000";
        const BUILD: &str = "A16802625E7826BF83B6F9708E475B912A9AB7DF";
        let root = std::env::temp_dir().join(format!("swrc-gui-warmshare-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let config = swrc_server::warmshare::Config {
            listen: format!("127.0.0.1:{port}").parse().unwrap(),
            data: root.join("server-data"),
            min_uploaders: 2,
            behind_proxy: false,
            trusted_proxies: Vec::new(),
            limits: swrc_server::warmshare::Limits::default(),
            stats: None,
        };
        std::thread::spawn(move || swrc_server::warmshare::run(config));
        let url = format!("http://127.0.0.1:{port}");
        let up = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        });
        assert!(up, "local server didn't start");

        let key = |n: u32| {
            format!(
                r#"{{"a":[[0,0,106,0]],"atc":false,"b":[],"c":[122],"d":129,"dc":false,"dm":true,"l":null,"pm":0,"pp":3,"s":["vs_{n:024x}"],"sc":129,"st":[[0,false]],"tc":2}}"#
            )
        };
        let player = |name: &str, keys: &[u32]| {
            let cache = root.join(name).join("shader_cache");
            std::fs::create_dir_all(&cache).unwrap();
            let list: String = keys.iter().map(|n| key(*n) + "\n").collect();
            std::fs::write(cache.join("pipelines.list"), list + "not a key\n").unwrap();
            cache
        };
        // What the game does at start (the runtime's warmshare::download):
        // fetch with curl, gzip asked, and read it with the same checks.
        let fetch = || {
            let out = std::process::Command::new("curl")
                .args(["-sS", "-f", "--compressed", "--max-time", "10"])
                .arg(fmt::address(&url, TITLE, BUILD))
                .output()
                .expect("curl");
            assert!(out.status.success(), "fetch failed");
            fmt::Shared::parse(&out.stdout, TITLE, BUILD).expect("a valid shared list")
        };
        let id = |c: char| Some(uploader_id(&c.to_string().repeat(64), TITLE, BUILD));

        let a = player("a", &[1, 2, 3]);
        assert_eq!(upload_as(&url, &a, TITLE, BUILD, || id('a')), Ok(3));
        assert_eq!(upload_as(&url, &a, TITLE, BUILD, || id('a')), Ok(0), "sent before: not again");
        assert!(fetch().keys.is_empty(), "one uploader isn't enough");

        let b = player("b", &[2, 3, 4]);
        assert_eq!(upload_as(&url, &b, TITLE, BUILD, || id('b')), Ok(3));
        let shared = fetch();
        let want: Vec<String> = [2, 3].iter().map(|n| fmt::canonical_line(&key(*n)).unwrap()).collect();
        let mut got = shared.keys.clone();
        got.sort();
        assert_eq!(got, want, "the keys both sent, nothing else");

        // A key the server already has isn't sent back by a player who got
        // it from there (the runtime notes those in pipelines.shared).
        let c = player("c", &[2, 3]);
        std::fs::write(c.join("pipelines.shared"), shared.keys.join("\n") + "\n").unwrap();
        assert_eq!(upload_as(&url, &c, TITLE, BUILD, || panic!("nothing to send: no id needed")), Ok(0));

        // Refused uploads come back as errors, never a panic, and the keys
        // stay unsent (they go next time).
        let d = player("d", &[9]);
        assert!(upload_as(&url, &d, "0100000000000000", BUILD, || id('d')).is_err(), "not a supported game");
        assert!(!d.join("pipelines.shared").exists());
        assert_eq!(upload_as("http://127.0.0.1:9", &d, TITLE, BUILD, || id('d')), Err("server not reached".into()));
        let _ = std::fs::remove_dir_all(&root);
    }
}
