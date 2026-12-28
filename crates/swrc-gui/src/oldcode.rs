//! Games an older Homeport built with code that can be wrong on Linux
//! (swrc_recomp::oldsched): before 0.4.4 a file the compiler crashed on was
//! built again with clang's scheduler off, and clang 18.1 (the Steam Deck's)
//! can get such files wrong. Homeport looks through the library once a run,
//! and when a prepared game has such files it says so on a card (and as a
//! menu in full screen): "Rebuild N files" compiles only those again,
//! without optimisation, and relinks the game (the module that was there
//! stays until the new one is linked; saves aren't touched). A game whose
//! build files were tidied away can't be fixed that way: the card says to
//! prepare it again. "Not now" hides it until Homeport starts again.
//!
//! Linux only (a Mac builds with Apple's clang, Windows with its own).

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use eframe::egui;
use swrc_recomp::oldsched::{self, Suspect};

use crate::{Action, SwrcApp, brand, games};

/// The log of a rebuild (prepare.log stays as it was, the evidence).
pub const LOG: &str = "rebuild.log";

#[derive(Default)]
pub struct OldCode {
    started: bool,
    scan: Option<Receiver<Vec<Found>>>,
    pub found: Vec<Found>,
    /// Not now: not shown again until Homeport starts again.
    dismissed: bool,
    /// Full screen showed it as a menu (once a run).
    pub asked_in_couch: bool,
    /// The game being rebuilt, and how many files.
    rebuilding: Option<(PathBuf, usize)>,
}

/// A prepared game with files to build again.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub folder: PathBuf,
    pub suspects: Vec<Suspect>,
}

impl Found {
    pub fn files(&self) -> usize {
        self.suspects.iter().map(|s| s.files.len()).sum()
    }

    /// Whether only those files can be built again (the build files are
    /// all there).
    pub fn rebuildable(&self) -> bool {
        self.suspects.iter().all(|s| s.rebuildable)
    }

    /// The card's title and words.
    pub fn words(&self) -> (String, String) {
        let name = games::name(&self.folder);
        let n = self.files();
        let older = if n == 1 {
            format!("One part of {name}'s code was built by an older Homeport in a way that can make the game crash or misbehave on Linux.")
        } else {
            format!("{n} parts of {name}'s code were built by an older Homeport in a way that can make the game crash or misbehave on Linux.")
        };
        if self.rebuildable() {
            (
                if n == 1 { format!("Rebuild 1 file of {name}?") } else { format!("Rebuild {n} files of {name}?") },
                format!(
                    "{older} {}",
                    if n == 1 {
                        "Homeport can build just that file again, which takes a few minutes. The game stays playable as it is until then, and your saves aren't touched."
                    } else {
                        "Homeport can build just those files again, which takes a few minutes. The game stays playable as it is until then, and your saves aren't touched."
                    }
                ),
            )
        } else {
            (
                format!("Prepare {name} again?"),
                format!(
                    "{older} {}",
                    if n == 1 {
                        "The files needed to rebuild only that part were tidied away after Prepare, so the fix is to prepare the game again. Your saves stay."
                    } else {
                        "The files needed to rebuild only those parts were tidied away after Prepare, so the fix is to prepare the game again. Your saves stay."
                    }
                ),
            )
        }
    }
}

/// The library's prepared games with such files (not one being prepared).
pub fn scan(folders: Vec<PathBuf>) -> Vec<Found> {
    folders
        .into_iter()
        .filter(|f| games::is_prepared(f))
        .map(|folder| Found { suspects: oldsched::scan(&folder), folder })
        .filter(|f| !f.suspects.is_empty())
        .collect()
}

/// The steps of Rebuild for the game in `folder`.
pub fn commands(folder: &Path) -> Result<Vec<Vec<OsString>>, String> {
    let found = oldsched::scan(folder);
    if found.is_empty() {
        return Err("Nothing to rebuild: this game's code is fine.".into());
    }
    if found.iter().any(|s| !s.rebuildable) {
        return Err("The files needed to rebuild only those parts are gone: prepare the game again.".into());
    }
    Ok(found.iter().map(oldsched::rebuild_args).collect())
}

impl SwrcApp {
    /// Each frame: the one-time look through the library.
    pub fn poll_old_code(&mut self) {
        if !cfg!(target_os = "linux") {
            return;
        }
        if !self.old_code.started && !self.games.is_empty() && !self.running {
            let (tx, rx) = mpsc::channel();
            let folders: Vec<PathBuf> = self.games.iter().map(PathBuf::from).collect();
            std::thread::spawn(move || {
                let _ = tx.send(scan(folders));
            });
            self.old_code.scan = Some(rx);
            self.old_code.started = true;
        }
        if let Some(rx) = &self.old_code.scan
            && let Ok(found) = rx.try_recv()
        {
            self.old_code.scan = None;
            self.old_code.found = found;
        }
        if !self.running
            && let Some((folder, n)) = self.old_code.rebuilding.take()
        {
            let still = oldsched::scan(&folder);
            self.old_code.found.retain(|f| f.folder != folder);
            if still.is_empty() {
                let name = games::name(&folder);
                self.say(if n == 1 { format!("Rebuilt 1 file of {name}: it's ready to play.") } else { format!("Rebuilt {n} files of {name}: it's ready to play.") });
            } else {
                // It stopped (the error says why): the game is as it was,
                // and isn't asked about again until Homeport starts again.
                self.old_code.found.push(Found { folder, suspects: still });
                self.old_code.dismissed = true;
            }
        }
    }

    /// The game to tell about, while there is one.
    pub fn old_code_offer(&self) -> Option<Found> {
        if self.old_code.dismissed || self.running {
            return None;
        }
        self.old_code.found.first().cloned()
    }

    /// Rebuild (true) or Not now / OK.
    pub fn answer_old_code(&mut self, folder: &Path, yes: bool) {
        let Some(found) = self.old_code.found.iter().find(|f| f.folder == folder).cloned() else { return };
        if !yes || !found.rebuildable() {
            self.old_code.dismissed = true;
            return;
        }
        if self.running {
            self.say("Wait for the game or step that's running to finish, then rebuild.");
            return;
        }
        // The steps are about that game; the working folder goes back to
        // what it was once they've started.
        let was = std::mem::replace(&mut self.output, folder.display().to_string());
        self.start(Action::Mend);
        self.output = was;
        if self.running {
            self.old_code.rebuilding = Some((folder.to_path_buf(), found.files()));
        }
    }

    /// The card (only while there is something to say).
    pub fn old_code_card(&mut self, ui: &mut egui::Ui) {
        let Some(found) = self.old_code_offer() else { return };
        let (title, words) = found.words();
        let mut answer = None;
        egui::Frame::new()
            .fill(brand::CARD)
            .stroke(egui::Stroke::new(2.0_f32, brand::SAND))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(tr(crate::look::strong(title, 19.0).color(brand::SAND)));
                ui.add_space(4.0);
                ui.label(egui::RichText::new(tr(words)).size(15.0).color(brand::TEXT));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if found.rebuildable() {
                        let n = found.files();
                        if ui.add(SwrcApp::big(&if n == 1 { "Rebuild 1 file".to_owned() } else { format!("Rebuild {n} files") }, brand::TEAL)).clicked() {
                            answer = Some(true);
                        }
                        if ui.add(SwrcApp::big("Not now", brand::MUTED)).clicked() {
                            answer = Some(false);
                        }
                    } else if ui.add(SwrcApp::big("OK", brand::MUTED)).clicked() {
                        answer = Some(false);
                    }
                });
            });
        ui.add_space(12.0);
        if let Some(yes) = answer {
            self.answer_old_code(&found.folder, yes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up prepared game whose log says `files` kept scheduler-off
    /// code; with its build files, or tidied.
    fn game(root: &Path, name: &str, files: &[usize], build_files: bool) -> PathBuf {
        let g = root.join(name);
        let r = g.join("recomp");
        std::fs::create_dir_all(&r).unwrap();
        let o = if cfg!(windows) { "obj" } else { "o" };
        for f in (0..4).map(|i| format!("swrc_funcs_{i}")).chain(["swrc_table".into(), "swrc_glue".into()]) {
            if build_files {
                std::fs::write(r.join(format!("{f}.c")), b"/* c */").unwrap();
                std::fs::write(r.join(format!("{f}.{o}")), b"obj").unwrap();
            }
        }
        std::fs::write(r.join(crate::module_file_name()), b"module").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut log = "Homeport 0.4.1 (linux)\n\n── Build ──\n".to_string();
        for f in files {
            log += &format!("swrc_funcs_{f}.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n");
        }
        std::fs::write(g.join(oldsched::LOG), log).unwrap();
        g
    }

    #[test]
    fn finds_and_words_them() {
        let root = std::env::temp_dir().join(format!("hp_oldcode_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let kept = game(&root, "Kept", &[1, 3], true);
        let tidied = game(&root, "Tidied", &[2], false);
        let clean = game(&root, "Clean", &[], true);
        let preparing = game(&root, "Preparing", &[0], true);
        std::fs::write(preparing.join(games::PREPARING), b"").unwrap();
        let found = scan(vec![kept.clone(), tidied.clone(), clean.clone(), preparing, root.join("gone")]);
        assert_eq!(found.iter().map(|f| f.folder.clone()).collect::<Vec<_>>(), [kept.clone(), tidied.clone()]);
        assert_eq!((found[0].files(), found[0].rebuildable()), (2, true));
        let (title, words) = found[0].words();
        assert!(title.starts_with("Rebuild 2 files of "), "{title}");
        assert!(words.contains("2 parts of ") && words.contains("those files") && words.contains("saves aren't touched"), "{words}");
        let (title, words) = found[1].words();
        assert!(title.starts_with("Prepare ") && title.ends_with(" again?"), "{title}");
        assert!(words.starts_with("One part of ") && words.contains("prepare the game again"), "{words}");
        // The steps: one build of just those files.
        let steps = commands(&kept).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0][0], "build");
        assert_eq!(steps[0].last().unwrap(), "swrc_funcs_1.c,swrc_funcs_3.c");
        assert!(commands(&tidied).is_err() && commands(&clean).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn not_now_hides_it_for_this_run() {
        let root = std::env::temp_dir().join(format!("hp_oldcode_notnow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let g = game(&root, "Kept", &[1], true);
        let mut app = SwrcApp::default();
        app.old_code.found = scan(vec![g.clone()]);
        assert_eq!(app.old_code_offer().map(|f| f.folder), Some(g.clone()));
        app.answer_old_code(&g, false);
        assert!(app.old_code_offer().is_none());
        assert!(g.join("recomp/swrc_funcs_1.c").is_file(), "Not now touched the game");
        let _ = std::fs::remove_dir_all(&root);
    }
}
