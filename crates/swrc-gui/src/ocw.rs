//! OpenCourse World for Super Mario Maker 2 (Advanced, on the game's page):
//! Course World, Endless and uploads against opencourse.world, a fan-run
//! server (not Homeport's, not Nintendo's). Off by default.
//!
//! The player gets their own `ocw-config.json` from the OCW website (signed
//! in there with Discord or Twitch) and imports it here. It is copied into
//! Homeport's settings folder (`opencourse-world/ocw-config.json`), never
//! into the game's folder (which may be shared, synced or sent in a report).
//! Its token is a secret: it is never shown, never logged, and problem
//! reports take it out (`report.rs`). The game gets the file's path
//! (`SWRC_OCW_CONFIG`), never the token; the runtime (`swrc_runtime::
//! services::ocw`) does the rest, for SMM2 3.0.3 only. Nothing about the game
//! changes: no Prepare again.

use std::path::{Path, PathBuf};

/// Super Mario Maker 2 and its one supported update (3.0.3).
const SMM2: &str = "01009b90006dc000";
const SMM2_VERSION: u64 = 458752;

const FILE: &str = "ocw-config.json";
const ON: &str = "on";

#[cfg(test)]
thread_local! {
    /// Tests: another settings folder, for this thread.
    pub static DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(d) = DIR.with(|d| d.borrow().clone()) {
        return Some(d.join("opencourse-world"));
    }
    swrc_profiles::config_dir().map(|d| d.join("opencourse-world"))
}

/// Whether the game in `folder` is SMM2 (the option is offered).
pub fn offered(folder: &Path) -> bool {
    crate::games::title_id(folder).is_some_and(|t| t.eq_ignore_ascii_case(SMM2))
}

/// The update `folder` was prepared with (meta.json), when known.
fn version(folder: &Path) -> Option<u64> {
    let t = std::fs::read_to_string(folder.join("meta.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&t).ok()?;
    v.get("version").and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse().ok()))
}

/// The two fields, checked (the runtime checks them again). An error never
/// holds the token.
fn parse(text: &str) -> Result<(String, String), String> {
    let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| "That isn't an ocw-config.json file.".to_owned())?;
    let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let domain = field("domain").ok_or("That file has no server (\"domain\"): is it the ocw-config.json from opencourse.world?")?;
    let token = field("token").ok_or("That file has no \"token\": is it the ocw-config.json from opencourse.world?")?;
    let name_ok = domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|l| !l.is_empty() && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'));
    if !name_ok {
        return Err("That file's server (\"domain\") isn't a server name.".into());
    }
    if !(8..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err("That file's token doesn't look like one: download the file from opencourse.world again.".into());
    }
    Ok((domain.to_ascii_lowercase(), token))
}

fn stored() -> Option<(String, String)> {
    parse(&std::fs::read_to_string(dir()?.join(FILE)).ok()?).ok()
}

/// The imported file's server, if a file is imported.
pub fn domain() -> Option<String> {
    stored().map(|(d, _)| d)
}

/// The imported token (for taking it out of problem reports only).
pub fn token() -> Option<String> {
    stored().map(|(_, t)| t)
}

/// Whether OpenCourse World is on.
pub fn on() -> bool {
    dir().is_some_and(|d| d.join(ON).is_file()) && stored().is_some()
}

/// Turns it on or off. On needs an imported file.
pub fn set(on: bool) -> Result<&'static str, String> {
    let d = dir().ok_or("Homeport has no settings folder.")?;
    if on {
        if stored().is_none() {
            return Err("Import your ocw-config.json first.".into());
        }
        std::fs::create_dir_all(&d).map_err(|e| format!("Could not save the setting: {e}"))?;
        std::fs::write(d.join(ON), b"").map_err(|e| format!("Could not save the setting: {e}"))?;
        Ok("OpenCourse World is on: Course World connects to it the next time Super Mario Maker 2 starts.")
    } else {
        let _ = std::fs::remove_file(d.join(ON));
        Ok("OpenCourse World is off: Super Mario Maker 2 plays offline, as before.")
    }
}

/// Copies the player's `ocw-config.json` into Homeport's settings folder.
/// Returns the server's name.
pub fn import(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("Could not read that file: {e}"))?;
    if text.len() > 4096 {
        return Err("That isn't an ocw-config.json file (too big).".into());
    }
    let (domain, _) = parse(&text)?;
    let d = dir().ok_or("Homeport has no settings folder.")?;
    std::fs::create_dir_all(&d).map_err(|e| format!("Could not save it: {e}"))?;
    let to = d.join(FILE);
    let tmp = d.join(format!("{FILE}.new"));
    std::fs::write(&tmp, text.as_bytes()).map_err(|e| format!("Could not save it: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, &to).map_err(|e| format!("Could not save it: {e}"))?;
    Ok(domain)
}

/// Forgets the imported file (and turns the option off).
pub fn remove() {
    if let Some(d) = dir() {
        let _ = std::fs::remove_file(d.join(ON));
        let _ = std::fs::remove_file(d.join(FILE));
    }
}

/// The environment SMM2 starts with: the config file's path while the
/// option is on, for SMM2 3.0.3; nothing for every other game.
pub fn game_env(folder: &Path) -> Vec<(String, String)> {
    if !offered(folder) || !on() || version(folder).is_some_and(|v| v != SMM2_VERSION) {
        return Vec::new();
    }
    match dir() {
        Some(d) => vec![("SWRC_OCW_CONFIG".to_owned(), d.join(FILE).display().to_string())],
        None => Vec::new(),
    }
}

/// What the Advanced section says about it.
pub const ABOUT: &str = "OpenCourse World (opencourse.world) is a fan-run stand-in for Course World: browse, play, like and upload levels, and play Endless. It is a third-party service: not run by Homeport or Nintendo, with its own rules. Sign in on its website, download your ocw-config.json there and import it here. Use the same file on every device (Switch, PC, Steam Deck): downloading it again signs the older copies out. Don't share the file: it identifies you to OpenCourse World.";

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "AbCdEfGhIjKlMnOpQrStUv";

    fn game(dir: &Path, title: &str, version: u64) -> PathBuf {
        let g = dir.join(format!("game-{title}-{version}"));
        std::fs::create_dir_all(&g).unwrap();
        std::fs::write(g.join("meta.json"), format!(r#"{{"title_id":"{title}","version":{version}}}"#)).unwrap();
        g
    }

    #[test]
    fn import_turn_on_and_only_smm2_gets_it() {
        let root = std::env::temp_dir().join(format!("homeport-ocw-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
        let smm2 = game(&root, "01009B90006DC000", SMM2_VERSION);
        let old = game(&root, "01009b90006dc000", 65536);
        let acnh = game(&root, "01006F8002326000", 0);
        assert!(offered(&smm2) && !offered(&acnh));
        assert!(game_env(&smm2).is_empty());
        assert!(set(true).is_err(), "on needs a file");
        let bad = root.join("bad.json");
        std::fs::write(&bad, format!(r#"{{"domain":"x","token":"{TOKEN}"}}"#)).unwrap();
        let e = import(&bad).unwrap_err();
        assert!(!e.contains(TOKEN));
        let file = root.join("ocw-config.json");
        std::fs::write(&file, format!(r#"{{"domain":"server.example.test","token":"{TOKEN}"}}"#)).unwrap();
        assert_eq!(import(&file).unwrap(), "server.example.test");
        assert!(game_env(&smm2).is_empty(), "off by default");
        set(true).unwrap();
        let env = game_env(&smm2);
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, "SWRC_OCW_CONFIG");
        assert!(!env[0].1.contains(TOKEN));
        assert!(Path::new(&env[0].1).starts_with(root.join("settings")));
        assert!(game_env(&acnh).is_empty());
        assert!(game_env(&old).is_empty());
        assert_eq!(token().as_deref(), Some(TOKEN));
        remove();
        assert!(!on() && game_env(&smm2).is_empty() && token().is_none());
        DIR.with(|d| *d.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
