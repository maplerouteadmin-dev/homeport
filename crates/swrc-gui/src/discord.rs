//! Homeport's Discord server: the one place its address comes from, and
//! the Discord page: what linking this Homeport to a Discord account gives
//! the player, and a button for every step of it (`discordlink`).

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui;

use crate::couch::Do;
use crate::discordlink as link;
use crate::flow::{self, Step};
use crate::{SwrcApp, brand, look};

/// The server's permanent invite: members land in the server, everyone
/// else is offered Join. The one place to change it.
pub const INVITE: &str = "https://discord.gg/J3yEhxJBUa";
/// Where the bot's link buttons are.
pub const LINK_CHANNEL: &str = "#link-your-homeport";

/// The invite, when the build was given one (HOMEPORT_DISCORD_URL, as the
/// report page is): https://discord.gg/...
pub fn address() -> Option<&'static str> {
    option_env!("HOMEPORT_DISCORD_URL").filter(|u| u.starts_with("https://"))
}

/// The invite the Discord page opens: the build's, else `INVITE`.
pub fn invite() -> &'static str {
    address().unwrap_or(INVITE)
}

/// What the page's buttons ask for.
enum Act {
    Code,
    Copy(String),
    Invite,
    Stats,
    Notify(bool),
    Unlink,
    No,
}

impl SwrcApp {
    /// Opens the invite in the browser, and says the address: in full
    /// screen the browser may not come to the front, and a phone does too.
    pub fn open_discord(&mut self, ctx: &egui::Context) {
        {
            let url = invite();
            // Game Mode has no browser to come to the front.
            if crate::pick::controller_only() {
                self.say(format!("Discord, on a phone or computer: {}", url.trim_start_matches("https://")));
                return;
            }
            ctx.open_url(egui::OpenUrl::new_tab(url));
            self.say(format!("Opening Discord in your browser: {}", url.trim_start_matches("https://")));
        }
    }

    /// A small link with `words`, to the Discord page.
    pub fn discord_link(&mut self, ui: &mut egui::Ui, words: &str, size: f32) {
        if ui.link(egui::RichText::new(tr(words)).size(size)).on_hover_text(t("Questions, what works, votes on the next games, and linking Homeport so we can help when something fails")).clicked() {
            self.carry_out(ui.ctx(), Do::Discord);
        }
    }

    /// Opens the Discord page, and asks the server how this install stands.
    pub fn open_discord_page(&mut self, ctx: &egui::Context) {
        self.discord_open = true;
        let c = ctx.clone();
        link::refresh(move || c.request_repaint());
    }

    /// The page is closed. As the offer at the start: that was its answer.
    pub fn close_discord_page(&mut self) {
        self.discord_open = false;
        if std::mem::take(&mut self.discord_offer) {
            link::answered();
        }
    }

    /// This install is linked, as far as Homeport knows.
    pub fn discord_linked(&self) -> bool {
        link::live().status.is_some_and(|s| s.linked)
    }

    /// "Link to Discord and we can reach out", where something failed;
    /// nothing for the linked. True: its button was pressed.
    pub fn discord_offer_row(ui: &mut egui::Ui, linked: bool) -> bool {
        if linked {
            return false;
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new(tr(link::OFFER)).color(brand::TEXT));
        ui.button(tr(link::OFFER_BUTTON)).clicked()
    }

    /// Once, after the first game is prepared: what linking gives, with a
    /// button and a No that is kept for good.
    pub fn discord_card(&mut self, ui: &mut egui::Ui) {
        if !self.discord_card || self.discord_open {
            return;
        }
        let (mut yes, mut no) = (false, false);
        egui::Frame::new()
            .fill(brand::CARD)
            .stroke(egui::Stroke::new(2.0_f32, brand::TEAL))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(look::strong(link::CARD_TITLE, 19.0).color(brand::TEAL));
                ui.add_space(4.0);
                for b in link::BENEFITS {
                    ui.label(egui::RichText::new(tr(format!("•  {b}"))).size(14.0).color(brand::TEXT));
                }
                ui.add_space(4.0);
                ui.label(egui::RichText::new(tr(link::PRIVACY)).size(12.0).color(brand::MUTED));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    yes = ui.add(Self::big(link::OFFER_BUTTON, brand::TEAL)).clicked();
                    no = ui.button(tr(link::NO)).clicked();
                });
            });
        ui.add_space(12.0);
        if yes || no {
            self.discord_card = false;
            link::card_done();
        }
        if yes {
            self.open_discord_page(ui.ctx());
        }
    }

    /// The Discord page: what linking gives, then the step the player is at.
    pub fn discord_window(&mut self, ctx: &egui::Context) {
        if !self.discord_open {
            return;
        }
        if link::take_fresh() {
            self.say("This device is linked to your Discord account. Thank you!");
            self.discord_card = false;
        }
        let live = link::live();
        let status = live.status.clone().filter(|s| s.linked);
        let place = self.flow.place(Step::Discord);
        let (offer, stats_on) = (self.discord_offer, self.stats_on);
        let mut open = true;
        let mut act = None;
        egui::Window::new(look::strong(link::TITLE, 19.0))
            .id(egui::Id::new("discord link"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(560.0_f32.min(ctx.content_rect().width() - 60.0));
                if flow::header(ui, place) {
                    act = Some(Act::No);
                }
                if let Some(s) = &status {
                    ui.label(look::strong(format!("This device is linked as {}", if s.label.is_empty() { "your device" } else { &s.label }), 17.0).color(brand::TEAL));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(t("If a build fails or a game crashes here, we see it and can message you on Discord with the fix.")).color(brand::TEXT));
                    ui.add_space(8.0);
                    let mut notify = s.notify;
                    if ui.checkbox(&mut notify, t("Notify me when my problem is fixed")).changed() {
                        act = Some(Act::Notify(notify));
                    }
                    if !stats_on {
                        ui.label(egui::RichText::new(t("Game stats are off, so we can't see failures from this device. Turn them on in Set up a game, or Menu > Game stats.")).size(12.0).color(brand::WARN));
                    }
                    if s.devices.len() > 1 {
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new(t("Your linked devices")).strong().color(brand::TEXT));
                        for d in &s.devices {
                            let here = if d.this { "  (this device)" } else { "" };
                            ui.label(egui::RichText::new(tr(format!("•  {} · Homeport {}{here}", d.label, d.homeport))).color(brand::MUTED));
                        }
                    }
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(Self::big("Open Discord", brand::TEAL)).clicked() {
                            act = Some(Act::Invite);
                        }
                        if ui.add_enabled(!live.busy, Self::big("Unlink this device", brand::MUTED)).clicked() {
                            act = Some(Act::Unlink);
                        }
                    });
                    ui.label(egui::RichText::new(t("Unlinking deletes the link on our server. /devices, /unlink and /notify do the same on Discord.")).size(12.0).color(brand::MUTED));
                } else {
                    // What the player gets first, the reassurance second.
                    for b in link::BENEFITS {
                        ui.label(egui::RichText::new(tr(format!("•  {b}"))).size(15.0).color(brand::TEXT));
                        ui.add_space(2.0);
                    }
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(link::PRIVACY)).size(12.0).color(brand::MUTED));
                    ui.add_space(12.0);
                    if let Some((code, until)) = &live.code {
                        let left = until.saturating_duration_since(std::time::Instant::now()).as_secs();
                        ui.label(egui::RichText::new(t("Your code")).color(brand::MUTED));
                        ui.label(egui::RichText::new(code).monospace().size(34.0).strong().color(brand::SAND));
                        ui.label(egui::RichText::new(tr(if left < 60 { "Good for 1 more minute, once.".to_owned() } else { format!("Good for {} more minutes, once.", left / 60 + 1) })).size(12.0).color(brand::MUTED));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(Self::big("Open Discord", brand::TEAL)).clicked() {
                                act = Some(Act::Invite);
                            }
                            if ui.add(Self::big("Copy code", brand::MUTED)).clicked() {
                                act = Some(Act::Copy(code.clone()));
                            }
                        });
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(tr(format!("Open Discord joins our server if you aren't in it yet. After joining, type /link {code} in {LINK_CHANNEL}, or press the How to link button there. This page updates by itself once you're linked."))).color(brand::TEXT));
                        ctx.request_repaint_after(std::time::Duration::from_secs(1));
                    } else if !stats_on {
                        ui.label(egui::RichText::new(tr(link::NEEDS_STATS)).color(brand::SAND));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add(Self::big("Turn on game stats…", brand::TEAL)).clicked() {
                                act = Some(Act::Stats);
                            }
                            if offer && ui.add(Self::big(link::NO, brand::MUTED)).clicked() {
                                act = Some(Act::No);
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            // The answer that changes nothing first: a button
                            // may still be held down.
                            if offer && ui.add(Self::big(link::NO, brand::MUTED)).clicked() {
                                act = Some(Act::No);
                            }
                            if ui.add_enabled(!live.busy, Self::big(link::LINK, brand::TEAL)).clicked() {
                                act = Some(Act::Code);
                            }
                            if !offer && ui.add(Self::big("Open Discord", brand::MUTED)).clicked() {
                                act = Some(Act::Invite);
                            }
                        });
                        if offer {
                            ui.label(egui::RichText::new(t("Not asked again either way. It stays under Discord, here and in the Menu.")).size(12.0).color(brand::MUTED));
                        }
                    }
                }
                if live.busy {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(t("Asking Homeport's server…")).size(12.0).color(brand::MUTED));
                }
                if let Some(e) = live.error {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(e)).color(brand::WARN));
                }
            });
        let c = ctx.clone();
        let wake = move || c.request_repaint();
        match act {
            Some(Act::Code) => link::ask_code(wake),
            Some(Act::Copy(code)) => {
                ctx.copy_text(code);
                self.say("Code copied.");
            }
            Some(Act::Invite) => self.open_discord(ctx),
            Some(Act::Stats) => self.stats_ask = Some(crate::StatsAsk { example: false, asking: true }),
            Some(Act::Notify(on)) => link::set_notify(on, wake),
            Some(Act::Unlink) => link::unlink(wake),
            Some(Act::No) => open = false,
            None => {}
        }
        if !open {
            self.close_discord_page();
        }
    }
}
