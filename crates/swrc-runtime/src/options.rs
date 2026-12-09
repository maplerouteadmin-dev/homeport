//! Game options: on/off switches a game's own runtime module offers (Animal
//! Crossing's free Nook Miles Tickets, acnh_miles.rs). They show in F1 >
//! Game only while that game runs, take effect at once, and are kept in the
//! settings file under `[game_options]` by key.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct GameOption {
    /// Its key in the settings file.
    pub key: &'static str,
    /// The row in F1 > Game.
    pub label: &'static str,
    /// The note under the rows.
    pub note: &'static str,
    on: AtomicBool,
}

impl GameOption {
    pub const fn new(key: &'static str, label: &'static str, note: &'static str) -> Self {
        Self {
            key,
            label,
            note,
            on: AtomicBool::new(false),
        }
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    pub fn set(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }
}

static OFFERED: Mutex<Vec<&'static GameOption>> = Mutex::new(Vec::new());
static SAVED: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// Shows `o` in the menu (once), with its saved value.
pub fn offer(o: &'static GameOption) {
    if let Some(v) = SAVED.lock().unwrap_or_else(|e| e.into_inner()).get(o.key) {
        o.set(*v);
    }
    let mut list = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    if !list.iter().any(|x| x.key == o.key) {
        list.push(o);
    }
}

/// The options this game offers, in the order offered.
pub fn offered() -> Vec<&'static GameOption> {
    OFFERED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The saved values (from the settings file), applied to options offered
/// now or later.
pub fn remember(saved: &BTreeMap<String, bool>) {
    *SAVED.lock().unwrap_or_else(|e| e.into_inner()) = saved.clone();
    for o in offered() {
        if let Some(v) = saved.get(o.key) {
            o.set(*v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_values_reach_options_offered_before_and_after() {
        static A: GameOption = GameOption::new("test_a", "A", "");
        static B: GameOption = GameOption::new("test_b", "B", "");
        offer(&A);
        remember(&BTreeMap::from([("test_a".to_string(), true), ("test_b".to_string(), true)]));
        assert!(A.on());
        offer(&B);
        offer(&B);
        assert!(B.on());
        assert_eq!(offered().iter().filter(|o| o.key == "test_b").count(), 1);
    }
}
