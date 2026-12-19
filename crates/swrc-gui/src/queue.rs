//! The Prepare queue: games prepared one after another (never two at once:
//! a Prepare takes much of the computer's memory and all its cores).
//!
//! Only the bookkeeping lives here, so it can be tested without a window:
//! which game is being prepared, which wait, and how each one went.

use std::path::{Path, PathBuf};

/// A game in the queue: its folder in the library and its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub folder: PathBuf,
    pub name: String,
}

/// How a game in the queue went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ready,
    /// The Prepare stopped with an error (in plain words).
    Failed(String),
    /// Not started: it didn't pass the checks a Prepare makes first.
    Skipped(String),
    /// Stopped by Cancel all.
    Stopped,
}

#[derive(Default)]
pub struct Queue {
    /// Being prepared now (started by the queue, or a Prepare the queue
    /// was added to).
    pub current: Option<Item>,
    pub waiting: Vec<Item>,
    /// Games done since the queue started, in order.
    pub done: Vec<(Item, Outcome)>,
}

impl Queue {
    /// Something to show: a game being prepared or waiting, or how the
    /// last queue went.
    pub fn is_empty(&self) -> bool {
        self.current.is_none() && self.waiting.is_empty() && self.done.is_empty()
    }

    /// Games are still to be prepared.
    pub fn busy(&self) -> bool {
        self.current.is_some() || !self.waiting.is_empty()
    }

    /// Whether the game in `folder` is being prepared or waiting.
    pub fn has(&self, folder: &Path) -> bool {
        self.current.iter().chain(&self.waiting).any(|i| i.folder == folder)
    }

    /// Puts a game at the end of the queue (false: it is in it already).
    /// A new queue starts afresh: the last one's results go.
    pub fn add(&mut self, folder: PathBuf, name: String) -> bool {
        if self.has(&folder) {
            return false;
        }
        if !self.busy() {
            self.done.clear();
        }
        self.waiting.push(Item { folder, name });
        true
    }

    /// A Prepare started outside the queue is running when a game is
    /// added: it counts as the queue's first.
    pub fn adopt(&mut self, folder: PathBuf, name: String) {
        if self.current.is_none() {
            if !self.busy() {
                self.done.clear();
            }
            self.waiting.retain(|i| i.folder != folder);
            self.current = Some(Item { folder, name });
        }
    }

    /// Takes a waiting game off the queue.
    pub fn remove(&mut self, folder: &Path) {
        self.waiting.retain(|i| i.folder != folder);
    }

    /// The next game to prepare, when nothing is being prepared: the first
    /// waiting game that passes `check` (it becomes the current one). The
    /// ones that don't are skipped with the reason `check` gave.
    pub fn next(&mut self, mut check: impl FnMut(&Item) -> Result<(), String>) -> Option<Item> {
        if self.current.is_some() {
            return None;
        }
        while !self.waiting.is_empty() {
            let item = self.waiting.remove(0);
            match check(&item) {
                Ok(()) => {
                    self.current = Some(item.clone());
                    return Some(item);
                }
                Err(why) => self.done.push((item, Outcome::Skipped(why))),
            }
        }
        None
    }

    /// The current game's Prepare ended (for `folder`: a Prepare outside
    /// the queue is not counted).
    pub fn finished(&mut self, folder: &Path, outcome: Outcome) {
        if self.current.as_ref().is_some_and(|i| i.folder == folder) {
            let item = self.current.take().unwrap();
            self.done.push((item, outcome));
        }
    }

    /// Cancel all: the waiting games come off; the current one is noted as
    /// stopped (the caller stops its Prepare).
    pub fn cancel(&mut self) {
        self.waiting.clear();
        if let Some(item) = self.current.take() {
            self.done.push((item, Outcome::Stopped));
        }
    }

    /// Forgets how the last queue went (once it's been read).
    pub fn clear_done(&mut self) {
        self.done.clear();
    }

    /// How the queue went, counted: "3 ready, 1 failed".
    pub fn counts(&self) -> String {
        self.summary().split(": ").next().unwrap_or_default().to_owned()
    }

    /// How the queue went, in a line: "3 ready, 1 failed: Kirby (…)".
    pub fn summary(&self) -> String {
        let count = |f: fn(&Outcome) -> bool| self.done.iter().filter(|(_, o)| f(o)).count();
        let ready = count(|o| *o == Outcome::Ready);
        let mut parts = vec![format!("{ready} ready")];
        let mut troubles = Vec::new();
        for (item, o) in &self.done {
            match o {
                Outcome::Failed(why) => troubles.push(format!("{} ({})", item.name, first_line(why))),
                Outcome::Skipped(why) => troubles.push(format!("{} skipped ({})", item.name, first_line(why))),
                _ => {}
            }
        }
        let failed = count(|o| matches!(o, Outcome::Failed(_)));
        let skipped = count(|o| matches!(o, Outcome::Skipped(_)));
        let stopped = count(|o| *o == Outcome::Stopped);
        if failed > 0 {
            parts.push(format!("{failed} failed"));
        }
        if skipped > 0 {
            parts.push(format!("{skipped} skipped"));
        }
        if stopped > 0 {
            parts.push(format!("{stopped} stopped"));
        }
        let mut s = parts.join(", ");
        if !troubles.is_empty() {
            s.push_str(": ");
            s.push_str(&troubles.join("; "));
        }
        s
    }
}

/// A reason on one line, without its list marks.
pub fn plain(why: &str) -> String {
    why.lines().map(|l| l.trim().trim_start_matches("• ")).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The first line that says something (reasons can start with a heading
/// like "Not ready to prepare yet:").
fn first_line(why: &str) -> String {
    let lines: Vec<&str> = why.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let line = match lines.as_slice() {
        [head, next, ..] if head.ends_with(':') => *next,
        [one, ..] => *one,
        [] => "no reason given",
    };
    line.trim_start_matches("• ").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(names: &[&str]) -> Queue {
        let mut q = Queue::default();
        for n in names {
            assert!(q.add(PathBuf::from(n), n.to_string()));
        }
        q
    }

    fn ok(_: &Item) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn prepares_in_the_order_added_one_at_a_time() {
        let mut q = q(&["a", "b", "c"]);
        assert!(!q.add(PathBuf::from("b"), "b".into()), "no game twice");
        assert_eq!(q.next(ok).unwrap().name, "a");
        // Never two at once.
        assert!(q.next(ok).is_none());
        q.finished(Path::new("a"), Outcome::Ready);
        assert_eq!(q.next(ok).unwrap().name, "b");
        q.finished(Path::new("b"), Outcome::Ready);
        assert_eq!(q.next(ok).unwrap().name, "c");
        q.finished(Path::new("c"), Outcome::Ready);
        assert!(q.next(ok).is_none());
        assert!(!q.busy());
        assert_eq!(q.summary(), "3 ready");
    }

    #[test]
    fn skips_a_game_that_fails_its_check() {
        let mut q = q(&["a", "b", "c"]);
        let check = |i: &Item| if i.name == "a" { Err("Not ready to prepare yet:\n• Step 2: your game.".into()) } else { Ok(()) };
        assert_eq!(q.next(check).unwrap().name, "b");
        assert_eq!(q.done, vec![(Item { folder: "a".into(), name: "a".into() }, Outcome::Skipped("Not ready to prepare yet:\n• Step 2: your game.".into()))]);
        q.finished(Path::new("b"), Outcome::Ready);
        // Checked again just before it starts: c fails now.
        assert!(q.next(|_| Err("Homeport doesn't prepare this version.".into())).is_none());
        assert_eq!(q.summary(), "1 ready, 2 skipped: a skipped (Step 2: your game.); c skipped (Homeport doesn't prepare this version.)");
    }

    #[test]
    fn reasons_on_one_line() {
        assert_eq!(plain("Not ready to prepare yet:\n• Step 2: your game.\n"), "Not ready to prepare yet: Step 2: your game.");
    }

    #[test]
    fn goes_on_after_a_failure() {
        let mut q = q(&["a", "b"]);
        q.next(ok);
        q.finished(Path::new("a"), Outcome::Failed("Homeport could not finish building the game.".into()));
        assert_eq!(q.next(ok).unwrap().name, "b");
        q.finished(Path::new("b"), Outcome::Ready);
        assert_eq!(q.summary(), "1 ready, 1 failed: a (Homeport could not finish building the game.)");
        assert_eq!(q.counts(), "1 ready, 1 failed");
    }

    #[test]
    fn removes_a_waiting_game() {
        let mut q = q(&["a", "b", "c"]);
        q.next(ok);
        q.remove(Path::new("b"));
        // The one being prepared isn't removed this way (Cancel all stops it).
        q.remove(Path::new("a"));
        assert_eq!(q.current.as_ref().unwrap().name, "a");
        q.finished(Path::new("a"), Outcome::Ready);
        assert_eq!(q.next(ok).unwrap().name, "c");
    }

    #[test]
    fn cancel_all_empties_it() {
        let mut q = q(&["a", "b", "c"]);
        q.next(ok);
        q.cancel();
        assert!(!q.busy());
        assert!(q.next(ok).is_none());
        // The stopped Prepare's end doesn't count twice.
        q.finished(Path::new("a"), Outcome::Failed("killed".into()));
        assert_eq!(q.summary(), "0 ready, 1 stopped");
        // A new queue starts afresh.
        q.add("d".into(), "d".into());
        assert!(q.done.is_empty());
    }

    #[test]
    fn a_prepare_already_running_joins_the_queue() {
        let mut q = Queue::default();
        q.adopt("a".into(), "a".into());
        q.add("b".into(), "b".into());
        assert!(!q.add("a".into(), "a".into()));
        assert!(q.next(ok).is_none(), "a is still being prepared");
        q.finished(Path::new("a"), Outcome::Ready);
        assert_eq!(q.next(ok).unwrap().name, "b");
        // A Prepare outside the queue doesn't count.
        q.finished(Path::new("x"), Outcome::Ready);
        assert_eq!(q.current.as_ref().unwrap().name, "b");
    }
}
