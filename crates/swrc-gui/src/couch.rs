//! Full screen: Homeport for a sofa or a handheld, with a controller. A
//! shelf of big pictures, what can be done with the chosen one, and menus.
//! Laid out on a screen 800 points high whatever its real size (a Steam
//! Deck's own), so a television shows the same thing, larger.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui::{self, Align2, Color32, Pos2, Rect, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::look::{self, Art, Pill, Spring, bold, mix, plain};
use crate::pad::{Kind, Nav, Pads};
use crate::{Action, SwrcApp, ago_text, brand, duration_text, games, net, profile_pic, runtimes, steam_deck};

/// Something chosen from a menu (or the window's right-click menu).
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Play(PathBuf),
    PlaySave(PathBuf, String),
    Saves(PathBuf),
    /// The window that renames saves and syncs them.
    ManageSaves(PathBuf),
    NewSave(PathBuf),
    CopySave(PathBuf, String),
    AskRemoveSave(PathBuf, String, String),
    RemoveSave(PathBuf, String),
    /// The game's backups, to choose one to bring back.
    Backups(PathBuf),
    RestoreBackup(PathBuf, games::Backup),
    SetUp(PathBuf),
    /// The game's Advanced section, opened.
    Advanced(PathBuf),
    /// Prepare it when the game being prepared now is done.
    Queue(PathBuf),
    AddGame,
    Steam(PathBuf),
    Shortcut(PathBuf),
    OpenFolder(PathBuf),
    Properties(PathBuf),
    /// Homeport version: which one plays this game, and the choice.
    Versions(PathBuf),
    UseVersion(PathBuf, Option<String>),
    /// A title of several programs (Kingdom Hearts): what Play starts.
    StartWith(PathBuf),
    UseStart(PathBuf, u32),
    /// The language menu: a game's (Some) or Homeport's (None), and the
    /// choice (None: a game uses Homeport's setting).
    Language(Option<PathBuf>),
    UseLanguage(Option<PathBuf>, Option<String>),
    /// Homeport's own words: the choice, and one chosen (None: the games').
    AppLanguage,
    UseAppLanguage(Option<String>),
    /// No, to the offer of a version that worked.
    KeepVersion(PathBuf),
    /// The answer to the offer of 60 fps (sixty.rs): yes, or not now.
    Sixty(PathBuf, bool),
    /// The answer to the offer to remove older games' build files.
    BuildFiles(bool),
    /// The answer to the offer to rebuild files an older Homeport got
    /// wrong (oldcode.rs): rebuild, or not now.
    OldCode(PathBuf, bool),
    Report(PathBuf),
    AskDeleteBuild(PathBuf),
    Profiles,
    /// The amiibo page (amiibo.rs).
    Amiibo,
    Online,
    /// Shared shader caches on or off (Set up a game's box, from a controller).
    ShaderSharing,
    /// Game stats off, or the question again.
    GameStats,
    /// The Discord page (discord.rs).
    Discord,
    /// No to the Discord card: it doesn't come again.
    DiscordNo,
    Link,
    SyncNow,
    CheckUpdates,
    InstallUpdate,
    /// Later, to the new Homeport: not offered again until the next start.
    UpdateLater,
    /// Closes Homeport and opens the one just installed.
    Restart,
    /// Stops the Prepare that runs, and the queue.
    StopPreparing,
    ForgetProblem,
    Leave,
    Quit,
    /// Hides games from the list (their ids), or shows them again.
    Hide(Vec<String>),
    Unhide(Vec<String>),
    /// The More button: the chosen game's menu.
    More,
    /// Closes the menu.
    Back,
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub hint: String,
    pub on: bool,
    pub what: Do,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, what: Do) -> MenuItem {
        MenuItem { label: label.into(), hint: String::new(), on: true, what }
    }

    pub fn only_if(mut self, on: bool) -> MenuItem {
        self.on = on;
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> MenuItem {
        self.hint = hint.into();
        self
    }
}

/// A menu sliding in from the right.
pub struct Menu {
    pub title: String,
    pub items: Vec<MenuItem>,
    pub sel: usize,
    slide: Spring,
    bar: Spring,
}

impl Menu {
    pub fn new(title: impl Into<String>, items: Vec<MenuItem>) -> Menu {
        let mut slide = Spring::still(0.0);
        slide.to = 1.0;
        let sel = items.iter().position(|i| i.on).unwrap_or(0);
        Menu { title: title.into(), items, sel, slide, bar: Spring::still(sel as f32) }
    }

    /// The next item that can be chosen, `step` further round.
    fn go(&mut self, step: usize) {
        let n = self.items.len();
        let next = (1..=n).map(|k| (self.sel + k * step) % n).find(|i| self.items[*i].on);
        self.sel = next.unwrap_or(self.sel);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Screen {
    #[default]
    Home,
    Saves(PathBuf),
    SetUp,
}

/// The background: the chosen game's, fading over the one before.
pub struct Scene {
    key: String,
    now: Art,
    old: Art,
    fade: Spring,
    swell: Spring,
}

impl Default for Scene {
    fn default() -> Self {
        Scene { key: String::new(), now: Art::plain(), old: Art::plain(), fade: Spring::still(1.0), swell: Spring::still(0.0) }
    }
}

impl Scene {
    /// Draws it behind everything in `rect`; true while it moves.
    pub fn show(&mut self, p: &egui::Painter, rect: Rect, key: &str, art: &Art, dt: f32) -> bool {
        if self.key != key {
            // The first one is simply there.
            self.fade = Spring::still(if self.key.is_empty() { 1.0 } else { 0.0 });
            self.fade.to = 1.0;
            self.key = key.to_owned();
            self.old = std::mem::replace(&mut self.now, art.clone());
            self.swell.to += 2.4;
        }
        let a = self.fade.step(dt, 12.0, 1.0);
        let b = self.swell.step(dt, 3.4, 0.9);
        if a {
            look::harbour(p, rect, &self.old, 1.0, self.swell.at);
        }
        look::harbour(p, rect, &self.now, self.fade.at.clamp(0.0, 1.0), self.swell.at);
        a || b
    }
}

/// One tile of the shelf.
#[derive(Clone)]
pub struct Tile {
    key: String,
    name: String,
    /// The game, or both of a pair (always in the same order).
    entries: Vec<games::Entry>,
    /// The one of them shown and played.
    at: usize,
    add: bool,
}

impl Tile {
    fn entry(&self) -> Option<&games::Entry> {
        self.entries.get(self.at)
    }

    fn ready(&self) -> bool {
        self.entry().is_some_and(|e| e.ready)
    }
}

impl Couch {
    /// A game was just prepared: it is the one chosen on the shelf.
    pub fn prepared(&mut self, folder: &std::path::Path) {
        if let Some(id) = games::title_id(folder) {
            self.key = games::pair_of(&id).map_or(id, |p| p.1.to_owned());
        }
        if self.screen == Screen::SetUp {
            self.screen = Screen::Home;
        }
        self.order.clear();
        self.grow.clear();
    }
}

#[derive(Default)]
pub struct Couch {
    pub on: bool,
    pub screen: Screen,
    pub menus: Vec<Menu>,
    /// The order the shelf is in: last played first, as it was when it
    /// opened (tiles do not jump about while someone chooses).
    order: Vec<String>,
    key: String,
    /// The pairs' chosen games.
    side: HashMap<String, usize>,
    /// On the buttons below the shelf, and which.
    below: bool,
    button: usize,
    grow: Vec<Spring>,
    scroll: Spring,
    nudge: Spring,
    scene: Scene,
    save_at: usize,
    save_scroll: Spring,
    pads: Option<Pads>,
    pub kind: Option<Kind>,
    /// For the dialogs: key presses made of controller buttons.
    pub keys: Vec<egui::Event>,
    wheel: f32,
    was_playing: bool,
    /// The offer of an older version shown already (Back leaves it open).
    asked: Option<runtimes::Offer>,
    /// The new Homeport offered on the shelf already, and the restart after
    /// it went in (each once: Back leaves it to the menu).
    pub update_offered: Option<String>,
    restart_offered: Option<String>,
    /// The 60 fps question shown (Back leaves it unanswered until the next
    /// game closes).
    pub asked_sixty: Option<crate::sixty::Offer>,
    /// The widget last scrolled to.
    seen_focus: Option<egui::Id>,
    /// The last move the controller made in a dialog, and how many times
    /// it went on past something that can't be chosen (a window's title
    /// bar, a scroll area); checked the frame after it lands.
    moved: Option<(Nav, u8, u8)>,
    /// Left or Right in a text field: its cursor before, to leave the field
    /// when the press didn't move it (it was at the edge).
    edge: Option<(Nav, egui::Id, Option<(usize, usize)>, u8)>,
    /// The text field A was pressed on (typing with Steam's keyboard):
    /// Left and Right move its cursor; elsewhere they move on.
    editing: Option<egui::Id>,
    /// Times Steam's on-screen keyboard was asked for, and asked to close.
    pub keyboard_asked: u32,
    pub keyboard_closed: u32,
    /// Keys pressed on the Set up page that move as the controller does
    /// (taken out of the window's input by `couch_key_hook`).
    key_navs: Vec<Nav>,
    /// Controller presses made by tests, as if from a pad.
    #[cfg(test)]
    pub test_presses: Vec<Nav>,
}

/// The keyboard's arrows, E, Q and F1 on the Set up page: taken out of the
/// window's input as the controller's presses (egui alone moves only with
/// Tab there, and only once something has the focus). Enter and Space too
/// while nothing has the focus; on a control they stay egui's. In a text
/// field (`typing`) only Up and Down, which go on to the next control as
/// the controller's do; the rest types.
pub fn nav_keys(events: &mut Vec<egui::Event>, focused: bool, typing: bool) -> Vec<Nav> {
    use egui::Key as K;
    let of = |key: K| {
        Some(match key {
            K::ArrowUp => Nav::Up,
            K::ArrowDown => Nav::Down,
            _ if typing => return None,
            K::ArrowLeft => Nav::Left,
            K::ArrowRight => Nav::Right,
            K::E => Nav::Next,
            K::Q => Nav::Prev,
            K::F1 => Nav::Menu,
            K::Enter | K::Space if !focused => Nav::Ok,
            _ => return None,
        })
    };
    let mut navs = Vec::new();
    events.retain(|e| match e {
        egui::Event::Key { key, pressed, modifiers, .. } if modifiers.is_none() => match of(*key) {
            Some(n) => {
                if *pressed {
                    navs.push(n);
                }
                false
            }
            None => true,
        },
        _ => true,
    });
    navs
}

const CLICK: egui::Sense = egui::Sense::CLICK;
const WHITE: Color32 = Color32::WHITE;
/// Saves side by side.
const COLUMNS: usize = 3;

/// Buttons whose signs are drawn (the fonts lack some of them).
const DRAWN: [&str; 5] = ["✕", "○", "□", "△", "☰"];

/// Words cut to fit `width`, with "…".
pub fn fitted(p: &egui::Painter, s: &str, font: egui::FontId, c: Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(tr(s), font, c);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    p.layout_job(job)
}

fn cap_width(p: &egui::Painter, label: &str, h: f32) -> f32 {
    if DRAWN.contains(&label) {
        return h;
    }
    (p.layout_no_wrap(tr(label.to_owned()), bold(h * 0.58), WHITE).size().x + h * 0.55).max(h)
}

/// A key or button drawn as a cap; `at` is the middle of its left side.
fn cap(p: &egui::Painter, at: Pos2, label: &str, h: f32, c: Color32) {
    let r = Rect::from_min_size(pos2(at.x, at.y - h / 2.0), vec2(cap_width(p, label, h), h));
    p.rect_filled(r, h / 2.0, c);
    let s = egui::Stroke::new(h * 0.095, brand::NAVY);
    let (o, d) = (r.center(), h * 0.21);
    match label {
        "✕" => {
            p.line_segment([o - vec2(d, d), o + vec2(d, d)], s);
            p.line_segment([o + vec2(-d, d), o + vec2(d, -d)], s);
        }
        "○" => {
            p.circle_stroke(o, d * 1.15, s);
        }
        "□" => {
            p.rect_stroke(Rect::from_center_size(o, Vec2::splat(d * 2.0)), 0.5, s, egui::StrokeKind::Middle);
        }
        "△" => {
            let top = o - vec2(0.0, d * 1.3);
            p.add(egui::Shape::closed_line(vec![top, o + vec2(d * 1.2, d * 0.8), o + vec2(-d * 1.2, d * 0.8)], s));
        }
        "☰" => {
            for y in [-1.0, 0.0, 1.0] {
                p.line_segment([o + vec2(-d * 1.1, y * d), o + vec2(d * 1.1, y * d)], s);
            }
        }
        _ => {
            p.text(o, Align2::CENTER_CENTER, tr(label), bold(h * 0.58), brand::NAVY);
        }
    }
}

/// A plus sign of two strokes.
fn plus(p: &egui::Painter, at: Pos2, half: f32, s: egui::Stroke) {
    p.line_segment([at - vec2(half, 0.0), at + vec2(half, 0.0)], s);
    p.line_segment([at - vec2(0.0, half), at + vec2(0.0, half)], s);
}

impl SwrcApp {
    /// Everything but Play, for one game (the right-click menu, the More
    /// button and full screen's menu).
    pub fn game_items(&self, e: &games::Entry) -> Vec<MenuItem> {
        let f = &e.folder;
        let mut v = vec![MenuItem::new("Saves…", Do::Saves(f.clone()))];
        if self.steam_found {
            v.push(MenuItem::new("Add to Steam", Do::Steam(f.clone())).only_if(e.ready));
        }
        // In Game Mode there's no desktop, and no file manager to show a folder in.
        let desktop = !crate::pick::controller_only();
        if desktop {
            v.push(MenuItem::new("Desktop shortcut", Do::Shortcut(f.clone())).only_if(e.ready));
        }
        let prepare = if e.ready { "Updates, DLC, prepare again" } else { "Set up and prepare" };
        let item = MenuItem::new(prepare, Do::SetUp(f.clone())).only_if(!self.running);
        // An update improved it: what Prepare again gets.
        v.push(match e.improved.as_deref().filter(|_| e.ready) {
            Some(what) => item.hint(crate::games::improved_note(what)),
            None => item,
        });
        // The game's Advanced section (on its page in the window, on Set up
        // in full screen), named by what it has so it can be found.
        if e.ready {
            v.push(MenuItem::new(format!("Advanced: {}…", crate::advanced_summary(f)), Do::Advanced(f.clone())).hint("Options most players never need"));
        }
        if self.running && self.action == Some(Action::Prepare) && self.job_folder != *f && !self.queue.has(f) {
            v.push(MenuItem::new("Prepare when the current game is done", Do::Queue(f.clone())).hint("Waits its turn: games are prepared one after another"));
        }
        if desktop {
            v.push(MenuItem::new("Open its folder", Do::OpenFolder(f.clone())));
        }
        v.push(
            MenuItem::new("Homeport version…", Do::Versions(f.clone()))
                .only_if(e.ready)
                .hint("If an update gives this game trouble, it can stay on a version that works"),
        );
        if e.ready && let Some(now) = crate::start::chosen_name(f) {
            v.push(
                MenuItem::new(format!("Start with: {now}…"), Do::StartWith(f.clone()))
                    .hint("The collection's menu, or one of its games directly"),
            );
        }
        if self.couch.on && e.ready {
            let now = crate::language::for_game(f).map_or("Homeport's setting", crate::language::name);
            v.push(MenuItem::new(format!("Language: {now}…"), Do::Language(Some(f.clone()))).hint(crate::language::about(f)));
        }
        v.push(MenuItem::new("Properties", Do::Properties(f.clone())));
        v.push(MenuItem::new("Report a problem…", Do::Report(f.clone())));
        v.push(
            MenuItem::new("Delete build", Do::AskDeleteBuild(f.clone()))
                .only_if(e.ready)
                .hint("Frees the space the converted game takes; your saves stay"),
        );
        v
    }

    /// Every way to play a block: both of a pair, and older versions.
    pub fn play_items(&self, entries: &[games::Entry]) -> Vec<MenuItem> {
        let mut v = Vec::new();
        for e in entries {
            let what = if entries.len() > 1 { format!("Play {}", e.name) } else { "Play".to_string() };
            let on = !self.running;
            v.push(MenuItem::new(format!("{what} ({})", version_text(&e.version)), Do::Play(e.folder.clone())).only_if(on && e.ready && !crate::net::being_played(&e.folder)));
            for (o, version, ready) in &e.older {
                v.push(MenuItem::new(format!("{what} {}", version_text(version)), Do::Play(o.clone())).only_if(on && *ready));
            }
        }
        v
    }

    /// Does what was chosen, in the window or in full screen.
    pub fn carry_out(&mut self, ctx: &egui::Context, what: Do) {
        const BUSY: &str = "One thing at a time: Homeport is still busy.";
        // Before a new save is made for it, too.
        if let Do::Play(f) | Do::PlaySave(f, _) | Do::NewSave(f) = &what
            && let Err(why) = self.not_copying(f)
        {
            return self.say(why);
        }
        match what {
            Do::Play(_) | Do::PlaySave(..) | Do::NewSave(_) if self.running => self.say(BUSY),
            Do::Play(f) => self.play(f),
            Do::PlaySave(f, id) => self.play_slot(f, id),
            Do::NewSave(f) => {
                let lock = games::lock_saves(&f);
                let mut slots = games::Slots::load(&f);
                let name = format!("Save {}", slots.slots.len() + 1);
                let id = slots.add(&f, &name);
                slots.store(&f);
                drop(lock);
                self.play_slot(f, id);
            }
            Do::Saves(f) if self.couch.on => {
                self.kick_sync();
                self.couch.save_at = 0;
                self.couch.save_scroll = Spring::still(0.0);
                self.couch.screen = Screen::Saves(f);
            }
            Do::Saves(f) | Do::ManageSaves(f) => self.manage_saves(f),
            Do::CopySave(f, id) => {
                let _lock = games::lock_saves(&f);
                let mut slots = games::Slots::load(&f);
                match slots.copy(&f, &id) {
                    Ok(_) => {
                        slots.store(&f);
                        self.say("Copied. Try anything you like in the copy.");
                    }
                    Err(e) => self.say(e),
                }
            }
            Do::AskRemoveSave(f, id, name) => self.couch.menus.push(Menu::new(
                format!("Remove \"{name}\"?"),
                vec![
                    MenuItem::new("Keep it", Do::Back),
                    MenuItem::new("Remove it", Do::RemoveSave(f, id)).hint("It goes to the save_backups folder, so it can be brought back."),
                ],
            )),
            Do::Backups(f) => match backup_items(&f) {
                items if items.len() < 2 => self.say("No backups yet: Homeport makes one each time you play."),
                items => self.couch.menus.push(Menu::new("Restore a backup", items)),
            },
            Do::RestoreBackup(f, b) => match games::Slots::restore(&f, &b) {
                Ok(name) => self.say(format!("Restored as \"{name}\". Your other saves are as they were.")),
                Err(e) => self.say(e),
            },
            Do::RemoveSave(f, id) => {
                let _lock = games::lock_saves(&f);
                let mut slots = games::Slots::load(&f);
                match slots.remove(&f, &id) {
                    Ok(()) => {
                        slots.store(&f);
                        self.say("Removed. A copy is in save_backups.");
                    }
                    Err(e) => self.say(e),
                }
            }
            // Full screen has no game page: Set up has the section.
            Do::Advanced(f) if self.couch.on => {
                self.select_game(&f);
                self.guide = None;
                self.advanced_open = Some(f);
                self.show_set_up();
            }
            Do::Advanced(f) => {
                self.advanced_open = Some(f.clone());
                self.shown = Some(f);
                self.page = crate::Page::Game;
            }
            Do::SetUp(f) => {
                self.select_game(&f);
                self.guide = (!games::is_prepared(&f)).then(|| self.what_to_do(&f));
                self.show_set_up();
            }
            Do::Queue(f) => match self.queue_add(&f) {
                Ok(words) | Err(words) => self.say(words),
            },
            Do::AddGame => {
                self.guide = None;
                self.start_fresh();
                self.show_set_up();
            }
            Do::Steam(f) => {
                let words = self.add_to_steam(&f);
                self.say(words);
            }
            Do::Shortcut(f) => {
                self.desktop_shortcut(&f);
            }
            Do::OpenFolder(f) => {
                let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(f).spawn();
            }
            Do::Properties(f) => {
                self.select_game(&f);
                self.properties = Some(f);
            }
            Do::Versions(f) if self.couch.on => {
                let choices = runtimes::choices(&f);
                let now = choices.iter().position(|c| c.now).unwrap_or(0);
                let items = choices.into_iter().map(|c| {
                    let label = if c.now { format!("{}   ·   now", c.label) } else { c.label };
                    MenuItem::new(label, Do::UseVersion(f.clone(), c.version)).hint(c.hint)
                });
                let mut menu = Menu::new("Homeport version", items.collect());
                (menu.sel, menu.bar) = (now, Spring::still(now as f32));
                self.couch.menus.push(menu);
            }
            Do::Versions(f) => self.versions = Some(f),
            Do::StartWith(f) if self.couch.on => {
                let choices = crate::start::choices(&f);
                let now = choices.iter().position(|c| c.now).unwrap_or(0);
                let items = choices.into_iter().map(|c| {
                    let label = if c.now { format!("{}   ·   now", c.label) } else { c.label };
                    MenuItem::new(label, Do::UseStart(f.clone(), c.index)).only_if(c.ready).hint(c.hint)
                });
                let mut menu = Menu::new("Start with", items.collect());
                (menu.sel, menu.bar) = (now, Spring::still(now as f32));
                self.couch.menus.push(menu);
            }
            Do::StartWith(f) => self.start_with = Some(f),
            Do::Language(f) => {
                let now = match &f {
                    Some(g) => crate::language::for_game(g),
                    None => Some(crate::language::system()),
                };
                let mut items = Vec::new();
                if let Some(g) = &f {
                    let label = format!("Use Homeport's setting ({})", crate::language::name(crate::language::system()));
                    items.push(MenuItem::new(if now.is_none() { format!("{label}   ·   now") } else { label }, Do::UseLanguage(Some(g.clone()), None)));
                }
                for (code, name) in crate::language::choices() {
                    let label = if now == Some(code) { format!("{name}   ·   now") } else { name.to_owned() };
                    items.push(MenuItem::new(label, Do::UseLanguage(f.clone(), Some(code.to_owned()))));
                }
                let at = items.iter().position(|i| i.label.ends_with("·   now")).unwrap_or(0);
                let title = "Language";
                let mut menu = Menu::new(title, items);
                (menu.sel, menu.bar) = (at, Spring::still(at as f32));
                self.couch.menus.push(menu);
            }
            Do::AppLanguage => {
                let app = crate::language::app();
                let items: Vec<MenuItem> = crate::language::app_choices()
                    .into_iter()
                    .map(|(code, name)| MenuItem::new(if code == app { format!("{name}   ·   now") } else { name }, Do::UseAppLanguage(code.map(str::to_owned))))
                    .collect();
                let at = items.iter().position(|i| i.label.ends_with("·   now")).unwrap_or(0);
                let mut menu = Menu::new("Homeport's words", items);
                (menu.sel, menu.bar) = (at, Spring::still(at as f32));
                self.couch.menus.push(menu);
            }
            Do::UseAppLanguage(code) => {
                let words = crate::language::set_app(code.as_deref());
                self.couch.menus.clear();
                self.say(words.unwrap_or_else(|e| e));
            }
            Do::UseLanguage(f, code) => {
                let words = match &f {
                    Some(g) => crate::language::set_game(g, code.as_deref()),
                    None => crate::language::set_system(code.as_deref().unwrap_or(swrc_profiles::language::DEFAULT)),
                };
                self.couch.menus.clear();
                self.say(words.unwrap_or_else(|e| e));
            }
            Do::UseStart(f, index) => {
                let words = match crate::start::choose(&f, index) {
                    Ok(()) => crate::start::said(&f, index),
                    Err(e) => e,
                };
                self.couch.menus.clear();
                self.say(words);
            }
            Do::UseVersion(f, v) => self.use_version(&f, v),
            Do::KeepVersion(f) => {
                runtimes::decline(&f);
                self.offer = None;
            }
            Do::Sixty(f, yes) => {
                let words = crate::sixty::answer(&f, yes);
                self.sixty_offer = None;
                self.couch.menus.clear();
                self.say(words);
            }
            Do::BuildFiles(yes) => self.answer_build_files(yes),
            Do::OldCode(f, yes) => {
                self.couch.menus.clear();
                self.answer_old_code(&f, yes);
            }
            Do::Report(f) => self.open_report(f),
            Do::AskDeleteBuild(f) => self.confirm_delete = Some(f),
            Do::Profiles => {
                self.profiles = swrc_profiles::Store::load_default();
                self.profiles_open = true;
            }
            Do::Amiibo => self.open_amiibo(),
            Do::Online => self.open_online(),
            Do::ShaderSharing => {
                self.warmshare.on = !self.warmshare.on;
                let words = match crate::warmshare::save(&self.warmshare) {
                    Ok(()) if self.warmshare.on => "Shader sharing is on.".to_owned(),
                    Ok(()) => "Shader sharing is off. Nothing is sent or fetched.".to_owned(),
                    Err(e) => format!("Couldn't save the setting ({e}); it applies until Homeport closes."),
                };
                self.couch.menus.clear();
                self.say(words);
            }
            Do::GameStats if self.stats_on => {
                self.couch.menus.clear();
                let words = self.set_stats(false);
                self.say(words);
            }
            // On only with the question's words in sight.
            Do::GameStats => {
                self.couch.menus.clear();
                self.stats_ask = Some(crate::StatsAsk { example: false, asking: true });
            }
            Do::Discord => self.open_discord_page(ctx),
            Do::DiscordNo => {}
            Do::Link => self.link_open = true,
            Do::SyncNow => {
                self.sync_note.clear();
                self.kick_sync();
                self.say("Syncing your saves…");
            }
            Do::CheckUpdates => {
                self.ask_for_updates();
            }
            Do::StopPreparing => self.cancel_prepare(),
            Do::InstallUpdate => {
                if let Some(r) = self.update_recommended() {
                    let r = r.clone();
                    self.install_update(r);
                } else if let crate::UpdateState::Available(r) | crate::UpdateState::NotInstalled(_, r) = &self.update_state {
                    self.install_update(r.clone());
                }
            }
            Do::UpdateLater => {
                if let crate::UpdateState::Available(r) | crate::UpdateState::NotInstalled(_, r) = &self.update_state {
                    let v = r.version.clone();
                    self.later(&v);
                }
            }
            Do::Restart => self.restart(ctx),
            Do::ForgetProblem => self.problem = None,
            Do::Hide(ids) => {
                self.hidden.extend(ids);
                self.couch.order.clear();
            }
            Do::Unhide(ids) => {
                for i in &ids {
                    self.hidden.remove(i);
                }
                self.couch.order.clear();
            }
            Do::Leave => self.full_screen(ctx, false),
            Do::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Do::More | Do::Back => {}
        }
    }

    fn show_set_up(&mut self) {
        self.page = crate::Page::SetUp;
        if self.couch.on {
            self.couch.screen = Screen::SetUp;
        }
    }

    /// Into full screen, or back to the window.
    pub fn full_screen(&mut self, ctx: &egui::Context, on: bool) {
        if self.couch.on == on {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        self.full = on;
        let (mut key, side) = (std::mem::take(&mut self.couch.key), std::mem::take(&mut self.couch.side));
        if let Some(id) = self.shown.as_deref().filter(|_| on).and_then(games::title_id) {
            key = games::pair_of(&id).map_or(id, |p| p.1.to_owned());
        }
        self.couch = Couch { on, key, side, ..Default::default() };
        if on {
            self.focus_until = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
            if !cfg!(test) {
                self.couch.pads = Some(Pads::start(ctx));
            }
            if steam_deck() {
                self.couch.kind = Some(Kind::Xbox);
            }
        } else {
            ctx.set_zoom_factor(1.0);
            // The window sets its own for its height (window_frame).
            ctx.data_mut(|d| d.remove::<f32>(egui::Id::new("window height zoomed for")));
        }
        ctx.all_styles_mut(|s| {
            // Where the controller is has to show from across a room.
            let ring = egui::Stroke::new(if on { 3.5_f32 } else { 2.0_f32 }, WHITE);
            s.visuals.widgets.active.bg_stroke = ring;
            s.visuals.selection.stroke = egui::Stroke::new(ring.width, brand::TEAL);
        });
        ctx.request_repaint();
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.file_pick.is_some()
            || self.stats_ask.is_some()
            || self.discord_open
            || self.whats_new
            || self.error_notice.is_some()
            || self.several.is_some()
            || self.prepare_refusal.is_some()
            || self.picker.is_some()
            || self.link_open
            || self.online_open
            || self.profiles_open
            || self.amiibo.open
            || self.confirm_delete.is_some()
            || self.mods_remove.is_some()
            || self.properties.is_some()
            || self.versions.is_some()
            || self.start_with.is_some()
            || self.reporting.is_some()
            || self.library_pick.is_some()
    }

    /// Back, in a dialog: the one on top closes.
    fn close_dialog(&mut self) {
        // The one drawn on top first.
        if self.stats_ask.take().is_some() {
            // No answer: a no for now.
        } else if self.discord_open {
            self.close_discord_page();
        } else if self.whats_new {
            self.whats_new = false;
        } else if self.file_pick.take().is_some() || self.error_notice.take().is_some() || self.prepare_refusal.take().is_some() || self.several.take().is_some() {
            // Closed.
        } else if let Some(p) = self.library_pick.take() {
            // Asked once; Change… is there later.
            self.library_chosen |= p.purpose == crate::PickFor::Library;
            // (A library folder that was gone: beside Homeport it is.)
            self.library_gone = None;
        } else if self.confirm_delete.take().is_some() || self.mods_remove.take().is_some() || self.reporting.take().is_some() || self.properties.take().is_some() || self.versions.take().is_some() || self.start_with.take().is_some() {
            // Closed.
        } else if self.link_open {
            net::stop_pairing();
            self.link_code = None;
            self.link_open = false;
        } else if self.profiles_open {
            self.profile_edit = None;
            self.profiles_open = false;
        } else if self.amiibo.removing.take().is_some() {
            // Kept.
        } else if self.amiibo.open {
            self.amiibo.open = false;
        } else if self.online_open {
            self.online_open = false;
        } else if self.renaming.take().is_none() && self.confirm_remove.take().is_none() {
            self.picker = None;
        }
    }

    /// The shelf's tiles, in order: the games here, the supported ones not
    /// set up yet, and Add a game.
    fn tiles(&mut self) -> Vec<Tile> {
        let mut here: Vec<(u64, Tile)> = Vec::new();
        for block in &self.blocks {
            if games::is_hidden(&self.hidden, &games::block_ids(block)) {
                continue;
            }
            let first = &block[0];
            let mut entries = block.clone();
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            let pair = first.title_id.as_deref().filter(|_| block.len() > 1).and_then(games::pair_of);
            let key = pair.map(|p| p.1.to_owned()).or(first.title_id.clone()).unwrap_or_else(|| first.folder.display().to_string());
            let side = self.couch.side.get(&key).copied().filter(|i| *i < entries.len());
            let at = side.unwrap_or_else(|| entries.iter().position(|e| e.folder == first.folder).unwrap_or(0));
            // The ready ones first, the last played before the others.
            let played = block.iter().map(|e| e.last_played).max().unwrap_or(0);
            let rank = if block.iter().any(|e| e.ready) { played + 1 } else { 0 };
            here.push((rank, Tile { name: entries[at].name.clone(), key, entries, at, add: false }));
        }
        here.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        let mut v: Vec<Tile> = here.into_iter().map(|t| t.1).collect();
        if self.couch.order.is_empty() {
            self.couch.order = v.iter().map(|t| t.key.clone()).collect();
        }
        let order = &self.couch.order;
        v.sort_by_key(|t| order.iter().position(|k| *k == t.key).unwrap_or(usize::MAX));
        for (tid, title) in games::SUPPORTED {
            let pair = games::pair_of(tid);
            if games::is_hidden(&self.hidden, &games::supported_ids(tid)) {
                continue;
            }
            if !games::pair_listed_before(tid) && !self.have.iter().any(|h| h == tid || pair.is_some_and(|(ids, _)| ids.contains(&h.as_str()))) {
                let name = pair.map_or(*title, |p| p.1).to_owned();
                v.push(Tile { key: (*tid).to_owned(), name, entries: Vec::new(), at: 0, add: false });
            }
        }
        v.push(Tile { key: "add".into(), name: "Add a game".into(), entries: Vec::new(), at: 0, add: true });
        v
    }

    fn tile_art(&mut self, ctx: &egui::Context, t: &Tile) -> Art {
        t.entry().filter(|e| games::shows_picture(&e.folder)).map_or_else(Art::plain, |e| self.arts.of(ctx, &e.folder))
    }

    /// The buttons under the shelf for a tile.
    fn tile_buttons(&self, t: &Tile) -> Vec<(&'static str, bool, Do)> {
        match t.entry() {
            _ if t.add => vec![("Add a game", !self.running, Do::AddGame)],
            Some(e) if e.ready => vec![
                ("▶  Play", !self.running && !crate::net::being_played(&e.folder), Do::Play(e.folder.clone())),
                ("Saves", true, Do::Saves(e.folder.clone())),
                ("More", true, Do::More),
            ],
            Some(e) => vec![("Set it up", true, Do::SetUp(e.folder.clone())), ("More", true, Do::More)],
            None => vec![("Set it up", !self.running, Do::AddGame)],
        }
    }

    fn open_more(&mut self, t: &Tile) {
        let Some(e) = t.entry() else { return };
        let several = t.entries.len() > 1 || !e.older.is_empty();
        let mut items = if several { self.play_items(&t.entries) } else { Vec::new() };
        items.extend(self.game_items(e));
        items.push(
            MenuItem::new("Hide from the list", Do::Hide(games::block_ids(&t.entries)))
                .hint("Show it again from the window's list: choose Hidden above it"),
        );
        self.couch.menus.push(Menu::new(e.name.clone(), items));
    }

    fn open_main(&mut self) {
        let mut v = Vec::new();
        if !self.hidden.is_empty() {
            v.push(MenuItem::new(format!("Show hidden games ({})", self.hidden.len()), Do::Unhide(self.hidden.iter().cloned().collect())));
        }
        if self.preparing() {
            v.push(MenuItem::new(format!("Stop preparing {}", games::name(&self.job_folder)), Do::StopPreparing).hint("Prepare game carries on later where it stopped"));
        }
        if let Some(problem) = &self.problem {
            v.push(MenuItem::new("Report what went wrong…", Do::Report(problem.folder.clone())));
            v.push(MenuItem::new("Never mind the problem", Do::ForgetProblem));
        }
        if let Some(r) = self.update_recommended() {
            v.push(MenuItem::new(format!("Update Homeport to {} (recommended)", r.version), Do::InstallUpdate).hint(crate::mandatory::LATER_WARNING));
        } else if let crate::UpdateState::Available(r) = &self.update_state {
            v.push(MenuItem::new(format!("Update Homeport to {}", r.version), Do::InstallUpdate));
        }
        if let crate::UpdateState::NotInstalled(_, r) = &self.update_state {
            v.push(MenuItem::new(format!("Try updating to {} again", r.version), Do::InstallUpdate));
        }
        if let crate::UpdateState::Installed(version) = &self.update_state {
            v.push(MenuItem::new(format!("Restart Homeport to use {version}"), Do::Restart).only_if(!self.running));
        }
        v.push(MenuItem::new("Add a game", Do::AddGame).only_if(!self.running));
        v.push(MenuItem::new("Profiles", Do::Profiles).hint("Who plays: names, pictures and colours"));
        v.push(MenuItem::new("amiibo", Do::Amiibo).hint("Your own amiibo dumps, for games that use amiibo"));
        v.push(MenuItem::new("Play online", Do::Online).hint("With friends, on Homeport's own server"));
        v.push(
            MenuItem::new(if self.warmshare.on { "Shader sharing: on" } else { "Shader sharing: off" }, Do::ShaderSharing)
                .hint("Shares the list of shaders each game built (no saves, no names) so new areas stutter less. Choose to turn it on or off"),
        );
        v.push(
            MenuItem::new(if self.stats_on { "Game stats: on" } else { "Game stats: off" }, Do::GameStats)
                .hint("Numbers that help us make games run better. No names, no files, no saves. Choose to turn it on or off"),
        );
        let links = net::peers();
        if !links.is_empty() {
            v.push(MenuItem::new("Sync saves now", Do::SyncNow));
        }
        let older: Vec<&str> = links.iter().filter(|p| p.older_link()).map(|p| p.name.as_str()).collect();
        if older.is_empty() {
            v.push(MenuItem::new("Link another computer", Do::Link).hint("Your saves follow you between a PC and a Steam Deck"));
        } else {
            v.push(MenuItem::new(net::LINK_AGAIN, Do::Link).hint(&format!("With {}: update Homeport on both, then link them with a new code", older.join(", "))));
        }
        v.push(
            MenuItem::new(format!("Language: {}…", crate::language::name(crate::language::system())), Do::Language(None))
                .hint("Homeport's words and the console's language: games that follow it start in it. Each game can have its own in its menu"),
        );
        let app = crate::language::app();
        let app_now = app.map_or("Same as the games", crate::language::app_name);
        v.push(MenuItem::new(format!("Homeport's words: {app_now}…"), Do::AppLanguage).hint("Homeport's own words in another language than the games'"));
        v.push(MenuItem::new("Check for updates", Do::CheckUpdates));
        let hint = if self.discord_linked() { "This device is linked. Devices, fix notices, unlink, and our server" } else { "Link Homeport to Discord: if something fails, we see it and can message you with the fix" };
        v.push(MenuItem::new("Discord", Do::Discord).hint(hint));
        // Steam's Game Mode shows one program at a time, full screen: a
        // window there has no mouse to use it with.
        if !crate::game_mode() {
            v.push(MenuItem::new("Leave full screen", Do::Leave).hint("Back to the window (F11 on a keyboard)"));
        }
        v.push(MenuItem::new("Close Homeport", Do::Quit));
        self.couch.menus.push(Menu::new("Homeport", v));
    }

    /// What was pressed since the last frame, from controllers and keys.
    pub(crate) fn couch_presses(&mut self, ctx: &egui::Context, keys: bool) -> Vec<Nav> {
        let mut v = Vec::new();
        for (nav, kind) in self.couch.pads.as_ref().map(Pads::pressed).unwrap_or_default() {
            v.push(nav);
            self.couch.kind = Some(kind);
        }
        if !self.couch.key_navs.is_empty() {
            v.append(&mut self.couch.key_navs);
            self.couch.kind = Some(Kind::Keyboard);
        }
        #[cfg(test)]
        v.append(&mut self.couch.test_presses);
        // While a game has the controller, it isn't for Homeport.
        if !ctx.input(|i| i.focused) {
            return Vec::new();
        }
        // The controller in use: the mouse's tooltip goes (until it moves).
        if !v.is_empty() && ctx.input(|i| i.pointer.hover_pos().is_some()) {
            self.couch.keys.push(egui::Event::PointerGone);
        }
        if keys {
            use egui::Key as K;
            let map = [
                (K::ArrowLeft, Nav::Left),
                (K::ArrowRight, Nav::Right),
                (K::ArrowUp, Nav::Up),
                (K::ArrowDown, Nav::Down),
                (K::Enter, Nav::Ok),
                (K::Space, Nav::Ok),
                (K::Escape, Nav::Back),
                (K::Backspace, Nav::Back),
                (K::X, Nav::Saves),
                (K::Y, Nav::More),
                (K::Q, Nav::Prev),
                (K::E, Nav::Next),
                (K::F1, Nav::Menu),
            ];
            let n = v.len();
            ctx.input_mut(|i| v.extend(map.iter().filter(|(k, _)| i.consume_key(egui::Modifiers::NONE, *k)).map(|m| m.1)));
            if v.len() > n {
                self.couch.kind = Some(Kind::Keyboard);
            }
        }
        v
    }

    /// One frame of full screen.
    pub fn couch_frame(&mut self, ctx: &egui::Context) {
        let px = ctx.content_rect().size() * ctx.pixels_per_point();
        let zoom = (px.x / 1280.0).min(px.y / 800.0).max(0.5) / ctx.native_pixels_per_point().unwrap_or(1.0);
        if (ctx.zoom_factor() - zoom).abs() > 0.01 {
            ctx.set_zoom_factor(zoom);
            ctx.request_repaint();
        }
        self.refresh_blocks(ctx);
        // The clock, and games that came or went.
        ctx.request_repaint_after(std::time::Duration::from_secs(10));
        let playing = self.running && self.action == Some(Action::Play);
        if self.couch.was_playing && !playing {
            // The game just played is the first on the shelf now.
            self.couch.order.clear();
            self.couch.grow.clear();
            self.couch.screen = Screen::Home;
            self.blocks_at = None;
            self.refresh_blocks(ctx);
        }
        self.couch.was_playing = playing;
        if playing {
            self.couch.asked = None;
            self.couch.asked_sixty = None;
        } else if self.couch.menus.is_empty()
            && self.couch.screen == Screen::Home
            && !self.dialog_open()
            && let Some(o) = self.offer.clone().filter(|o| self.couch.asked.as_ref() != Some(o))
        {
            // The answer that changes nothing first: a button may still be
            // held down from the game.
            let items = vec![
                MenuItem::new(o.no(), Do::KeepVersion(o.folder.clone())).hint(o.words()),
                MenuItem::new(o.yes(), Do::UseVersion(o.folder.clone(), o.to.clone())).hint(o.words()),
            ];
            self.couch.menus.push(Menu::new("A version that worked?", items));
            self.couch.asked = Some(o);
        }
        // After the first prepared game, once: linking to Discord. No first:
        // a button may still be held down. Either answer, or Back, and it
        // doesn't come again.
        if !playing && !self.running && self.discord_card && self.couch.menus.is_empty() && self.couch.screen == Screen::Home && !self.dialog_open() {
            self.discord_card = false;
            crate::discordlink::card_done();
            // What the player gets first, whichever answer the controller is on.
            let words = format!("{}\n\n{}", crate::discordlink::BENEFITS.join("\n"), crate::discordlink::PRIVACY);
            let items = vec![
                MenuItem::new(crate::discordlink::NO, Do::DiscordNo).hint(format!("{words}\n\nNot asked again. It stays in the Menu under Discord.")),
                MenuItem::new(crate::discordlink::OFFER_BUTTON, Do::Discord).hint(words),
            ];
            self.couch.menus.push(Menu::new(crate::discordlink::CARD_TITLE, items));
        }
        // A new Homeport, found at start or while open: offered on the
        // shelf, never over a game (it waits until the game has closed).
        // Later first: a button may still be held down from the game.
        if !playing && self.couch.menus.is_empty() && self.couch.screen == Screen::Home && !self.dialog_open() {
            if let crate::UpdateState::Available(r) = &self.update_state
                && self.couch.update_offered.as_deref() != Some(r.version.as_str())
                && self.update_recommended().is_none()
            {
                let words = if r.notes.trim().is_empty() { format!("You have {}.", crate::updater::VERSION) } else { r.notes.trim().to_owned() };
                let items = vec![
                    MenuItem::new("Later", Do::UpdateLater).hint(format!("Asked again the next time Homeport starts. {words}")),
                    MenuItem::new("Update now", Do::InstallUpdate).hint(words),
                ];
                self.couch.update_offered = Some(r.version.clone());
                self.couch.menus.push(Menu::new(format!("Homeport {} is ready", r.version), items));
            } else if let crate::UpdateState::Installed(v) = &self.update_state
                && self.couch.restart_offered.as_deref() != Some(v.as_str())
                && !self.game_on()
            {
                let items = vec![
                    MenuItem::new("Later", Do::Back).hint("The new Homeport is used the next time Homeport starts."),
                    MenuItem::new("Restart Homeport now", Do::Restart).hint("Closes Homeport and opens the new one."),
                ];
                self.couch.restart_offered = Some(v.clone());
                self.couch.menus.push(Menu::new(format!("Homeport {v} is installed"), items));
            }
        }
        // 60 fps (sixty.rs): asked once the game is closed, never during
        // play. "Not now" first, as above.
        if !playing
            && self.couch.menus.is_empty()
            && self.couch.screen == Screen::Home
            && !self.dialog_open()
            && let Some(o) = self.sixty_offer.clone().filter(|o| self.couch.asked_sixty.as_ref() != Some(o))
        {
            let items = vec![
                MenuItem::new("Not now", Do::Sixty(o.folder.clone(), false)).hint(o.words()),
                MenuItem::new("Yes", Do::Sixty(o.folder.clone(), true)).hint(o.words()),
            ];
            self.couch.menus.push(Menu::new(o.title(), items));
            self.couch.asked_sixty = Some(o);
        }
        // Older games' build files (buildfiles.rs), asked once a run here.
        if !playing
            && self.couch.menus.is_empty()
            && self.couch.screen == Screen::Home
            && !self.dialog_open()
            && let Some((title, words)) = self.build_files_offer()
            && !std::mem::replace(&mut self.old_builds.asked_in_couch, true)
        {
            let items = vec![MenuItem::new("Keep them", Do::BuildFiles(false)).hint(words.clone()), MenuItem::new("Remove them", Do::BuildFiles(true)).hint(words)];
            self.couch.menus.push(Menu::new(title, items));
        }
        // Files an older Homeport got wrong (oldcode.rs), asked once a run.
        // "Not now" first, as above.
        if !playing
            && self.couch.menus.is_empty()
            && self.couch.screen == Screen::Home
            && !self.dialog_open()
            && let Some(found) = self.old_code_offer()
            && !std::mem::replace(&mut self.old_code.asked_in_couch, true)
        {
            let (title, words) = found.words();
            let items = if found.rebuildable() {
                let n = found.files();
                vec![
                    MenuItem::new("Not now", Do::OldCode(found.folder.clone(), false)).hint(words.clone()),
                    MenuItem::new(if n == 1 { "Rebuild 1 file".to_owned() } else { format!("Rebuild {n} files") }, Do::OldCode(found.folder.clone(), true)).hint(words),
                ]
            } else {
                vec![MenuItem::new("OK", Do::OldCode(found.folder.clone(), false)).hint(words)]
            };
            self.couch.menus.push(Menu::new(title, items));
        }
        let tiles = self.tiles();
        let mut sel = tiles.iter().position(|t| t.key == self.couch.key).unwrap_or(0);
        let dialog = self.dialog_open();
        let setting_up = self.couch.screen == Screen::SetUp && self.couch.menus.is_empty();
        if dialog || setting_up {
            self.watch_typing(ctx);
            self.settle_focus(ctx);
        }
        let presses = self.couch_presses(ctx, !dialog && !setting_up && !playing);
        let mut chosen: Option<Do> = None;
        for nav in presses.into_iter().filter(|_| !playing) {
            let now = if dialog || setting_up {
                self.press_in_dialog(ctx, nav, dialog);
                None
            } else if !self.couch.menus.is_empty() {
                self.press_in_menu(nav)
            } else if let Screen::Saves(f) = self.couch.screen.clone() {
                self.press_in_saves(nav, f)
            } else {
                self.press_at_home(nav, &tiles, &mut sel)
            };
            chosen = chosen.or(now);
        }
        if (dialog || setting_up) && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.press_in_dialog(ctx, Nav::Back, dialog);
        }
        let mut t = tiles[sel].clone();
        // A press may have changed which of a pair is shown.
        t.at = self.couch.side.get(&t.key).copied().filter(|i| *i < t.entries.len()).unwrap_or(t.at);
        self.couch.key = t.key.clone();

        egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
            let rect = ui.max_rect();
            let dt = ctx.input(|i| i.unstable_dt);
            let (art, key) = if playing {
                (self.arts.of(ctx, &self.play_target), self.play_target.display().to_string())
            } else {
                (self.tile_art(ctx, &t), t.entry().map_or(t.key.clone(), |e| e.folder.display().to_string()))
            };
            let mut moving = self.couch.scene.show(ui.painter(), rect, &key, &art, dt);
            if playing {
                self.couch_playing(ui, rect, &art);
            } else {
                let mut take = |(m, c): (bool, Option<Do>)| {
                    moving |= m;
                    chosen = chosen.take().or(c);
                };
                match self.couch.screen.clone() {
                    Screen::Home => take(self.couch_home(ui, rect, &tiles, sel, &t, &art, dt)),
                    Screen::Saves(f) => take(self.couch_saves(ui, rect, f, &art, dt)),
                    Screen::SetUp => self.couch_set_up(ui, rect),
                }
                take(self.couch_menu(ui, rect, &art, dt));
                if dialog {
                    // The dialog has the controller: what's behind steps back.
                    ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(130));
                }
                take((false, self.couch_hints(ui, rect, &t, dialog)));
            }
            if moving {
                ctx.request_repaint();
            }
        });
        if let Some(what) = chosen {
            match what {
                Do::More => self.open_more(&t),
                Do::Back => {
                    self.couch.menus.pop();
                }
                what => {
                    if !matches!(what, Do::AskRemoveSave(..) | Do::Backups(_) | Do::Versions(_)) {
                        self.couch.menus.clear();
                    }
                    self.carry_out(ctx, what);
                }
            }
            ctx.request_repaint();
        }
    }

    /// The window's own input, before the frame: on the Set up page (no
    /// dialog or menu over it) the keys that move become the controller's
    /// presses (`nav_keys`). The controller's
    /// own keys (`couch.keys`) are added after this, so they stay keys.
    pub fn couch_key_hook(&mut self, ctx: &egui::Context, events: &mut Vec<egui::Event>) {
        let set_up = self.couch.on && self.couch.screen == Screen::SetUp && self.couch.menus.is_empty();
        if !set_up || self.dialog_open() || (self.running && self.action == Some(Action::Play)) {
            return;
        }
        let focused = ctx.memory(|m| m.focused()).is_some();
        let navs = nav_keys(events, focused, typing(ctx));
        self.couch.key_navs.extend(navs);
    }

    /// The controller in a dialog: moves are arrow keys, A is Enter.
    pub fn press_in_dialog(&mut self, ctx: &egui::Context, nav: Nav, dialog: bool) {
        use egui::Key as K;
        let none = ctx.memory(|m| m.focused().is_none());
        // In a text field the arrows would only move its cursor, and Enter
        // would leave it: Up and Down go on to the next control, Left and
        // Right move the cursor until it's at the end and then go on, and A
        // brings up a keyboard to type with.
        if typing(ctx) {
            let focused = ctx.memory(|m| m.focused());
            if let (Nav::Left | Nav::Right, Some(id)) = (nav, focused.filter(|f| self.couch.editing == Some(*f))) {
                let key = if nav == Nav::Left { K::ArrowLeft } else { K::ArrowRight };
                for pressed in [true, false] {
                    self.couch.keys.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
                }
                self.couch.edge = Some((nav, id, cursor(ctx, id), 2));
                ctx.request_repaint();
                return;
            }
            if let Some(to) = direction(nav) {
                ctx.memory_mut(|m| m.move_focus(to));
                self.couch.moved = Some((nav, 0, 2));
                ctx.request_repaint();
                return;
            }
            if nav == Nav::Ok {
                self.couch.editing = focused;
                self.ask_for_keyboard();
                return;
            }
        }
        // The list of Homeport's own file picker: Up and Down go row by row
        // in order (the arrows' search misses rows scrolled out of sight).
        let nav = match nav {
            Nav::Down if self.file_pick.is_some() && !none => Nav::Next,
            Nav::Up if self.file_pick.is_some() && !none => Nav::Prev,
            n => n,
        };
        if matches!(nav, Nav::Up | Nav::Down | Nav::Left | Nav::Right | Nav::Next | Nav::Prev) || (nav == Nav::Ok && none) {
            let tries = self.couch.moved.filter(|m| m.0 == nav).map_or(0, |m| m.1);
            self.couch.moved = Some((nav, tries, 2));
        }
        let key = match nav {
            Nav::Up | Nav::Left | Nav::Down | Nav::Right | Nav::Ok if none => K::Tab,
            Nav::Up => K::ArrowUp,
            Nav::Down => K::ArrowDown,
            Nav::Left => K::ArrowLeft,
            Nav::Right => K::ArrowRight,
            Nav::Ok => K::Enter,
            // Every control in turn, where the arrows find no way.
            Nav::Next | Nav::Prev => K::Tab,
            Nav::Back => {
                // Out of the file picker: back on the Browse… that opened it.
                let back_to = self.file_pick.as_ref().and_then(|p| p.came_from);
                if dialog {
                    self.close_dialog();
                } else {
                    self.couch.screen = Screen::Home;
                }
                if let Some(id) = ctx.memory(|m| m.focused()) {
                    ctx.memory_mut(|m| m.surrender_focus(id));
                }
                if let Some(id) = back_to {
                    ctx.memory_mut(|m| m.request_focus(id));
                }
                ctx.request_repaint();
                return;
            }
            Nav::Menu if !dialog => return self.open_main(),
            _ => return,
        };
        let modifiers = if nav == Nav::Prev { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
        for pressed in [true, false] {
            self.couch.keys.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
        ctx.request_repaint();
    }

    /// The shelf's chosen tile.
    #[cfg(test)]
    pub fn couch_key(&self) -> String {
        self.couch.key.clone()
    }

    /// Steam's on-screen keyboard, for the text field the controller is on:
    /// in Game Mode nothing else can type (Steam + X brings it up too).
    pub fn ask_for_keyboard(&mut self) {
        self.couch.keyboard_asked += 1;
        if cfg!(test) || !(steam_deck() || crate::game_mode()) {
            return;
        }
        let _ = std::process::Command::new("xdg-open")
            .arg("steam://open/keyboard")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    /// Typing done (Enter in a one-line field): Steam's keyboard stays up
    /// and keeps the controller otherwise. steam://close/keyboard is not
    /// documented by Valve; Steam ignores what it doesn't know.
    pub fn close_keyboard(&mut self) {
        self.couch.keyboard_closed += 1;
        if cfg!(test) || !(steam_deck() || crate::game_mode()) {
            return;
        }
        let _ = std::process::Command::new("xdg-open")
            .arg("steam://close/keyboard")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }

    /// Typing: Enter in a one-line field ends it (and closes the keyboard);
    /// the controller moving off the field does too.
    fn watch_typing(&mut self, ctx: &egui::Context) {
        let Some(id) = self.couch.editing else { return };
        let focused = ctx.memory(|m| m.focused());
        let one_line = ctx.read_response(id).is_some_and(|r| r.rect.height() < 40.0);
        if focused == Some(id) && one_line && ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.couch.editing = None;
            self.close_keyboard();
        } else if focused != Some(id) {
            self.couch.editing = None;
        }
    }

    /// The frame after a controller move in a dialog: past anything that
    /// took the focus but can't be chosen (a window's title bar, a scroll
    /// area, which egui lets the focus land on), the same way again.
    fn settle_focus(&mut self, ctx: &egui::Context) {
        if let Some((nav, id, before, wait)) = self.couch.edge.take() {
            if wait > 0 {
                self.couch.edge = Some((nav, id, before, wait - 1));
                ctx.request_repaint();
            } else if ctx.memory(|m| m.focused()) == Some(id) && cursor(ctx, id) == before
                && let Some(to) = direction(nav)
            {
                // At the edge of the text: on to the control beside it.
                ctx.memory_mut(|m| m.move_focus(to));
                self.couch.moved = Some((nav, 0, 2));
                ctx.request_repaint();
            }
            return;
        }
        let Some((nav, tries, wait)) = self.couch.moved.take() else { return };
        if wait > 0 {
            self.couch.moved = Some((nav, tries, wait - 1));
            ctx.request_repaint();
            return;
        }
        // Next from the last control lets the focus go: round to the first.
        let choosable = match ctx.memory(|m| m.focused()) {
            None => nav == Nav::Back,
            Some(id) => typing(ctx) || ctx.read_response(id).is_none_or(|r| r.sense.senses_click() && !window_part(ctx, &r) && !scroll_bar(&r)),
        };
        if !choosable && tries < 6 {
            // On in the controls' order: the arrows find their way from a
            // whole window or scroll area badly.
            let nav = if matches!(nav, Nav::Up | Nav::Left | Nav::Prev) { Nav::Prev } else { Nav::Next };
            self.press_in_dialog(ctx, nav, self.dialog_open());
            if let Some(m) = &mut self.couch.moved {
                m.1 = tries + 1;
            }
        }
    }

    fn press_in_menu(&mut self, nav: Nav) -> Option<Do> {
        let m = self.couch.menus.last_mut()?;
        match nav {
            Nav::Up => m.go(m.items.len() - 1),
            Nav::Down => m.go(1),
            Nav::Ok => return m.items.get(m.sel).filter(|i| i.on).map(|i| i.what.clone()),
            Nav::Back | Nav::Menu => {
                self.couch.menus.pop();
            }
            _ => {}
        }
        None
    }

    fn press_at_home(&mut self, nav: Nav, tiles: &[Tile], sel: &mut usize) -> Option<Do> {
        let t = &tiles[*sel];
        let buttons = self.tile_buttons(t);
        let c = &mut self.couch;
        match nav {
            Nav::Left if c.below => c.button = c.button.saturating_sub(1),
            Nav::Right if c.below => c.button = (c.button + 1).min(buttons.len() - 1),
            Nav::Left if *sel > 0 => *sel -= 1,
            Nav::Right if *sel + 1 < tiles.len() => *sel += 1,
            // The end of the shelf gives a little.
            Nav::Left => c.nudge.push(420.0),
            Nav::Right => c.nudge.push(-420.0),
            Nav::Down if c.below => {}
            Nav::Down => (c.below, c.button) = (true, 0),
            Nav::Up | Nav::Back => c.below = false,
            Nav::Ok => return buttons.get(if c.below { c.button } else { 0 }).filter(|b| b.1).map(|b| b.2.clone()),
            Nav::Saves => return t.entry().map(|e| Do::Saves(e.folder.clone())),
            Nav::More => return t.entry().map(|_| Do::More),
            Nav::Prev | Nav::Next if t.entries.len() > 1 => {
                let n = t.entries.len();
                let now = c.side.get(&t.key).copied().unwrap_or(t.at);
                c.side.insert(t.key.clone(), if nav == Nav::Next { now + 1 } else { now + n - 1 } % n);
            }
            Nav::Prev | Nav::Next => {}
            Nav::Menu => self.open_main(),
        }
        None
    }

    fn press_in_saves(&mut self, nav: Nav, f: PathBuf) -> Option<Do> {
        let slots = games::Slots::load(&f);
        let order = save_order(&slots);
        let last = order.len();
        let c = &mut self.couch;
        c.save_at = c.save_at.min(last);
        match nav {
            Nav::Left => c.save_at = c.save_at.saturating_sub(1),
            Nav::Right => c.save_at = (c.save_at + 1).min(last),
            Nav::Up if c.save_at >= COLUMNS => c.save_at -= COLUMNS,
            Nav::Down if c.save_at / COLUMNS < last / COLUMNS => c.save_at = (c.save_at + COLUMNS).min(last),
            Nav::Ok => {
                return Some(match order.get(c.save_at) {
                    Some(i) => Do::PlaySave(f, slots.slots[*i].id.clone()),
                    None => Do::NewSave(f),
                });
            }
            Nav::Back => c.screen = Screen::Home,
            Nav::More | Nav::Saves => {
                if let Some(i) = order.get(c.save_at) {
                    let s = &slots.slots[*i];
                    c.menus.push(Menu::new(
                        s.name.clone(),
                        vec![
                            MenuItem::new("Play", Do::PlaySave(f.clone(), s.id.clone())),
                            MenuItem::new("Make a copy", Do::CopySave(f.clone(), s.id.clone())).hint("To try something without risking this save"),
                            MenuItem::new("Rename, sync", Do::ManageSaves(f.clone())),
                            MenuItem::new("Restore a backup…", Do::Backups(f.clone())).hint("An older save comes back beside the others; nothing is replaced"),
                            MenuItem::new("Remove", Do::AskRemoveSave(f, s.id.clone(), s.name.clone())).only_if(slots.slots.len() > 1),
                        ],
                    ));
                }
            }
            Nav::Menu => self.open_main(),
            _ => {}
        }
        None
    }

    /// The top of the screen: Homeport, who plays, the time.
    fn couch_top(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let p = ui.painter().clone();
        let y = rect.top() + 46.0;
        let anchor = self.anchor_texture(ui.ctx());
        let mark = Rect::from_center_size(pos2(rect.left() + 70.0, y), Vec2::splat(46.0));
        p.image(anchor.id(), mark, look::WHOLE, WHITE);
        p.text(pos2(mark.right() + 14.0, y - 10.0), Align2::LEFT_CENTER, tr(look::greeting()), bold(21.0), WHITE);
        let update;
        let line = if self.update_recommended().is_some() {
            "Update available (recommended): the menu updates Homeport."
        } else if let crate::UpdateState::Installing(i, n) = &self.update_state {
            update = format!("Downloading the new Homeport: {i} of {n} files. Keep Homeport open.");
            &update
        } else if let crate::UpdateState::Installed(v) = &self.update_state {
            update = format!("Homeport {v} is installed. The menu restarts Homeport to use it.");
            &update
        } else if matches!(self.update_state, crate::UpdateState::NotInstalled(..)) {
            "The update didn't go in. The menu can try it again."
        } else if matches!(self.update_state, crate::UpdateState::Failed(_)) {
            "Couldn't check for updates."
        } else if let Some(problem) = &self.problem {
            if problem.played { "The last game stopped early. The menu can make a report." } else { "The last Prepare stopped. The menu can make a report." }
        } else if self.running {
            "Something good is on its way."
        } else if matches!(self.update_state, crate::UpdateState::Available(_)) {
            "A new Homeport is ready: the menu installs it."
        } else {
            "What are we playing?"
        };
        p.text(pos2(mark.right() + 14.0, y + 13.0), Align2::LEFT_CENTER, tr(line), plain(15.0), WHITE.gamma_multiply(0.8));
        let (h, m) = look::clock();
        let mut x = p.text(pos2(rect.right() - 48.0, y), Align2::RIGHT_CENTER, tr(format!("{h}:{m:02}")), bold(24.0), WHITE).left() - 22.0;
        let peers = net::peers();
        if !peers.is_empty() {
            let words = if self.net_busy.load(std::sync::atomic::Ordering::SeqCst) {
                "Syncing…".to_owned()
            } else {
                net::in_step().map(|s| s.0).unwrap_or_default()
            };
            x = p.text(pos2(x, y), Align2::RIGHT_CENTER, tr(words), plain(14.0), WHITE.gamma_multiply(0.8)).left() - 22.0;
        }
        let who: Vec<(u8, u32, Option<u32>)> = self
            .profiles
            .visible()
            .into_iter()
            .map(|p| (p.avatar, p.colour, p.look))
            .take(5)
            .collect();
        for (avatar, colour, look) in who.into_iter().rev() {
            let r = Rect::from_center_size(pos2(x - 18.0, y), Vec2::splat(36.0));
            p.circle_filled(r.center(), 20.0, WHITE.gamma_multiply(0.9));
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| profile_pic(ui, avatar, colour, look, 18.0));
            x -= 46.0;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn couch_home(&mut self, ui: &mut egui::Ui, rect: Rect, tiles: &[Tile], sel: usize, t: &Tile, art: &Art, dt: f32) -> (bool, Option<Do>) {
        const SMALL: f32 = 196.0;
        const BIG: f32 = 292.0;
        const GAP: f32 = 26.0;
        const MARGIN: f32 = 64.0;
        self.couch_top(ui, rect);
        let mut chosen = None;
        let mut moving = false;
        let c = &mut self.couch;
        if c.grow.len() != tiles.len() {
            c.grow = (0..tiles.len()).map(|i| Spring::still(if i == sel { 1.0 } else { 0.0 })).collect();
            c.scroll = Spring::still(f32::NAN);
        }
        for (i, g) in c.grow.iter_mut().enumerate() {
            g.to = if i == sel { 1.0 } else { 0.0 };
            moving |= g.step(dt, 20.0, 0.62);
        }
        // Where everything ends up: the shelf slides so the chosen one is in
        // the middle, as far as its ends allow.
        let total = MARGIN * 2.0 + (SMALL + GAP) * (tiles.len() - 1) as f32 + BIG;
        let centre = MARGIN + (SMALL + GAP) * sel as f32 + BIG / 2.0;
        let to = if total <= rect.width() { (total - rect.width()) / 2.0 } else { (centre - rect.width() / 2.0).clamp(0.0, total - rect.width()) };
        if c.scroll.at.is_nan() {
            c.scroll = Spring::still(to);
        }
        c.scroll.to = to;
        moving |= c.scroll.step(dt, 16.0, 0.85);
        moving |= c.nudge.step(dt, 22.0, 0.5);
        let mut x = rect.left() + MARGIN - c.scroll.at + c.nudge.at;
        let below = c.below;
        // It slides with a finger or the wheel too, a tile at a time.
        let mid = rect.top() + 268.0;
        let shelf = Rect::from_center_size(pos2(rect.center().x, mid), vec2(rect.width(), BIG + 20.0));
        let drag = ui.interact(shelf, ui.id().with("shelf"), egui::Sense::DRAG);
        c.wheel += drag.drag_delta().x;
        if drag.contains_pointer() {
            let d = ui.input(|i| i.smooth_scroll_delta);
            c.wheel += d.x + d.y;
        }
        let steps = (c.wheel / 120.0).trunc();
        c.wheel -= steps * 120.0;
        let mut pick = (steps != 0.0).then(|| (sel as isize - steps as isize).clamp(0, tiles.len() as isize - 1) as usize);
        // The tiles, the chosen one last (on top).
        let mut at = Vec::new();
        for g in &c.grow {
            let w = SMALL + (BIG - SMALL) * g.at;
            at.push(Rect::from_center_size(pos2(x + w / 2.0, mid), Vec2::splat(w)));
            x += w + GAP;
        }
        for i in (0..tiles.len()).filter(|i| *i != sel).chain([sel]) {
            let r = at[i];
            if r.right() < rect.left() - 60.0 || r.left() > rect.right() + 60.0 {
                continue;
            }
            let tile = if i == sel { t } else { &tiles[i] };
            let g = self.couch.grow[i].at.clamp(0.0, 1.0);
            let resp = ui.interact(r, ui.id().with(("tile", &tile.key)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            let r = if resp.is_pointer_button_down_on() {
                r.shrink(4.0)
            } else if resp.hovered() && i != sel {
                r.expand(4.0)
            } else {
                r
            };
            let a = self.tile_art(ui.ctx(), tile);
            if tile.add {
                let p = ui.painter();
                p.rect_filled(r, r.width() * 0.11, mix(brand::CARD, WHITE, 0.10 + 0.08 * g).gamma_multiply(0.85));
                p.circle_filled(r.center(), r.width() * 0.17, brand::TEAL);
                plus(p, r.center(), r.width() * 0.085, egui::Stroke::new(r.width() * 0.035, brand::NAVY));
            } else {
                look::cover(ui, r, &a, &tile.name, !tile.ready(), g);
                // Not prepared, and the checklist found something to fix
                // (setup.rs): it says so on the tile.
                if !tile.ready()
                    && let Some(e) = tile.entry()
                    && let Some(b) = self.setup_badge(&e.folder).filter(|b| *b != "Ready to prepare")
                {
                    let p = ui.painter();
                    let galley = p.layout_no_wrap(tr(b.to_owned()), look::bold((r.width() * 0.075).max(11.0)), brand::NAVY);
                    let pill = Rect::from_center_size(egui::pos2(r.center().x, r.bottom() - r.height() * 0.12), galley.size() + Vec2::new(16.0, 8.0));
                    p.rect_filled(pill, pill.height() / 2.0, brand::WARN);
                    p.galley(pill.center() - galley.size() / 2.0, galley, brand::NAVY);
                }
            }
            // The other game of a pair, peeking out of the corner.
            if tile.entries.len() > 1 {
                let o = &tile.entries[(tile.at + 1) % tile.entries.len()];
                let b = if games::shows_picture(&o.folder) { self.arts.of(ui.ctx(), &o.folder) } else { Art::plain() };
                let w = r.width() * 0.30;
                let small = Rect::from_center_size(r.right_bottom() - Vec2::splat(w * 0.42), Vec2::splat(w));
                ui.painter().rect_filled(small.expand(3.5), w * 0.11 + 3.5, WHITE);
                look::cover(ui, small, &b, "", !o.ready, 0.0);
            }
            if i == sel {
                // The ring, dimmer while the buttons below have the controller.
                let k = if below { 0.35 } else { 1.0 };
                let ring = egui::Stroke::new(5.0_f32, mix(a.accent, WHITE, 0.25).gamma_multiply(k * g));
                ui.painter().rect_stroke(r.expand(8.0), r.width() * 0.11 + 8.0, ring, egui::StrokeKind::Middle);
            }
            if resp.clicked() {
                if i == sel {
                    chosen = self.tile_buttons(t).into_iter().next().filter(|b| b.1).map(|b| b.2);
                } else {
                    pick = Some(i);
                }
            }
        }
        if let Some(i) = pick {
            self.couch.key = tiles[i].key.clone();
            self.couch.below = false;
            moving = true;
        }
        // What it is.
        let p = ui.painter().clone();
        let cx = rect.center().x;
        let g = fitted(&p, t.entry().map_or(&t.name, |e| &e.name), bold(38.0), WHITE, rect.width() - 160.0);
        let y = rect.top() + 474.0;
        p.galley(pos2(cx, y) - g.size() / 2.0, g, WHITE);
        let line = match t.entry() {
            _ if t.add => "From a cartridge or an account of your own".to_owned(),
            Some(e) if crate::net::being_played(&e.folder) => format!("Playing now   ·   {}", versions_text(e)),
            // An update changed how it is converted (conversion.rs): Play
            // still works; More has Prepare again.
            Some(e) if e.ready && e.improved.is_some() => format!("An update improved this game: choose More, then {}", "Updates, DLC, prepare again"),
            Some(e) if e.ready && e.last_played > 0 => format!("Last played {}   ·   {}", ago_text(e.last_played), versions_text(e)),
            Some(e) if e.ready => format!("Ready when you are   ·   {}", versions_text(e)),
            // The checklist found something to fix (setup.rs): what, not
            // "almost there".
            Some(e) => match self.setup_badge(&e.folder) {
                Some(b) if b != "Ready to prepare" => format!("{b}: choose Set it up to see what to do"),
                _ => "Almost there: it only has to be prepared".to_owned(),
            },
            None => "Dump your own copy, and Homeport does the rest".to_owned(),
        };
        p.text(pos2(cx, y + 38.0), Align2::CENTER_CENTER, tr(line), plain(17.0), WHITE.gamma_multiply(0.82));
        // Which of a pair.
        let y = if t.entries.len() > 1 {
            self.couch_pair(ui, pos2(cx, y + 86.0), t, art);
            y + 146.0
        } else {
            y + 106.0
        };
        // The buttons.
        let buttons = self.tile_buttons(t);
        self.couch.button = self.couch.button.min(buttons.len() - 1);
        let pills: Vec<Pill> = buttons
            .iter()
            .enumerate()
            .map(|(i, (label, on, _))| Pill {
                text: label,
                fill: if i == 0 { art.accent } else { mix(brand::CARD, WHITE, 0.14) },
                size: 20.0,
                hot: below && i == self.couch.button,
                on: *on,
            })
            .collect();
        let widths: Vec<f32> = pills.iter().map(|b| b.width(ui).max(130.0)).collect();
        let mut x = cx - (widths.iter().sum::<f32>() + 16.0 * (pills.len() - 1) as f32) / 2.0;
        for (i, (pill, w)) in pills.iter().zip(&widths).enumerate() {
            let r = Rect::from_min_size(pos2(x, y - 25.0), vec2(*w, 50.0));
            let resp = ui.interact(r, ui.id().with(("pill", i)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            pill.paint(ui, r, &resp);
            if resp.clicked() && pill.on {
                chosen = Some(buttons[i].2.clone());
            }
            x += w + 16.0;
        }
        // Something being prepared.
        if self.running {
            let (words, done) = self.couch_progress();
            let bar = Rect::from_center_size(pos2(cx, rect.bottom() - 84.0), vec2(460.0, 8.0));
            p.text(pos2(cx, bar.top() - 14.0), Align2::CENTER_CENTER, tr(words), plain(15.0), WHITE);
            // What compiles now, and that it's still working when the
            // count sits still (main.rs compiling_note).
            if let Some(note) = self.compiling_note() {
                p.text(pos2(cx, bar.top() - 38.0), Align2::CENTER_CENTER, tr(note), plain(14.0), WHITE.gamma_multiply(0.8));
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }
            p.rect_filled(bar, 4.0, brand::NAVY.gamma_multiply(0.8));
            p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * done.max(0.02), bar.height())), 4.0, brand::SAND);
        }
        (moving, chosen)
    }

    /// Both games of a pair, side by side; the shoulder buttons change over.
    fn couch_pair(&mut self, ui: &mut egui::Ui, at: Pos2, t: &Tile, art: &Art) {
        let p = ui.painter().clone();
        let short = |e: &games::Entry| e.name.trim_start_matches("Pokémon ").to_owned();
        let w = t.entries.iter().map(|e| p.layout_no_wrap(tr(short(e)), bold(17.0), WHITE).size().x).fold(0.0, f32::max) + 44.0;
        let all = Rect::from_center_size(at, vec2(w * t.entries.len() as f32 + 8.0, 42.0));
        p.rect_filled(all, 21.0, brand::NAVY.gamma_multiply(0.72));
        let part = |i: f32| Rect::from_min_size(all.min + vec2(4.0 + w * i, 4.0), vec2(w, 34.0));
        let slid = ui.ctx().animate_value_with_time(ui.id().with(("side", &t.key)), t.at as f32, 0.12);
        p.rect_filled(part(slid), 17.0, art.accent);
        for (i, e) in t.entries.iter().enumerate() {
            let r = part(i as f32);
            let resp = ui.interact(r, ui.id().with(("side", i)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            let c = if i == t.at { look::ink(art.accent) } else { WHITE.gamma_multiply(0.85) };
            p.text(r.center(), Align2::CENTER_CENTER, tr(short(e)), bold(17.0), c);
            if resp.clicked() {
                self.couch.side.insert(t.key.clone(), i);
                ui.ctx().request_repaint();
            }
        }
        let kind = self.couch.kind.unwrap_or(Kind::Keyboard);
        let (a, b) = (kind.button(Nav::Prev), kind.button(Nav::Next));
        cap(&p, pos2(all.left() - 12.0 - cap_width(&p, a, 24.0), at.y), a, 24.0, WHITE.gamma_multiply(0.85));
        cap(&p, pos2(all.right() + 12.0, at.y), b, 24.0, WHITE.gamma_multiply(0.85));
    }

    /// What is being prepared, in a few words, and how far along (0 to 1).
    fn couch_progress(&self) -> (String, f32) {
        let (i, n, title) = &self.step;
        let mut words = if *n > 1 { format!("Step {} of {n}: {title}", i + 1) } else { title.clone() };
        let mut done = 0.0;
        // The shader step: its one percent for all of its parts.
        if let Some(b) = &self.shader_bar {
            done = b.fraction();
            words.push_str(&format!("   ·   {}%", b.percent()));
        } else if let Some(p) = self.phase.as_ref().filter(|p| p.total > 0) {
            done = (p.done as f32 / p.total as f32).clamp(0.0, 1.0);
            words.push_str(&format!("   ·   {:.0}%", done * 100.0));
        }
        words.push_str(&format!("   ·   {}", duration_text(self.job_started.elapsed())));
        match self.queue.waiting.len() {
            0 => {}
            1 => words.push_str("   ·   1 more game waiting"),
            n => words.push_str(&format!("   ·   {n} more games waiting")),
        }
        (words, done)
    }

    fn couch_saves(&mut self, ui: &mut egui::Ui, rect: Rect, folder: PathBuf, art: &Art, dt: f32) -> (bool, Option<Do>) {
        let ctx = ui.ctx().clone();
        let slots = games::Slots::load(&folder);
        let order = save_order(&slots);
        self.couch.save_at = self.couch.save_at.min(order.len());
        let mut chosen = None;
        let top = rect.top() + 112.0;
        let size = vec2(364.0, 292.0);
        let gap = 26.0;
        let left = rect.center().x - (size.x * COLUMNS as f32 + gap * (COLUMNS - 1) as f32) / 2.0;
        let row = self.couch.save_at / COLUMNS;
        self.couch.save_scroll.to = row.saturating_sub(1) as f32 * (size.y + gap) + if row > 0 { 12.0 } else { 0.0 };
        let moving = self.couch.save_scroll.step(dt, 16.0, 0.9);
        let clip = Rect::from_min_max(pos2(rect.left(), top - 18.0), pos2(rect.right(), rect.bottom() - 70.0));
        let p = ui.painter_at(clip);
        for i in 0..=order.len() {
            let at = vec2((i % COLUMNS) as f32 * (size.x + gap), (i / COLUMNS) as f32 * (size.y + gap) - self.couch.save_scroll.at);
            let card = Rect::from_min_size(pos2(left, top) + at, size);
            if !card.intersects(clip) {
                continue;
            }
            let hot = i == self.couch.save_at;
            let k = ctx.animate_bool_with_time(ui.id().with(("save", i)), hot, 0.12);
            let resp = ui.interact(card.intersect(clip), ui.id().with(("save card", i)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            let card = card.expand(4.0 * k);
            p.rect_filled(card, 20.0, mix(brand::CARD, WHITE, 0.03 + 0.06 * k).gamma_multiply(0.94));
            if hot {
                p.rect_stroke(card.expand(3.0), 23.0, egui::Stroke::new(4.0_f32, mix(art.accent, WHITE, 0.25)), egui::StrokeKind::Middle);
            }
            let pic = Rect::from_min_size(card.min + vec2(10.0, 10.0), vec2(card.width() - 20.0, (card.width() - 20.0) * 9.0 / 16.0));
            let x = card.left() + 18.0;
            let quiet = WHITE.gamma_multiply(0.78);
            match order.get(i).map(|i| &slots.slots[*i]) {
                Some(s) => {
                    match self.thumb(&ctx, &games::thumb_path(&folder, &s.id)) {
                        Some(tex) => {
                            p.add(egui::epaint::RectShape::filled(pic, 12.0, WHITE).with_texture(tex.id(), look::WHOLE));
                        }
                        None => {
                            p.rect_filled(pic, 12.0, mix(brand::NAVY, art.accent, 0.22));
                            p.text(pic.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, t("⚓"), plain(52.0), art.accent.gamma_multiply(0.7));
                            p.text(pic.center_bottom() - vec2(0.0, 26.0), Align2::CENTER_CENTER, t("Its picture comes after you play"), plain(13.0), quiet);
                        }
                    }
                    let g = fitted(&p, &s.name, bold(20.0), WHITE, size.x - 36.0);
                    p.galley(pos2(x, pic.bottom() + 10.0), g, WHITE);
                    let when = if s.played() == 0 {
                        "Not played yet".to_owned()
                    } else {
                        format!("{}   ·   {}", ago_text(s.played()), games::play_time_text(s.play_secs))
                    };
                    p.text(pos2(x, pic.bottom() + 48.0), Align2::LEFT_CENTER, tr(when), plain(15.0), quiet);
                    if s.id == slots.current && s.played() > 0 {
                        p.text(pos2(x, pic.bottom() + 69.0), Align2::LEFT_CENTER, t("The one you played last"), plain(14.0), mix(art.accent, WHITE, 0.3));
                    }
                }
                None => {
                    p.circle_filled(pic.center(), 34.0, art.accent);
                    plus(&p, pic.center(), 15.0, egui::Stroke::new(6.0_f32, look::ink(art.accent)));
                    p.text(pos2(x, pic.bottom() + 22.0), Align2::LEFT_CENTER, t("New save"), bold(20.0), WHITE);
                    p.text(pos2(x, pic.bottom() + 48.0), Align2::LEFT_CENTER, t("From the very beginning"), plain(15.0), quiet);
                }
            }
            if resp.clicked() {
                if hot {
                    chosen = Some(match order.get(i) {
                        Some(i) => Do::PlaySave(folder.clone(), slots.slots[*i].id.clone()),
                        None => Do::NewSave(folder.clone()),
                    });
                } else {
                    self.couch.save_at = i;
                    ctx.request_repaint();
                }
            }
        }
        let title = format!("Saves: {}", games::name(&folder));
        ui.painter().text(pos2(left, rect.top() + 52.0), Align2::LEFT_CENTER, tr(title), bold(30.0), WHITE);
        (moving, chosen)
    }

    /// Setting a game up: the window's own steps on the harbour.
    fn couch_set_up(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let r = Rect::from_min_max(pos2(rect.left(), rect.top() + 24.0), pos2(rect.right(), rect.bottom() - 70.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
            egui::ScrollArea::vertical().id_salt("couch set up").auto_shrink([false, false]).show(ui, |ui| {
                // Under a dialog it keeps still: the controller's Next
                // stays in the dialog instead of going on to the page.
                let on = !self.dialog_open();
                self.column(ui, 940.0, |app, ui| {
                    if !on {
                        ui.disable();
                    }
                    ui.label(look::strong("Set up a game", 30.0).color(WHITE));
                    ui.add_space(8.0);
                    app.notices(ui);
                    app.set_up_page(ui);
                });
                self.couch.seen_focus = follow_focus(ui, self.couch.seen_focus);
            });
        });
    }

    fn couch_playing(&mut self, ui: &mut egui::Ui, rect: Rect, art: &Art) {
        let r = Rect::from_center_size(rect.center() - vec2(0.0, 90.0), Vec2::splat(300.0));
        look::cover(ui, r, art, "", false, 1.0);
        let p = ui.painter();
        let g = fitted(p, &games::name(&self.play_target), bold(36.0), WHITE, rect.width() - 160.0);
        p.galley(pos2(rect.center().x - g.size().x / 2.0, r.bottom() + 40.0), g, WHITE);
        // The shader step again first (games::shader_refresh): how far.
        let words = if self.step.2 == crate::REFRESHING_SHADERS {
            // The part at hand by name, with the step's one percent (each
            // part's own went to 100% in turn before 0.4.18).
            let at = match &self.shader_bar {
                Some(b) => format!("{}{}", b.status(self.phase.as_ref()), b.left_text()),
                None => self.phase.as_ref().map_or_else(|| "Reading the game's files…".to_owned(), |p| p.status()),
            };
            p.text(pos2(rect.center().x, r.bottom() + 144.0), Align2::CENTER_CENTER, at, plain(17.0), WHITE.gamma_multiply(0.7));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            format!("{}…", crate::REFRESHING_SHADERS)
        } else {
            "Have fun! Homeport will be right here when you're done.".to_owned()
        };
        p.text(pos2(rect.center().x, r.bottom() + 112.0), Align2::CENTER_CENTER, tr(words), plain(18.0), WHITE.gamma_multiply(0.85));
    }

    /// The bottom of the screen: what the buttons do now (they can be
    /// clicked or touched, too), and the last thing Homeport had to say.
    fn couch_hints(&mut self, ui: &mut egui::Ui, rect: Rect, t: &Tile, dialog: bool) -> Option<Do> {
        let kind = self.couch.kind.unwrap_or(Kind::Keyboard);
        let menu = !self.couch.menus.is_empty();
        let hints: Vec<(Nav, &str)> = match &self.couch.screen {
            _ if (dialog || (self.couch.screen == Screen::SetUp && !menu)) && typing(ui.ctx()) => {
                vec![(Nav::Ok, "Type"), (Nav::Next, "Next"), (Nav::Back, if dialog { "Close" } else { "Back" })]
            }
            _ if dialog => vec![(Nav::Ok, "Choose"), (Nav::Next, "Next"), (Nav::Back, "Close")],
            _ if menu => vec![(Nav::Ok, "Choose"), (Nav::Back, "Back")],
            Screen::Home if t.add => vec![(Nav::Ok, "Add a game"), (Nav::Menu, "Menu")],
            Screen::Home if t.entry().is_none() => vec![(Nav::Ok, "Set it up"), (Nav::Menu, "Menu")],
            Screen::Home => {
                let first = if t.ready() { "Play" } else { "Set it up" };
                vec![(Nav::Ok, first), (Nav::Saves, "Saves"), (Nav::More, "More"), (Nav::Menu, "Menu")]
            }
            Screen::Saves(_) => vec![(Nav::Ok, "Play"), (Nav::More, "Copy, restore, remove"), (Nav::Back, "Back")],
            Screen::SetUp => vec![(Nav::Ok, "Choose"), (Nav::Next, "Next"), (Nav::Back, "Back"), (Nav::Menu, "Menu")],
        };
        let p = ui.painter().clone();
        let y = rect.bottom() - 34.0;
        let mut pressed = None;
        let mut x = rect.right() - 48.0;
        for (i, (nav, what)) in hints.iter().enumerate().rev() {
            let g = p.layout_no_wrap(tr((*what).to_owned()), plain(17.0), WHITE);
            let label = kind.button(*nav);
            let w = cap_width(&p, label, 26.0);
            let right = x;
            x -= g.size().x;
            let words = pos2(x, y - g.size().y / 2.0);
            x -= 9.0 + w;
            let r = Rect::from_min_max(pos2(x - 8.0, y - 22.0), pos2(right + 8.0, y + 22.0));
            let resp = ui.interact(r, ui.id().with(("hint", i)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            p.galley(words, g, WHITE);
            cap(&p, pos2(x, y), label, 26.0, if resp.hovered() { brand::SAND } else { WHITE });
            x -= 28.0;
            if resp.clicked() {
                pressed = Some(*nav);
            }
        }
        // The last message, for a while.
        if let Some(words) = self.told(ui.ctx()) {
            let g = p.layout(tr(words), plain(16.0), brand::NAVY, 620.0_f32.min(x - rect.left() - 90.0));
            let size = g.size() + vec2(36.0, 22.0);
            let r = Rect::from_min_size(pos2(rect.left() + 48.0, rect.bottom() - 14.0 - size.y), size);
            p.rect_filled(r, 18.0_f32.min(r.height() / 2.0), brand::SAND);
            p.galley(r.min + vec2(18.0, 11.0), g, brand::NAVY);
        }
        let nav = pressed?;
        ui.ctx().request_repaint();
        if dialog || (self.couch.screen == Screen::SetUp && !menu) {
            self.press_in_dialog(ui.ctx(), nav, dialog);
            return None;
        }
        if menu {
            return self.press_in_menu(nav);
        }
        if let Screen::Saves(f) = self.couch.screen.clone() {
            return self.press_in_saves(nav, f);
        }
        match nav {
            Nav::Ok => self.tile_buttons(t).into_iter().next().filter(|b| b.1).map(|b| b.2),
            Nav::Saves => t.entry().map(|e| Do::Saves(e.folder.clone())),
            Nav::More => Some(Do::More),
            _ => {
                self.open_main();
                None
            }
        }
    }

    /// The menu on top, if any, at the right.
    fn couch_menu(&mut self, ui: &mut egui::Ui, rect: Rect, art: &Art, dt: f32) -> (bool, Option<Do>) {
        let Some(m) = self.couch.menus.last_mut() else { return (false, None) };
        let mut moving = m.slide.step(dt, 22.0, 0.8);
        m.bar.to = m.sel as f32;
        moving |= m.bar.step(dt, 26.0, 0.75);
        let mut chosen = None;
        let k = m.slide.at;
        // Anything beside the menu closes it.
        let back = ui.interact(rect, ui.id().with("menu back"), CLICK);
        // As wide as its longest item needs (other languages' words run
        // longer), within reason.
        let widest = m.items.iter().map(|i| ui.painter().layout_no_wrap(tr(&i.label), bold(19.0), WHITE).size().x).fold(0.0, f32::max);
        let w = (widest + 84.0).clamp(470.0, (rect.width() * 0.55).max(470.0));
        // Wider than it shows: the spring swings a little past.
        let panel = Rect::from_min_size(pos2(rect.right() - w * k, rect.top()), vec2(w + 60.0, rect.height()));
        let _ = ui.interact(panel, ui.id().with("menu panel"), CLICK);
        let p = ui.painter().clone();
        p.rect_filled(rect, 0.0, Color32::from_black_alpha((130.0 * k.clamp(0.0, 1.0)) as u8));
        p.rect_filled(panel, egui::CornerRadius { nw: 30, sw: 30, ne: 0, se: 0 }, mix(brand::PANEL, art.accent, 0.07));
        let x = panel.left() + 34.0;
        let g = fitted(&p, &m.title, bold(26.0), WHITE, w - 68.0);
        p.galley(pos2(x, rect.top() + 40.0), g, WHITE);
        let n = m.items.len() as f32;
        let h = ((rect.height() - 190.0) / n).min(56.0);
        let top = rect.top() + 100.0;
        let line = |i: f32| Rect::from_min_size(pos2(panel.left() + 18.0, top + i * h), vec2(w - 36.0, h - 4.0));
        p.rect_filled(line(m.bar.at), 16.0, art.accent);
        for (i, item) in m.items.iter().enumerate() {
            let r = line(i as f32);
            let resp = ui.interact(r, ui.id().with(("menu", i)), CLICK).on_hover_cursor(egui::CursorIcon::PointingHand);
            // The pointer chooses when it moves, not when the menu slides
            // in under it.
            if resp.hovered() && item.on && m.sel != i && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
                m.sel = i;
                moving = true;
            }
            let c = if !item.on {
                WHITE.gamma_multiply(0.35)
            } else if (m.bar.at - i as f32).abs() < 0.5 {
                look::ink(art.accent)
            } else {
                WHITE
            };
            let g = fitted(&p, &item.label, bold(19.0), c, r.width() - 40.0);
            p.galley(pos2(r.left() + 20.0, r.center().y - g.size().y / 2.0), g, c);
            if resp.clicked() && item.on {
                chosen = Some(item.what.clone());
            }
        }
        if let Some(i) = m.items.get(m.sel).filter(|i| !i.hint.is_empty()) {
            let c = WHITE.gamma_multiply(0.75);
            p.galley(pos2(x, top + n * h + 12.0), p.layout(tr(i.hint.clone()), plain(15.0), c, w - 68.0), c);
        }
        if back.clicked() && chosen.is_none() {
            self.couch.menus.pop();
            moving = true;
        }
        (moving, chosen)
    }
}

/// The backups menu: "Never mind" first (a stray A does nothing), then the
/// newest ones, as many as fit a Steam Deck's screen.
fn backup_items(f: &std::path::Path) -> Vec<MenuItem> {
    const MOST: usize = 9;
    let all = games::backups(f);
    let more = all.len().saturating_sub(MOST);
    let mut items = vec![MenuItem::new("Never mind", Do::Back)];
    for b in all.into_iter().take(MOST) {
        let mut hint = format!("Made {}. It comes back as a new save beside the others.", b.why);
        if more > 0 {
            hint += &format!(" {more} older ones are listed in Homeport's window: Rename, sync.");
        }
        let label = format!("{}, {}", b.save, ago_text(b.at));
        items.push(MenuItem::new(label, Do::RestoreBackup(f.to_path_buf(), b)).hint(hint));
    }
    items
}

/// "version 1.2", or "update 12" where only its number is known.
pub fn version_text(v: &str) -> String {
    if v.starts_with("update") { v.to_owned() } else { format!("version {v}") }
}

/// The game's version, and Homeport's when the game stays on one.
pub fn versions_text(e: &games::Entry) -> String {
    let game = version_text(&e.version);
    match runtimes::stays_on(&e.folder) {
        Some(v) => format!("{game}   ·   stays on Homeport {v}"),
        None => game,
    }
}

/// Last played first.
fn save_order(slots: &games::Slots) -> Vec<usize> {
    let mut v: Vec<usize> = (0..slots.slots.len()).collect();
    v.sort_by_key(|i| std::cmp::Reverse(slots.slots[*i].played()));
    v
}

/// A window itself, or its title bar: both take the focus in egui (for a
/// click that brings the window to the front, a double click on the title),
/// and neither does anything for the controller. The title bar is as wide
/// as the window, at its very top.
fn window_part(ctx: &egui::Context, r: &egui::Response) -> bool {
    let Some(area) = ctx.memory(|m| m.area_rect(r.layer_id.id)) else { return false };
    let whole = (r.rect.min - area.min).length() < 4.0 && (r.rect.max - area.max).length() < 4.0;
    let title = (r.rect.top() - area.top()).abs() < 4.0 && r.rect.width() > area.width() * 0.6 && r.rect.height() < 90.0;
    r.layer_id.order == egui::Order::Middle && (whole || title)
}

fn direction(nav: Nav) -> Option<egui::FocusDirection> {
    Some(match nav {
        Nav::Up => egui::FocusDirection::Up,
        Nav::Down => egui::FocusDirection::Down,
        Nav::Left => egui::FocusDirection::Left,
        Nav::Right => egui::FocusDirection::Right,
        _ => return None,
    })
}

/// Where a text field's cursor (and the other end of its selection) is.
fn cursor(ctx: &egui::Context, id: egui::Id) -> Option<(usize, usize)> {
    let r = egui::text_edit::TextEditState::load(ctx, id)?.cursor.char_range()?;
    Some((r.primary.index, r.secondary.index))
}

/// A scroll bar (it takes the focus too): a thin strip.
fn scroll_bar(r: &egui::Response) -> bool {
    r.rect.width().min(r.rect.height()) < 8.0 && r.sense.senses_drag()
}

/// Whether the controller is on a text field.
pub fn typing(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused()).is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some())
}

/// A collapsing header (Advanced, Show log…) with the ring the controller
/// shows on everything else when it's on it (egui draws a frame only on
/// mouse hover).
pub fn header<R>(ui: &mut egui::Ui, h: egui::CollapsingHeader, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::CollapsingResponse<R> {
    let r = h.show(ui, add);
    if r.header_response.has_focus() {
        let ring = ui.visuals().widgets.active.bg_stroke;
        ui.painter().rect_stroke(r.header_response.rect.expand(2.0), 8.0, ring, egui::StrokeKind::Outside);
        #[cfg(test)]
        RINGED.with(|c| c.set(Some(r.header_response.id)));
    }
    r
}

#[cfg(test)]
thread_local! {
    /// The header last drawn with the controller's ring.
    pub static RINGED: std::cell::Cell<Option<egui::Id>> = const { std::cell::Cell::new(None) };
}

/// Keeps the widget the controller is on in view; call inside the scroll
/// area, after its contents. `seen` is what it returned last time.
pub fn follow_focus(ui: &egui::Ui, seen: Option<egui::Id>) -> Option<egui::Id> {
    let now = ui.memory(|m| m.focused());
    if now != seen
        && let Some(r) = now.and_then(|id| ui.ctx().read_response(id))
    {
        ui.scroll_to_rect(r.rect.expand(90.0), None);
    }
    now
}

// (padwalk and pictures are there on Windows only.)
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    /// The keys that move on the Set up page come out of the input as the
    /// controller's presses; the rest stay. Enter stays egui's on a control.
    #[test]
    fn the_set_up_page_keys_move() {
        use egui::Key as K;
        let mut ev = vec![key(K::ArrowDown, true), key(K::ArrowDown, false), key(K::E, true), egui::Event::Text("e".into()), key(K::Enter, true), key(K::A, true)];
        assert_eq!(nav_keys(&mut ev, true, false), [Nav::Down, Nav::Next]);
        assert_eq!(ev, [egui::Event::Text("e".into()), key(K::Enter, true), key(K::A, true)]);
        let mut ev = vec![key(K::Enter, true), key(K::Q, true), key(K::F1, true)];
        assert_eq!(nav_keys(&mut ev, false, false), [Nav::Ok, Nav::Prev, Nav::Menu]);
        assert!(ev.is_empty());
        // In a text field: Up and Down go on, the rest types.
        let mut ev = vec![key(K::ArrowLeft, true), key(K::E, true), key(K::ArrowDown, true), key(K::Enter, true)];
        assert_eq!(nav_keys(&mut ev, true, true), [Nav::Down]);
        assert_eq!(ev, [key(K::ArrowLeft, true), key(K::E, true), key(K::Enter, true)]);
        // Shift+Tab and Ctrl+arrows stay egui's.
        let mut ev = vec![egui::Event::Key { key: K::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::CTRL }];
        assert!(nav_keys(&mut ev, true, false).is_empty() && ev.len() == 1);
    }

    /// "Set up a game" full screen: the keyboard's arrows and E, and the
    /// controller's Down and Next, move the focus (on the Deck only Tab did).
    #[test]
    fn the_set_up_page_moves_with_arrows_and_a_pad() {
        use crate::padwalk::{Pad, couch_app, library};
        let (root, list) = library("setupkeys");
        let mut d = Pad::new();
        let mut app = couch_app(&mut d, &list);
        let ctx = d.stage.ctx.clone();
        (app.page, app.couch.screen) = (crate::Page::SetUp, Screen::SetUp);
        d.frames(&mut app, 5);
        // Where the focus is (its words and place: two "Browse…" differ; a
        // text field has no words).
        let at = |d: &Pad| d.stage.focus.clone();
        let start = at(&d);
        let press = |app: &mut SwrcApp, d: &mut Pad, k: egui::Key| {
            let mut ev = vec![key(k, true), key(k, false)];
            app.couch_key_hook(&ctx, &mut ev);
            assert!(ev.is_empty(), "{k:?} stayed a key");
            d.frames(app, 10);
            at(d)
        };
        let first = press(&mut app, &mut d, egui::Key::ArrowDown);
        assert!(first.is_some() && first != start, "Down: {start:?} -> {first:?}");
        let next = press(&mut app, &mut d, egui::Key::E);
        assert!(next.is_some() && next != first, "E: {first:?} -> {next:?}");
        let down = press(&mut app, &mut d, egui::Key::ArrowDown);
        assert!(down.is_some() && down != next, "Down: {next:?} -> {down:?}");
        // The controller.
        d.press(&mut app, Nav::Next);
        let pad = at(&d);
        assert!(pad.is_some() && pad != down, "pad Next: {down:?} -> {pad:?}");
        d.press(&mut app, Nav::Up);
        assert!(at(&d).is_some() && at(&d) != pad, "pad Up stayed on {pad:?}");
        assert_eq!(app.couch.screen, Screen::SetUp);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A backup comes back with the controller alone: Saves, More, Restore a
    /// backup…, one of them. (With HOMEPORT_PICTURES and a GPU: pictures too.)
    #[test]
    fn a_backup_comes_back_with_a_controller() {
        use crate::padwalk::{Pad, couch_app, library};
        let (root, list) = library("backup");
        let g = list[0].clone();
        std::fs::create_dir_all(g.join("save")).unwrap();
        std::fs::write(g.join("save/main"), "now").unwrap();
        let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
        let mut app = couch_app(&mut d, &list[..1]);
        app.carry_out(&d.stage.ctx.clone(), Do::Backups(g.clone()));
        assert!(app.couch.menus.is_empty() && app.said.take().unwrap().0.contains("No backups yet"));
        let now = games::now_secs();
        for i in 0..12u64 {
            let b = g.join(format!("save_backups/auto_save_{}", now - 90_000 * (12 - i)));
            std::fs::create_dir_all(&b).unwrap();
            std::fs::write(b.join("main"), format!("{i}")).unwrap();
        }
        d.press(&mut app, Nav::Saves);
        d.press(&mut app, Nav::More);
        let at = app.couch.menus[0].items.iter().position(|i| i.label.starts_with("Restore")).unwrap();
        d.presses(&mut app, &vec![Nav::Down; at]);
        d.shot(&mut app, "backup_1_save_menu");
        d.press(&mut app, Nav::Ok);
        let m = app.couch.menus.last().unwrap();
        assert_eq!((m.items.len(), m.sel, m.items[0].what.clone()), (10, 0, Do::Back));
        d.press(&mut app, Nav::Down);
        d.shot(&mut app, "backup_2_list");
        // A on "Never mind": back at the save's menu, nothing restored.
        d.presses(&mut app, &[Nav::Up, Nav::Ok]);
        assert_eq!((app.couch.menus.len(), games::Slots::load(&g).slots.len()), (1, 1));
        d.presses(&mut app, &[Nav::Ok, Nav::Down, Nav::Ok]);
        d.shot(&mut app, "backup_3_restored");
        assert!(app.couch.menus.is_empty());
        let all = games::Slots::load(&g);
        let texts: Vec<String> = all.slots.iter().map(|s| std::fs::read_to_string(g.join(&s.dir).join("main")).unwrap()).collect();
        assert_eq!(texts, ["now", "11"]);
        assert_eq!(all.current, all.slots[0].id);
        let _ = std::fs::remove_dir_all(&root);
    }
}
