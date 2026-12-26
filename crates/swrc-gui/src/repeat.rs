//! The same Prepare failure again (A15): half of all failure reports in the
//! game stats were one machine pressing Prepare again on the same files and
//! getting the same answer, up to six times. After the second time with
//! the same files, the Prepare button gives way to the steps that fix it.
//!
//! What failed is kept in the game's folder (`FILE`): the reason in game
//! stats' words and the chosen files with their sizes and times, how many
//! times in a row, and the steps. A Prepare that works removes it.

use serde_json::json;
use std::path::{Path, PathBuf};

pub const FILE: &str = ".homeport_failed_again.json";

/// From this many failures in a row on the same files, the steps only.
pub const AFTER: u32 = 2;

/// The failure and the files it was about, as one line.
pub fn key(reason: &crate::errors::Reason, files: &[&str]) -> String {
    let mut k = format!("{} {} {}", reason.step.text(), reason.error.text(), reason.code.map_or("", |c| c.text()));
    for f in files.iter().map(|f| f.trim()).filter(|f| !f.is_empty()) {
        let stamp = std::fs::metadata(f).ok().map(|m| {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            format!("{}@{t}", m.len())
        });
        k += &format!("|{f}:{}", stamp.unwrap_or_else(|| "missing".into()));
    }
    k
}

/// The files a Prepare is about, now (key's other half).
pub fn files_key(files: &[&str]) -> String {
    let k = key(&crate::errors::Reason { step: swrc_profiles::gamestats::Step::Other, error: swrc_profiles::gamestats::PrepareError::Other, code: None, exit: None, game: None }, files);
    k.split_once('|').map_or(String::new(), |(_, f)| f.to_string())
}

/// What is kept of the failures in a row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Again {
    pub key: String,
    pub times: u32,
    pub what: String,
    pub steps: Vec<String>,
}

impl Again {
    /// It failed the same way often enough, and the files are still those.
    pub fn holds(&self, files: &[&str]) -> bool {
        self.times >= AFTER && self.key.split_once('|').map_or("", |(_, f)| f) == files_key(files)
    }
}

fn path(folder: &Path) -> PathBuf {
    folder.join(FILE)
}

pub fn load(folder: &Path) -> Option<Again> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path(folder)).ok()?).ok()?;
    Some(Again {
        key: v.get("key")?.as_str()?.to_string(),
        times: v.get("times")?.as_u64()? as u32,
        what: v.get("what").and_then(|w| w.as_str()).unwrap_or("").to_string(),
        steps: v.get("steps").and_then(|s| s.as_array()).into_iter().flatten().filter_map(|s| s.as_str().map(String::from)).collect(),
    })
}

/// A Prepare failed (`key`): how many times in a row now, the steps kept.
pub fn failed(folder: &Path, key: &str, advice: &crate::advice::Advice) -> Again {
    let times = load(folder).filter(|a| a.key == key).map_or(0, |a| a.times) + 1;
    let a = Again { key: key.to_string(), times, what: advice.what.clone(), steps: fix_steps(&advice.steps) };
    let v = json!({ "key": a.key, "times": a.times, "what": a.what, "steps": a.steps });
    let _ = std::fs::write(path(folder), v.to_string());
    a
}

/// A Prepare worked, or the player said the steps are done.
pub fn clear(folder: &Path) {
    let _ = std::fs::remove_file(path(folder));
}

/// The steps without "press Prepare game again": doing the same again is
/// what didn't help.
pub fn fix_steps(steps: &[String]) -> Vec<String> {
    let mut out: Vec<String> = steps
        .iter()
        .filter(|s| {
            let l = s.trim().to_ascii_lowercase();
            !(l.starts_with("press prepare game again") || l.starts_with("then press prepare game again") || l.starts_with("then press play"))
        })
        .map(|s| {
            // It has failed again: "If it fails again, install ..." is now.
            for lead in ["If it fails again, ", "If it keeps failing, ", "If it happens again, "] {
                if let Some(rest) = s.strip_prefix(lead) {
                    let mut c = rest.chars();
                    return c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect());
                }
            }
            s.clone()
        })
        .collect();
    if out.is_empty() {
        out.push(format!(
            "Preparing again with the same files gives the same result: press Send the log (with game stats on) or Copy details, and ask in {}.",
            crate::advice::HELP
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_profiles::gamestats::{Code, PrepareError as P, Step as S};

    fn why(error: P) -> crate::errors::Reason {
        crate::errors::Reason { step: S::Build, error, code: Some(Code::Exit1), exit: Some(1), game: None }
    }

    #[test]
    fn the_second_same_failure_on_the_same_files_shows_the_steps_only() {
        let d = std::env::temp_dir().join(format!("homeport_again_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let dump = d.join("game.nsp");
        std::fs::write(&dump, b"one").unwrap();
        let dump = dump.display().to_string();
        let files = [dump.as_str(), ""];
        let advice = crate::advice::Advice {
            what: "The build failed.".into(),
            cause: String::new(),
            known: true,
            ours: false,
            steps: vec!["Close other programs.".into(), "Then press Prepare game again.".into()],
            anchor: "x",
        };
        let k = key(&why(P::Memory), &files);
        let a = failed(&d, &k, &advice);
        assert_eq!(a.times, 1);
        assert!(!a.holds(&files), "once is not yet");
        let a = failed(&d, &k, &advice);
        assert!(a.holds(&files) && load(&d) == Some(a.clone()));
        assert_eq!(a.steps, ["Close other programs."]);
        // Another failure starts the count again.
        let other = key(&why(P::CompilerCrashed), &files);
        assert_eq!(failed(&d, &other, &advice).times, 1);
        failed(&d, &other, &advice);
        assert!(load(&d).unwrap().holds(&files));
        // Other files (a new dump, or the same one changed): Prepare again.
        assert!(!load(&d).unwrap().holds(&[dump.as_str(), "update.nsp"]));
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&dump, b"a new copy").unwrap();
        assert!(!load(&d).unwrap().holds(&files));
        clear(&d);
        assert_eq!(load(&d), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_retries_go_from_the_steps() {
        let s = |v: &[&str]| fix_steps(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&["Restart Windows, then press Prepare game again.", "Press Prepare game again once: the files already built are kept."]), ["Restart Windows, then press Prepare game again."]);
        assert_eq!(s(&["Press Prepare game again, and choose Yes.", "If it fails again, install Build Tools yourself."]), ["Install Build Tools yourself."]);
        let only = s(&["Press Prepare game again once: it carries on."]);
        assert!(only.len() == 1 && only[0].contains("Send the log"), "{only:?}");
    }
}
