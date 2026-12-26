//! The hang note for players (A14): when a game that has shown pictures
//! shows no new one for 30 s, every guest thread's stack goes into the log,
//! once, and the game goes on (it may be loading, or the player may be
//! waiting it out). Test runs have the stall check instead (SWRC_STALL_SECS),
//! which stops the game.

use std::time::{Duration, Instant};

/// Seconds without a new picture before the note (SWRC_HANG_NOTE_SECS; 0:
/// none).
pub const DEFAULT_SECS: u64 = 30;

/// A longer gap than this between two looks: the computer slept.
const SLEPT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum Note {
    None,
    /// No new picture for this long: write the stacks.
    Hung(Duration),
    /// Pictures again after a note, this long after the last one.
    Moving(Duration),
}

pub struct HangWatch {
    after: Duration,
    frames: u64,
    since: Instant,
    last_look: Option<Instant>,
    noted: bool,
    /// Said that the picture moved again.
    moved: bool,
}

impl HangWatch {
    pub fn new(secs: u64, now: Instant) -> HangWatch {
        HangWatch { after: Duration::from_secs(secs), frames: 0, since: now, last_look: None, noted: false, moved: false }
    }

    /// One look (about every second): `frames` shown so far, `paused`: held
    /// on purpose (a live input script).
    pub fn look(&mut self, frames: u64, paused: bool, now: Instant) -> Note {
        if self.last_look.is_some_and(|t| now.saturating_duration_since(t) > SLEPT) {
            self.since = now;
        }
        self.last_look = Some(now);
        if frames != self.frames {
            let gap = now.saturating_duration_since(self.since);
            self.frames = frames;
            self.since = now;
            if self.noted && !self.moved {
                self.moved = true;
                return Note::Moving(gap);
            }
            return Note::None;
        }
        // Before the first picture the start's own lines say what happens.
        if paused || frames == 0 {
            self.since = now;
            return Note::None;
        }
        let still = now.saturating_duration_since(self.since);
        if !self.noted && still >= self.after {
            self.noted = true;
            return Note::Hung(still);
        }
        Note::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: Instant, s: u64) -> Instant {
        t + Duration::from_secs(s)
    }

    #[test]
    fn noted_once_after_thirty_seconds_without_a_picture() {
        let t = Instant::now();
        let mut w = HangWatch::new(30, t);
        // No picture yet: never (the start's lines cover that).
        for s in 0..100 {
            assert_eq!(w.look(0, false, at(t, s)), Note::None);
        }
        assert_eq!(w.look(5, false, at(t, 100)), Note::None);
        for s in 101..130 {
            assert_eq!(w.look(5, false, at(t, s)), Note::None, "{s}");
        }
        assert_eq!(w.look(5, false, at(t, 130)), Note::Hung(Duration::from_secs(30)));
        for s in 131..200 {
            assert_eq!(w.look(5, false, at(t, s)), Note::None);
        }
        // It comes back: said once.
        assert_eq!(w.look(6, false, at(t, 200)), Note::Moving(Duration::from_secs(100)));
        assert_eq!(w.look(7, false, at(t, 201)), Note::None);
        // A second hang isn't written again.
        for s in 202..300 {
            assert_eq!(w.look(7, false, at(t, s)), Note::None);
        }
    }

    #[test]
    fn a_pause_or_sleep_is_no_hang() {
        let t = Instant::now();
        let mut w = HangWatch::new(30, t);
        w.look(1, false, t);
        for s in 1..60 {
            assert_eq!(w.look(1, true, at(t, s)), Note::None);
        }
        for s in 60..89 {
            assert_eq!(w.look(1, false, at(t, s)), Note::None);
        }
        // The computer slept between two looks: counted from waking.
        assert_eq!(w.look(1, false, at(t, 400)), Note::None);
        for s in 401..430 {
            assert_eq!(w.look(1, false, at(t, s)), Note::None, "{s}");
        }
        assert_eq!(w.look(1, false, at(t, 430)), Note::Hung(Duration::from_secs(30)));
    }
}
