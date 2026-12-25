//! Required updates: a feed with `min_version` above this Homeport's version
//! (updater.rs) keeps it from preparing or playing until it has updated.
//! The window and the controller home screen then show only the "Update
//! required" screen (Update now, Quit); a game started from Steam or a
//! shortcut (`--launch`) shows it too. A game that runs is never
//! interrupted: the screen waits until it has closed.
//!
//! Nobody is locked out: offline (the feed can't be read) only a required
//! update read in the last 7 days counts, and after an update that failed
//! the screen offers "Play anyway this time".

use std::path::PathBuf;

use eframe::egui;

use crate::pad::{Kind, Nav};
use crate::{SwrcApp, UpdateState, updater};

/// A `--launch` that has to wait for an update: the game's folder.
pub static LAUNCH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
/// "Play anyway this time" chosen in a `--launch`: the game starts once the
/// window has closed.
pub static PLAY_AFTER: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Before a game starts from Steam or a shortcut: the update this Homeport
/// must make first, if any. Quick (a few seconds at most); offline, what the
/// feed said in the last week.
pub fn launch_gate(feed: &str) -> Option<updater::Release> {
    let feed = feed.trim();
    if feed.is_empty() {
        return None;
    }
    match updater::check_within(feed, 8) {
        Ok(found) => found.filter(updater::Release::required),
        Err(_) => updater::remembered_required(),
    }
}

/// What the screen offers, in the order A, B, X, Y.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Update,
    Restart,
    Quit,
    PlayAnyway,
    Page,
}

impl SwrcApp {
    /// The update this Homeport must make before it prepares or plays;
    /// None after "Play anyway this time".
    pub fn update_needed(&self) -> Option<&updater::Release> {
        if self.update_skip { None } else { self.update_must.as_ref() }
    }

    /// The Update required screen is shown now: an update is needed and
    /// nothing runs (a game, or a Prepare, finishes first).
    pub fn update_screen_due(&self) -> bool {
        self.update_needed().is_some() && !self.running && !self.game_on()
    }

    /// What a check of the feed found, for the requirement: a feed that was
    /// read decides; one that couldn't be leaves what was known (from this
    /// run, or read in the last week).
    pub fn note_required(&mut self, checked: &Result<Option<updater::Release>, String>) {
        match checked {
            Ok(found) => {
                self.update_offline = false;
                self.update_must = found.clone().filter(updater::Release::required);
            }
            Err(_) => {
                self.update_offline = true;
                if self.update_must.is_none() {
                    self.update_must = updater::remembered_required();
                }
            }
        }
    }

    /// The choices the screen has now.
    pub fn update_choices(&self) -> Vec<Choice> {
        match &self.update_state {
            UpdateState::Installing(..) => vec![Choice::Quit],
            UpdateState::Installed(_) => vec![Choice::Restart, Choice::Quit],
            UpdateState::NotInstalled(..) => vec![Choice::Update, Choice::Quit, Choice::PlayAnyway, Choice::Page],
            _ => vec![Choice::Update, Choice::Quit],
        }
    }

    pub fn choose_update(&mut self, ctx: &egui::Context, c: Choice) {
        let Some(r) = self.update_must.clone() else { return };
        match c {
            Choice::Update => {
                if !matches!(self.update_state, UpdateState::Installing(..) | UpdateState::Installed(_)) {
                    self.install_update(r);
                }
            }
            Choice::Restart => self.restart(ctx),
            Choice::Quit => {
                // (Not a restart, if one was asked for before.)
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Choice::PlayAnyway => {
                if !matches!(self.update_state, UpdateState::NotInstalled(..)) {
                    return;
                }
                self.update_skip = true;
                if self.launch.is_some() {
                    *PLAY_AFTER.lock().unwrap_or_else(|e| e.into_inner()) = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Choice::Page => {
                if let Some(page) = updater::download_page(&self.update_feed)
                    && !crate::pick::controller_only()
                {
                    ctx.open_url(egui::OpenUrl::new_tab(page));
                }
            }
        }
    }

    /// The words on the screen: title, text, and (after a failure) why.
    pub fn update_words(&self) -> (String, String) {
        let Some(r) = self.update_must.as_ref() else { return Default::default() };
        let keep = "Your games and saves stay as they are.";
        match &self.update_state {
            UpdateState::Installing(i, n) => ("Updating Homeport".into(), format!("Downloading Homeport {}: {i} of {n} files. {keep}", r.version)),
            UpdateState::Installed(v) => ("Update installed".into(), format!("Homeport {v} is installed. Restart Homeport to keep playing. {keep}")),
            UpdateState::NotInstalled(why, _) => {
                let page = updater::download_page(&self.update_feed)
                    .map(|p| format!(" from {}", p.trim_start_matches("https://")))
                    .unwrap_or_default();
                (
                    "The update didn't go in".into(),
                    format!(
                        "Homeport couldn't update to {}: {why}\n\nTry again, or download Homeport {}{page} and unpack it over your Homeport folder. {keep}\nYou can also play this once with the version you have.",
                        r.version, r.version
                    ),
                )
            }
            _ => (
                "Update required".into(),
                format!(
                    "Homeport {} is out with fixes. Update to keep playing. {keep}{}",
                    r.version,
                    if self.update_offline { "\n(Couldn't check for updates just now: this is what Homeport last heard.)" } else { "" }
                ),
            ),
        }
    }

    fn choice_label(c: Choice) -> &'static str {
        match c {
            Choice::Update => "Update now",
            Choice::Restart => "Restart Homeport now",
            Choice::Quit => "Quit",
            Choice::PlayAnyway => "Play anyway this time",
            Choice::Page => "Download page",
        }
    }

    /// One frame of the Update required screen, over everything else.
    pub fn update_screen(&mut self, ctx: &egui::Context) {
        let choices = self.update_choices();
        // A controller (and Enter/Esc): A, B, X, Y in the order of the choices.
        if self.couch.on {
            let order = [Nav::Ok, Nav::Back, Nav::Saves, Nav::More];
            let presses = self.couch_presses(ctx, true);
            if let Some(c) = presses.iter().find_map(|p| order.iter().position(|o| o == p).and_then(|i| choices.get(i).copied())) {
                self.choose_update(ctx, c);
            }
        }
        let kind = self.couch.kind.unwrap_or(Kind::Xbox);
        let (title, text) = self.update_words();
        let mut chosen = None;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(crate::brand::NAVY).inner_margin(egui::Margin::same(40))).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                let again = matches!(self.update_state, UpdateState::NotInstalled(..));
                // After a failed update the text is long (it says why): less
                // room above, and the buttons before the text, so that they
                // stay on a Steam Deck's screen.
                ui.add_space(if again { 0.0 } else { (ui.available_height() * 0.2).min(160.0) });
                ui.label(egui::RichText::new(title).size(34.0).strong().color(crate::brand::TEXT));
                ui.add_space(16.0);
                // Not wider than the screen: set_max_width alone widened it
                // past a Steam Deck's (the text and buttons were cut off at
                // both sides there).
                ui.set_max_width(ui.available_width().min(720.0));
                let mut buttons = |ui: &mut egui::Ui| {
                    ui.horizontal_wrapped(|ui| {
                        // Centred (about 190 points a button; 230 for the long ones).
                        let w: f32 = choices.iter().map(|c| if matches!(c, Choice::PlayAnyway | Choice::Restart) { 260.0 } else { 190.0 }).sum();
                        ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                        for (i, c) in choices.iter().enumerate() {
                            let name = if again && *c == Choice::Update { "Try again" } else { Self::choice_label(*c) };
                            let words = if self.couch.on { format!("{}  {name}", kind.button([Nav::Ok, Nav::Back, Nav::Saves, Nav::More][i])) } else { name.to_owned() };
                            if ui.add(egui::Button::new(egui::RichText::new(words).size(20.0)).min_size(egui::vec2(180.0, 44.0))).clicked() {
                                chosen = Some(*c);
                            }
                        }
                    });
                };
                if again {
                    buttons(ui);
                    ui.add_space(20.0);
                    ui.label(egui::RichText::new(&text).size(17.0).color(crate::brand::TEXT));
                } else {
                    ui.label(egui::RichText::new(&text).size(19.0).color(crate::brand::TEXT));
                    ui.add_space(28.0);
                    buttons(ui);
                }
                if again
                    && let Some(page) = updater::download_page(&self.update_feed)
                {
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new(page).size(15.0).color(crate::brand::TEXT));
                }
            });
        });
        if let Some(c) = chosen {
            self.choose_update(ctx, c);
        }
        if matches!(self.update_state, UpdateState::Checking | UpdateState::Installing(..)) {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}
