//! Homeport's Discord server: the one place its address comes from. A
//! build without an address shows nothing about Discord anywhere.

use eframe::egui;

use crate::SwrcApp;
use crate::couch::Do;

/// The invite, when the build was given one (HOMEPORT_DISCORD_URL, as the
/// report page is): https://discord.gg/...
pub fn address() -> Option<&'static str> {
    option_env!("HOMEPORT_DISCORD_URL").filter(|u| u.starts_with("https://"))
}

impl SwrcApp {
    /// Opens the invite in the browser, and says the address: in full
    /// screen the browser may not come to the front, and a phone does too.
    pub fn open_discord(&mut self, ctx: &egui::Context) {
        if let Some(url) = address() {
            // Game Mode has no browser to come to the front.
            if crate::pick::controller_only() {
                self.say(format!("Discord, on a phone or computer: {}", url.trim_start_matches("https://")));
                return;
            }
            ctx.open_url(egui::OpenUrl::new_tab(url));
            self.say(format!("Opening Discord in your browser: {}", url.trim_start_matches("https://")));
        }
    }

    /// A small link with `words`; nothing without an address.
    pub fn discord_link(&mut self, ui: &mut egui::Ui, words: &str, size: f32) {
        if address().is_some() && ui.link(egui::RichText::new(words).size(size)).on_hover_text("Questions, what works, and votes on the next games").clicked() {
            self.carry_out(ui.ctx(), Do::Discord);
        }
    }
}
