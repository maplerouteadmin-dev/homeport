//! amiibo: the player's own amiibo dumps, in the `amiibo` folder beside
//! Homeport (made on the first play). The game is told where it is, where
//! the player's key_retail.bin is (beside their prod.keys) and where this
//! game keeps what it writes to a figure (its folder's `amiibo_data`); the
//! game's in-game menu (F1 > Game > amiibo) taps one. Passed as environment
//! variables, which a game kept on an older Homeport ignores.

use std::path::{Path, PathBuf};

/// The amiibo folder beside Homeport (next to the "games" folder).
pub fn folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("amiibo")
}

const README: &str = "Put your own amiibo dumps here (.bin files, or Flipper Zero .nfc files, of amiibo you own).\n\
In a game that uses amiibo, open Homeport's menu (F1, or - and + together on a controller),\n\
choose Game > amiibo, and pick one: it is tapped on the reader.\n\n\
Encrypted dumps also need your own key_retail.bin (dumped from your console), next to your\n\
prod.keys or in this folder. Without it a game can see which amiibo it is, but not read or\n\
save its data on the figure. Homeport never includes or downloads keys or amiibo.\n\n\
What a game saves to an amiibo is kept in that game's folder (amiibo_data), never in your file.\n";

/// The player's key_retail.bin: beside the prod.keys chosen in Homeport.
fn keys_beside(prod_keys: &str) -> Option<PathBuf> {
    let k = Path::new(prod_keys.trim()).parent()?.join("key_retail.bin");
    k.is_file().then_some(k)
}

fn chosen_prod_keys() -> Option<String> {
    let text = std::fs::read_to_string(crate::settings_path()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("keys")?.as_str().map(str::to_owned)
}

/// The environment the game in `folder` starts with.
pub fn game_env(game: &Path) -> Vec<(String, String)> {
    env_for(&folder(), chosen_prod_keys().as_deref(), game)
}

fn env_for(dir: &Path, prod_keys: Option<&str>, game: &Path) -> Vec<(String, String)> {
    if !dir.is_dir() && std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join("README.txt"), README);
    }
    let mut env = vec![
        ("SWRC_AMIIBO_DIR".to_owned(), dir.display().to_string()),
        ("SWRC_AMIIBO_SAVES".to_owned(), game.join("amiibo_data").display().to_string()),
    ];
    if let Some(k) = prod_keys.and_then(keys_beside) {
        env.push(("SWRC_AMIIBO_KEYS".to_owned(), k.display().to_string()));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_the_folder_and_finds_keys_beside_prod_keys() {
        let root = std::env::temp_dir().join(format!("homeport-amiibo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let keys = root.join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        let prod = keys.join("prod.keys").display().to_string();
        let dir = root.join("amiibo");
        let env = env_for(&dir, Some(&prod), &root.join("Game"));
        assert!(dir.join("README.txt").is_file());
        assert!(env.iter().any(|(k, v)| k == "SWRC_AMIIBO_SAVES" && v.ends_with("amiibo_data")));
        assert!(!env.iter().any(|(k, _)| k == "SWRC_AMIIBO_KEYS"));
        std::fs::write(keys.join("key_retail.bin"), [0u8; 160]).unwrap();
        let env = env_for(&dir, Some(&prod), &root.join("Game"));
        assert!(env.iter().any(|(k, v)| k == "SWRC_AMIIBO_KEYS" && v.ends_with("key_retail.bin")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
