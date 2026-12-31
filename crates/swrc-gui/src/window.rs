//! The window: the games on the left, the chosen one's page (or the steps
//! that set a game up) on the right.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui::{self, Align2, Color32, Rect, Vec2, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::couch::{Do, MenuItem, fitted, versions_text};
use crate::look::{self, Art, Pill, bold, mix, plain, strong};
use crate::{SwrcApp, ago_text, brand, can_compile_for_deck, games, net, online, profile_pic, steam_deck};

/// What the right side shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Page {
    #[default]
    Game,
    SetUp,
}

const WHITE: Color32 = Color32::WHITE;
/// Points high the window needs for the game list to show beside the dock.
const SHORTEST: f32 = 700.0;

/// Menu entries as egui draws them; the one clicked.
/// Hide from the list, or show again (a hidden game in the Hidden view).
fn hide_button(ui: &mut egui::Ui, hidden: bool, ids: Vec<String>, what: &mut Option<Do>) {
    let (label, hint, d) = if hidden {
        ("Show in the list", "It comes back to the list and the full-screen shelf", Do::Unhide(ids))
    } else {
        ("Hide from the list", "Also hides it in full screen. Choose Hidden above the list to bring it back", Do::Hide(ids))
    };
    if ui.button(tr(label)).on_hover_text(tr(hint)).clicked() {
        *what = Some(d);
        ui.close();
    }
}

fn menu_buttons(ui: &mut egui::Ui, items: Vec<MenuItem>, what: &mut Option<Do>) {
    for i in items {
        let mut r = ui.add_enabled(i.on, egui::Button::new(tr(&i.label)));
        if !i.hint.is_empty() {
            r = r.on_hover_text(tr(&i.hint));
        }
        if r.clicked() {
            *what = Some(i.what);
            ui.close();
        }
    }
}

impl SwrcApp {
    /// Says something for a few seconds, wherever the player is.
    pub fn say(&mut self, words: impl Into<String>) {
        self.said = Some((words.into(), Instant::now()));
    }

    /// What was said last, while it still shows.
    pub fn told(&mut self, ctx: &egui::Context) -> Option<String> {
        let (words, at) = self.said.clone()?;
        // Longer for longer words.
        let left = Duration::from_millis(3500 + 45 * words.len() as u64).checked_sub(at.elapsed());
        match left {
            Some(left) => ctx.request_repaint_after(left),
            None => self.said = None,
        }
        left.map(|_| words)
    }

    /// Contents at most `width` wide, in the middle of `ui`.
    pub fn column(&mut self, ui: &mut egui::Ui, width: f32, contents: impl FnOnce(&mut Self, &mut egui::Ui)) {
        let avail = ui.available_width();
        let width = width.min(avail - 40.0);
        ui.horizontal(|ui| {
            ui.add_space(((avail - width) / 2.0 - ui.spacing().item_spacing.x).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(width);
                contents(self, ui);
            });
        });
    }

    /// The game whose page shows: the one chosen, else the last one played.
    fn shown_game(&self) -> Option<(Vec<games::Entry>, usize)> {
        let find = |f: &Path| self.blocks.iter().find_map(|b| b.iter().position(|e| e.folder == f).map(|i| (b, i)));
        let (block, at) = self.shown.as_deref().and_then(find).or_else(|| {
            let ready = self.blocks.iter().filter(|b| b[0].ready);
            ready.max_by_key(|b| b[0].last_played).map(|b| (b, 0))
        })?;
        Some((block.clone(), at))
    }

    /// One frame of the window.
    pub fn window_frame(&mut self, context: &egui::Context) {
        // A short screen at a large scale (a Steam Deck's 800 pixels at
        // 1.5x and more is 530 points) leaves the game list no room under
        // the dock: smaller there, to about 700 points high.
        // Set when the window's height changes (Ctrl+plus and minus still
        // zoom between).
        let px = (context.content_rect().height() * context.pixels_per_point()).round();
        let id = egui::Id::new("window height zoomed for");
        if context.data(|d| d.get_temp::<f32>(id)) != Some(px) {
            context.data_mut(|d| d.insert_temp(id, px));
            let zoom = (px / SHORTEST / context.native_pixels_per_point().unwrap_or(1.0)).clamp(0.6, 1.0);
            if (context.zoom_factor() - zoom).abs() > 0.01 {
                context.set_zoom_factor(zoom);
                context.request_repaint();
            }
        }
        self.refresh_blocks(context);
        egui::TopBottomPanel::bottom("footer")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(brand::NAVY).inner_margin(egui::Margin::symmetric(16, 7)))
            .show(context, |ui| {
                ui.spacing_mut().interact_size.y = 0.0;
                ui.horizontal(|ui| {
                    let link = 90.0;
                    let words = ui.available_width() - link;
                    ui.vertical(|ui| {
                        ui.set_width(words);
                        ui.label(
                            egui::RichText::new(
                                t("Homeport uses only files from your own console. It contains no keys, firmware or game data, and never shows or stores your keys."),
                            )
                            .size(12.0)
                            .color(brand::MUTED),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.discord_link(ui, "💬 Discord", 12.0));
                });
            });
        egui::SidePanel::left("games")
            .resizable(true)
            .show_separator_line(false)
            .default_width(284.0)
            .width_range(210.0..=360.0)
            .frame(egui::Frame::new().fill(brand::NAVY).inner_margin(egui::Margin::same(14)))
            .show(context, |ui| {
                egui::TopBottomPanel::top("brand")
                    .show_separator_line(false)
                    .frame(egui::Frame::new())
                    .show_inside(ui, |ui| self.brand_row(ui));
                egui::TopBottomPanel::bottom("dock")
                    .show_separator_line(false)
                    .frame(egui::Frame::new().inner_margin(egui::Margin { top: 8, ..Default::default() }))
                    .show_inside(ui, |ui| self.dock(ui));
                egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("library")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.library(ui));
                });
            });
        let shown = self.shown_game().filter(|_| self.page == Page::Game);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(brand::PANEL)).show(context, |ui| {
            let rect = ui.max_rect();
            let (key, art) = match &shown {
                Some((b, i)) => (b[*i].folder.display().to_string(), self.arts.of(context, &b[*i].folder)),
                None => ("set up".to_owned(), Art::plain()),
            };
            if self.scene.show(ui.painter(), rect, &key, &art, context.input(|i| i.unstable_dt)) {
                context.request_repaint();
            }
            egui::ScrollArea::vertical().id_salt(("page", &key)).auto_shrink([false, false]).show(ui, |ui| match &shown {
                Some((block, at)) => {
                    ui.add_space(28.0);
                    self.column(ui, 940.0, |app, ui| {
                        app.notices(ui);
                        app.game_page(ui, block, *at, &art);
                    });
                }
                None => {
                    ui.add_space(22.0);
                    self.column(ui, 880.0, |app, ui| {
                        Self::header(ui);
                        app.notices(ui);
                        app.set_up_page(ui);
                        ui.add_space(16.0);
                    });
                }
            });
            self.toast(ui, rect);
        });
    }

    /// The last thing Homeport had to say, over the bottom of the page.
    fn toast(&mut self, ui: &egui::Ui, rect: Rect) {
        let Some(words) = self.told(ui.ctx()) else { return };
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("toast")));
        let g = p.layout(tr(words), plain(15.0), brand::NAVY, (rect.width() - 120.0).min(560.0));
        let r = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 34.0 - g.size().y / 2.0), g.size() + vec2(40.0, 24.0));
        let shadow = egui::epaint::Shadow { offset: [0, 6], blur: 20, spread: 0, color: Color32::from_black_alpha(110) };
        p.add(shadow.as_shape(r, 18.0));
        p.rect_filled(r, 18.0, brand::SAND);
        p.galley(r.min + vec2(20.0, 12.0), g, brand::NAVY);
    }

    fn brand_row(&mut self, ui: &mut egui::Ui) {
        let tex = self.anchor_texture(ui.ctx());
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&tex).fit_to_exact_size(Vec2::splat(34.0)));
            ui.label(tr(strong("Homeport", 23.0).color(WHITE)));
        });
        ui.add_space(8.0);
        let add = Pill { text: "+  Add a game", fill: brand::CARD, size: 14.0, hot: false, on: !self.running };
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), egui::Sense::click());
        add.paint(ui, rect.shrink(1.0), &r);
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !self.running {
            self.carry_out(ui.ctx(), Do::AddGame);
        }
        ui.add_space(8.0);
    }

    /// The bottom of the left side: profiles, save sync, online play and
    /// full screen, a line each.
    fn dock(&mut self, ui: &mut egui::Ui) {
        ui.style_mut().interaction.selectable_labels = false;
        ui.spacing_mut().item_spacing.y = 4.0;
        /// A row to click: a symbol, words and a quiet second line.
        fn row(ui: &mut egui::Ui, symbol: &str, words: &str, quiet: &str) -> egui::Response {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), egui::Sense::click());
            let p = ui.painter();
            if r.hovered() || r.has_focus() {
                p.rect_filled(rect, 12.0, brand::CARD);
            }
            p.text(pos2(rect.left() + 20.0, rect.center().y), Align2::CENTER_CENTER, tr(symbol), plain(17.0), brand::TEAL);
            let w = rect.width() - 48.0;
            let g = fitted(p, words, bold(13.5), brand::TEXT, w);
            p.galley(pos2(rect.left() + 40.0, rect.top() + 4.0), g, brand::TEXT);
            let g = fitted(p, quiet, plain(11.5), brand::MUTED, w);
            p.galley(pos2(rect.left() + 40.0, rect.top() + 22.0), g, brand::MUTED);
            r.on_hover_cursor(egui::CursorIcon::PointingHand)
        }
        // Who plays.
        let names: Vec<String> = self.profiles.visible().iter().map(|p| p.name.clone()).collect();
        let quiet = if names.is_empty() { "Add who plays".to_owned() } else { names.join(", ") };
        let who = row(ui, if names.is_empty() { "☺" } else { "" }, "Profiles", &quiet);
        if let Some((avatar, colour, look)) = self.profiles.visible().first().map(|p| (p.avatar, p.colour, p.look)) {
            let r = Rect::from_center_size(pos2(who.rect.left() + 20.0, who.rect.center().y), Vec2::splat(26.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(r).sense(egui::Sense::empty()), |ui| {
                profile_pic(ui, avatar, colour, look, 13.0)
            });
        }
        if who.clicked() {
            self.carry_out(ui.ctx(), Do::Profiles);
        }
        // amiibo.
        let r = row(ui, "★", "amiibo", "Your own amiibo, for games that use them")
            .on_hover_text(t("Add your amiibo dumps and the key file; in a game, tap one from the menu (F1 > Game > amiibo)."));
        if r.clicked() {
            self.carry_out(ui.ctx(), Do::Amiibo);
        }
        // Save sync.
        let links = net::peers();
        if links.is_empty() {
            let r = row(ui, "🔄", "Link another computer", "Saves follow you to a Deck or PC")
                .on_hover_text(t("Play on a Steam Deck or another PC too? Link it and your saves follow you, and a PC can compile games for a Deck."));
            if r.clicked() {
                self.link_open = true;
            }
        } else {
            let busy = self.net_busy.load(Ordering::SeqCst);
            let quiet = if busy { "Syncing…".to_owned() } else { net::in_step().map(|s| s.0).unwrap_or_default() };
            let mut about: Vec<String> = links
                .iter()
                .map(|p| if p.last_sync == 0 { format!("{}: not synced yet", p.name) } else { format!("{}: synced {}", p.name, ago_text(p.last_sync)) })
                .collect();
            about.push("Click to sync now, right-click to link another computer.".into());
            let older: Vec<&str> = links.iter().filter(|p| p.older_link()).map(|p| p.name.as_str()).collect();
            if !older.is_empty() {
                about.push(format!("{}: {}", older.join(", "), net::HOW_TO_LINK_AGAIN));
            }
            // A PC linked with a Steam Deck can compile for it (Compile on:
            // My PC on the Deck), when it has clang.
            if !steam_deck() && links.iter().any(|p| p.name == "Steam Deck") {
                about.push(
                    if !net::let_compile() {
                        "Your Steam Deck could have this PC compile its games, many times faster: right-click, Link another computer, and switch on \"Let linked computers compile on this PC\"."
                    } else if can_compile_for_deck() {
                        "Your Steam Deck can have this PC compile its games (Compile on: My PC when preparing there), many times faster. Keep Homeport or its save sync helper running here while it does."
                    } else {
                        "Prepare a game on this PC once (Homeport sets up its fast compiler then), and your Steam Deck can have it compile its games, many times faster than the Deck alone."
                    }
                    .into(),
                );
            }
            let r = row(ui, "🔄", &format!("Sync with {}", links.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")), &quiet).on_hover_text(tr(about.join("\n\n")));
            r.context_menu(|ui| {
                if ui.button(t("Link another computer, compiling for others")).clicked() {
                    self.link_open = true;
                    ui.close();
                }
            });
            if r.clicked() && !busy {
                self.sync_note.clear();
                self.kick_sync();
            }
            if !older.is_empty() && ui.link(egui::RichText::new(tr(net::LINK_AGAIN)).size(12.0).color(brand::WARN)).on_hover_text(tr(net::HOW_TO_LINK_AGAIN)).clicked() {
                self.link_open = true;
            }
        }
        if !self.sync_note.is_empty() && self.picker.is_none() {
            ui.label(egui::RichText::new(tr(&self.sync_note)).size(12.0).color(brand::SAND));
        }
        // Online play.
        let (words, quiet) = match &self.online_mode {
            online::Mode::Off => ("Play online".to_owned(), "With friends, on your own server".to_owned()),
            online::Mode::Host { address } => {
                let at = online::lan_ip().map(|ip| ip.to_string()).unwrap_or_else(|| "not on a network".into());
                let at = if address.is_empty() { &at } else { address };
                ("Hosting online play".to_owned(), format!("Friends find this computer ({at})"))
            }
            online::Mode::Join { name, addr, .. } => (format!("Online with {}", if name.is_empty() { addr } else { name }), "Games start with it on".to_owned()),
        };
        let r = row(ui, "🌐", &words, &quiet);
        if r.clicked() {
            self.open_online();
        }
        if self.online_mode != online::Mode::Off && ui.small_button(t("Turn online play off")).clicked() {
            self.set_online(online::Mode::Off);
        }
        if !self.online_note.is_empty() && !self.online_open {
            ui.label(egui::RichText::new(tr(&self.online_note)).size(12.0).color(brand::SAND));
        }
        let quiet = if self.discord_linked() { "This device is linked" } else { "Link Homeport: help comes to you" };
        if row(ui, "💬", "Discord", quiet).clicked() {
            self.carry_out(ui.ctx(), Do::Discord);
        }
        if row(ui, "⛶", "Full screen", "For the sofa, with a controller (F11)").clicked() {
            self.full_screen(ui.ctx(), true);
        }
    }

    /// The list on the left: every game Homeport supports (grey until it's
    /// set up and prepared here). A click shows its page; the round button
    /// or a double click plays it.
    pub fn library(&mut self, ui: &mut egui::Ui) {
        self.refresh_blocks(ui.ctx());
        ui.spacing_mut().item_spacing.y = 6.0;
        let blocks = self.blocks.clone();
        let current = self.shown_game().filter(|_| self.page == Page::Game).map(|(b, i)| b[i].folder.clone());
        let mut what: Option<Do> = None;
        let filter = self.list_filter;
        // Which games show: all, ready, not prepared, not set up, hidden.
        let hidden_count = games::hidden_card_count(&self.hidden, &blocks, &self.have);
        egui::ComboBox::from_id_salt("list_filter")
            .width(ui.available_width() - 8.0)
            .selected_text(tr(match filter {
                games::ListFilter::Hidden => format!("Hidden ({hidden_count})"),
                f => f.label().to_owned(),
            }))
            .show_ui(ui, |ui| {
                for f in games::ListFilter::ALL {
                    let label = match f {
                        games::ListFilter::Hidden => format!("Hidden ({hidden_count})"),
                        f => f.label().to_owned(),
                    };
                    ui.selectable_value(&mut self.list_filter, f, tr(label));
                }
            });
        let mut shown_any = false;
        // One block per game: its newest version plays on a click, older ones
        // are in the right-click menu. Both versions of a pair (Pokémon Sword
        // and Shield) share a block: it plays the one last played.
        for block in &blocks {
            let ids = games::block_ids(block);
            let hidden = games::is_hidden(&self.hidden, &ids);
            if !filter.shows(hidden, true, block.iter().any(|e| e.ready)) {
                continue;
            }
            shown_any = true;
            let first = &block[0];
            let ready = first.ready;
            let pair = block.len() > 1;
            // Always in the same order, whichever was played last.
            let mut entries: Vec<games::Entry> = block.clone();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            let icons: Vec<egui::TextureHandle> = entries.iter().take(2).map(|e| self.icon_for(ui.ctx(), &e.folder, e.ready)).collect();
            let name = first
                .title_id
                .as_deref()
                .filter(|_| pair)
                .and_then(games::pair_of)
                .map_or(first.name.clone(), |p| p.1.trim_start_matches("Pokémon ").to_string());
            let chosen = block.iter().any(|e| Some(&e.folder) == current.as_ref());
            let quiet = match (ready, pair) {
                _ if entries.iter().any(|e| crate::net::being_played(&e.folder)) => "Playing now".to_string(),
                // An update improved it (conversion.rs): calm, Play stays.
                (true, _) if entries.iter().any(|e| e.ready && e.improved.is_some()) => "Improved: prepare it again".to_string(),
                (true, true) => format!("Play {}", first.name.trim_start_matches("Pokémon ")),
                (true, false) if first.last_played > 0 => ago_text(first.last_played),
                (true, false) => "Ready to play".to_string(),
                (false, _) => self.setup_badge(&first.folder).unwrap_or("Not ready yet").to_string(),
            };
            let accent = if chosen { self.arts.of(ui.ctx(), &first.folder).accent } else { brand::TEAL };
            let (card, plays) = card(ui, &icons, &name, &quiet, ready, chosen, accent);
            if plays || (card.double_clicked() && ready) {
                what = Some(Do::Play(first.folder.clone()));
            } else if card.clicked() && ready {
                self.shown = Some(first.folder.clone());
                self.page = Page::Game;
            } else if card.clicked() {
                what = Some(Do::SetUp(first.folder.clone()));
            }
            card.context_menu(|ui| {
                menu_buttons(ui, self.play_items(&entries), &mut what);
                if pair {
                    ui.separator();
                    for e in &entries {
                        ui.menu_button(tr(&e.name), |ui| menu_buttons(ui, self.game_items(e), &mut what));
                    }
                } else {
                    menu_buttons(ui, self.game_items(first), &mut what);
                }
                ui.separator();
                hide_button(ui, hidden, ids.clone(), &mut what);
            });
        }
        // Supported games not set up here yet.
        let mut first = true;
        for (tid, title) in games::SUPPORTED {
            let pair = games::pair_of(tid);
            if games::pair_listed_before(tid) || self.have.iter().any(|h| h == tid || pair.is_some_and(|(ids, _)| ids.contains(&h.as_str()))) {
                continue;
            }
            let ids = games::supported_ids(tid);
            let hidden = games::is_hidden(&self.hidden, &ids);
            if !filter.shows(hidden, false, false) {
                continue;
            }
            shown_any = true;
            if std::mem::take(&mut first) && filter != games::ListFilter::Hidden {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(t("Also works with")).size(12.0).color(brand::MUTED));
            }
            let title = pair.map_or(*title, |(_, name)| *name);
            let tex = self.anchor_texture(ui.ctx());
            let c = card(ui, &[tex], title, "Not set up yet", false, false, brand::TEAL).0;
            if c.clicked() {
                what = Some(Do::AddGame);
                self.want = Some(title.to_owned());
            }
            c.context_menu(|ui| hide_button(ui, hidden, ids.clone(), &mut what));
        }
        if !shown_any {
            ui.add_space(8.0);
            let hint = match filter {
                games::ListFilter::Hidden => "Nothing hidden. Right-click a game to hide it from the list.",
                games::ListFilter::Ready => "No game is ready to play yet.",
                games::ListFilter::NotReady => "Every game here is prepared.",
                games::ListFilter::NotSetUp => "Every supported game is set up here.",
                games::ListFilter::All => "No games to show.",
            };
            ui.label(egui::RichText::new(tr(hint)).size(12.0).color(brand::MUTED));
        }
        if let Some(d) = what {
            self.carry_out(ui.ctx(), d);
            if let Some(title) = self.want.take() {
                self.guide = Some(format!(
                    "To play {title}:\n\n1. Under \"1 Your keys\", click \"Find automatically\".\n2. Under \"2 Your game\", click \"Find automatically\" and click {title} (your own dump of it, an .nsp or .xci).\n3. Scroll down and click \"Prepare game\". It takes {}.\n\nThen its picture lights up: choose it to play.",
                    crate::prepare_time()
                ));
            }
        }
    }

    /// What needs the player to know: an update, what to do next, a game
    /// that stopped.
    pub fn notices(&mut self, ui: &mut egui::Ui) {
        self.update_banner(ui);
        self.build_files_card(ui);
        self.old_code_card(ui);
        self.queue_ui(ui);
        self.discord_card(ui);
        if let Some(text) = self.guide.clone() {
            egui::Frame::new()
                .fill(brand::CARD)
                .stroke(egui::Stroke::new(2.0_f32, brand::SAND))
                .corner_radius(egui::CornerRadius::same(18))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr(strong("What to do next", 19.0).color(brand::SAND)));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(tr(crate::pick::words(&text))).size(15.0).color(brand::TEXT));
                    ui.add_space(6.0);
                    if ui.add(Self::big("Got it", brand::SAND)).clicked() {
                        self.guide = None;
                    }
                });
            ui.add_space(12.0);
        }
        if let Some(offer) = self.offer.clone() {
            egui::Frame::new()
                .fill(brand::CARD)
                .stroke(egui::Stroke::new(2.0_f32, brand::SAND))
                .corner_radius(egui::CornerRadius::same(18))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr(strong("A version that worked?", 19.0).color(brand::SAND)));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(tr(offer.words())).size(15.0).color(brand::TEXT));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(Self::big(&offer.yes(), brand::SAND)).clicked() {
                            self.use_version(&offer.folder, offer.to.clone());
                        }
                        if ui.button(tr(offer.no())).clicked() {
                            self.carry_out(ui.ctx(), Do::KeepVersion(offer.folder.clone()));
                        }
                    });
                });
            ui.add_space(12.0);
        }
        if let Some(offer) = self.sixty_offer.clone().filter(|_| !self.running) {
            egui::Frame::new()
                .fill(brand::CARD)
                .stroke(egui::Stroke::new(2.0_f32, brand::TEAL))
                .corner_radius(egui::CornerRadius::same(18))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr(strong(offer.title(), 19.0).color(brand::TEAL)));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(tr(offer.words())).size(15.0).color(brand::TEXT));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.add(Self::big("Yes", brand::TEAL)).clicked() {
                            self.carry_out(ui.ctx(), Do::Sixty(offer.folder.clone(), true));
                        }
                        if ui.button(t("Not now")).clicked() {
                            self.carry_out(ui.ctx(), Do::Sixty(offer.folder.clone(), false));
                        }
                    });
                });
            ui.add_space(12.0);
        }
        let linked = self.discord_linked();
        if let Some(problem) = &self.problem {
            let (folder, text) = (problem.folder.clone(), problem.text.clone());
            let title = if problem.played { "Oh no, the game stopped early".to_owned() } else { format!("Preparing {} stopped", games::name(&folder)) };
            egui::Frame::new()
                .fill(brand::CARD)
                .stroke(egui::Stroke::new(1.5_f32, brand::WARN))
                .corner_radius(egui::CornerRadius::same(18))
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr(strong(title, 17.0).color(brand::TEXT)));
                    ui.label(egui::RichText::new(text).monospace().size(11.0).color(brand::MUTED));
                    ui.horizontal(|ui| {
                        if ui.button(t("Report this problem…")).clicked() {
                            self.open_report(folder.clone());
                        }
                        if ui.button(t("Dismiss")).clicked() {
                            self.problem = None;
                        }
                    });
                    if Self::discord_offer_row(ui, linked) {
                        self.open_discord_page(ui.ctx());
                    }
                });
            ui.add_space(12.0);
        }
    }

    /// A game's own page: its picture, Play, its last save and what else can
    /// be done with it.
    fn game_page(&mut self, ui: &mut egui::Ui, block: &[games::Entry], at: usize, art: &Art) {
        let e = &block[at];
        let mut what: Option<Do> = None;
        // The picture beside the words, or above them in a narrow window.
        let wide = ui.available_width() > 560.0;
        let side = if wide { (ui.available_width() * 0.34).clamp(200.0, 300.0) } else { 180.0 };
        let layout = if wide { egui::Layout::left_to_right(egui::Align::Center) } else { egui::Layout::top_down(egui::Align::Min) };
        ui.with_layout(layout, |ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::hover());
            look::cover(ui, r, art, &e.name, !e.ready, 0.8);
            ui.add_space(26.0);
            ui.vertical(|ui| {
                ui.add_space(if wide { (side - 226.0).max(0.0) / 2.0 } else { 6.0 });
                ui.label(tr(strong(&e.name, 34.0).color(WHITE)));
                let playing = crate::net::being_played(&e.folder);
                let when = match (e.ready, e.last_played) {
                    _ if playing => format!("Playing now   ·   {}", versions_text(e)),
                    (false, _) => match self.setup_badge(&e.folder) {
                        Some(b) if b != "Ready to prepare" => format!("{b}: see what to do below"),
                        _ => "Almost there: it only has to be prepared".to_owned(),
                    },
                    (true, 0) => format!("Ready when you are   ·   {}", versions_text(e)),
                    (true, t) => format!("Last played {}   ·   {}", ago_text(t), versions_text(e)),
                };
                ui.label(egui::RichText::new(tr(when)).size(15.0).color(WHITE.gamma_multiply(0.82)));
                // An update changed how it is converted: Play still works,
                // Prepare again gets the change.
                if e.ready
                    && let Some(change) = &e.improved
                {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(tr(games::improved_note(change))).size(15.0).color(brand::SAND));
                        if (Pill { text: "Prepare again", fill: mix(brand::CARD, WHITE, 0.12), size: 15.0, hot: false, on: !self.running }).show(ui).clicked() {
                            what = Some(Do::SetUp(e.folder.clone()));
                        }
                    });
                }
                ui.add_space(8.0);
                if block.len() > 1 {
                    let mut entries: Vec<&games::Entry> = block.iter().collect();
                    entries.sort_by(|a, b| a.name.cmp(&b.name));
                    ui.horizontal(|ui| {
                        for o in entries {
                            let on = o.folder == e.folder;
                            let name = o.name.trim_start_matches("Pokémon ");
                            let fill = if on { art.accent } else { mix(brand::CARD, WHITE, 0.10) };
                            let pill = Pill { text: name, fill, size: 14.0, hot: false, on: true };
                            if pill.show(ui).clicked() {
                                self.shown = Some(o.folder.clone());
                            }
                        }
                    });
                }
                ui.add_space(10.0);
                let more = mix(brand::CARD, WHITE, 0.12);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
                    if e.ready {
                        if (Pill { text: "▶  Play", fill: art.accent, size: 22.0, hot: false, on: !self.running && !playing }).show(ui).clicked() {
                            what = Some(Do::Play(e.folder.clone()));
                        }
                        if (Pill { text: "Saves", fill: more, size: 17.0, hot: false, on: true }).show(ui).clicked() {
                            what = Some(Do::Saves(e.folder.clone()));
                        }
                    } else if (Pill { text: "Set it up", fill: art.accent, size: 22.0, hot: false, on: true }).show(ui).clicked() {
                        what = Some(Do::SetUp(e.folder.clone()));
                    }
                    let r = (Pill { text: "More", fill: more, size: 17.0, hot: false, on: true }).show(ui);
                    egui::Popup::menu(&r).show(|ui| {
                        if !e.older.is_empty() {
                            menu_buttons(ui, self.play_items(std::slice::from_ref(e)), &mut what);
                            ui.separator();
                        }
                        menu_buttons(ui, self.game_items(e), &mut what);
                    });
                });
            });
        });
        ui.add_space(26.0);
        if self.running {
            Self::glass(ui, |ui| self.progress_ui(ui));
            ui.add_space(14.0);
        } else if !e.ready && games::GameFile::read(&e.folder).is_some() {
            // What Prepare needs, before Set it up.
            let mut fix = None;
            Self::glass(ui, |ui| {
                ui.label(tr(strong("Before you prepare", 18.0).color(WHITE)));
                ui.add_space(4.0);
                fix = self.checklist_ui(ui, Some(&e.folder));
            });
            if let Some(f) = fix {
                self.do_fix(ui.ctx(), f);
            }
            ui.add_space(14.0);
        }
        // Its saves, the last one played first.
        let slots = games::Slots::load(&e.folder);
        let mut order: Vec<&games::Slot> = slots.slots.iter().filter(|s| s.played() > 0).collect();
        order.sort_by_key(|s| std::cmp::Reverse(s.played()));
        if e.ready && !order.is_empty() {
            ui.label(tr(strong("Pick up where you left off", 18.0).color(WHITE)));
            ui.add_space(4.0);
            let gap = 16.0;
            let n = if ui.available_width() > 620.0 { 3 } else { 2 };
            let w = (ui.available_width() - gap * (n - 1) as f32) / n as f32;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for s in order.into_iter().take(n) {
                    if self.save_card(ui, &e.folder, s, w, art) {
                        what = Some(Do::PlaySave(e.folder.clone(), s.id.clone()));
                    }
                }
            });
            ui.add_space(16.0);
        }
        // Advanced: 60 fps, OpenCourse World, language, mods... closed, out
        // of the way under the rest.
        if e.ready {
            let folder = e.folder.clone();
            Self::glass(ui, |ui| self.mods_ui(ui, &folder));
            ui.add_space(16.0);
        }
        if let Some(d) = what {
            self.carry_out(ui.ctx(), d);
        }
    }

    /// A card that lets the harbour through.
    fn glass(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
        egui::Frame::new()
            .fill(brand::CARD.gamma_multiply(0.92))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                contents(ui);
            });
    }

    /// A save with its picture; true when it was clicked.
    fn save_card(&mut self, ui: &mut egui::Ui, folder: &Path, s: &games::Slot, w: f32, art: &Art) -> bool {
        let pic = vec2(w - 16.0, (w - 16.0) * 9.0 / 16.0);
        let (rect, r) = ui.allocate_exact_size(vec2(w, pic.y + 68.0), egui::Sense::click());
        let k = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus(), 0.10);
        let tex = self.thumb(ui.ctx(), &games::thumb_path(folder, &s.id));
        let p = ui.painter();
        let rect = rect.translate(vec2(0.0, -3.0 * k));
        p.rect_filled(rect, 16.0, mix(brand::CARD, WHITE, 0.05 * k).gamma_multiply(0.94));
        if k > 0.0 {
            p.rect_stroke(rect, 16.0, egui::Stroke::new(2.0_f32, art.accent.gamma_multiply(k)), egui::StrokeKind::Outside);
        }
        let at = Rect::from_min_size(rect.min + vec2(8.0, 8.0), pic);
        match tex {
            Some(t) => {
                p.add(egui::epaint::RectShape::filled(at, 10.0, WHITE).with_texture(t.id(), look::WHOLE));
            }
            None => {
                p.rect_filled(at, 10.0, mix(brand::NAVY, art.accent, 0.22));
                p.text(at.center(), Align2::CENTER_CENTER, t("⚓"), plain(pic.y * 0.4), art.accent.gamma_multiply(0.7));
            }
        }
        let g = fitted(p, &s.name, bold(15.0), WHITE, w - 28.0);
        p.galley(pos2(rect.left() + 14.0, at.bottom() + 8.0), g, WHITE);
        let when = format!("{}   ·   {}", ago_text(s.played()), games::play_time_text(s.play_secs));
        let g = fitted(p, &when, plain(12.5), brand::MUTED, w - 28.0);
        p.galley(pos2(rect.left() + 14.0, at.bottom() + 30.0), g, brand::MUTED);
        r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t("Play this save")).clicked()
    }

    /// Nothing chosen yet in the steps: the next game.
    pub fn start_fresh(&mut self) {
        self.nsp.clear();
        self.extras.clear();
        self.output.clear();
        self.seen_nsp.clear();
        self.seen_extras.clear();
        self.save_note.clear();
        self.forget_found_saves();
        self.save_source.clear();
        self.save_picked.clear();
        self.save_waiting = None;
    }

    /// The game in `folder` was just prepared: on to its page.
    pub fn prepared(&mut self, folder: PathBuf) {
        self.say(format!("{} is ready. Have fun!", games::name(&folder)));
        // The first one brings the Discord card, once.
        crate::discordlink::game_prepared();
        self.discord_card = crate::discordlink::card_due();
        self.arts.forget(&folder);
        self.couch.prepared(&folder);
        self.shown = Some(folder);
        self.page = Page::Game;
        self.blocks_at = None;
    }
}

/// A game in the list: its picture, name, a quiet line, and a play button
/// when it is ready. The card, and whether the button was clicked.
fn card(ui: &mut egui::Ui, icons: &[egui::TextureHandle], name: &str, quiet: &str, ready: bool, chosen: bool, accent: Color32) -> (egui::Response, bool) {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return (r, false);
    }
    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = r.hovered() || r.has_focus() || r.contains_pointer();
    let k = ui.ctx().animate_bool_with_time(r.id.with("hot"), hot, 0.10);
    let c = ui.ctx().animate_bool_with_time(r.id.with("chosen"), chosen, 0.15);
    let p = ui.painter().clone();
    p.rect_filled(rect, 14.0, mix(mix(brand::NAVY, brand::CARD, 0.45 + 0.55 * k), accent, 0.26 * c));
    if c > 0.0 {
        let bar = Rect::from_center_size(pos2(rect.left() + 3.5, rect.center().y), vec2(4.0, 34.0 * c));
        p.rect_filled(bar, 2.0, accent);
    }
    let tint = if ready { WHITE } else { Color32::from_gray(150) };
    let pic = Rect::from_center_size(pos2(rect.left() + 37.0, rect.center().y), Vec2::splat(46.0 + 4.0 * k));
    if let [a, b] = icons {
        // The middle of each game's picture, side by side.
        let middle = Rect::from_min_max(pos2(0.25, 0.0), pos2(0.75, 1.0));
        let (left, right) = pic.split_left_right_at_fraction(0.5);
        let q = 10;
        for (tex, at, corners) in [
            (a, left, egui::CornerRadius { nw: q, sw: q, ne: 0, se: 0 }),
            (b, right, egui::CornerRadius { nw: 0, sw: 0, ne: q, se: q }),
        ] {
            egui::Image::new(tex).uv(middle).corner_radius(corners).tint(tint).paint_at(ui, at);
        }
    } else {
        egui::Image::new(&icons[0]).corner_radius(10.0).tint(tint).paint_at(ui, pic);
    }
    let x = rect.left() + 70.0;
    let w = rect.right() - x - if ready { 46.0 } else { 10.0 };
    let color = if ready { brand::TEXT } else { brand::MUTED };
    p.galley(pos2(x, rect.center().y - 19.0), fitted(&p, name, bold(14.5), color, w), color);
    p.galley(pos2(x, rect.center().y + 2.0), fitted(&p, quiet, plain(12.5), brand::MUTED, w), brand::MUTED);
    let mut plays = false;
    if ready {
        let at = pos2(rect.right() - 26.0, rect.center().y);
        let b = ui.interact(Rect::from_center_size(at, Vec2::splat(34.0)), r.id.with("play"), egui::Sense::CLICK).on_hover_text(t("Play"));
        let h = ui.ctx().animate_bool_with_time(b.id, b.hovered(), 0.08);
        let fill = mix(brand::CARD, accent, (0.35 * k + 0.3 * c + h).min(1.0));
        p.circle_filled(at, 15.0 + 2.0 * h, fill);
        let s = 5.5;
        let arrow = vec![at + vec2(-s * 0.7, -s), at + vec2(s, 0.0), at + vec2(-s * 0.7, s)];
        p.add(egui::Shape::convex_polygon(arrow, look::ink(fill), egui::Stroke::NONE));
        plays = b.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
    }
    (r, plays)
}
