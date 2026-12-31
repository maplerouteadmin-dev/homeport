//! The Discord status: while a game plays, Discord shows "Playing <game>"
//! with its box art and the time played (swrc's presence.rs does it, over
//! the Discord app on the same computer; nothing without it). On unless the
//! player turns it off here, or hides it in Discord (Activity Privacy).
//! Off is a file in Homeport's settings folder, so a game started from a
//! shortcut or Steam (`--launch`) goes by it too.

use std::path::{Path, PathBuf};

const OFF: &str = "discord-status-off";

pub const SWITCH: &str = "Show the game I'm playing on Discord";
pub const SWITCH_MORE: &str = "While a game plays, Discord shows \"Playing\" with the game's name, its box art and how long you've played, when the Discord app runs on this computer. Nothing else is sent. You can also hide it in Discord (Activity Privacy).";

fn dir() -> Option<PathBuf> {
    swrc_profiles::config_dir()
}

fn on_in(dir: Option<&Path>) -> bool {
    !dir.is_some_and(|d| d.join(OFF).is_file())
}

fn set_in(dir: &Path, on: bool) -> std::io::Result<()> {
    if on {
        match std::fs::remove_file(dir.join(OFF)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(OFF), b"")
    }
}

/// Whether games show on Discord.
pub fn on() -> bool {
    on_in(dir().as_deref())
}

/// Turns it on or off; what to tell the player.
pub fn set(on: bool) -> String {
    let Some(d) = dir() else { return "Homeport has no settings folder.".into() };
    match set_in(&d, on) {
        Ok(()) if on => "Discord shows the game you play, from the next game you start.".into(),
        Ok(()) => "Discord won't show the games you play, from the next game you start.".into(),
        Err(e) => format!("Could not save the setting: {e}"),
    }
}

/// What the game is started with.
pub fn game_env() -> Vec<(String, String)> {
    vec![("SWRC_DISCORD_STATUS".to_owned(), if on() { "1" } else { "0" }.to_owned())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_unless_turned_off() {
        let d = std::env::temp_dir().join(format!("swrc-discordstatus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert!(on_in(None));
        assert!(on_in(Some(&d)), "no settings folder yet: on");
        set_in(&d, false).unwrap();
        assert!(!on_in(Some(&d)));
        set_in(&d, true).unwrap();
        assert!(on_in(Some(&d)));
        set_in(&d, true).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
}
