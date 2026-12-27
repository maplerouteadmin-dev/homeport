//! Library art from SteamGridDB (steamgriddb.com), with the player's own
//! free API key (steamgriddb.com > Preferences > API; Troubleshooting
//! tools > SteamGridDB API key). Add to Steam uses it when a key is set:
//! the game is looked up by name, and the best-rated still image of each
//! kind (portrait grid 600x900, wide grid 920x430, hero, logo, icon) is
//! downloaded. No key, no answer or no match: Add to Steam makes its art
//! from the game's own icon, as before.
//!
//! The key goes to curl on its standard input (`--header @-`), never on a
//! command line or into a log.

use std::io::Write;
use std::process::{Command, Stdio};

/// The API (HOMEPORT_SGDB_API=http://127.0.0.1:port for a local test
/// server; anything else must be https).
pub fn api() -> String {
    std::env::var("HOMEPORT_SGDB_API")
        .ok()
        .filter(|a| a.starts_with("http://127.0.0.1:") || a.starts_with("https://"))
        .unwrap_or_else(|| "https://www.steamgriddb.com/api/v2".into())
}

/// One kind of library art, with the name Steam looks for in
/// `userdata/<account>/config/grid/` (`<app id><suffix>.<ext>`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Grid,
    Wide,
    Hero,
    Logo,
    Icon,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Grid, Kind::Wide, Kind::Hero, Kind::Logo, Kind::Icon];

    pub fn suffix(self) -> &'static str {
        match self {
            Kind::Grid => "p",
            Kind::Wide => "",
            Kind::Hero => "_hero",
            Kind::Logo => "_logo",
            Kind::Icon => "_icon",
        }
    }

    /// The API's list of this kind for a game, best rated first.
    fn query(self, game: u64) -> String {
        let still = "types=static&nsfw=false&humor=false";
        match self {
            Kind::Grid => format!("/grids/game/{game}?dimensions=600x900&mimes=image/png,image/jpeg&{still}"),
            Kind::Wide => format!("/grids/game/{game}?dimensions=920x430,460x215&mimes=image/png,image/jpeg&{still}"),
            Kind::Hero => format!("/heroes/game/{game}?mimes=image/png,image/jpeg&{still}"),
            Kind::Logo => format!("/logos/game/{game}?mimes=image/png&{still}"),
            Kind::Icon => format!("/icons/game/{game}?mimes=image/png&{still}"),
        }
    }
}

/// The file Steam reads for `kind` of the shortcut `app_id`.
pub fn file_name(app_id: u32, kind: Kind, ext: &str) -> String {
    format!("{app_id}{}.{ext}", kind.suffix())
}

/// A downloaded image: its kind, bytes and file extension.
#[derive(Clone, Debug, PartialEq)]
pub struct Art {
    pub kind: Kind,
    pub bytes: Vec<u8>,
    pub ext: &'static str,
}

/// Fetches a URL (with the key for the API's own addresses).
pub trait Fetch {
    fn get(&self, url: &str, key: Option<&str>) -> Result<Vec<u8>, String>;
}

/// The real one: curl (on every Windows 10+ and SteamOS).
pub struct Curl;

impl Fetch for Curl {
    fn get(&self, url: &str, key: Option<&str>) -> Result<Vec<u8>, String> {
        let local = url.starts_with("http://127.0.0.1:");
        if !url.starts_with("https://") && !local {
            return Err("not an https address".into());
        }
        let mut c = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
        // A plain user agent: nothing about the computer or curl's version.
        c.args(["--fail", "--silent", "--show-error", "--location", "--max-time", "30", "--max-filesize", "33554432", "--user-agent", "Homeport"]);
        if !local {
            c.args(["--proto", "=https", "--proto-redir", "=https"]);
        }
        if key.is_some() {
            c.args(["--header", "@-"]);
        }
        c.arg(url).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // no console window
        }
        let mut child = c.spawn().map_err(|e| format!("could not run curl: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            if let Some(k) = key {
                let _ = writeln!(stdin, "Authorization: Bearer {}", k.trim());
            }
        }
        let out = child.wait_with_output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            if key.is_some() && (why.contains(" 401") || why.contains(" 403")) {
                return Err(BAD_KEY.into());
            }
            // curl's words name the address at most, never the key.
            return Err(why.trim().lines().last().unwrap_or("no answer").to_owned());
        }
        Ok(out.stdout)
    }
}

/// What Curl says when SteamGridDB turns the key away (401/403).
pub const BAD_KEY: &str = "it didn't take the API key: check it in Troubleshooting tools";

/// A key as pasted, cleaned up: no spaces or line breaks anywhere (a
/// paste can bring them), no quotes around it, no "Bearer " before it.
pub fn clean_key(raw: &str) -> String {
    let k: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let k = k.trim_matches(|c| c == '"' || c == '\'' || c == '`');
    let k = k.strip_prefix("Bearer").or_else(|| k.strip_prefix("bearer")).unwrap_or(k);
    k.to_owned()
}

/// Why a key couldn't be confirmed.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyCheck {
    /// SteamGridDB turned it away (its words, or ours).
    Refused(String),
    /// SteamGridDB couldn't be asked (no connection, ...).
    NoAnswer(String),
}

/// Asks SteamGridDB whether it takes `key` (a search for `name`).
pub fn check_key(f: &dyn Fetch, api: &str, key: &str, name: &str) -> Result<(), KeyCheck> {
    if key.is_empty() {
        return Err(KeyCheck::Refused("it's empty".into()));
    }
    let bytes = match f.get(&format!("{api}/search/autocomplete/{}", encode(name)), Some(key)) {
        Ok(b) => b,
        Err(e) if e == BAD_KEY => return Err(KeyCheck::Refused("SteamGridDB doesn't know this key".into())),
        Err(e) => return Err(KeyCheck::NoAnswer(e)),
    };
    match json(&bytes) {
        Ok(_) => Ok(()),
        Err(e) if e.starts_with("SteamGridDB said") => Err(KeyCheck::Refused(e)),
        Err(e) => Err(KeyCheck::NoAnswer(e)),
    }
}

/// Percent-encodes a search term for a URL path.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn json(bytes: &[u8]) -> Result<serde_json::Value, String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| "SteamGridDB's answer wasn't readable".to_string())?;
    if v.get("success").and_then(|s| s.as_bool()) == Some(false) {
        let e = v.get("errors").and_then(|e| e.as_array()).and_then(|e| e.first()).and_then(|e| e.as_str()).unwrap_or("refused");
        return Err(format!("SteamGridDB said: {e}"));
    }
    Ok(v)
}

/// Folds a name for comparing ("Pokémon Shield" = "pokemon shield").
fn fold(s: &str) -> String {
    crate::games::file_name_for(s).to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The SteamGridDB game for `name`: the one whose name matches it, else
/// the first the search gives.
pub fn find_game(f: &dyn Fetch, api: &str, key: &str, name: &str) -> Result<Option<(u64, String)>, String> {
    let v = json(&f.get(&format!("{api}/search/autocomplete/{}", encode(name)), Some(key))?)?;
    let list: Vec<(u64, String)> = v
        .get("data")
        .and_then(|d| d.as_array())
        .into_iter()
        .flatten()
        .filter_map(|g| Some((g.get("id")?.as_u64()?, g.get("name")?.as_str()?.to_owned())))
        .collect();
    let want = fold(name);
    Ok(list.iter().find(|(_, n)| fold(n) == want).or(list.first()).cloned())
}

/// The best image of each kind for `name` (kinds it has none of are left
/// out). Err: the search itself failed (no answer, a wrong key).
pub fn fetch_art(f: &dyn Fetch, api: &str, key: &str, name: &str) -> Result<(String, Vec<Art>), String> {
    let Some((game, found)) = find_game(f, api, key, name)? else {
        return Err(format!("SteamGridDB has no game named \"{name}\""));
    };
    let mut out = Vec::new();
    for kind in Kind::ALL {
        let Ok(v) = f.get(&format!("{api}{}", kind.query(game)), Some(key)).and_then(|b| json(&b)) else { continue };
        let Some(best) = v.get("data").and_then(|d| d.as_array()).and_then(|d| d.first()) else { continue };
        let Some(url) = best.get("url").and_then(|u| u.as_str()) else { continue };
        let Ok(bytes) = f.get(url, None) else { continue };
        // What the bytes are, not what the address says.
        let ext = match image::guess_format(&bytes) {
            Ok(image::ImageFormat::Png) => "png",
            Ok(image::ImageFormat::Jpeg) => "jpg",
            _ => continue,
        };
        out.push(Art { kind, bytes, ext });
    }
    Ok((found, out))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Answers by address; records what was asked (with the key or not).
    pub struct Fake {
        pub answers: Vec<(String, Result<Vec<u8>, String>)>,
        pub asked: RefCell<Vec<(String, bool)>>,
    }

    impl Fetch for Fake {
        fn get(&self, url: &str, key: Option<&str>) -> Result<Vec<u8>, String> {
            self.asked.borrow_mut().push((url.to_owned(), key.is_some()));
            self.answers.iter().find(|(u, _)| url.starts_with(u.as_str())).map(|(_, a)| a.clone()).unwrap_or_else(|| Err("404".into()))
        }
    }

    pub fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = Vec::new();
        image::RgbImage::new(w, h).write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png).unwrap();
        b
    }

    /// A SteamGridDB that knows one game, with a grid, a hero and a logo.
    pub fn fake() -> Fake {
        let list = |url: &str| Ok(format!(r#"{{"success":true,"data":[{{"id":7,"url":"{url}","score":3}}]}}"#).into_bytes());
        Fake {
            answers: vec![
                (
                    "API/search/autocomplete/Pok%C3%A9mon%20Shield".into(),
                    Ok(br#"{"success":true,"data":[{"id":1,"name":"Pokemon Sword"},{"id":2,"name":"Pokemon Shield"}]}"#.to_vec()),
                ),
                ("API/grids/game/2?dimensions=600x900".into(), list("https://cdn/grid.png")),
                ("API/heroes/game/2".into(), list("https://cdn/hero.png")),
                ("API/logos/game/2".into(), list("https://cdn/logo.png")),
                ("API/icons/game/2".into(), Ok(br#"{"success":true,"data":[]}"#.to_vec())),
                ("https://cdn/grid.png".into(), Ok(png(6, 9))),
                ("https://cdn/hero.png".into(), Ok(png(19, 6))),
                ("https://cdn/logo.png".into(), Ok(b"<html>not a picture</html>".to_vec())),
            ],
            asked: RefCell::new(Vec::new()),
        }
    }

    #[test]
    fn names_files_as_steam_does() {
        assert_eq!(file_name(3_000_000_001, Kind::Grid, "png"), "3000000001p.png");
        assert_eq!(file_name(3_000_000_001, Kind::Wide, "jpg"), "3000000001.jpg");
        assert_eq!(file_name(3_000_000_001, Kind::Hero, "png"), "3000000001_hero.png");
        assert_eq!(file_name(3_000_000_001, Kind::Logo, "png"), "3000000001_logo.png");
        assert_eq!(file_name(3_000_000_001, Kind::Icon, "png"), "3000000001_icon.png");
    }

    #[test]
    fn finds_the_game_and_its_best_art() {
        let f = fake();
        let (found, art) = fetch_art(&f, "API", "secret", "Pokémon Shield").unwrap();
        assert_eq!(found, "Pokemon Shield", "the name that matches, not the first");
        let kinds: Vec<Kind> = art.iter().map(|a| a.kind).collect();
        // No wide grid, no icon; the "logo" isn't a picture: left out.
        assert_eq!(kinds, [Kind::Grid, Kind::Hero]);
        assert!(art.iter().all(|a| a.ext == "png"));
        // The key goes to the API only, never to the image host.
        for (url, keyed) in f.asked.borrow().iter() {
            assert_eq!(*keyed, url.starts_with("API"), "{url}");
        }
    }

    #[test]
    fn says_why_when_it_cannot() {
        let f = Fake { answers: vec![("API/search".into(), Ok(br#"{"success":false,"errors":["Invalid API key"]}"#.to_vec()))], asked: RefCell::new(Vec::new()) };
        assert_eq!(fetch_art(&f, "API", "bad", "X").unwrap_err(), "SteamGridDB said: Invalid API key");
        let none = Fake { answers: vec![("API/search".into(), Ok(br#"{"success":true,"data":[]}"#.to_vec()))], asked: RefCell::new(Vec::new()) };
        assert!(fetch_art(&none, "API", "k", "Nothing").unwrap_err().contains("no game named"));
        let down = Fake { answers: vec![], asked: RefCell::new(Vec::new()) };
        assert!(fetch_art(&down, "API", "k", "X").is_err());
    }

    #[test]
    fn cleans_and_checks_a_pasted_key() {
        assert_eq!(clean_key("  \"abc 123\n def\"\r\n"), "abc123def");
        assert_eq!(clean_key("Bearer abc"), "abc");
        let ok = fake();
        assert_eq!(check_key(&ok, "API", "k", "Pokémon Shield"), Ok(()));
        let bad = Fake { answers: vec![("API/search".into(), Ok(br#"{"success":false,"errors":["Invalid API key"]}"#.to_vec()))], asked: RefCell::new(Vec::new()) };
        assert!(matches!(check_key(&bad, "API", "k", "X"), Err(KeyCheck::Refused(_))));
        let refused = Fake { answers: vec![("API/search".into(), Err(BAD_KEY.into()))], asked: RefCell::new(Vec::new()) };
        assert!(matches!(check_key(&refused, "API", "k", "X"), Err(KeyCheck::Refused(_))));
        let down = Fake { answers: vec![], asked: RefCell::new(Vec::new()) };
        assert!(matches!(check_key(&down, "API", "k", "X"), Err(KeyCheck::NoAnswer(_))));
        assert!(matches!(check_key(&ok, "API", "", "X"), Err(KeyCheck::Refused(_))));
    }

    #[test]
    fn only_https_or_a_local_test_server() {
        assert!(Curl.get("http://example.org/x", None).unwrap_err().contains("https"));
        assert_eq!(encode("Kirby & the Forgotten Land"), "Kirby%20%26%20the%20Forgotten%20Land");
    }
}
