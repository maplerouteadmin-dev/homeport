//! A game says it's running with a locked file: Homeport names it in
//! SWRC_PLAY_LOCK (`.homeport_running` in the game's folder), and the game
//! holds it locked until its process ends, however it ends. While it's held
//! Homeport leaves the game's saves alone (sync) and doesn't start the game
//! a second time, also when the Homeport that started it is gone.

use std::time::Duration;

/// The variable that names the file.
pub const VAR: &str = "SWRC_PLAY_LOCK";

/// Takes the lock for the rest of the process, in the background (after
/// Switch profile the process before this one may still hold it).
pub fn hold() {
    // A later program of its title: the first one waits for it, and holds it.
    if std::env::var_os("SWRC_PROGRAMS_BASE").is_some() {
        return;
    }
    let Some(path) = std::env::var_os(VAR) else { return };
    let Ok(file) = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(path) else { return };
    let take = move || {
        for _ in 0..600 {
            match file.try_lock() {
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => return,
                Ok(()) => {
                    // Kept open: the lock goes with the process.
                    std::mem::forget(file);
                    return;
                }
            }
        }
    };
    std::thread::spawn(take);
}
