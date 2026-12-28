//! Build files left by Prepare: the C code and object files in a game's
//! recomp/ (swrc_recomp::tidy). Prepare removes them when it's done (its
//! last step, `swrc remove-build-files`), unless Troubleshooting tools >
//! Keep build files is on. Games prepared by earlier versions still have
//! theirs: Homeport offers once to remove them (it asks rather than doing
//! it by itself: it's gigabytes of someone's disk, and a developer may
//! want them), and Troubleshooting tools has a button for it any time.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use eframe::egui;

use crate::{SwrcApp, brand, games, library};

/// Below this, the offer isn't worth a card (and isn't made).
const WORTH_ASKING: u64 = 200 << 20;

#[derive(Default)]
pub struct OldBuilds {
    /// The look through the library has started (once a run).
    pub started: bool,
    scan: Option<Receiver<Vec<(PathBuf, u64)>>>,
    /// Games with build files, and how many bytes.
    pub found: Vec<(PathBuf, u64)>,
    removing: Option<Receiver<(usize, u64, usize)>>,
    /// The card was asked for from Troubleshooting tools (shown even after
    /// the one-time offer was answered).
    asked_now: bool,
    /// Full screen showed it as a menu (once a run: B closes it unanswered).
    pub asked_in_couch: bool,
}

impl OldBuilds {
    pub fn bytes(&self) -> u64 {
        self.found.iter().map(|(_, n)| n).sum()
    }
}

/// The library's prepared games with build files (not one being prepared).
fn scan(folders: Vec<PathBuf>) -> Vec<(PathBuf, u64)> {
    folders
        .into_iter()
        .filter(|f| games::is_prepared(f))
        .map(|f| {
            let n = swrc_recomp::tidy::build_files_size(&f);
            (f, n)
        })
        .filter(|(_, n)| *n > 0)
        .collect()
}

impl SwrcApp {
    fn library_folders(&self) -> Vec<PathBuf> {
        self.games.iter().map(PathBuf::from).collect()
    }

    fn start_build_scan(&mut self) {
        let (tx, rx) = mpsc::channel();
        let folders = self.library_folders();
        std::thread::spawn(move || {
            let _ = tx.send(scan(folders));
        });
        self.old_builds.scan = Some(rx);
        self.old_builds.started = true;
    }

    /// Each frame: the one-time look for old build files, and what a
    /// removal did.
    pub fn poll_build_files(&mut self) {
        if !self.old_builds.started && !self.old_builds_asked && !self.keep_build_files && !self.games.is_empty() {
            self.start_build_scan();
        }
        if let Some(rx) = &self.old_builds.scan
            && let Ok(found) = rx.try_recv()
        {
            self.old_builds.scan = None;
            self.old_builds.found = found;
            if self.old_builds.asked_now && self.old_builds.found.is_empty() {
                self.old_builds.asked_now = false;
                self.say("No game has build files left.");
            } else if !self.old_builds.asked_now && self.old_builds.bytes() < WORTH_ASKING {
                // Nothing worth asking about: not looked for again.
                self.old_builds.found.clear();
                self.old_builds_asked = true;
            }
        }
        if let Some(rx) = &self.old_builds.removing
            && let Ok((games, bytes, failed)) = rx.try_recv()
        {
            self.old_builds.removing = None;
            let mut words = if games == 1 { format!("Removed the build files of 1 game: {} freed.", library::size_text(bytes)) } else { format!("Removed the build files of {games} games: {} freed.", library::size_text(bytes)) };
            if failed > 0 {
                words.push_str(&format!(" {failed} files were in use and stayed."));
            }
            self.say(words);
        }
    }

    /// Troubleshooting tools > Remove build files now: looks again, then
    /// shows the card.
    pub fn ask_build_files_now(&mut self) {
        self.old_builds.asked_now = true;
        self.old_builds.asked_in_couch = false;
        self.old_builds.found.clear();
        self.start_build_scan();
    }

    fn remove_old_builds(&mut self) {
        // Not the game being prepared right now.
        let busy = self.running.then(|| self.job_folder.clone());
        let folders: Vec<PathBuf> = std::mem::take(&mut self.old_builds.found).into_iter().map(|(f, _)| f).filter(|f| Some(f) != busy.as_ref()).collect();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut games_done, mut bytes, mut failed) = (0, 0, 0);
            for f in folders {
                // Prepared again meanwhile, or being prepared: left alone.
                if !games::is_prepared(&f) {
                    continue;
                }
                let r = swrc_recomp::tidy::remove_build_files(&f);
                if r.files > 0 {
                    games_done += 1;
                }
                bytes += r.bytes;
                failed += r.failed.len();
            }
            let _ = tx.send((games_done, bytes, failed));
        });
        self.old_builds.removing = Some(rx);
    }

    /// The offer's title and words, while there is one to make.
    pub fn build_files_offer(&self) -> Option<(String, String)> {
        if self.old_builds.found.is_empty() || (self.old_builds_asked && !self.old_builds.asked_now) {
            return None;
        }
        let (n, bytes) = (self.old_builds.found.len(), self.old_builds.bytes());
        let size = library::size_text(bytes);
        let mut words = if n == 1 {
            format!("One game still keeps the build files Prepare made (the game's code as C, and the compiler's output): {size} in all.")
        } else {
            format!("{n} games still keep the build files Prepare made (the game's code as C, and the compiler's output): {size} in all.")
        };
        words.push_str(" Playing doesn't need them, and preparing again makes them anew. Homeport now removes them when Prepare is done.");
        Some((format!("Free up {}?", library::size_text(bytes)), words))
    }

    /// Remove them (true) or Keep them: asked once.
    pub fn answer_build_files(&mut self, yes: bool) {
        self.old_builds_asked = true;
        self.old_builds.asked_now = false;
        if yes {
            self.remove_old_builds();
        } else {
            self.old_builds.found.clear();
        }
    }

    /// The offer as a card (only while there is something to say).
    pub fn build_files_card(&mut self, ui: &mut egui::Ui) {
        let Some((title, words)) = self.build_files_offer() else { return };
        let bytes = self.old_builds.bytes();
        let mut answer = None;
        egui::Frame::new()
            .fill(brand::CARD)
            .stroke(egui::Stroke::new(2.0_f32, brand::TEAL))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(tr(look_strong(title)));
                ui.add_space(4.0);
                ui.label(egui::RichText::new(tr(words)).size(15.0).color(brand::TEXT));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.add(SwrcApp::big(&format!("Remove them ({})", library::size_text(bytes)), brand::TEAL)).clicked() {
                        answer = Some(true);
                    }
                    if ui.add(SwrcApp::big("Keep them", brand::MUTED)).clicked() {
                        answer = Some(false);
                    }
                });
            });
        ui.add_space(12.0);
        if let Some(yes) = answer {
            self.answer_build_files(yes);
        }
    }
}

fn look_strong(text: String) -> egui::RichText {
    crate::look::strong(text, 19.0).color(brand::TEAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_prepared_games_with_build_files() {
        let root = std::env::temp_dir().join(format!("hp_buildfiles_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let m = crate::module_file_name();
        let with = root.join("A");
        let tidy = root.join("B");
        let preparing = root.join("C");
        for g in [&with, &tidy, &preparing] {
            std::fs::create_dir_all(g.join("recomp")).unwrap();
            std::fs::write(g.join("recomp").join(m), b"x").unwrap();
        }
        std::fs::write(with.join("recomp/swrc_funcs_0.obj"), vec![0u8; 300]).unwrap();
        std::fs::write(preparing.join("recomp/swrc_funcs_0.c"), vec![0u8; 300]).unwrap();
        std::fs::write(preparing.join(games::PREPARING), b"").unwrap();
        assert_eq!(scan(vec![with.clone(), tidy, preparing, root.join("gone")]), vec![(with.clone(), 300)]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Offered once: Keep them answers it for good; Remove them removes
    /// (in the background) and answers it too.
    #[test]
    fn offers_once() {
        let root = std::env::temp_dir().join(format!("hp_buildfiles_offer_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let g = root.join("A");
        std::fs::create_dir_all(g.join("recomp")).unwrap();
        std::fs::write(g.join("recomp").join(crate::module_file_name()), b"x").unwrap();
        std::fs::write(g.join("recomp/swrc_funcs_0.c"), vec![0u8; 1000]).unwrap();
        let mut app = SwrcApp::default();
        assert!(app.build_files_offer().is_none());
        app.old_builds.found = vec![(g.clone(), 300 << 20)];
        let (title, words) = app.build_files_offer().unwrap();
        assert_eq!(title, "Free up 300 MB?");
        assert!(words.starts_with("One game still keeps"), "{words}");
        app.answer_build_files(false);
        assert!(app.old_builds_asked && app.build_files_offer().is_none());
        assert!(g.join("recomp/swrc_funcs_0.c").is_file(), "Keep them removed something");
        // Asked for again (Troubleshooting tools): shown though answered.
        app.old_builds.asked_now = true;
        app.old_builds.found = vec![(g.clone(), 1000)];
        assert!(app.build_files_offer().is_some());
        app.answer_build_files(true);
        let rx = app.old_builds.removing.take().unwrap();
        assert_eq!(rx.recv().unwrap(), (1, 1000, 0));
        assert!(!g.join("recomp/swrc_funcs_0.c").exists());
        assert!(g.join("recomp").join(crate::module_file_name()).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
