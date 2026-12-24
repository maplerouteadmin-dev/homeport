//! Full screen with a controller only, at a Steam Deck's 1280x800: every
//! screen and dialog walked with pad presses, never a mouse or keys.

use super::*;
use couch::{Do, Screen};
use pad::{Kind, Nav};

/// The window, driven by a controller.
pub struct Pad {
    pub stage: pictures::Stage,
    out: Option<PathBuf>,
    tag: String,
}

impl Pad {
    /// Laid out without a GPU (no pictures).
    pub fn new() -> Pad {
        Pad::on(pictures::Stage::without_gpu((1280, 800), 1.0))
    }

    /// With pictures, into HOMEPORT_PICTURES (the temp folder's homeport-padui by default).
    pub fn drawn() -> Pad {
        let mut p = Pad::on(pictures::Stage::new((1280, 800), 1.0));
        p.out = Some(std::env::var_os("HOMEPORT_PICTURES").map_or_else(|| std::env::temp_dir().join("homeport-padui"), PathBuf::from));
        p.tag = std::env::var("HOMEPORT_TAG").unwrap_or_else(|_| "now".into());
        p
    }

    fn on(stage: pictures::Stage) -> Pad {
        look::install(&stage.ctx);
        stage.ctx.enable_accesskit();
        Pad { stage, out: None, tag: String::new() }
    }

    pub fn frames(&mut self, app: &mut SwrcApp, n: usize) {
        for _ in 0..n {
            let keys = std::mem::take(&mut app.couch.keys);
            self.stage.frame(keys, false, &mut |ctx| app.frame(ctx));
        }
    }

    /// A press of a controller button, and the frames it takes to show.
    pub fn press(&mut self, app: &mut SwrcApp, nav: Nav) {
        app.couch.test_presses.push(nav);
        // Its keys, then a few frames to land (and go on past a window's
        // title bar).
        self.frames(app, 10);
    }

    pub fn presses(&mut self, app: &mut SwrcApp, navs: &[Nav]) {
        for n in navs {
            self.press(app, *n);
        }
    }

    /// The words of the widget the controller is on.
    pub fn focused(&self) -> Option<String> {
        self.stage.focus.as_ref().map(|f| f.0.clone())
    }

    pub fn shot(&mut self, app: &mut SwrcApp, name: &str) {
        self.frames(app, 20);
        let Some(out) = self.out.clone() else { return };
        let p = self.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
        let path = out.join(format!("{}_{name}.png", self.tag));
        p.save(&path).unwrap();
        println!("picture: {}", path.display());
    }

    /// Next (the right shoulder) round every control: the words of each
    /// one the controller reached, in order, until it comes round again.
    pub fn round(&mut self, app: &mut SwrcApp) -> Vec<(String, egui::Rect)> {
        let mut seen: Vec<(String, egui::Rect)> = Vec::new();
        let mut ids = Vec::new();
        for _ in 0..80 {
            self.press(app, Nav::Next);
            // Scrolled to, as it takes the focus.
            self.frames(app, 16);
            let id = self.stage.ctx.memory(|m| m.focused());
            if id.is_some() && ids.first() == Some(&id) {
                break;
            }
            ids.push(id);
            seen.push(self.stage.focus.clone().filter(|_| id.is_some()).unwrap_or_else(|| ("(nothing)".into(), egui::Rect::NOTHING)));
        }
        seen
    }

    /// What the controller can't reach on this screen, or reaches off it.
    pub fn audit(&mut self, app: &mut SwrcApp, name: &str) -> Vec<String> {
        self.frames(app, 10);
        let all = self.stage.focusable.clone();
        let seen = self.round(app);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let mut problems = Vec::new();
        for (label, r) in &all {
            if !seen.iter().any(|s| &s.0 == label) {
                problems.push(format!("{name}: {label:?} can't be reached"));
            }
            let _ = r;
        }
        for (label, r) in &seen {
            if label == "(nothing)" {
                problems.push(format!("{name}: a press of Next lands on nothing"));
            } else if !all.iter().any(|a| &a.0 == label) {
                problems.push(format!("{name}: a press of Next lands on {label:?}, which isn't a control"));
            } else if !r.is_positive() {
                problems.push(format!("{name}: the focus is on something not shown ({label:?})"));
            } else if !screen.contains_rect(r.shrink(1.0)) {
                problems.push(format!("{name}: {label:?} is off the screen at {r:?}"));
            }
        }
        println!("{name}: {} controls; reached {:?}", all.len(), seen.iter().map(|s| &s.0).collect::<Vec<_>>());
        for p in &problems {
            println!("  PROBLEM {p}");
        }
        problems
    }
}

/// A library of three games in a test folder: one ready, one not prepared
/// yet, and both of a pair (ready).
pub fn library(tag: &str) -> (PathBuf, Vec<PathBuf>) {
    let root = std::env::temp_dir().join(format!("hp_pad_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let mut v = Vec::new();
    for (name, tid, ready) in [
        ("Animal Crossing New Horizons", "01006f8002326000", true),
        ("Pokemon Scarlet", "0100a3d008c5c000", true),
        ("Pokemon Violet", "01008f6008c5e000", true),
        ("Kirby and the Forgotten Land", "01004d300c5ae000", false),
    ] {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("recomp")).unwrap();
        std::fs::write(dir.join("meta.json"), format!(r#"{{"title_id": "{tid}"}}"#)).unwrap();
        if ready {
            std::fs::write(games::module_path(&dir), b"x").unwrap();
        }
        v.push(dir);
    }
    (root, v)
}

/// Homeport in full screen on that library, as on a Steam Deck, writing
/// no settings.
pub fn couch_app(pad: &mut Pad, games: &[PathBuf]) -> SwrcApp {
    let mut app = SwrcApp::default();
    app.saved_at = Instant::now() + Duration::from_secs(3600);
    app.net_last = Instant::now() + Duration::from_secs(3600);
    app.games = games.iter().map(|g| g.display().to_string()).collect();
    app.library_chosen = true;
    let ctx = pad.stage.ctx.clone();
    app.full_screen(&ctx, true);
    app.couch.kind = Some(Kind::Xbox);
    pad.frames(&mut app, 5);
    app
}

/// Back to the shelf, with nothing open.
pub fn home(app: &mut SwrcApp) {
    app.couch.menus.clear();
    app.couch.screen = Screen::Home;
    app.page = Page::Game;
    (app.picker, app.properties, app.reporting, app.versions, app.confirm_delete) = (None, None, None, None, None);
    (app.link_open, app.online_open, app.profiles_open) = (false, false, false);
    (app.error_notice, app.several, app.library_pick, app.prepare_refusal) = (None, None, None, None);
    app.file_pick = None;
    app.stats_ask = None;
}

pub fn fake_error(app: &mut SwrcApp, folder: &Path) {
    app.error_notice = Some(ErrorNotice {
        explanation: errors::classify("Extract", Some(1), "error: No space left on device"),
        step: "Extract".into(),
        log: "error: No space left on device".into(),
        gpu: None,
        cause: None,
        include_details: false,
        note: None,
        folder: folder.to_path_buf(),
        nsp: String::new(),
    });
}

type Opener = Box<dyn Fn(&mut SwrcApp)>;

/// Every dialog full screen can show, by name, and how it opens.
pub fn dialogs() -> Vec<(&'static str, Opener)> {
    vec![
        ("properties", Box::new(|a: &mut SwrcApp| a.properties = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("report", Box::new(|a: &mut SwrcApp| a.open_report(a.games.first().map(PathBuf::from).unwrap()))),
        ("delete_build", Box::new(|a: &mut SwrcApp| a.confirm_delete = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("versions", Box::new(|a: &mut SwrcApp| a.versions = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("profiles", Box::new(|a: &mut SwrcApp| a.profiles_open = true)),
        ("online", Box::new(|a: &mut SwrcApp| a.online_open = true)),
        ("link", Box::new(|a: &mut SwrcApp| a.link_open = true)),
        ("saves_window", Box::new(|a: &mut SwrcApp| a.picker = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("game_stats", Box::new(|a: &mut SwrcApp| a.stats_ask = Some(StatsAsk { example: false, asking: true }))),
        ("game_stats_example", Box::new(|a: &mut SwrcApp| a.stats_ask = Some(StatsAsk { example: true, asking: true }))),
        ("error", Box::new(|a: &mut SwrcApp| fake_error(a, &a.games.first().map(PathBuf::from).unwrap()))),
        ("several", Box::new(|a: &mut SwrcApp| a.several = Some(a.games.iter().map(|g| (PathBuf::from(g), true)).collect()))),
        ("file_picker", Box::new(|a: &mut SwrcApp| {
            a.nsp = a.games.first().map(PathBuf::from).unwrap().join("x.nsp").display().to_string();
            pick::ask(pick::Target::Game);
        })),
        ("library_pick", Box::new(|a: &mut SwrcApp| a.open_library_pick(PickFor::Library))),
        ("refusal", Box::new(|a: &mut SwrcApp| {
            (a.page, a.couch.screen) = (Page::SetUp, Screen::SetUp);
            a.prepare_refusal = Some("Homeport doesn't support this game yet. Vote for it in #vote-next-game.".into());
        })),
    ]
}

/// Run by hand (a GPU, HOMEPORT_PICTURES and HOMEPORT_TAG): pictures of every
/// screen and dialog at 1280x800 reached with the controller, and what it
/// can't reach.
#[test]
#[ignore]
fn walk_every_screen_with_a_pad() {
    let (root, games) = library("walk");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let mut problems = Vec::new();
    d.shot(&mut app, "01_home");
    d.press(&mut app, Nav::More);
    d.shot(&mut app, "02_more_menu");
    d.press(&mut app, Nav::Back);
    d.press(&mut app, Nav::Menu);
    d.shot(&mut app, "03_main_menu");
    d.press(&mut app, Nav::Back);

    // Set up (Prepare, all steps) of a game not prepared yet.
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    d.frames(&mut app, 5);
    d.shot(&mut app, "04_set_up_top");
    problems.extend(d.audit(&mut app, "set up"));
    for i in 0..6 {
        d.presses(&mut app, &[Nav::Down; 6]);
        d.shot(&mut app, &format!("05_set_up_down_{i}"));
    }
    d.press(&mut app, Nav::Back);
    d.shot(&mut app, "06_after_back_from_set_up");
    home(&mut app);

    // Add a game: a fresh set up.
    app.carry_out(&ctx, Do::AddGame);
    d.shot(&mut app, "07_add_a_game");
    problems.extend(d.audit(&mut app, "add a game"));
    home(&mut app);

    let dialogs = dialogs();
    for (i, (name, open)) in dialogs.iter().enumerate() {
        home(&mut app);
        open(&mut app);
        d.frames(&mut app, 5);
        d.shot(&mut app, &format!("{:02}_{name}", 10 + i));
        problems.extend(d.audit(&mut app, name));
        d.shot(&mut app, &format!("{:02}_{name}_after_round", 10 + i));
        d.press(&mut app, Nav::Back);
        d.frames(&mut app, 5);
        // A dialog over Set up closes; Set up stays.
        let open_still = app.dialog_open() || (app.couch.screen != Screen::Home && *name != "refusal");
        if open_still {
            problems.push(format!("{name}: B doesn't close it"));
        }
    }
    home(&mut app);
    d.press(&mut app, Nav::Saves);
    d.shot(&mut app, "25_saves");
    d.press(&mut app, Nav::More);
    d.shot(&mut app, "26_save_menu");
    d.presses(&mut app, &[Nav::Back, Nav::Back]);
    assert_eq!(app.couch.screen, Screen::Home, "B from Saves");
    (app.running, app.action, app.play_target) = (true, Some(Action::Play), games[0].clone());
    d.shot(&mut app, "27_playing");
    (app.running, app.action) = (false, None);
    home(&mut app);
    app.update_state = UpdateState::Available(updater::Release { version: "9.9.9".into(), notes: "Better things.".into(), files: Vec::new() });
    d.shot(&mut app, "29_home_with_update");
    d.press(&mut app, Nav::Menu);
    d.shot(&mut app, "30_menu_with_update");
    home(&mut app);
    app.carry_out(&ctx, Do::AddGame);
    d.shot(&mut app, "31_set_up_with_update_banner");
    problems.extend(d.audit(&mut app, "set up with update banner"));
    // As in Steam's Game Mode: Homeport's own picker, and no other programs.
    pick::force(true);
    home(&mut app);
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    d.shot(&mut app, "40_game_mode_set_up_guide");
    app.guide = None;
    app.keys = String::new();
    pick::ask(pick::Target::Keys);
    d.frames(&mut app, 5);
    d.press(&mut app, Nav::Down);
    d.shot(&mut app, "41_picker_places");
    app.nsp = root.join("x.nsp").display().to_string();
    home(&mut app);
    pick::ask(pick::Target::Extras);
    d.frames(&mut app, 5);
    d.presses(&mut app, &[Nav::Down, Nav::Down]);
    d.shot(&mut app, "42_picker_folder");
    home(&mut app);
    app.open_report(games[0].clone());
    app.report_done = Some(Ok(root.join("report.zip")));
    d.shot(&mut app, "43_game_mode_report_made");
    home(&mut app);
    fake_error(&mut app, &games[0]);
    d.frames(&mut app, 3);
    app.error_notice.as_mut().unwrap().note = Some("Make a new post in #error-reports and paste it in. Posts are public: check pictures for anything personal.");
    d.shot(&mut app, "44_game_mode_error_reported");
    home(&mut app);
    d.press(&mut app, Nav::More);
    d.shot(&mut app, "45_game_mode_more_menu");
    pick::force(false);
    home(&mut app);
    println!("--- {} problems", problems.len());
    for p in &problems {
        println!("{p}");
    }
    let _ = std::fs::remove_dir_all(&root);
}


/// Every control of every dialog is reached with the controller's Next,
/// on the screen, and never a window's title bar or nothing at all.
#[test]
fn pad_reaches_every_control() {
    let (root, games) = library("reach");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let mut problems = Vec::new();
    for (name, open) in dialogs() {
        home(&mut app);
        open(&mut app);
        d.frames(&mut app, 5);
        problems.extend(d.audit(&mut app, name));
    }
    let _ = std::fs::remove_dir_all(&root);
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Set up with the D-pad alone: down past its text fields to the end, and
/// back up.
#[test]
fn pad_goes_past_text_fields() {
    let (root, games) = library("fields");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    d.frames(&mut app, 5);
    let mut seen = Vec::new();
    for _ in 0..30 {
        d.press(&mut app, Nav::Down);
        seen.push(d.focused().unwrap_or_default());
    }
    for want in ["Got it", "Import this save", "Show log"] {
        assert!(seen.iter().any(|s| s == want), "{want} not reached going down: {seen:?}");
    }
    // Right from a field: its Browse… button.
    for _ in 0..30 {
        d.press(&mut app, Nav::Up);
        if couch::typing(&ctx) {
            break;
        }
    }
    assert!(couch::typing(&ctx), "no text field going up");
    d.press(&mut app, Nav::Right);
    assert_eq!(d.focused().as_deref(), Some("Browse…"));
    d.press(&mut app, Nav::Left);
    assert!(couch::typing(&ctx));
    d.press(&mut app, Nav::Up);
    assert!(!couch::typing(&ctx), "Up stayed in the text field");
    let _ = std::fs::remove_dir_all(&root);
}

/// A on a text field brings up Steam's keyboard (nothing else can type in
/// Game Mode) and types nothing itself.
#[test]
fn pad_a_on_a_text_field_asks_for_the_keyboard() {
    let (root, games) = library("keyboard");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.open_report(games[0].clone());
    d.frames(&mut app, 5);
    for _ in 0..5 {
        if couch::typing(&ctx) {
            break;
        }
        d.press(&mut app, Nav::Next);
    }
    assert!(couch::typing(&ctx), "the report's text field wasn't reached");
    d.press(&mut app, Nav::Ok);
    assert_eq!(app.couch.keyboard_asked, 1);
    assert!(app.report_text.is_empty(), "{:?}", app.report_text);
    assert!(couch::typing(&ctx), "A left the text field");
    let _ = std::fs::remove_dir_all(&root);
}

/// The error and Prepare several dialogs have the controller (it doesn't
/// move the shelf behind them), and B closes each.
#[test]
fn pad_has_the_error_and_several_dialogs() {
    let (root, games) = library("modal");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    for name in ["error", "several", "refusal"] {
        home(&mut app);
        let key = app.couch_key();
        let open = dialogs().into_iter().find(|(n, _)| *n == name).unwrap().1;
        open(&mut app);
        d.frames(&mut app, 5);
        d.presses(&mut app, &[Nav::Right, Nav::Right, Nav::Down]);
        assert_eq!(app.couch_key(), key, "{name}: the shelf moved behind it");
        assert!(d.focused().is_some_and(|f| !f.is_empty()), "{name}: no control has the controller");
        d.press(&mut app, Nav::Back);
        assert!(!app.dialog_open(), "{name}: B didn't close it");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The game stats question: it waits for a playing game and for other
/// dialogs, a held A answers nothing, both answers can be reached, and
/// closing it is no answer. (Its settings are a test's own: gamestats::path.)
#[test]
fn pad_answers_the_game_stats_question() {
    let (root, games) = library("gamestats");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let _ = gamestats::set(false);
    app.stats_on = false;
    // Never over a game, nor over another dialog.
    app.stats_due = true;
    (app.running, app.action) = (true, Some(Action::Play));
    d.frames(&mut app, 5);
    assert!(app.stats_ask.is_none() && app.stats_due);
    (app.running, app.action) = (false, None);
    app.profiles_open = true;
    d.frames(&mut app, 5);
    assert!(app.stats_ask.is_none() && app.stats_due);
    home(&mut app);
    d.frames(&mut app, 5);
    assert!(app.stats_ask.is_some() && !app.stats_due);
    // A game that starts takes it away.
    (app.running, app.action) = (true, Some(Action::Play));
    d.frames(&mut app, 5);
    assert!(app.stats_ask.is_none());
    (app.running, app.action) = (false, None);
    d.frames(&mut app, 5);

    let ask = |app: &mut SwrcApp| app.stats_ask = Some(StatsAsk { example: false, asking: true });
    ask(&mut app);
    d.frames(&mut app, 5);
    d.press(&mut app, Nav::Ok);
    d.press(&mut app, Nav::Ok);
    assert!(!app.stats_on && !gamestats::on(), "A, pressed twice, said yes");
    ask(&mut app);
    d.press(&mut app, Nav::Back);
    assert!(app.stats_ask.is_none() && !gamestats::on(), "closing it is no yes");
    ask(&mut app);
    next_to(&mut d, &mut app, gamestats::SEE);
    d.press(&mut app, Nav::Ok);
    assert!(app.stats_ask.as_ref().is_some_and(|a| a.example));
    assert!(d.stage.nodes.iter().any(|n| n.0.contains("\"mods\": false")), "the example shows");
    next_to(&mut d, &mut app, "Back");
    d.press(&mut app, Nav::Ok);
    next_to(&mut d, &mut app, gamestats::YES);
    d.press(&mut app, Nav::Ok);
    assert!(app.stats_ask.is_none() && app.stats_on && gamestats::on());
    // Off again from the menu, at once; and the question's No.
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::GameStats);
    assert!(!app.stats_on && !gamestats::on() && app.stats_ask.is_none());
    app.carry_out(&ctx, Do::GameStats);
    assert!(app.stats_ask.is_some(), "on only with the question");
    next_to(&mut d, &mut app, gamestats::NO);
    d.press(&mut app, Nav::Ok);
    assert!(app.stats_ask.is_none() && !gamestats::on());
    let _ = std::fs::remove_dir_all(&root);
}

/// Run by hand (a GPU, HOMEPORT_PICTURES and HOMEPORT_TAG): the question,
/// the example and the switch, in full screen and in the window.
#[test]
#[ignore]
fn pictures_of_game_stats() {
    let (root, games) = library("gamestatspics");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.stats_on = false;
    for full in [true, false] {
        if !full {
            app.full_screen(&ctx, false);
        }
        let name = |n: &str| format!("{}_{n}", if full { "full" } else { "window" });
        home(&mut app);
        app.stats_ask = Some(StatsAsk { example: false, asking: true });
        d.frames(&mut app, 5);
        if full {
            next_to(&mut d, &mut app, gamestats::SEE);
        }
        d.shot(&mut app, &name("question"));
        app.stats_ask = Some(StatsAsk { example: true, asking: true });
        d.shot(&mut app, &name("example"));
        app.stats_ask = None;
        if full {
            d.press(&mut app, Nav::Menu);
            for _ in 0..4 {
                d.press(&mut app, Nav::Down);
            }
            d.shot(&mut app, &name("menu"));
        } else {
            app.carry_out(&ctx, Do::AddGame);
            d.frames(&mut app, 5);
            for _ in 0..60 {
                if d.stage.find(gamestats::SEE, None).is_some_and(|r| r.max.y < 780.0) {
                    break;
                }
                let e = vec![
                    egui::Event::PointerMoved(egui::pos2(800.0, 400.0)),
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -40.0), modifiers: Default::default() },
                ];
                d.stage.frame(e, false, &mut |ctx| app.frame(ctx));
                d.frames(&mut app, 3);
            }
            d.shot(&mut app, &name("settings"));
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Presses Next until the controller is on the control whose words contain
/// `label`.
fn next_to(d: &mut Pad, app: &mut SwrcApp, label: &str) {
    let mut seen = Vec::new();
    for _ in 0..40 {
        if d.focused().is_some_and(|f| f.contains(label)) {
            return;
        }
        seen.push(d.focused());
        d.press(app, Nav::Next);
    }
    panic!("{label:?} never reached: {seen:?}; there are {:?}", d.stage.focusable);
}

/// In Game Mode Browse… opens Homeport's own picker: folders and the files
/// it wants (only those), chosen with the controller.
#[test]
fn pad_picks_files_in_homeport() {
    pick::force(true);
    let (root, games) = library("pick");
    let files = root.join("files");
    std::fs::create_dir_all(files.join("Switch stuff")).unwrap();
    for f in ["prod.keys", "notes.txt", "Game.nsp", "Update.nsp"] {
        std::fs::write(files.join(f), b"x").unwrap();
    }
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    app.guide = None;
    // Where the picker starts: beside the current value.
    app.keys = files.join("old.keys").display().to_string();
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Browse…");
    d.press(&mut app, Nav::Ok);
    let p = app.file_pick.as_ref().expect("Homeport's own picker");
    let names: Vec<&str> = p.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Switch stuff", "prod.keys"]);
    next_to(&mut d, &mut app, "      prod.keys");
    let before = (d.focused(), ctx.memory(|m| m.focused()));
    d.press(&mut app, Nav::Ok);
    assert!(app.file_pick.is_none(), "{before:?} -> {:?} {:?}", d.focused(), app.file_pick.as_ref().map(|p| &p.dir));
    assert_eq!(PathBuf::from(&app.keys), files.join("prod.keys"));

    // Updates and DLC: several ticked, then added.
    app.nsp = files.join("Game.nsp").display().to_string();
    pick::ask(pick::Target::Extras);
    d.frames(&mut app, 5);
    for f in ["Game.nsp", "Update.nsp"] {
        next_to(&mut d, &mut app, &format!("      {f}"));
        d.press(&mut app, Nav::Ok);
    }
    next_to(&mut d, &mut app, "Add 2 files");
    d.press(&mut app, Nav::Ok);
    assert_eq!(app.extras.len(), 2, "{:?}", app.extras);

    // A folder: into one, then Use this folder; B closes it unchosen.
    app.save_source = files.join("notes.txt").display().to_string();
    pick::ask(pick::Target::Save);
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "›   Switch stuff");
    d.press(&mut app, Nav::Ok);
    assert_eq!(app.file_pick.as_ref().unwrap().dir.as_deref(), Some(files.join("Switch stuff").as_path()));
    next_to(&mut d, &mut app, "Use this folder");
    d.press(&mut app, Nav::Ok);
    assert_eq!(PathBuf::from(&app.save_source), files.join("Switch stuff"));
    let fonts = app.shared_fonts.clone();
    pick::ask(pick::Target::Fonts);
    d.frames(&mut app, 5);
    assert!(app.file_pick.is_some());
    d.press(&mut app, Nav::Back);
    assert!(app.file_pick.is_none(), "B didn't close the picker");
    assert_eq!(app.shared_fonts, fonts);
    pick::force(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// In Game Mode nothing offers to open another program (a file manager, a
/// browser, the desktop), and guides say select, not click.
#[test]
fn pad_game_mode_opens_no_other_programs() {
    pick::force(true);
    let (root, games) = library("nodesk");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let e = app.blocks.iter().flatten().find(|e| e.folder == games[0]).unwrap().clone();
    let items: Vec<String> = app.game_items(&e).into_iter().map(|i| i.label).collect();
    assert!(!items.iter().any(|i| i == "Open its folder" || i == "Desktop shortcut"), "{items:?}");
    app.properties = Some(games[0].clone());
    d.frames(&mut app, 5);
    assert!(d.stage.find("Open its folder", None).is_none());
    home(&mut app);
    app.open_report(games[0].clone());
    app.report_done = Some(Ok(root.join("report.zip")));
    d.frames(&mut app, 5);
    assert!(d.stage.find("Show the file", None).is_none() && d.stage.find("Open the report page", None).is_none());
    home(&mut app);
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    d.frames(&mut app, 5);
    let words: Vec<&String> = d.stage.nodes.iter().map(|n| &n.0).filter(|w| w.contains("Find automatically")).collect();
    assert!(words.iter().any(|w| w.contains("select")), "{words:?}");
    assert!(!words.iter().any(|w| w.contains("click")), "{words:?}");
    assert!(d.stage.find("Desktop shortcut", None).is_none());
    pick::force(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// In Game Mode, Advanced > Add a mod folder… opens Homeport's own picker
/// (the system one can't be reached there) and Open mods folder is left out;
/// the folder chosen is copied in as a mod.
#[test]
fn pad_adds_a_mod_with_homeports_picker() {
    pick::force(true);
    let (root, games) = library("modpick");
    let src = root.join("files").join("Bigger Text");
    std::fs::create_dir_all(src.join("romfs")).unwrap();
    std::fs::write(src.join("romfs").join("a.txt"), b"x").unwrap();
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[0].clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Advanced");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Add a mod folder");
    assert!(d.stage.find("Open mods folder", None).is_none(), "a file manager offered in Game Mode");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 2);
    assert_eq!(app.file_pick.as_ref().map(|p| p.target), Some(pick::Target::ModFolder));
    app.file_pick = None;
    app.picked(pick::Target::ModFolder, vec![src.clone()]);
    for _ in 0..200 {
        if app.mods_adding.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        d.frames(&mut app, 1);
    }
    assert!(mods::list(&games[0]).iter().any(|m| m.name == "Bigger Text"), "{}", app.mods_note);
    pick::force(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// A mod's "Delete?" question belongs to its game: B closes it, and on
/// another game's page (which has a mod of the same name) it isn't asked,
/// nothing is deleted there and the first game's note isn't shown.
#[test]
fn pad_mod_removal_stays_with_its_game() {
    let shows = |d: &Pad, words: &str| d.stage.nodes.iter().any(|n| n.0.contains(words) && n.2);
    pick::force(true);
    let (root, games) = library("modremove");
    for g in &games[..2] {
        let m = mods::dir(g).join("60fps").join("romfs");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join("a.txt"), b"x").unwrap();
    }
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[0].clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Advanced");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Remove");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 3);
    assert!(shows(&d, "Delete the mod 60fps"), "no question asked");
    assert!(app.dialog_open(), "the question isn't a dialog: B would leave the page");
    d.press(&mut app, Nav::Back);
    d.frames(&mut app, 3);
    assert!(app.mods_remove.is_none() && !shows(&d, "Delete the mod 60fps"), "B didn't close the question");
    assert!(shows(&d, "Advanced"), "B left the game's page");
    // Asked again, then the player goes to the other game.
    next_to(&mut d, &mut app, "Remove");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 3);
    assert!(app.mods_remove.is_some());
    app.mods_say(&games[0], "Removed something.".into());
    home(&mut app);
    app.carry_out(&ctx, Do::SetUp(games[1].clone()));
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Advanced");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    assert!(!shows(&d, "Delete the mod 60fps"), "the first game's question shown on another game");
    assert!(app.mods_remove.is_none() && !app.dialog_open());
    assert!(!shows(&d, "Removed something"), "the first game's note shown on another game");
    assert!(mods::list(&games[1]).iter().any(|m| m.name == "60fps") && mods::list(&games[0]).iter().any(|m| m.name == "60fps"));
    pick::force(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// Left and Right on a filled text field go straight on (a path is long);
/// after A (typing) they move its cursor, until its end, then go on. Enter
/// from Steam's keyboard ends the typing and asks the keyboard to close.
#[test]
fn pad_left_right_move_the_cursor_then_leave() {
    let (root, games) = library("cursor");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    app.guide = None;
    app.keys = "abc".into();
    d.frames(&mut app, 5);
    while !couch::typing(&ctx) {
        d.press(&mut app, Nav::Next);
    }
    let id = ctx.memory(|m| m.focused()).unwrap();
    d.press(&mut app, Nav::Right);
    assert_eq!(d.focused().as_deref(), Some("Browse…"), "Right didn't go straight on");
    d.press(&mut app, Nav::Left);
    assert_eq!(ctx.memory(|m| m.focused()), Some(id));
    // Typing.
    d.press(&mut app, Nav::Ok);
    assert_eq!(app.couch.keyboard_asked, 1);
    let at = |ctx: &egui::Context| egui::text_edit::TextEditState::load(ctx, id).and_then(|s| s.cursor.char_range()).map(|r| r.primary.index);
    let end = at(&ctx);
    d.press(&mut app, Nav::Left);
    assert!(couch::typing(&ctx), "Left left the field being typed in");
    assert!(at(&ctx) < end, "Left didn't move the cursor: {:?} {:?}", at(&ctx), end);
    d.press(&mut app, Nav::Right);
    assert!(couch::typing(&ctx), "Right left the field before the end");
    // Steam's keyboard sends Enter: done.
    let enter = |pressed| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
    d.stage.frame(vec![enter(true), enter(false)], false, &mut |c| app.frame(c));
    d.frames(&mut app, 3);
    assert_eq!(app.couch.keyboard_closed, 1);
    let _ = std::fs::remove_dir_all(&root);
}


/// The file picker with the D-pad: every row of a long list, the first row
/// after a folder opens, and back on Browse… when it closes.
#[test]
fn pad_picker_rows_and_focus() {
    pick::force(true);
    let (root, games) = library("rows");
    let files = root.join("many");
    for i in 0..30 {
        std::fs::create_dir_all(files.join(format!("folder {i:02}")).join("inner")).unwrap();
    }
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    app.guide = None;
    app.save_source = files.join("x").display().to_string();
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Browse…");
    // The save folder's Browse… (the third).
    for _ in 0..2 {
        d.press(&mut app, Nav::Next);
        next_to(&mut d, &mut app, "Browse…");
    }
    let browse = ctx.memory(|m| m.focused());
    d.press(&mut app, Nav::Ok);
    assert_eq!(app.file_pick.as_ref().map(|p| p.target), Some(pick::Target::Save));
    d.frames(&mut app, 3);
    assert_eq!(d.focused().as_deref(), Some("›   folder 00"), "not on the first row");
    for i in 1..30 {
        d.press(&mut app, Nav::Down);
        assert_eq!(d.focused(), Some(format!("›   folder {i:02}")), "Down lost the list");
    }
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 3);
    assert_eq!(d.focused().as_deref(), Some("›   inner"), "not on the opened folder's first row");
    d.press(&mut app, Nav::Back);
    d.frames(&mut app, 3);
    assert!(app.file_pick.is_none());
    assert_eq!(ctx.memory(|m| m.focused()), browse, "not back on Browse…");
    pick::force(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// The window at a Steam Deck's 1280x800 at 2.1x (its picture): the game list still has
/// room between its filter and the dock.
#[test]
fn window_list_shows_on_a_short_screen() {
    let (root, games) = library("short");
    let mut stage = pictures::Stage::without_gpu((1280, 800), 2.1);
    look::install(&stage.ctx);
    stage.ctx.enable_accesskit();
    let mut app = SwrcApp::default();
    app.saved_at = Instant::now() + Duration::from_secs(3600);
    app.net_last = Instant::now() + Duration::from_secs(3600);
    app.games = games.iter().map(|g| g.display().to_string()).collect();
    app.library_chosen = true;
    for _ in 0..10 {
        stage.frame(vec![], false, &mut |c| app.frame(c));
    }
    // The list's rows draw themselves (no labels to find): the window is
    // tall enough in points for it beside the brand and the dock (about
    // 350 points together), and its first heading is in place.
    let tall = stage.ctx.content_rect().height();
    assert!(tall >= 600.0, "{tall} points high: no room for the game list under the dock");
    let filter = stage.nodes.iter().find(|n| n.0 == "All games").map(|n| n.1).unwrap();
    let shown = stage.nodes.iter().any(|(l, r, _)| l == "Also works with" && r.top() > filter.bottom() && r.bottom() < tall - 250.0);
    assert!(shown, "no room for the game list: {:?}", stage.nodes.iter().map(|n| (&n.0, n.1)).collect::<Vec<_>>());
    let _ = std::fs::remove_dir_all(&root);
}

/// Play from full screen after Add a game (which empties the working
/// folder) still plays the prepared game; Add a prepared game says what it
/// added where it can be seen.
#[test]
fn play_after_add_a_game() {
    let (root, games) = library("play");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::AddGame);
    assert!(app.output.trim().is_empty());
    app.play_target = games[0].clone();
    match app.commands(Action::Play) {
        Err(e) => assert!(!e.contains("working folder"), "{e}"),
        Ok(_) => {}
    }
    let fresh = root.join("more");
    std::fs::create_dir_all(fresh.join("New game").join("recomp")).unwrap();
    std::fs::write(fresh.join("New game").join("meta.json"), r#"{"title_id": "0100f2c0115b6000"}"#).unwrap();
    std::fs::write(games::module_path(&fresh.join("New game")), b"x").unwrap();
    app.add_prepared_games(fresh);
    assert!(app.said.as_ref().is_some_and(|s| s.0.contains("Added 1 prepared game")), "{:?}", app.said);
    let _ = std::fs::remove_dir_all(&root);
}

/// A mouse tooltip goes as soon as the controller is used.
#[test]
fn pad_press_hides_the_mouse_tooltip() {
    let (root, games) = library("tip");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Add a prepared game");
    let at = d.stage.find("Add a prepared game…", None).unwrap().center();
    let tip = |d: &Pad| d.stage.ctx.memory(|m| m.areas().visible_layer_ids().iter().any(|l| l.order == egui::Order::Tooltip));
    d.stage.frame(vec![egui::Event::PointerMoved(at)], false, &mut |c| app.frame(c));
    for _ in 0..60 {
        d.stage.frame(vec![], false, &mut |c| app.frame(c));
    }
    assert!(tip(&d), "no tooltip to begin with");
    // Away and back, the page staying where it is under the mouse.
    d.presses(&mut app, &[Nav::Prev, Nav::Next]);
    d.frames(&mut app, 40);
    assert!(!tip(&d), "the tooltip stayed after a pad press");
    let _ = std::fs::remove_dir_all(&root);
}

/// The controller on a collapsing header (Advanced) shows its ring.
#[test]
fn pad_rings_a_collapsing_header() {
    let (root, games) = library("ring");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.carry_out(&ctx, Do::SetUp(games[0].clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Advanced");
    couch::RINGED.with(|c| c.set(None));
    d.frames(&mut app, 2);
    assert_eq!(couch::RINGED.with(|c| c.get()), ctx.memory(|m| m.focused()), "no ring on Advanced");
    let _ = std::fs::remove_dir_all(&root);
}

/// The game stopped: the window says which file was missing, from swrc's
/// own error line.
#[test]
fn game_stopped_names_the_missing_file() {
    let (root, games) = library("stopped");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    app.log = "[start] something\nerror: missing game file /games/Kirby/recomp/swrc_image.bin: No such file or directory (os error 2) (prepare the game again)\n".into();
    app.show_error("Play", Some(1), "");
    d.frames(&mut app, 5);
    assert!(d.stage.nodes.iter().any(|n| n.0 == "The game stopped unexpectedly."));
    assert!(d.stage.nodes.iter().any(|n| n.0.starts_with("missing game file") && n.0.contains("swrc_image.bin")), "the missing file isn't named");
    let _ = std::fs::remove_dir_all(&root);
}

/// Kingdom Hearts (a title of several programs): its menu offers Start
/// with…, full screen shows the choices as a menu, and choosing one makes
/// Play start that game directly. Other games have no such item.
#[test]
fn pad_start_with_for_a_collection() {
    let (root, mut games) = library("startwith");
    let kh = root.join("Kingdom Hearts");
    std::fs::create_dir_all(kh.join("recomp")).unwrap();
    std::fs::write(kh.join("meta.json"), r#"{"title_id": "010090c022978000"}"#).unwrap();
    std::fs::write(games::module_path(&kh), b"x").unwrap();
    std::fs::write(kh.join("romfs.bin"), b"x").unwrap();
    std::fs::create_dir_all(kh.join("fonts")).unwrap();
    std::fs::write(kh.join("fonts").join("a.bfttf"), b"x").unwrap();
    for n in [1, 3] {
        let (module, romfs) = start::paths(&kh, n);
        std::fs::create_dir_all(module.parent().unwrap()).unwrap();
        std::fs::write(module, b"x").unwrap();
        std::fs::write(romfs, b"x").unwrap();
    }
    games.push(kh.clone());
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let entry = |app: &SwrcApp, f: &Path| app.blocks.iter().flatten().find(|e| e.folder == f).unwrap().clone();
    let items: Vec<String> = app.game_items(&entry(&app, &games[0])).into_iter().map(|i| i.label).collect();
    assert!(!items.iter().any(|i| i.starts_with("Start with")), "{items:?}");
    let items = app.game_items(&entry(&app, &kh));
    let item = items.iter().find(|i| i.label.starts_with("Start with")).expect("Start with in Kingdom Hearts' menu");
    assert_eq!(item.label, "Start with: The collection's menu…");
    app.carry_out(&ctx, item.what.clone());
    d.frames(&mut app, 5);
    let menu = app.couch.menus.last().expect("a menu");
    let labels: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
    assert_eq!(labels[0], "The collection's menu   ·   now");
    assert_eq!(menu.items.iter().filter(|i| i.on).count(), 3, "the menu, KH1 and KH2 are prepared: {labels:?}");
    let kh2 = menu.items.iter().find(|i| i.label == "Kingdom Hearts II Final Mix").unwrap().what.clone();
    app.carry_out(&ctx, kh2);
    assert!(app.couch.menus.is_empty());
    assert_eq!(start::chosen(&kh), 3);
    let slot = games::Slots::load(&kh).slots[0].clone();
    let args: Vec<String> = games::play_args(&kh, &slot).unwrap().into_iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert!(after("--module").ends_with(&format!("programs/3/recomp/{}", crate::module_file_name())), "{args:?}");
    assert!(after("--romfs").ends_with("programs/3/romfs.bin"), "{args:?}");
    // The menu again: the launcher's own module and RomFS, as before.
    start::choose(&kh, 0).unwrap();
    let args: Vec<String> = games::play_args(&kh, &slot).unwrap().into_iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
    assert!(args.iter().any(|a| a.ends_with("Kingdom Hearts/romfs.bin")) && !args.iter().any(|a| a.contains("programs/")), "{args:?}");
    // The window (no full screen): a dialog with the choices.
    app.full_screen(&ctx, false);
    app.carry_out(&ctx, Do::StartWith(kh.clone()));
    assert_eq!(app.start_with.as_deref(), Some(kh.as_path()));
    d.frames(&mut app, 5);
    assert!(d.stage.find("Kingdom Hearts II Final Mix", None).is_some());
    let _ = std::fs::remove_dir_all(&root);
}
