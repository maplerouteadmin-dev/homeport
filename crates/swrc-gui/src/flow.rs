//! What Homeport asks at its first start, and after an update: one short
//! sequence, a step a screen, never two boxes at once. The steps are the
//! windows Homeport had before (their words and what an answer means are
//! unchanged); this only puts them in order and says where the player is.
//!
//! The steps, each only when it is still owed:
//! 1. Where to keep the games (first start).
//! 2. What's new (after an update).
//! 3. The game stats question (`gamestats`: its own rules on how often).
//! 4. Linking to Discord (`discordlink`: optional, offered once).
//!
//! Every step can be closed or skipped. One that was answered, or skipped
//! for good, never comes back; each is in Homeport's settings pages later.
//! welcome.json beside Homeport's settings holds the version whose news
//! were seen.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use crate::{PickFor, SwrcApp, brand, look};
use eframe::egui;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Library,
    WhatsNew,
    Stats,
    Discord,
}

#[derive(Default)]
pub struct Flow {
    pub steps: Vec<Step>,
    at: usize,
    /// The step's window was opened.
    open: bool,
    /// What the What's new step says.
    pub news: Vec<&'static str>,
}

impl Flow {
    pub fn of(steps: Vec<Step>) -> Flow {
        Flow { steps, at: 0, open: false, news: Vec::new() }
    }

    pub fn now(&self) -> Option<Step> {
        self.steps.get(self.at).copied()
    }

    /// "Step 2 of 3", for the window of `step` while it is the flow's (not
    /// when the player opened it themselves, nor for a single step).
    pub fn place(&self, step: Step) -> Option<(usize, usize)> {
        (self.open && self.now() == Some(step) && self.steps.len() > 1).then_some((self.at + 1, self.steps.len()))
    }
}

/// What's new, by version (newest last): a few plain lines each, written
/// with the release. A version without lines shows no step.
pub const NEWS: &[(&str, &[&str])] = &[(
    "0.4.11",
    &[
        "Link Homeport to Discord (optional): if a build fails or a game crashes, we see it and can message you with the fix.",
        "A new Discord page, here and on the controller home screen, with a button for every step.",
        "A new amiibo page: add, see and remove your amiibo in Homeport, by name and with pictures.",
        "Preparing a game fails less often, and a first play of Skyward Sword HD, Super Mario Bros. Wonder and Mario Tennis Aces hitches far less.",
    ],
)];

fn number(v: &str) -> Option<(u32, u32, u32)> {
    let mut n = v.split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok());
    Some((n.next()??, n.next()??, n.next()??))
}

/// The news between the version last seen and this one.
pub fn news(seen: Option<&str>, version: &str) -> Vec<&'static str> {
    let (from, to) = (seen.and_then(number), number(version));
    NEWS.iter().filter(|(v, _)| number(v).is_some_and(|n| from.is_none_or(|f| n > f) && to.is_some_and(|t| n <= t))).flat_map(|(_, lines)| lines.iter().copied()).collect()
}

/// The steps owed at this start. `set_up`: Homeport was used here before
/// (its games library was chosen), so a missing `seen` is an update from
/// before 0.4.11, not a first start.
pub fn plan(set_up: bool, seen: Option<&str>, version: &str, stats_due: bool, link_due: bool) -> Vec<Step> {
    let mut s = Vec::new();
    if !set_up {
        s.push(Step::Library);
    } else if !news(seen, version).is_empty() {
        s.push(Step::WhatsNew);
    }
    if stats_due {
        s.push(Step::Stats);
    }
    if link_due {
        s.push(Step::Discord);
    }
    s
}

fn path() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("hp-welcome-app-{}", std::process::id())).join("welcome.json"));
    }
    Some(crate::settings_path()?.with_file_name("welcome.json"))
}

/// The version whose news were seen.
pub fn seen() -> Option<String> {
    let t = swrc_profiles::read_text(&path()?).ok()??;
    serde_json::from_str::<serde_json::Value>(&t).ok()?.get("seen")?.as_str().map(str::to_owned)
}

pub fn mark_seen(version: &str) {
    if let Some(p) = path() {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = swrc_profiles::write_atomic(&p, serde_json::json!({ "seen": version }).to_string().as_bytes());
    }
}

/// At the top of a step's window: where the player is, and Skip. True:
/// Skip was pressed (the window closes as its own close button does).
pub fn header(ui: &mut egui::Ui, place: Option<(usize, usize)>) -> bool {
    let Some((n, of)) = place else { return false };
    let mut skip = false;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tr(format!("Step {n} of {of}"))).size(12.0).color(brand::MUTED));
        for i in 1..=of {
            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 4.0, if i == n { brand::TEAL } else { brand::EDGE });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            skip = ui.link(egui::RichText::new(t("Skip")).size(12.0)).clicked();
        });
    });
    ui.add_space(8.0);
    skip
}

impl SwrcApp {
    /// The steps owed at this start (from the settings as they are now).
    pub fn plan_flow(&mut self) {
        let version = crate::updater::VERSION;
        let seen = seen();
        let steps = plan(self.library_chosen, seen.as_deref(), version, crate::gamestats::question_due(), crate::discordlink::offer_due());
        if !steps.contains(&Step::WhatsNew) && seen.as_deref() != Some(version) {
            mark_seen(version);
        }
        self.flow = Flow::of(steps);
        self.flow.news = news(seen.as_deref(), version);
    }

    /// Each frame: opens the step whose turn it is once nothing else is
    /// open (never over a game, a Prepare or a menu), and moves on when
    /// its window has closed.
    pub fn flow_tick(&mut self) {
        let Some(step) = self.flow.now() else { return };
        if !self.flow.open {
            let playing = self.game_on() || self.games.iter().any(|g| crate::net::being_played(std::path::Path::new(g)));
            if self.running || playing || !self.couch.menus.is_empty() || self.dialog_open() || self.update_screen_due() {
                return;
            }
            match step {
                Step::Library => self.open_library_pick(PickFor::Library),
                Step::WhatsNew => self.whats_new = true,
                // Its own window counts and opens it (`stats_window`).
                Step::Stats => self.stats_due = true,
                Step::Discord => (self.discord_open, self.discord_offer) = (true, true),
            }
            self.flow.open = true;
            return;
        }
        let still = match step {
            Step::Library => self.library_pick.is_some(),
            Step::WhatsNew => self.whats_new,
            Step::Stats => self.stats_due || self.stats_ask.is_some(),
            Step::Discord => self.discord_open,
        };
        if !still {
            match step {
                Step::WhatsNew => mark_seen(crate::updater::VERSION),
                Step::Discord => crate::discordlink::answered(),
                _ => {}
            }
            self.flow.at += 1;
            self.flow.open = false;
        }
    }

    /// What's new since the Homeport the player had.
    pub fn whats_new_window(&mut self, ctx: &egui::Context) {
        if !self.whats_new {
            return;
        }
        let place = self.flow.place(Step::WhatsNew);
        let lines = self.flow.news.clone();
        let (mut open, mut done) = (true, false);
        egui::Window::new(look::strong(format!("What's new in Homeport {}", crate::updater::VERSION), 19.0))
            .id(egui::Id::new("whats new"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(560.0_f32.min(ctx.content_rect().width() - 60.0));
                done |= header(ui, place);
                for l in &lines {
                    ui.label(egui::RichText::new(tr(format!("•  {l}"))).size(15.0).color(brand::TEXT));
                    ui.add_space(4.0);
                }
                ui.add_space(10.0);
                done |= ui.add(Self::big(if place.is_some_and(|(n, of)| n < of) { "Next" } else { "Got it" }, brand::TEAL)).clicked();
            });
        if done || !open || lines.is_empty() {
            self.whats_new = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_owed_come_in_one_order_and_only_once() {
        use Step::*;
        // A first start: where the games go, the question, the offer. No news.
        assert_eq!(plan(false, None, "0.4.11", true, true), [Library, Stats, Discord]);
        // Updated from before 0.4.11, game stats answered long ago: the news and the offer.
        assert_eq!(plan(true, None, "0.4.11", false, true), [WhatsNew, Discord]);
        assert_eq!(plan(true, Some("0.4.10"), "0.4.11", false, true), [WhatsNew, Discord]);
        // Everything answered: nothing, at this start and every later one.
        assert_eq!(plan(true, Some("0.4.11"), "0.4.11", false, false), []);
        // A version without news shows none.
        assert_eq!(plan(true, Some("0.4.11"), "0.4.12", false, false), []);
        assert!(news(Some("0.4.11"), "0.4.11").is_empty() && news(Some("0.5.0"), "0.4.11").is_empty());
        assert_eq!(news(None, "0.4.11").len(), NEWS[0].1.len());
        assert!(news(Some("0.4.9"), "0.4.10").is_empty());
    }

    #[test]
    fn a_step_says_where_it_is_only_in_the_flow() {
        let mut f = Flow::of(vec![Step::WhatsNew, Step::Discord]);
        assert_eq!(f.place(Step::WhatsNew), None, "not opened yet");
        f.open = true;
        assert_eq!(f.place(Step::WhatsNew), Some((1, 2)));
        assert_eq!(f.place(Step::Discord), None, "opened by the player meanwhile");
        f.at = 1;
        assert_eq!(f.place(Step::Discord), Some((2, 2)));
        let mut one = Flow::of(vec![Step::Discord]);
        one.open = true;
        assert_eq!(one.place(Step::Discord), None, "one step needs no count");
    }
}
