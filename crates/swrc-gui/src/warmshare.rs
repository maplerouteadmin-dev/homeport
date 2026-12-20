//! Shared warm-up lists, Homeport's side (the format and what a key holds:
//! `swrc_profiles::warmshare`; the game's side: the runtime's `warmshare`).
//! Off unless the player turns it on and a server is set; there is no
//! server built in. When on, a game starts with the server and its title
//! and build id in its environment (it fetches the shared list itself, in
//! the background), and after it closes Homeport sends the keys it built
//! that the server hasn't seen from here.
//!
//! The setting lives in warmshare.json beside Homeport's settings, with a
//! random secret made the first time; the uploader id sent with a game's
//! keys is a hash of that secret and the game build, so the server can
//! tell players apart without knowing who they are, and ids for two games
//! can't be matched up.

use std::path::{Path, PathBuf};
use std::process::Command;
use swrc_profiles::warmshare::{self as fmt, MAX_KEYS_PER_UPLOAD, Upload};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// The server's address (http:// or https://), empty for none.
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

pub fn load() -> Settings {
    let v = read();
    Settings {
        on: v.get("on").and_then(|x| x.as_bool()).unwrap_or(false),
        server: v.get("server").and_then(|x| x.as_str()).unwrap_or_default().to_owned(),
    }
}

pub fn save(s: &Settings) {
    let Some(p) = path() else { return };
    let mut v = read();
    v["on"] = s.on.into();
    v["server"] = s.server.trim().into();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, v.to_string());
}

/// The server, when sharing is on and one is set.
fn server() -> Option<String> {
    let s = load();
    let url = s.server.trim().trim_end_matches('/').to_owned();
    (s.on && (url.starts_with("http://") || url.starts_with("https://"))).then_some(url)
}

/// This install's secret (made the first time it's needed).
fn secret() -> Option<String> {
    let v = read();
    if let Some(s) = v.get("secret").and_then(|x| x.as_str()).filter(|s| s.len() == 64) {
        return Some(s.to_owned());
    }
    let mut b = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).ok()?;
    let s: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let p = path()?;
    let mut v = v;
    v["secret"] = s.clone().into();
    let _ = std::fs::create_dir_all(p.parent()?);
    std::fs::write(p, v.to_string()).ok()?;
    Some(s)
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
/// on). Never in the way: a failure is only logged.
pub fn after_play(folder: &Path) {
    let (Some(url), Some((title, build))) = (server(), game_of(folder)) else { return };
    let cache = folder.join("shader_cache");
    match upload(&url, &cache, &title, &build) {
        Ok(0) => {}
        Ok(n) => eprintln!("[warmshare] sent {n} pipeline keys"),
        Err(e) => eprintln!("[warmshare] keys not sent ({e}); they go next time"),
    }
}

/// Sends the keys in `cache`'s warm-up list that weren't sent or received
/// before; returns how many were sent.
pub fn upload(url: &str, cache: &Path, title: &str, build: &str) -> Result<usize, String> {
    let list = std::fs::read_to_string(cache.join("pipelines.list")).unwrap_or_default();
    let known_path = cache.join("pipelines.shared");
    let known = std::fs::read_to_string(&known_path).unwrap_or_default();
    let mut keys = fmt::new_keys(&list, &known);
    keys.truncate(MAX_KEYS_PER_UPLOAD);
    if keys.is_empty() {
        return Ok(0);
    }
    let secret = secret().ok_or("no secret")?;
    let u = Upload { title: title.into(), build: build.into(), uploader: uploader_id(&secret, title, build), keys };
    let body = cache.join("pipelines.upload.json");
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

fn post(url: &str, body: &Path) -> Result<(), String> {
    let mut c = Command::new("curl");
    c.args(["-sS", "-f", "--connect-timeout", "4", "--max-time", "15", "-H", "Content-Type: application/json", "--data-binary"])
        .arg(format!("@{}", body.display()))
        .arg(url)
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().map_err(|e| format!("curl: {e}"))?;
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

/// `swrc-gui --warmshare on URL | off | status | upload FOLDER`: the
/// setting, and a send, from a command line. Returns the exit code.
pub fn command(args: &[String]) -> i32 {
    let mut s = load();
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("on"), Some(url)) if url.starts_with("http://") || url.starts_with("https://") => {
            s.on = true;
            s.server = url.clone();
            save(&s);
        }
        (Some("off"), _) => {
            s.on = false;
            save(&s);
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
            eprintln!("usage: swrc-gui --warmshare on URL | off | status | upload FOLDER");
            return 2;
        }
    }
    println!("Shared warm-up lists: {}{}", if s.on { "on" } else { "off" }, if s.server.is_empty() { String::new() } else { format!(" (server {})", s.server) });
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
}
