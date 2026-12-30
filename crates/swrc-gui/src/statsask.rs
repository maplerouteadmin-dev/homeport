//! The game stats question (gamestats.rs) before a game started in Steam
//! Deck Game Mode. There Homeport's window never opens (Steam starts games
//! with `swrc-gui --launch`), so a player who only plays that way was never
//! asked, and sent nothing.
//!
//! The same words, answer and file as the window's question: answering in
//! either place counts for both, and it is shown at most twice in all. Made
//! for a controller at 1280x800: A says yes, B says no, X is "Not now", Y
//! shows exactly what is sent. A "Not now" (or nobody there for two
//! minutes) leaves it alone for two weeks (`GAME_MODE_GAP_SECS`).
//!
//! It is a process of its own (`swrc-gui --ask-stats`), started while the
//! saves come in, so a window that can't open never keeps the game from
//! starting, and the game waits only for the answer. Nothing is sent before
//! a yes: the stats switch is read after it, when the game starts.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::pad::{Kind, Nav, Pads};
use crate::{brand, gamestats, look};

pub const NOT_NOW: &str = "Not now";
pub const BACK: &str = "Back";
/// With nobody there, the game starts after this (as a "Not now").
const NOBODY: Duration = Duration::from_secs(120);
/// A press this soon after the question opens answers nothing: Steam's
/// Play is A too.
const SETTLE: Duration = Duration::from_millis(700);

/// The question's process, while it is open.
pub struct Asking(Option<Child>);

/// Before a game started from Game Mode: the question, when it is due.
pub fn start() -> Asking {
    if !crate::game_mode() || !gamestats::game_mode_question_due() {
        return Asking(None);
    }
    Asking(std::env::current_exe().and_then(|exe| Command::new(exe).arg("--ask-stats").spawn()).ok())
}

impl Asking {
    /// Waits for the answer. False: the player asked to stop meanwhile
    /// (Steam's Exit game), so no game.
    pub fn wait(mut self) -> bool {
        let Some(mut child) = self.0.take() else { return true };
        #[cfg(unix)]
        crate::games::stop_signals::pass_on(child.id());
        let _ = child.wait();
        #[cfg(unix)]
        {
            crate::games::stop_signals::ended();
            return !crate::games::stop_signals::asked();
        }
        #[cfg(not(unix))]
        true
    }
}

impl Drop for Asking {
    /// (The launch failed meanwhile: its message comes after the answer.)
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.wait();
        }
    }
}

/// `swrc-gui --ask-stats`: the question in a window of its own, when it is
/// due. Always 0.
pub fn command() -> i32 {
    // Counted before it shows (gamestats::showing): never at every start.
    if !gamestats::question_due() || !gamestats::showing() {
        return 0;
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Homeport")
            .with_icon(std::sync::Arc::new(crate::homeport_icon()))
            .with_inner_size([960.0, 680.0])
            .with_resizable(false)
            // Game Mode shows one window, over the whole screen.
            .with_fullscreen(crate::game_mode()),
        centered: true,
        #[cfg(windows)]
        renderer: eframe::Renderer::Wgpu,
        #[cfg(windows)]
        wgpu_options: crate::directx(),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "Homeport",
        options,
        Box::new(|context| {
            look::install(&context.egui_ctx);
            let pads = Pads::start(&context.egui_ctx);
            Ok(Box::new(Window { ask: Ask::new(), pads }))
        }),
    );
    0
}

/// What the player chose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Yes,
    No,
    NotNow,
    /// Exactly what is sent, and back.
    See,
    Back,
    /// The example, up or down by this much.
    Scroll(f32),
}

/// What Up or Down moves the example.
const STEP: f32 = 160.0;

/// The question's state.
pub struct Ask {
    pub example: bool,
    pub kind: Kind,
    opened: Instant,
    last: Instant,
    /// The example's place (Up and Down move it), and where to move it.
    offset: f32,
    scroll_to: Option<f32>,
    /// How tall the question was in the last frame (to put it in the middle).
    height: f32,
}

impl Ask {
    pub fn new() -> Ask {
        let now = Instant::now();
        Ask { example: false, kind: Kind::Xbox, opened: now, last: now, offset: 0.0, scroll_to: None, height: 0.0 }
    }

    /// A controller button's meaning here.
    pub fn choice_of(&self, nav: Nav) -> Option<Choice> {
        if self.example {
            return match nav {
                Nav::Ok | Nav::Back | Nav::More => Some(Choice::Back),
                Nav::Up | Nav::Down => Some(Choice::Scroll(if nav == Nav::Up { -STEP } else { STEP })),
                _ => None,
            };
        }
        Some(match nav {
            Nav::Ok => Choice::Yes,
            Nav::Back => Choice::No,
            Nav::Saves => Choice::NotNow,
            Nav::More => Choice::See,
            _ => return None,
        })
    }

    /// A press, `since` the question opened.
    pub fn press(&mut self, nav: Nav, kind: Kind, since: Duration) -> Option<Choice> {
        self.last = Instant::now();
        self.kind = kind;
        if since < SETTLE {
            return None;
        }
        self.choice_of(nav)
    }

    /// Applies a choice. True: the question is over (the game may start).
    pub fn choose(&mut self, c: Choice) -> bool {
        self.last = Instant::now();
        match c {
            Choice::Yes | Choice::No => {
                // A yes that can't be kept stays a no: the game still starts.
                if let Err(e) = gamestats::set(c == Choice::Yes) {
                    eprintln!("game stats: couldn't save the answer ({e})");
                }
                true
            }
            Choice::NotNow => true,
            Choice::See => {
                self.example = true;
                false
            }
            Choice::Back => {
                self.example = false;
                false
            }
            Choice::Scroll(by) => {
                self.scroll_to = Some((self.offset + by).max(0.0));
                false
            }
        }
    }

    fn nobody(&self) -> bool {
        self.last.elapsed() >= NOBODY
    }
}

struct Window {
    ask: Ask,
    pads: Pads,
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(500));
        // A whole screen is laid out as 1280x800, whatever scale the system
        // asks for (a Steam Deck's Game Mode asks for 1.5: the buttons were
        // under the bottom of the screen), as full screen does (couch.rs).
        if crate::game_mode() {
            let px = ctx.content_rect().size() * ctx.pixels_per_point();
            let zoom = (px.x / 1280.0).min(px.y / 800.0).max(0.5) / ctx.native_pixels_per_point().unwrap_or(1.0);
            if (ctx.zoom_factor() - zoom).abs() > 0.01 {
                ctx.set_zoom_factor(zoom);
                ctx.request_repaint();
            }
        }
        let since = self.ask.opened.elapsed();
        let mut chosen: Vec<Choice> = self.pads.pressed().into_iter().filter_map(|(nav, kind)| self.ask.press(nav, kind, since)).collect();
        // A keyboard's Esc: Not now (or back from the example). Nothing
        // else on a keyboard answers: only a click or a controller.
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && since >= SETTLE {
            chosen.push(if self.ask.example { Choice::Back } else { Choice::NotNow });
        }
        chosen.extend(draw(ctx, &mut self.ask));
        let mut over = self.ask.nobody();
        for c in chosen {
            over |= self.ask.choose(c);
            if over {
                break;
            }
        }
        if over {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// A button with its controller button in front.
fn pad_button(glyph: &str, words: &str, size: f32, fill: egui::Color32) -> egui::Button<'static> {
    let ink = if fill == brand::TEAL { brand::NAVY } else { brand::TEXT };
    let text = if glyph.is_empty() { tr(words).to_string() } else { format!("{glyph}   {}", tr(words)) };
    egui::Button::new((egui::Atom::grow(), look::strong(text, size).color(ink), egui::Atom::grow()))
        .fill(fill)
        .corner_radius(egui::CornerRadius::same(24))
}

/// The window's contents; what was clicked.
pub fn draw(ctx: &egui::Context, ask: &mut Ask) -> Option<Choice> {
    let mut chosen = None;
    let size = ctx.content_rect().size();
    // Bigger on a whole screen (a Steam Deck's 1280x800), as couch.rs.
    let big = size.x >= 1200.0 && size.y >= 760.0;
    let (title, body, small, button) = if big { (30.0, 19.5, 15.5, 22.0) } else { (24.0, 16.0, 13.0, 18.0) };
    let k = ask.kind;
    egui::CentralPanel::default().frame(egui::Frame::new().fill(brand::NAVY).inner_margin(egui::Margin::symmetric(40, 28))).show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            ui.set_max_width(1100.0_f32.min(ui.available_width()));
            if ask.example {
                ui.label(look::strong(gamestats::SEE, title));
                ui.add_space(10.0);
                ui.label(egui::RichText::new(tr(gamestats::EXAMPLE)).size(small).color(brand::TEXT));
                ui.add_space(6.0);
                let most = (ui.available_height() - 200.0).max(120.0);
                let mut area = egui::ScrollArea::vertical().max_height(most);
                if let Some(y) = ask.scroll_to.take() {
                    area = area.vertical_scroll_offset(y);
                }
                ask.offset = area
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new(gamestats::example()).monospace().size(small - 2.5).color(brand::SAND));
                        });
                    })
                    .state
                    .offset
                    .y;
                ui.add_space(6.0);
                ui.label(egui::RichText::new(tr(gamestats::EXAMPLE_MORE)).size(small - 2.0).color(brand::MUTED));
                ui.add_space(12.0);
                if ui.add_sized([320.0, 56.0], pad_button(k.button(Nav::Back), BACK, button, brand::BUTTON)).clicked() {
                    chosen = Some(Choice::Back);
                }
                return;
            }
            ui.add_space(((ui.available_height() - ask.height) / 2.0).max(0.0));
            let top = ui.cursor().min.y;
            ui.label(look::strong(gamestats::TITLE, title));
            ui.add_space(14.0);
            let text = |ui: &mut egui::Ui, r: egui::RichText| {
                ui.add(egui::Label::new(r).wrap());
            };
            text(ui, egui::RichText::new(tr(gamestats::QUESTION_SHORT)).size(body).color(brand::TEXT));
            ui.add_space(10.0);
            text(ui, look::strong(gamestats::NEVER, body).color(brand::TEXT));
            ui.add_space(8.0);
            text(ui, egui::RichText::new(tr(gamestats::LATER)).size(small).color(brand::MUTED));
            ui.add_space(20.0);
            // The same size and colour: neither is the one to press.
            let h = if big { 64.0 } else { 52.0 };
            ui.columns(2, |c| {
                for (c, (nav, words, choice)) in c.iter_mut().zip([(Nav::Ok, gamestats::YES, Choice::Yes), (Nav::Back, gamestats::NO, Choice::No)]) {
                    if c.add_sized([c.available_width(), h], pad_button(k.button(nav), words, button, brand::TEAL)).clicked() {
                        chosen = Some(choice);
                    }
                }
            });
            ui.add_space(14.0);
            ui.columns(2, |c| {
                for (c, (nav, words, choice)) in c.iter_mut().zip([(Nav::Saves, NOT_NOW, Choice::NotNow), (Nav::More, gamestats::SEE, Choice::See)]) {
                    if c.add_sized([c.available_width(), h - 10.0], pad_button(k.button(nav), words, button - 3.0, brand::BUTTON)).clicked() {
                        chosen = Some(choice);
                    }
                }
            });
            let height = ui.cursor().min.y - top;
            if (height - ask.height).abs() > 1.0 {
                ask.height = height;
                ui.ctx().request_repaint();
            }
        });
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_and_b_answer_x_waits_y_shows_and_nothing_counts_at_once() {
        let mut a = Ask::new();
        let late = SETTLE + Duration::from_millis(10);
        // Steam's Play was A: a press at once is nothing.
        assert_eq!(a.press(Nav::Ok, Kind::Xbox, Duration::from_millis(100)), None);
        assert_eq!(a.press(Nav::Ok, Kind::Xbox, late), Some(Choice::Yes));
        assert_eq!(a.press(Nav::Back, Kind::Xbox, late), Some(Choice::No));
        assert_eq!(a.press(Nav::Saves, Kind::Xbox, late), Some(Choice::NotNow));
        assert_eq!(a.press(Nav::Up, Kind::Xbox, late), None);
        assert_eq!(a.press(Nav::More, Kind::Xbox, late), Some(Choice::See));
        assert!(!a.choose(Choice::See) && a.example);
        // In the example every button goes back; none answers.
        for nav in [Nav::Ok, Nav::Back, Nav::More] {
            assert_eq!(a.press(nav, Kind::Xbox, late), Some(Choice::Back));
        }
        assert_eq!(a.press(Nav::Saves, Kind::Xbox, late), None);
        assert_eq!(a.press(Nav::Down, Kind::Xbox, late), Some(Choice::Scroll(STEP)));
        assert!(!a.choose(Choice::Scroll(STEP)) && a.scroll_to == Some(STEP));
        assert!(!a.choose(Choice::Back) && !a.example);
        assert!(a.choose(Choice::NotNow));
        // (A Nintendo controller's A is on the right: pad.rs swaps it.)
        assert_eq!(a.press(Nav::Ok, Kind::Nintendo, late), Some(Choice::Yes));
        assert_eq!(a.kind, Kind::Nintendo);
    }

    /// At a Steam Deck's 1280x800: all of the window's words, both answers
    /// and Not now on screen, each a click away; the example and back.
    /// (Windows only: the picture stage, crate::pictures, is built there.)
    #[cfg(windows)]
    #[test]
    fn the_question_fits_a_steam_deck_and_every_button_works() {
        let mut stage = crate::pictures::Stage::without_gpu((1280, 800), 1.0);
        look::install(&stage.ctx);
        stage.ctx.enable_accesskit();
        let mut ask = Ask::new();
        let mut got = None;
        for _ in 0..4 {
            stage.frame(vec![], false, &mut |ctx| got = draw(ctx, &mut ask));
        }
        assert_eq!(got, None);
        let says = |s: &crate::pictures::Stage, w: &str| s.nodes.iter().any(|n| n.0.contains(w));
        for w in [gamestats::TITLE, gamestats::NEVER, gamestats::LATER, "A   Yes, send stats", "B   No, don't send", "X   Not now", "Y   See exactly what is sent"] {
            assert!(says(&stage, w), "{w}: {:?}", stage.nodes);
        }
        assert!(says(&stage, gamestats::QUESTION_SHORT));
        // No button past the edge of the screen.
        for (label, r) in &stage.focusable {
            assert!(r.max.y <= 800.0 && r.max.x <= 1280.0, "{label} at {r:?}");
        }
        let click = |stage: &mut crate::pictures::Stage, ask: &mut Ask, label: &str| {
            let at = stage.nodes.iter().find(|n| n.0 == label).map(|n| n.1.center()).unwrap_or_else(|| panic!("{label}"));
            let mut got = None;
            for e in crate::pictures::Stage::click_events(at) {
                stage.frame(e, false, &mut |ctx| got = got.or(draw(ctx, ask)));
            }
            got
        };
        assert_eq!(click(&mut stage, &mut ask, "A   Yes, send stats"), Some(Choice::Yes));
        assert_eq!(click(&mut stage, &mut ask, "B   No, don't send"), Some(Choice::No));
        assert_eq!(click(&mut stage, &mut ask, "X   Not now"), Some(Choice::NotNow));
        assert_eq!(click(&mut stage, &mut ask, "Y   See exactly what is sent"), Some(Choice::See));
        ask.example = true;
        for _ in 0..3 {
            stage.frame(vec![], false, &mut |ctx| _ = draw(ctx, &mut ask));
        }
        assert!(says(&stage, gamestats::EXAMPLE));
        assert_eq!(click(&mut stage, &mut ask, "B   Back"), Some(Choice::Back));
    }

    /// Run by hand: pictures of the window in the folder HOMEPORT_PICTURES.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn picture_of_the_question() {
        let out = std::path::PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        for (file, size, example) in [("ask_deck.png", (1280, 800), false), ("ask_deck_example.png", (1280, 800), true), ("ask_window.png", (960, 680), false)] {
            let mut ask = Ask::new();
            ask.example = example;
            let mut stage = crate::pictures::Stage::new(size, 1.0);
            look::install(&stage.ctx);
            for _ in 0..5 {
                stage.frame(vec![], false, &mut |ctx| _ = draw(ctx, &mut ask));
            }
            stage.frame(vec![], true, &mut |ctx| _ = draw(ctx, &mut ask)).1.unwrap().save(out.join(file)).unwrap();
        }
    }
}
