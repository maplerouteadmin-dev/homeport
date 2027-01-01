//! Full screen with a controller only, at a Steam Deck's 1280x800: every
//! screen and dialog walked with pad presses, never a mouse or keys.

use super::*;
use couch::{Do, Screen};
use pad::{Kind, Nav};

thread_local! {
    static MISSED: std::cell::RefCell<std::collections::BTreeSet<String>> = Default::default();
}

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
        // Words drawn in English that the language has (a place that
        // doesn't look them up): listed by pictures_in_languages.
        if crate::i18n::current().is_some() {
            let english = |t: &str| [" the ", " your ", " you ", " is ", " to ", " and "].iter().any(|w| format!(" {} ", t.to_lowercase()).contains(w));
            let missed: Vec<String> = self
                .stage
                .texts
                .iter()
                .filter(|t| crate::i18n::words(t) != **t || english(t))
                .map(|t| if crate::i18n::words(t) != *t { t.clone() } else { format!("(no words) {t}") })
                .collect();
            MISSED.with(|m| m.borrow_mut().extend(missed.into_iter().map(|t| format!("{name}: {t}"))));
        }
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
    app.amiibo.open = false;
    (app.error_notice, app.several, app.library_pick, app.prepare_refusal) = (None, None, None, None);
    app.file_pick = None;
    app.stats_ask = None;
    (app.discord_open, app.discord_offer, app.whats_new) = (false, false, false);
}

pub fn fake_error(app: &mut SwrcApp, folder: &Path) {
    app.error_notice = Some(ErrorNotice {
        advice: crate::advice::advise("Extract", Some(1), "error: No space left on device", &Default::default(), crate::advice::Platform::Windows),
        exit: Some(1),
        reason: errors::reason("Extract", Some(1), "error: No space left on device"),
        step: "Extract".into(),
        log: "error: No space left on device".into(),
        gpu: None,
        cause: None,
        include_details: false,
        note: None,
        folder: folder.to_path_buf(),
        nsp: String::new(),
        full_log: "error: No space left on device".into(),
        played_minutes: None,
        game_folder: folder.to_path_buf(),
        log_preview: None,
        log_sent: None,
        support: "K7Q2MX".into(),
    });
}

type Opener = Box<dyn Fn(&mut SwrcApp)>;

/// The words on screen now.
fn says(d: &Pad, words: &str) -> bool {
    d.stage.nodes.iter().any(|n| n.0.contains(words))
}

/// How many of the flow's windows are open.
fn flow_windows(app: &SwrcApp) -> usize {
    [app.library_pick.is_some(), app.whats_new, app.stats_ask.is_some(), app.discord_open].iter().filter(|x| **x).count()
}

/// The page as it is with a code, and linked (no server in tests).
fn discord_states() -> (discordlink::Live, discordlink::Live) {
    let code = discordlink::Live { code: Some(("K7QM-2XPD".into(), Instant::now() + Duration::from_secs(590))), ..Default::default() };
    let device = |label: &str, homeport: &str, this| discordlink::Device { label: label.into(), homeport: homeport.into(), this };
    let devices = vec![device("Windows PC", "0.4.11", true), device("Steam Deck", "0.4.11", false), device("Windows PC 2", "0.4.10", false)];
    let linked = discordlink::Live { status: Some(discordlink::Status { linked: true, label: "Windows PC".into(), notify: true, devices }), ..Default::default() };
    (code, linked)
}

/// What Homeport asks after an update comes one step at a time, each says
/// where it is, each can be skipped, and none comes back; the Discord
/// offers (the step, the card, the error screen) are made once and never
/// to the linked. (One test: they share the test's own settings files.)
#[test]
fn pad_walks_the_welcome_steps_and_the_discord_offers() {
    use flow::Step;
    let (root, games) = library("welcome");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    discordlink::start_over();
    let _ = gamestats::set(false);
    // (As if never asked: the question's own file is the test's.)
    app.stats_on = false;
    app.flow = flow::Flow::of(vec![Step::WhatsNew, Step::Stats, Step::Discord]);
    app.flow.news = flow::NEWS[0].1.to_vec();
    // Never over a game or a menu.
    (app.running, app.action) = (true, Some(Action::Play));
    d.frames(&mut app, 5);
    assert_eq!(flow_windows(&app), 0);
    (app.running, app.action) = (false, None);
    d.press(&mut app, Nav::Menu);
    assert_eq!(flow_windows(&app), 0, "over the menu");
    home(&mut app);
    d.frames(&mut app, 5);
    // 1: what's new.
    assert!(app.whats_new && flow_windows(&app) == 1 && says(&d, "Step 1 of 3"), "{:?}", d.stage.nodes);
    next_to(&mut d, &mut app, "Next");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    // 2: the game stats question, with its own words and both answers.
    assert!(app.stats_ask.is_some() && flow_windows(&app) == 1 && says(&d, "Step 2 of 3"));
    assert!(says(&d, gamestats::QUESTION) && says(&d, gamestats::NEVER) && says(&d, gamestats::YES) && says(&d, gamestats::NO));
    // Skipped (Back): no answer, as before.
    d.press(&mut app, Nav::Back);
    assert!(!gamestats::on() && !app.stats_on);
    d.frames(&mut app, 5);
    // 3: Discord, what the player gets first; without game stats it says so.
    assert!(app.discord_open && app.discord_offer && flow_windows(&app) == 1 && says(&d, "Step 3 of 3"));
    assert!(says(&d, discordlink::BENEFITS[0]) && says(&d, discordlink::PRIVACY) && says(&d, discordlink::NEEDS_STATS));
    assert!(discordlink::offer_due(), "not answered while it shows");
    next_to(&mut d, &mut app, discordlink::NO);
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    assert!(!app.discord_open && flow_windows(&app) == 0 && app.flow.now().is_none());
    assert!(!discordlink::offer_due(), "no is kept");
    assert_eq!(flow::seen().as_deref(), Some(updater::VERSION));
    // The next start owes nothing.
    assert!(flow::plan(true, flow::seen().as_deref(), updater::VERSION, false, discordlink::offer_due()).is_empty());

    // The page, from the menu: a step for each state, B closes it.
    let ctx = d.stage.ctx.clone();
    app.stats_on = true;
    app.discord_open = true;
    d.frames(&mut app, 5);
    assert!(says(&d, discordlink::LINK) && !says(&d, "Step ") && !says(&d, discordlink::NO), "opened by the player: no step, no No");
    let (code, linked) = discord_states();
    discordlink::show(code);
    d.frames(&mut app, 5);
    assert!(says(&d, "K7QM-2XPD") && says(&d, "Copy code") && says(&d, "Open Discord") && says(&d, "/link K7QM-2XPD in #link-your-homeport"));
    discordlink::show(linked);
    d.frames(&mut app, 5);
    assert!(says(&d, "This device is linked as Windows PC") && says(&d, "Notify me when my problem is fixed") && says(&d, "Unlink this device"));
    assert!(says(&d, "Steam Deck · Homeport 0.4.11") && says(&d, "(this device)"));
    next_to(&mut d, &mut app, "Unlink this device");
    d.press(&mut app, Nav::Back);
    assert!(!app.discord_open && !app.dialog_open());

    // The error screen offers it to those not linked, and only to them.
    fake_error(&mut app, &games[0]);
    d.frames(&mut app, 5);
    assert!(!says(&d, discordlink::OFFER), "linked: no offer");
    discordlink::show(discordlink::Live::default());
    d.frames(&mut app, 5);
    assert!(says(&d, discordlink::OFFER));
    next_to(&mut d, &mut app, discordlink::OFFER_BUTTON);
    d.press(&mut app, Nav::Ok);
    assert!(app.discord_open);
    home(&mut app);

    // The card: after the first prepared game, once, with No first.
    assert!(!app.discord_card && !discordlink::card_due());
    app.prepared(games[0].clone());
    assert!(app.discord_card);
    home(&mut app);
    d.frames(&mut app, 10);
    let menu = app.couch.menus.last().map(|m| m.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>());
    assert_eq!(menu, Some(vec![discordlink::NO.to_owned(), discordlink::OFFER_BUTTON.to_owned()]));
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    assert!(app.couch.menus.is_empty() && !app.discord_open && !app.discord_card && !discordlink::card_due());
    // A second game doesn't bring it back.
    app.prepared(games[1].clone());
    home(&mut app);
    d.frames(&mut app, 10);
    assert!(!app.discord_card && app.couch.menus.is_empty());
    // The menu always has the page.
    app.carry_out(&ctx, Do::Discord);
    assert!(app.discord_open);
    discordlink::start_over();
    let _ = std::fs::remove_dir_all(&root);
}

/// Run by hand (a GPU, HOMEPORT_PICTURES and HOMEPORT_TAG): the welcome
/// steps, the Discord page at each step, and the offers, in full screen
/// and in the window.
#[test]
#[ignore]
fn pictures_of_the_welcome_flow_and_discord() {
    use flow::Step;
    let (root, games) = library("welcomepics");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let (code, linked) = discord_states();
    for full in [true, false] {
        if !full {
            app.full_screen(&ctx, false);
        }
        let name = |n: &str| format!("{}_{n}", if full { "full" } else { "window" });
        // A first start: library, game stats, Discord.
        discordlink::start_over();
        let _ = gamestats::set(false);
        app.stats_on = false;
        home(&mut app);
        app.library_chosen = false;
        app.flow = flow::Flow::of(vec![Step::Library, Step::Stats, Step::Discord]);
        d.shot(&mut app, &name("first_1_library"));
        app.library_pick = None;
        app.library_chosen = true;
        d.shot(&mut app, &name("first_2_game_stats"));
        let words = app.set_stats(true);
        app.say(words);
        app.stats_ask = None;
        d.frames(&mut app, 400);
        d.shot(&mut app, &name("first_3_discord"));
        discordlink::show(code.clone());
        d.shot(&mut app, &name("first_3_discord_code"));
        discordlink::show(linked.clone());
        d.shot(&mut app, &name("first_3_discord_linked"));
        home(&mut app);
        // After an update: what's new, then what wasn't answered yet.
        discordlink::start_over();
        app.flow = flow::Flow::of(vec![Step::WhatsNew, Step::Discord]);
        app.flow.news = flow::NEWS[0].1.to_vec();
        d.shot(&mut app, &name("update_1_whats_new"));
        app.whats_new = false;
        d.shot(&mut app, &name("update_2_discord"));
        home(&mut app);
        d.frames(&mut app, 5);
        // The page opened by the player, the offers.
        discordlink::start_over();
        app.flow = flow::Flow::default();
        app.discord_open = true;
        d.shot(&mut app, &name("page"));
        home(&mut app);
        fake_error(&mut app, &games[0]);
        d.shot(&mut app, &name("error_offer"));
        home(&mut app);
        app.prepared(games[0].clone());
        home(&mut app);
        d.frames(&mut app, 400);
        d.shot(&mut app, &name("card_after_first_game"));
        app.discord_card = false;
        home(&mut app);
        if full {
            d.press(&mut app, Nav::Menu);
            for _ in 0..12 {
                if d.focused().is_some_and(|f| f.contains("Discord")) {
                    break;
                }
                d.press(&mut app, Nav::Down);
            }
            d.shot(&mut app, &name("menu"));
        } else {
            d.shot(&mut app, &name("dock"));
        }
        home(&mut app);
    }
    discordlink::start_over();
    let _ = gamestats::set(false);
    let _ = std::fs::remove_dir_all(&root);
}

/// Every dialog full screen can show, by name, and how it opens.
pub fn dialogs() -> Vec<(&'static str, Opener)> {
    vec![
        ("properties", Box::new(|a: &mut SwrcApp| a.properties = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("report", Box::new(|a: &mut SwrcApp| a.open_report(a.games.first().map(PathBuf::from).unwrap()))),
        ("report_send_ask", Box::new(|a: &mut SwrcApp| {
            a.open_report(a.games.first().map(PathBuf::from).unwrap());
            a.report_send = Some(ReportSend::Ask {
                zip: PathBuf::from("r.zip"),
                files: vec![("report.txt".into(), 900), ("last_run.log".into(), 420_000), ("marked/1/save/0/main.sav".into(), 4096)],
                with_save: false,
                fresh: 4,
            });
        })),
        ("report_sent", Box::new(|a: &mut SwrcApp| {
            a.open_report(a.games.first().map(PathBuf::from).unwrap());
            a.report_send = Some(ReportSend::Sent("HP-7K3Q".into(), 4));
        })),
        ("delete_build", Box::new(|a: &mut SwrcApp| a.confirm_delete = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("versions", Box::new(|a: &mut SwrcApp| a.versions = Some(a.games.first().map(PathBuf::from).unwrap()))),
        ("profiles", Box::new(|a: &mut SwrcApp| a.profiles_open = true)),
        ("amiibo", Box::new(|a: &mut SwrcApp| {
            a.amiibo.dir = Some(amiibo_folder("dialogs"));
            a.open_amiibo();
        })),
        ("online", Box::new(|a: &mut SwrcApp| a.online_open = true)),
        ("link", Box::new(|a: &mut SwrcApp| a.link_open = true)),
        ("discord", Box::new(|a: &mut SwrcApp| a.discord_open = true)),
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
            a.prepare_refusal = Some("Homeport doesn't support this game yet. Ask for it on our Discord in #game-requests. #supported-games lists every game Homeport can prepare.".into());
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
    app.update_state = UpdateState::Available(updater::Release { version: "9.9.9".into(), notes: "Better things.".into(), files: Vec::new(), min_version: None });
    d.shot(&mut app, "29_home_with_update");
    // The card it opens with: B leaves it to the menu.
    d.press(&mut app, Nav::Back);
    d.press(&mut app, Nav::Menu);
    d.shot(&mut app, "30_menu_with_update");
    home(&mut app);
    app.carry_out(&ctx, Do::AddGame);
    d.shot(&mut app, "31_set_up_with_update_banner");
    problems.extend(d.audit(&mut app, "set up with update banner"));
    // The update didn't go in: a card with Try again, and the menu has it too.
    app.update_state = UpdateState::NotInstalled("nothing was changed".into(), updater::Release { version: "9.9.9".into(), notes: String::new(), files: Vec::new(), min_version: None });
    d.shot(&mut app, "32_set_up_with_failed_update");
    problems.extend(d.audit(&mut app, "set up with failed update"));
    home(&mut app);
    d.press(&mut app, Nav::Menu);
    assert!(app.couch.menus[0].items.iter().any(|i| i.what == Do::InstallUpdate));
    // While a game is prepared: Cancel on the page, Stop preparing in the menu.
    app.update_state = UpdateState::Off;
    (app.running, app.action, app.job_folder) = (true, Some(Action::Prepare), games[1].clone());
    app.carry_out(&ctx, Do::SetUp(games[3].clone()));
    d.shot(&mut app, "33_set_up_while_preparing");
    problems.extend(d.audit(&mut app, "set up while preparing"));
    home(&mut app);
    d.press(&mut app, Nav::Menu);
    d.shot(&mut app, "34_menu_while_preparing");
    assert!(app.couch.menus[0].items.iter().any(|i| i.what == Do::StopPreparing));
    app.carry_out(&ctx, Do::StopPreparing);
    assert!(app.job_stop.load(std::sync::atomic::Ordering::SeqCst));
    (app.running, app.action) = (false, None);
    // A Prepare that failed: its report is about that game, not the last one
    // played.
    app.play_target = games[0].clone();
    app.problem = Some(crate::Problem { folder: games[1].clone(), played: false, text: "It stopped.".into() });
    home(&mut app);
    d.press(&mut app, Nav::Menu);
    assert!(app.couch.menus[0].items.iter().any(|i| i.what == Do::Report(games[1].clone())));
    app.problem = None;
    home(&mut app);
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
    for want in ["Got it", "Choose a save (folder or .zip)…", "Show log"] {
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
    // Step 4's button for a save (a folder or .zip).
    next_to(&mut d, &mut app, "Choose a save (folder or .zip)…");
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
    assert_eq!(ctx.memory(|m| m.focused()), browse, "not back on Choose a save");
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

/// Dragon Quest Monsters' 60 fps: shown under Advanced, off, with a line
/// saying this computer may not hold it when the measurement said so.
#[test]
fn dqm_sixty_shows_a_caution_when_this_pc_is_too_slow() {
    const LABEL: &str = "60 fps (experimental)";
    let (root, mut games) = library("sixtydqm");
    crate::sixty::tests::settings_in(&root);
    let dqm = root.join("Dragon Quest Monsters The Withered World");
    std::fs::create_dir_all(dqm.join("recomp")).unwrap();
    std::fs::write(dqm.join("meta.json"), r#"{"title_id": "01000f1021fb0000"}"#).unwrap();
    std::fs::write(games::module_path(&dqm), b"x").unwrap();
    std::fs::create_dir_all(dqm.join("fonts")).unwrap();
    std::fs::write(dqm.join("fonts").join("a.bfttf"), b"x").unwrap();
    games.push(dqm.clone());
    // Measured at 30 on this computer: 60 wouldn't hold.
    crate::sixty::tests::measure("Test CPU | Test GPU", env!("CARGO_PKG_VERSION"), 17.0);
    let from = root.join("settings").join("fps60").join("01004d300c5ae000.json");
    std::fs::rename(&from, from.with_file_name("01000f1021fb0000.json")).unwrap();
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.full_screen(&ctx, false);
    d.stage.set_size((1280, 1900));
    app.carry_out(&ctx, Do::SetUp(dqm.clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    if d.stage.find(LABEL, None).is_none() {
        let at = d.stage.find("Advanced", None).expect("no Advanced").center();
        for events in pictures::Stage::click_events(at) {
            d.stage.frame(events, false, &mut |ctx| app.frame(ctx));
        }
        d.frames(&mut app, 5);
    }
    assert!(d.stage.find(LABEL, None).is_some(), "60 fps isn't shown");
    assert!(d.stage.texts.iter().any(|t| t.contains("may not stay at 60")), "no caution");
    assert!(!sixty::on(&dqm), "on by default");
    d.shot(&mut app, "sixty_dqm_caution");
    let slot = games::Slots::load(&dqm).slots[0].clone();
    assert!(!games::play_args(&dqm, &slot).unwrap().iter().any(|a| a == "--fps60"));
    sixty::set(&dqm, true).unwrap();
    assert!(games::play_args(&dqm, &slot).unwrap().iter().any(|a| a == "--fps60"));
    d.stage.set_size((1280, 800));
    let _ = std::fs::remove_dir_all(&root);
}

/// Kirby and the Forgotten Land's 60 fps, under Advanced on the game's page:
/// off to begin with, reached and switched with a controller, given to
/// `swrc run` while it is on. Other games don't have it. (With
/// HOMEPORT_PICTURES=folder: pictures of both screens.)
#[test]
fn pad_switches_kirbys_sixty() {
    const LABEL: &str = "60 fps (experimental)";
    let (root, games) = library("sixty");
    // (The setting is kept in the settings folder: a test one.)
    crate::sixty::tests::settings_in(&root);
    let kirby = games.iter().find(|g| g.ends_with("Kirby and the Forgotten Land")).unwrap().clone();
    std::fs::write(games::module_path(&kirby), b"x").unwrap();
    std::fs::create_dir_all(kirby.join("fonts")).unwrap();
    std::fs::write(kirby.join("fonts").join("a.bfttf"), b"x").unwrap();
    let given = |f: &Path| {
        let slot = games::Slots::load(f).slots[0].clone();
        games::play_args(f, &slot).unwrap().iter().filter(|a| *a == "--fps60").count()
    };
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let open = |d: &mut Pad, app: &mut SwrcApp, f: &Path| {
        app.carry_out(&ctx, Do::SetUp(f.to_path_buf()));
        app.guide = None;
        d.frames(app, 5);
        next_to(d, app, "Advanced");
        d.press(app, Nav::Ok);
        d.frames(app, 5);
    };
    assert_eq!(given(&kirby), 0, "on without being asked");
    open(&mut d, &mut app, &kirby);
    next_to(&mut d, &mut app, LABEL);
    d.shot(&mut app, "sixty_controller_off");
    d.press(&mut app, Nav::Ok);
    assert!(sixty::on(&kirby));
    assert_eq!(given(&kirby), 1);
    d.shot(&mut app, "sixty_controller_on");
    // The window has the same switch, clicked with a mouse (tall enough here
    // to show the whole page).
    app.full_screen(&ctx, false);
    d.stage.set_size((1280, 1900));
    app.carry_out(&ctx, Do::SetUp(kirby.clone()));
    app.guide = None;
    let click = |d: &mut Pad, app: &mut SwrcApp, label: &str| {
        d.frames(app, 5);
        let at = d.stage.find(label, None).unwrap_or_else(|| panic!("no {label:?} in the window")).center();
        for events in pictures::Stage::click_events(at) {
            d.stage.frame(events, false, &mut |ctx| app.frame(ctx));
        }
        d.frames(app, 5);
    };
    d.frames(&mut app, 5);
    if d.stage.find(LABEL, None).is_none() {
        click(&mut d, &mut app, "Advanced");
    }
    d.shot(&mut app, "sixty_window_on");
    click(&mut d, &mut app, LABEL);
    assert!(!sixty::on(&kirby));
    assert_eq!(given(&kirby), 0);
    d.stage.set_size((1280, 800));
    app.full_screen(&ctx, true);
    d.frames(&mut app, 5);
    // Another game's page.
    home(&mut app);
    open(&mut d, &mut app, &games[0]);
    assert!(d.stage.find(LABEL, None).is_none(), "offered in another game");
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
    assert!(d.stage.nodes.iter().any(|n| n.0 == "A file of the prepared game is missing."));
    assert!(d.stage.nodes.iter().any(|n| n.0.starts_with("Why: swrc_image.bin isn't in the game's folder")), "the missing file isn't named");
    assert!(d.stage.nodes.iter().any(|n| n.0.starts_with("1. Press Prepare game again")), "no steps");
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

fn release(v: &str) -> updater::Release {
    updater::Release { version: v.into(), notes: "Better things.".into(), files: Vec::new(), min_version: None }
}

/// What a check of the feed found, as if from its thread.
fn found(app: &mut SwrcApp, v: Option<&str>) {
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(UpdateMsg::Checked(Ok(v.map(release)))).unwrap();
    app.update_rx = Some(rx);
    app.poll_updates();
}

/// A new Homeport found while Homeport is open: a card on the shelf (Later
/// first), never over a game; Later hides that version until the next start
/// (or a check the player asks for); a newer one is offered again; once it
/// is in, Restart Homeport now. The checks come back every few hours, not
/// while a game plays.
#[test]
fn updates_are_offered_where_the_player_is() {
    let (root, games) = library("upd");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    found(&mut app, Some("9.9.9"));
    d.frames(&mut app, 5);
    let menu = app.couch.menus.last().expect("a card for the new Homeport");
    assert_eq!(menu.title, "Homeport 9.9.9 is ready");
    assert_eq!((menu.items[0].what.clone(), menu.items[1].what.clone()), (Do::UpdateLater, Do::InstallUpdate));
    assert_eq!(menu.sel, 0, "Later is chosen first");
    d.press(&mut app, Nav::Ok);
    assert!(app.couch.menus.is_empty() && matches!(app.update_state, UpdateState::UpToDate));
    assert_eq!(app.update_later.as_deref(), Some("9.9.9"));
    // The next look finds the same one: not offered again...
    found(&mut app, Some("9.9.9"));
    d.frames(&mut app, 5);
    assert!(matches!(app.update_state, UpdateState::UpToDate) && app.couch.menus.is_empty());
    // ...unless the player asks.
    app.update_asked = true;
    found(&mut app, Some("9.9.9"));
    assert!(matches!(app.update_state, UpdateState::Available(_)));
    // B on the card closes it; the menu still has the update.
    home(&mut app);
    app.couch.update_offered = None;
    d.frames(&mut app, 5);
    d.press(&mut app, Nav::Back);
    assert!(app.couch.menus.is_empty(), "B closes the card");
    d.frames(&mut app, 5);
    assert!(app.couch.menus.is_empty(), "and it doesn't come back");
    d.press(&mut app, Nav::Menu);
    assert!(app.couch.menus[0].items.iter().any(|i| i.what == Do::InstallUpdate));
    home(&mut app);
    // A newer one, found while a game plays: shown once it has closed.
    (app.running, app.action, app.play_target) = (true, Some(Action::Play), games[0].clone());
    app.update_state = UpdateState::UpToDate;
    found(&mut app, Some("9.9.10"));
    d.frames(&mut app, 10);
    assert!(app.couch.menus.is_empty(), "nothing over a game");
    (app.running, app.action) = (false, None);
    d.frames(&mut app, 5);
    assert_eq!(app.couch.menus.last().map(|m| m.title.as_str()), Some("Homeport 9.9.10 is ready"));
    home(&mut app);
    // Installed: Restart Homeport now (not while a game plays).
    app.update_state = UpdateState::Installed("9.9.10".into());
    d.frames(&mut app, 5);
    let menu = app.couch.menus.last().expect("a card after the update went in");
    assert_eq!(menu.title, "Homeport 9.9.10 is installed");
    assert_eq!(menu.items[1].what, Do::Restart);
    home(&mut app);
    d.press(&mut app, Nav::Menu);
    assert!(app.couch.menus[0].items.iter().any(|i| i.what == Do::Restart && i.on));
    home(&mut app);
    // The window: the banner has Restart Homeport now, and Later on an offer.
    app.full_screen(&ctx, false);
    d.frames(&mut app, 5);
    assert!(d.stage.find("Restart Homeport now", None).is_some());
    app.update_state = UpdateState::Available(release("9.9.11"));
    d.frames(&mut app, 5);
    assert!(d.stage.find("Update now", None).is_some() && d.stage.find("Later", None).is_some());
    // The checks again: due, but a game plays -> put off, nothing looked for.
    app.update_state = UpdateState::UpToDate;
    app.update_feed = "https://127.0.0.1:9/feed.json".into();
    (app.running, app.action) = (true, Some(Action::Play));
    app.update_next = Some(Instant::now() - Duration::from_secs(1));
    app.check_again_when_due(&ctx);
    assert!(matches!(app.update_state, UpdateState::UpToDate));
    assert!(app.update_next.unwrap() > Instant::now() + Duration::from_secs(500));
    // An answer waits on screen: no check either.
    (app.running, app.action) = (false, None);
    app.update_state = UpdateState::Available(release("9.9.11"));
    app.update_next = Some(Instant::now() - Duration::from_secs(1));
    app.check_again_when_due(&ctx);
    assert!(matches!(app.update_state, UpdateState::Available(_)));
    // Idle: it looks, and the next look is hours away.
    app.update_feed.clear();
    app.update_state = UpdateState::Failed("no network".into());
    app.update_next = Some(Instant::now() - Duration::from_secs(1));
    app.check_again_when_due(&ctx);
    assert!(matches!(app.update_state, UpdateState::Off), "it looked (no feed set here)");
    let _ = std::fs::remove_dir_all(&root);
}

fn required(v: &str) -> updater::Release {
    updater::Release { min_version: Some(v.into()), ..release(v) }
}

/// A required update (the feed's min_version) is required before preparing a
/// game, not before playing one: at the start only the banner line; pressing
/// Prepare brings the Update required screen over the controller home screen
/// and the window, A updates, B is Update later, X cancels; a game that plays
/// is never interrupted, and after a failed update X goes on anyway this time. A feed
/// without min_version keeps the old card with Later. (With
/// HOMEPORT_PICTURES=folder: pictures of each.)
#[test]
fn a_required_update_comes_first() {
    let (root, games) = library("required");
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    // Optional (no min_version): the card, as before.
    found(&mut app, Some("9.9.9"));
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.couch.menus.last().is_some_and(|m| m.title == "Homeport 9.9.9 is ready"));
    home(&mut app);
    // Required, as at the start of a session: no screen, only the banner's
    // line, and no card with Later.
    app.update_looked = false;
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(UpdateMsg::Checked(Ok(Some(required("9.9.9"))))).unwrap();
    app.update_rx = Some(rx);
    app.poll_updates();
    app.couch.update_offered = None;
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.update_recommended().is_some(), "the screen came up at the start");
    assert!(d.stage.find("Update required", None).is_none());
    assert!(app.couch.menus.is_empty(), "a card for a required update");
    // Prepare is pressed: the screen, and nothing is prepared.
    app.output = String::new();
    app.log.clear();
    app.start(Action::Prepare);
    assert!(!app.running && app.log.is_empty(), "the Prepare went on");
    d.frames(&mut app, 5);
    assert!(app.update_screen_due());
    assert!(app.couch.menus.is_empty(), "a card under the screen");
    assert!(d.stage.find("Update required", None).is_some(), "no title");
    assert!(d.stage.find("A  Update now", None).is_some() && d.stage.find("B  Update later", None).is_some() && d.stage.find("X  Cancel", None).is_some(), "no A/B/X buttons");
    assert!(d.stage.find("Later", None).is_none());
    d.shot(&mut app, "required_1_controller");
    assert_eq!(app.update_choices(), [mandatory::Choice::Update, mandatory::Choice::Later, mandatory::Choice::Cancel]);
    // X: Cancel. Back in Homeport, nothing prepared, the banner's line again.
    d.press(&mut app, Nav::Saves);
    d.frames(&mut app, 3);
    assert!(!app.update_screen_due() && !app.running && app.log.is_empty() && app.update_recommended().is_some(), "X didn't cancel");
    assert!(d.stage.find("Update required", None).is_none());
    // Every step of Prepare asks; looking at a dump (Inspect) doesn't.
    for step in [Action::Extract, Action::Recompile, Action::Build, Action::Mend, Action::Prepare] {
        app.update_at_prepare = None;
        app.start(step);
        assert!(app.update_at_prepare == Some(step) && app.update_screen_due());
    }
    d.frames(&mut app, 3);
    // A game already playing goes on; the screen comes after it.
    (app.running, app.action) = (true, Some(Action::Play));
    assert!(!app.update_screen_due());
    (app.running, app.action) = (false, None);
    // Being installed, then failed: X plays anyway this time.
    app.update_state = UpdateState::Installing(1, 4);
    d.frames(&mut app, 3);
    assert!(d.stage.find("Updating Homeport", None).is_some());
    app.update_state = UpdateState::NotInstalled("it may not change its own folder".into(), required("9.9.9"));
    d.frames(&mut app, 3);
    assert!(d.stage.find("A  Try again", None).is_some() && d.stage.find("X  Go on anyway this time", None).is_some() && d.stage.find("Y  Download page", None).is_some());
    d.shot(&mut app, "required_2_controller_failed");
    d.press(&mut app, Nav::Saves);
    assert!(app.update_skip && !app.update_screen_due(), "X didn't go on anyway");
    // ... with the Prepare that was asked for (here it has no folder to work in).
    assert!(app.update_at_prepare.is_none() && app.log.contains("Choose a working folder."), "the Prepare didn't go on: {}", app.log);
    d.frames(&mut app, 3);
    assert!(d.stage.find("Update required", None).is_none());
    // Going on anyway only after a failure (Y does nothing on the screen).
    app.update_skip = false;
    app.update_state = UpdateState::Available(required("9.9.9"));
    app.start(Action::Prepare);
    d.frames(&mut app, 3);
    d.press(&mut app, Nav::More);
    assert!(!app.update_skip && app.update_screen_due());
    // Installed: Restart Homeport now.
    app.update_state = UpdateState::Installed("9.9.9".into());
    d.frames(&mut app, 3);
    assert!(d.stage.find("A  Restart Homeport now", None).is_some());
    // The window: the same screen, with buttons.
    app.update_state = UpdateState::Available(required("9.9.9"));
    app.full_screen(&ctx, false);
    d.frames(&mut app, 5);
    assert!(d.stage.find("Update required", None).is_some() && d.stage.find("Update now", None).is_some());
    d.shot(&mut app, "required_3_window");
    // A later look says it's no longer required (min_version relaxed).
    found(&mut app, Some("9.9.9"));
    assert!(!app.update_screen_due());
    let _ = std::fs::remove_dir_all(&root);
}

/// `--launch` for a game whose required update isn't needed any more once
/// the window has looked (or was let go): the window closes and the game
/// starts; while it is needed, the screen stays.
#[test]
fn a_launch_waits_only_for_a_needed_update() {
    let (root, games) = library("required_launch");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    app.launch = Some(games[0].clone());
    app.update_must = Some(required("9.9.9"));
    app.update_state = UpdateState::Off;
    d.frames(&mut app, 3);
    assert!(app.update_screen_due() && !*mandatory::PLAY_AFTER.lock().unwrap());
    app.update_state = UpdateState::NotInstalled("the drive is full".into(), required("9.9.9"));
    d.frames(&mut app, 3);
    d.press(&mut app, Nav::Saves);
    assert!(*mandatory::PLAY_AFTER.lock().unwrap(), "Play anyway didn't start the game");
    *mandatory::PLAY_AFTER.lock().unwrap() = false;
    let _ = std::fs::remove_dir_all(&root);
}

/// Update later on the Update required screen, with the controller: B shows
/// the warning (A goes back, the safe default; B goes on), then everything works as before
/// with an "Update available (recommended)" line and menu item, and in the
/// window a banner with Update now and no Later. Looks at the feed during
/// the session keep it so; the next start asks again. (With
/// HOMEPORT_PICTURES=folder: pictures of the warning and the banners.)
#[test]
fn update_later_lets_the_player_go_on() {
    let (root, games) = library("updlater");
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    found_required(&mut app, "9.9.9");
    app.output = String::new();
    app.log.clear();
    app.start(Action::Prepare);
    d.frames(&mut app, 5);
    assert!(app.update_screen_due() && d.stage.find("B  Update later", None).is_some());
    // B: the warning, still over everything.
    d.press(&mut app, Nav::Back);
    d.frames(&mut app, 3);
    assert!(app.update_warn && app.update_screen_due());
    assert!(d.stage.find("Update later?", None).is_some());
    assert!(d.stage.find(mandatory::LATER_WARNING, None).is_some(), "no warning");
    assert!(d.stage.find("A  Back", None).is_some() && d.stage.find("B  Continue without updating", None).is_some());
    assert_eq!(app.update_choices(), [mandatory::Choice::Back, mandatory::Choice::KeepThisVersion]);
    d.shot(&mut app, "later_1_warning_controller");
    // A: back to the screen, nothing put off (A twice never skips the update).
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 3);
    assert!(!app.update_warn && app.update_screen_due() && d.stage.find("A  Update now", None).is_some());
    // B, B: put off until the next start.
    d.press(&mut app, Nav::Back);
    d.frames(&mut app, 3);
    d.press(&mut app, Nav::Back);
    d.frames(&mut app, 5);
    assert!(app.update_deferred && !app.update_screen_due() && app.update_needed().is_none());
    // The Prepare that was asked for went on (here it has no folder to work in).
    assert!(app.update_at_prepare.is_none() && app.log.contains("Choose a working folder."), "the Prepare didn't go on: {}", app.log);
    // Prepare again in this session: no screen.
    app.start(Action::Prepare);
    assert!(app.update_at_prepare.is_none() && !app.update_screen_due());
    // (What the Prepare without a folder said is closed again.)
    home(&mut app);
    d.frames(&mut app, 3);
    assert!(!matches!(app.update_state, UpdateState::Installing(..)), "the warning updated");
    assert!(!app.running && app.couch.menus.is_empty(), "the B press went on to the shelf");
    assert_eq!(app.update_recommended().map(|r| r.version.as_str()), Some("9.9.9"));
    assert!(d.stage.find("Update required", None).is_none());
    assert!(app.couch.menus.is_empty(), "a card instead of the line");
    d.shot(&mut app, "later_2_controller_home");
    d.press(&mut app, Nav::Menu);
    let item = app.couch.menus[0].items.iter().find(|i| i.what == Do::InstallUpdate).expect("no update in the menu");
    assert_eq!(item.label, "Update Homeport to 9.9.9 (recommended)");
    home(&mut app);
    // A look at the feed later in the session: still put off.
    found_required(&mut app, "9.9.9");
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.couch.menus.is_empty());
    // The window, on the library and the set-up page: the banner with Update now and no Later.
    app.full_screen(&ctx, false);
    d.frames(&mut app, 5);
    assert!(d.stage.find("Update now", None).is_some() && d.stage.find("Later", None).is_none());
    assert!(d.stage.find(&format!("Update available (recommended): Homeport 9.9.9 is out with fixes. You have {}.", updater::VERSION), None).is_some());
    d.shot(&mut app, "later_3_window_banner");
    // Desktop: the screen's buttons in order, Update now first.
    app.update_deferred = false;
    app.start(Action::Prepare);
    d.frames(&mut app, 5);
    let (now, later, quit) = (d.stage.find("Update now", None).unwrap(), d.stage.find("Update later", None).unwrap(), d.stage.find("Cancel", None).unwrap());
    assert!(now.left() < later.left() && later.left() < quit.left());
    d.shot(&mut app, "later_4_window_screen");
    // The next start: asked again, when Prepare is pressed.
    let mut app = couch_app(&mut d, &games);
    found_required(&mut app, "9.9.9");
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.update_recommended().is_some());
    app.start(Action::Prepare);
    d.frames(&mut app, 5);
    assert!(app.update_screen_due());
    let _ = std::fs::remove_dir_all(&root);
}

/// A required update found during a session (a look every few hours, or
/// while a Prepare or a game runs) never takes over the screen: only the
/// banner, until Prepare is pressed.
#[test]
fn a_required_update_found_later_never_interrupts() {
    let (root, games) = library("updmid");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    found(&mut app, None);
    found_required(&mut app, "9.9.9");
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.update_recommended().is_some(), "found later: the screen came up");
    // The feed relaxes it, then requires it again: still only the banner.
    found(&mut app, None);
    assert!(app.update_recommended().is_none() && !app.update_deferred);
    found_required(&mut app, "9.9.9");
    assert!(!app.update_screen_due() && app.update_recommended().is_some());
    // The first look of a session, while a Prepare runs: put off too, and
    // not shown once it ends.
    let mut app = couch_app(&mut d, &games);
    (app.running, app.action) = (true, Some(Action::Prepare));
    found_required(&mut app, "9.9.9");
    (app.running, app.action) = (false, None);
    d.frames(&mut app, 5);
    assert!(!app.update_screen_due() && app.update_recommended().is_some());
    // The next Prepare asks.
    app.start(Action::Prepare);
    assert!(app.update_screen_due() && !app.running);
    // A feed that no longer requires it takes the screen away.
    found(&mut app, None);
    assert!(!app.update_screen_due() && app.update_at_prepare.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

fn found_required(app: &mut SwrcApp, v: &str) {
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(UpdateMsg::Checked(Ok(Some(required(v))))).unwrap();
    app.update_rx = Some(rx);
    app.poll_updates();
}

/// Run by hand (a GPU, HOMEPORT_PICTURES): the update card and the restart
/// card on the shelf, and the window's banners.
#[test]
#[ignore]
fn pictures_of_update_offers() {
    let (root, games) = library("updpics");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.update_state = UpdateState::Available(release("0.4.4"));
    d.shot(&mut app, "upd_1_shelf_card");
    home(&mut app);
    app.update_state = UpdateState::Installing(2, 4);
    d.shot(&mut app, "upd_2_shelf_installing");
    app.update_state = UpdateState::Installed("0.4.4".into());
    d.shot(&mut app, "upd_3_shelf_restart_card");
    home(&mut app);
    d.press(&mut app, Nav::Menu);
    d.shot(&mut app, "upd_4_menu_restart");
    home(&mut app);
    app.full_screen(&ctx, false);
    app.update_state = UpdateState::Available(release("0.4.4"));
    d.shot(&mut app, "upd_5_window_banner");
    app.update_state = UpdateState::Installed("0.4.4".into());
    d.shot(&mut app, "upd_6_window_restart");
    let _ = std::fs::remove_dir_all(&root);
}

/// The offer of 60 fps after Kirby measured that this computer holds it:
/// asked on the controller screen (Not now first, then Yes) and in the
/// window, never while the game plays, and not again once answered. (With
/// HOMEPORT_PICTURES=folder: pictures of both.)
#[test]
fn pad_answers_the_sixty_offer() {
    let (root, games) = library("sixty_offer");
    crate::sixty::tests::settings_in(&root);
    let kirby = games.iter().find(|g| g.ends_with("Kirby and the Forgotten Land")).unwrap().clone();
    std::fs::write(games::module_path(&kirby), b"x").unwrap();
    let names: Vec<String> = games.iter().map(|g| g.display().to_string()).collect();
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    assert_eq!(sixty::pending(&names), None, "asked before anything was measured");
    crate::sixty::tests::measure("Test CPU | Test GPU", env!("CARGO_PKG_VERSION"), 7.0);
    // While the game plays: not asked.
    app.sixty_offer = sixty::pending(&names);
    assert!(app.sixty_offer.is_some());
    app.running = true;
    app.action = Some(Action::Play);
    d.frames(&mut app, 5);
    assert!(app.couch.menus.is_empty(), "asked during play");
    app.running = false;
    app.action = None;
    d.frames(&mut app, 5);
    assert_eq!(app.couch.menus.len(), 1, "not asked on the controller screen");
    d.shot(&mut app, "sixty_offer_controller");
    assert_eq!(app.couch.menus[0].items.len(), 2);
    d.press(&mut app, Nav::Down);
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    assert!(sixty::on(&kirby), "Yes didn't switch it on");
    assert!(app.couch.menus.is_empty() && app.sixty_offer.is_none());
    assert_eq!(sixty::pending(&names), None, "asked again after Yes");
    d.shot(&mut app, "sixty_offer_controller_yes");
    // The window, on other hardware with the setting off: Not now.
    sixty::set(&kirby, false).unwrap();
    crate::sixty::tests::measure("Other CPU | Other GPU", env!("CARGO_PKG_VERSION"), 7.0);
    app.full_screen(&ctx, false);
    d.stage.set_size((1280, 800));
    app.sixty_offer = sixty::pending(&names);
    assert!(app.sixty_offer.is_some(), "not asked on other hardware");
    d.frames(&mut app, 5);
    d.shot(&mut app, "sixty_offer_window");
    let at = d.stage.find("Not now", None).expect("no Not now in the window").center();
    for events in pictures::Stage::click_events(at) {
        d.stage.frame(events, false, &mut |ctx| app.frame(ctx));
    }
    d.frames(&mut app, 5);
    assert!(!sixty::on(&kirby) && app.sixty_offer.is_none());
    assert_eq!(sixty::pending(&names), None, "asked again after Not now");
    let _ = std::fs::remove_dir_all(&root);
}

/// A test amiibo folder with two made-up figures and a broken file.
fn amiibo_folder(tag: &str) -> PathBuf {
    use swrc_formats::amiibo::synth;
    let d = std::env::temp_dir().join(format!("homeport-padui-amiibo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("Blathers.bin"), synth::plain([0x04, 0x01, 0x02], [0x01, 0x92])).unwrap();
    std::fs::write(d.join("my villager.bin"), synth::plain([0x04, 0x03, 0x04], [0x01, 0x80])).unwrap();
    std::fs::write(d.join("photo.bin"), [7u8; 999]).unwrap();
    d
}

/// The amiibo page from the full-screen menu: the figures by name, Remove
/// asks first and B keeps the file, B closes the page; Add amiibo… opens
/// Homeport's own picker.
#[test]
fn pad_manages_amiibo() {
    let (root, games) = library("amiibo");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    let dir = amiibo_folder("pad");
    app.amiibo.dir = Some(dir.clone());
    d.press(&mut app, Nav::Menu);
    let at = app.couch.menus.last().unwrap().items.iter().position(|i| i.label == "amiibo").expect("amiibo in the menu");
    for _ in 0..40 {
        if app.couch.menus.last().is_some_and(|m| m.sel == at) {
            break;
        }
        d.press(&mut app, Nav::Down);
    }
    d.press(&mut app, Nav::Ok);
    assert!(app.amiibo.open, "A didn't open the amiibo page");
    let names: Vec<&str> = app.amiibo.list.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["Blathers", "Villager", "photo.bin"]);
    // To the first Remove, and A: asked, not removed.
    for _ in 0..12 {
        if d.focused().as_deref() == Some("Remove") {
            break;
        }
        d.press(&mut app, Nav::Next);
    }
    assert_eq!(d.focused().as_deref(), Some("Remove"));
    d.press(&mut app, Nav::Ok);
    assert!(app.amiibo.removing.is_some());
    d.press(&mut app, Nav::Back);
    assert!(app.amiibo.removing.is_none() && app.amiibo.open && dir.join("Blathers.bin").exists());
    // Add amiibo…: Homeport's picker, for .bin and .nfc files.
    for _ in 0..12 {
        if d.focused().as_deref() == Some("Add amiibo…") {
            break;
        }
        d.press(&mut app, Nav::Next);
    }
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 3);
    assert_eq!(app.file_pick.as_ref().map(|p| p.target), Some(pick::Target::Amiibo));
    d.press(&mut app, Nav::Back);
    assert!(app.file_pick.is_none() && app.amiibo.open);
    d.press(&mut app, Nav::Back);
    assert!(!app.amiibo.open, "B didn't close the amiibo page");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&root);
}

/// Pictures of the amiibo page, full screen and in the window
/// (HOMEPORT_PICTURES=folder; made-up figures only).
#[test]
#[ignore]
fn pictures_of_amiibo() {
    let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
    let (root, games) = library("amiibo-pics");
    let dir = amiibo_folder("pics");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    app.amiibo.dir = Some(dir.clone());
    // A picture "from AmiiboAPI" for Blathers: AMIIBO_PICTURE=<png> (a
    // real one stays on this PC), else none; a card and the player's own
    // picture for two more.
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    if let Some(pic) = std::env::var_os("AMIIBO_PICTURE") {
        let id = 0x0192_0000_0102_0502u64;
        image::open(pic).unwrap().save_with_format(cache.join(format!("{id:016x}.png")), image::ImageFormat::Png).unwrap();
        std::fs::write(cache.join(format!("{id:016x}.json")), r#"{"name":"Blathers","amiiboSeries":"Animal Crossing"}"#).unwrap();
    }
    app.amiibo.cache = Some(cache);
    {
        use swrc_formats::amiibo::{internal_to_tag, synth};
        // A card (K.K. Slider) and Mario with a picture of the player's own.
        let mut t = internal_to_tag(&synth::plain([0x04, 0x05, 0x06], [0x01, 0x82]));
        t[0x57] = 1;
        std::fs::write(dir.join("kk card.bin"), t).unwrap();
        let mut m = internal_to_tag(&synth::plain([0x04, 0x07, 0x08], [0x00, 0x00]));
        m[0x5A] = 0;
        std::fs::write(dir.join("Mario.bin"), m).unwrap();
        let mut img = image::RgbaImage::new(90, 120);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([(200 + x / 2) as u8, (40 + y) as u8, 60, 255]);
        }
        img.save(dir.join("Mario.png")).unwrap();
    }
    app.open_amiibo();
    d.frames(&mut app, 30);
    let p = d.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
    p.save(out.join("amiibo_fullscreen.png")).unwrap();
    // Remove asks first.
    app.amiibo.removing = app.amiibo.list.first().cloned().map(|e| (e, false));
    d.frames(&mut app, 30);
    let p = d.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
    p.save(out.join("amiibo_fullscreen_remove.png")).unwrap();
    app.amiibo.removing = None;
    // The window (not full screen).
    let ctx = d.stage.ctx.clone();
    app.full_screen(&ctx, false);
    app.amiibo.open = false;
    d.frames(&mut app, 30);
    let p = d.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
    p.save(out.join("amiibo_window_home.png")).unwrap();
    app.open_amiibo();
    d.frames(&mut app, 30);
    let p = d.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
    p.save(out.join("amiibo_window.png")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&root);
}

/// Run by hand (a GPU, HOMEPORT_PICTURES and HOMEPORT_TAG): pictures of the
/// window fixes of 0.4.10 and 0.4.11: a game whose file is gone, a game
/// without keys, "Last played" after a session that saved nothing, and the
/// question asked when the games folder isn't there any more.
#[test]
#[ignore]
fn pictures_of_the_window_fixes() {
    let (root, games) = library("fixes");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    app.keys = String::new();
    let kirby = games[3].clone();
    let json = |nsp: &Path| serde_json::json!({ "nsp": nsp.display().to_string() }).to_string();
    let wait = || std::thread::sleep(Duration::from_millis(2300));

    // Its game file is on a card that was taken out.
    std::fs::write(kirby.join(games::GameFile::NAME), json(&root.join("card").join("Kirby and the Forgotten Land.nsp"))).unwrap();
    wait();
    assert_eq!(app.setup_badge(&kirby), Some("File missing"));
    d.presses(&mut app, &[Nav::Right; 3]);
    d.shot(&mut app, "01_home_file_missing");
    app.carry_out(&ctx, Do::SetUp(kirby.clone()));
    d.frames(&mut app, 5);
    d.presses(&mut app, &[Nav::Down; 30]);
    d.shot(&mut app, "02_set_up_file_missing");
    home(&mut app);

    // The file is there, the keys aren't.
    let nsp = root.join("Kirby and the Forgotten Land.nsp");
    std::fs::write(&nsp, b"PFS0").unwrap();
    std::fs::write(kirby.join(games::GameFile::NAME), json(&nsp)).unwrap();
    wait();
    assert_eq!(app.setup_badge(&kirby), Some("Needs your keys"));
    d.shot(&mut app, "03_home_needs_keys");
    app.carry_out(&ctx, Do::SetUp(kirby.clone()));
    d.frames(&mut app, 5);
    d.presses(&mut app, &[Nav::Down; 30]);
    d.shot(&mut app, "04_set_up_needs_keys");
    home(&mut app);

    // Saved in the game a month ago, opened to the title screen 5 minutes ago.
    let acnh = games[0].clone();
    let mut slots = games::Slots::load(&acnh);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    for s in &mut slots.slots {
        (s.last_played, s.opened, s.play_secs) = (now - 30 * 86400, now - 300, 4 * 3600);
    }
    slots.store(&acnh);
    app.picker = Some(acnh.clone());
    d.shot(&mut app, "05_saves_last_played");
    home(&mut app);

    // The games folder in the settings is gone: asked, not made again.
    let old = root.join("Old Homeport").join("games");
    app.games_root = old.display().to_string();
    app.library_seen = app.games_root.clone();
    BESIDE_FOR_TEST.with(|b| *b.borrow_mut() = Some(root.join("Homeport").join("games")));
    assert!(app.library_missing());
    d.shot(&mut app, "06_games_folder_gone");
    assert!(!old.exists());
    // In a window, with a mouse.
    let pick = app.library_pick.take();
    app.full_screen(&ctx, false);
    app.library_pick = pick;
    d.shot(&mut app, "07_games_folder_gone_window");
    let _ = std::fs::remove_dir_all(&root);
}

/// The game language (language.rs): Homeport's setting in full screen's
/// menu, a game's own in its menu ("Use Homeport's setting" first), both
/// chosen with a controller and given to `swrc run` as `--language` (never
/// for English (US), the default); the window's game page has the same
/// choice under Advanced. (With HOMEPORT_PICTURES=folder: pictures.)
#[test]
fn pad_chooses_the_game_language() {
    let (root, games) = library("lang");
    // (Kept in the settings folder: a test one.)
    crate::language::DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
    let acnh = games[0].clone();
    for g in &games[..2] {
        std::fs::create_dir_all(g.join("fonts")).unwrap();
        std::fs::write(g.join("fonts").join("a.bfttf"), b"x").unwrap();
    }
    // Animal Crossing's languages (its control.nacp, 0x7bff: no Portuguese).
    std::fs::create_dir_all(acnh.join("control")).unwrap();
    let mut nacp = vec![0u8; 0x4000];
    nacp[0x302C..0x3030].copy_from_slice(&0x7bffu32.to_le_bytes());
    std::fs::write(acnh.join("control").join("control.nacp"), nacp).unwrap();
    let given = |f: &Path| {
        let slot = games::Slots::load(f).slots[0].clone();
        let args: Vec<String> = games::play_args(f, &slot).unwrap().into_iter().map(|a| a.to_string_lossy().into_owned()).collect();
        args.iter().position(|a| a == "--language").map(|i| args[i + 1].clone())
    };
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    assert_eq!(given(&acnh), None, "English (US) by default, and nothing passed");

    // Homeport's setting, from the menu.
    d.press(&mut app, Nav::Menu);
    let item = app.couch.menus.last().unwrap().items.iter().find(|i| i.label.starts_with("Language: ")).expect("Language in the menu").clone();
    assert_eq!(item.label, "Language: English (US)…");
    app.carry_out(&ctx, item.what);
    d.frames(&mut app, 5);
    let menu = app.couch.menus.last().unwrap();
    assert_eq!(menu.title, "Language");
    assert_eq!(menu.items.len(), 16);
    assert_eq!(menu.items[menu.sel].label, "English (US)   ·   now");
    d.shot(&mut app, "lang_menu_homeport");
    // Down to Français (en-US is second, French third) and chosen.
    d.presses(&mut app, &[Nav::Down, Nav::Ok]);
    assert_eq!(crate::language::system(), "fr");
    assert!(app.couch.menus.is_empty());
    assert_eq!(given(&acnh).as_deref(), Some("fr"));

    // The game's own: Deutsch.
    home(&mut app);
    let entry = |app: &SwrcApp, f: &Path| app.blocks.iter().flatten().find(|e| e.folder == f).unwrap().clone();
    let item = app.game_items(&entry(&app, &acnh)).into_iter().find(|i| i.label.starts_with("Language")).expect("Language in the game's menu");
    assert_eq!(item.label, "Language: Homeport's setting…");
    assert!(item.hint.contains("starts in Français"), "{}", item.hint);
    app.carry_out(&ctx, item.what);
    d.frames(&mut app, 5);
    let menu = app.couch.menus.last().unwrap();
    assert_eq!(menu.items[0].label, "Use Homeport's setting (Français (French))   ·   now");
    assert_eq!(menu.sel, 0);
    let de = menu.items.iter().find(|i| i.label == "Deutsch (German)").unwrap().what.clone();
    d.shot(&mut app, "lang_menu_game");
    app.carry_out(&ctx, de);
    assert_eq!(crate::language::for_game(&acnh), Some("de"));
    assert_eq!(given(&acnh).as_deref(), Some("de"));
    // A language the game lacks: said where it is chosen.
    crate::language::set_game(&acnh, Some("pt")).unwrap();
    assert!(crate::language::about(&acnh).contains("has no Português (Portuguese, Portugal): it starts in English (UK)"), "{}", crate::language::about(&acnh));
    crate::language::set_game(&acnh, Some("de")).unwrap();
    // Other games keep Homeport's setting.
    assert_eq!(given(&games[1]).as_deref(), Some("fr"));
    // Back to Homeport's setting.
    app.carry_out(&ctx, Do::UseLanguage(Some(acnh.clone()), None));
    assert_eq!((crate::language::for_game(&acnh), given(&acnh).as_deref()), (None, Some("fr")));
    crate::language::set_game(&acnh, Some("de")).unwrap();

    // The window: Advanced on the game's page has the choice, and the Set
    // up card Homeport's.
    app.full_screen(&ctx, false);
    d.stage.set_size((1280, 1900));
    app.carry_out(&ctx, Do::SetUp(acnh.clone()));
    app.guide = None;
    d.frames(&mut app, 5);
    if d.stage.find("Deutsch (German)", None).is_none() {
        let at = d.stage.find("Advanced", None).expect("Advanced on the page").center();
        for events in pictures::Stage::click_events(at) {
            d.stage.frame(events, false, &mut |ctx| app.frame(ctx));
        }
        d.frames(&mut app, 5);
    }
    assert!(d.stage.find("Deutsch (German)", None).is_some(), "the game's language on its page");
    assert!(d.stage.nodes.iter().any(|n| n.0.contains("starts in Deutsch (German)")), "what it starts in, on the page");
    d.shot(&mut app, "lang_window_game_page");
    let _ = std::fs::remove_dir_all(&root);
}

/// Run by hand (GPU, HOMEPORT_PICTURES=folder): the main screens in English,
/// German and French, at the window's smallest size and a Steam Deck's,
/// to see that longer words fit (i18n.rs). HOMEPORT_LANGS=en,de,fr.
#[test]
#[ignore]
fn pictures_in_languages() {
    let (root, games) = library("langpics");
    crate::language::DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
    let acnh = games[0].clone();
    let kirby = games[3].clone();
    let langs = std::env::var("HOMEPORT_LANGS").unwrap_or_else(|_| "en,de,fr".into());
    for lang in langs.split(',') {
        crate::i18n::set((lang != "en").then_some(lang));
        for size in [(760u32, 560u32), (1280, 800)] {
            let mut d = Pad::drawn();
            d.tag = format!("{lang}_{}x{}", size.0, size.1);
            d.stage.set_size(size);
            let mut app = couch_app(&mut d, &games);
            let ctx = d.stage.ctx.clone();
            // Full screen: home, the menu, a game's menu, Prepare, an error.
            d.shot(&mut app, "full_home");
            d.press(&mut app, Nav::Menu);
            d.shot(&mut app, "full_menu");
            home(&mut app);
            let e = app.blocks.iter().flatten().find(|e| e.folder == acnh).unwrap().clone();
            let items = app.game_items(&e);
            app.couch.menus.push(couch::Menu::new(&e.name, items));
            d.shot(&mut app, "full_game_menu");
            home(&mut app);
            (app.running, app.action) = (true, Some(Action::Prepare));
            app.step = (2, 4, "Recompile".into());
            app.phase = Some(PhaseState::new("compile".into(), 43, 100));
            app.play_target = kirby.clone();
            d.shot(&mut app, "full_preparing");
            (app.running, app.action, app.phase) = (false, None, None);
            app.log = "── Extract ──\nerror: the updated game's files do not match the dump's hashes (first difference at 0x10000): the dump is damaged, or the update is for another version of the game\n".into();
            app.show_error("Extract", Some(1), "");
            d.shot(&mut app, "full_error");
            home(&mut app);
            // The window: a game's page, Set up, Prepare, an error.
            app.full_screen(&ctx, false);
            d.frames(&mut app, 5);
            app.shown = Some(acnh.clone());
            d.shot(&mut app, "window_game");
            app.carry_out(&ctx, Do::SetUp(kirby.clone()));
            app.guide = None;
            d.shot(&mut app, "window_set_up");
            // Further down Set up: the settings cards.
            let (w, h) = d.stage.size();
            for _ in 0..12 {
                let e = vec![
                    egui::Event::PointerMoved(egui::pos2(w as f32 * 0.7, h as f32 / 2.0)),
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -400.0), modifiers: Default::default() },
                ];
                d.stage.frame(e, false, &mut |ctx| app.frame(ctx));
            }
            d.shot(&mut app, "window_set_up_end");
            home(&mut app);
            app.full_screen(&ctx, false);
            app.shown = Some(kirby.clone());
            (app.running, app.action) = (true, Some(Action::Prepare));
            app.step = (2, 4, "Recompile".into());
            app.phase = Some(PhaseState::new("compile".into(), 43, 100));
            app.files = Some((43, 100));
            d.shot(&mut app, "window_preparing");
            (app.running, app.action, app.phase, app.files) = (false, None, None, None);
            app.show_error("Extract", Some(1), "");
            d.shot(&mut app, "window_error");
            // What Copy details copies stays English.
            let notice = app.error_notice.as_ref().unwrap();
            let copied = app.error_report_text(notice);
            assert!(copied.is_ascii() || !copied.contains("Spiel"), "copied words stay English: {copied}");
        }
    }
    crate::i18n::set(None);
    MISSED.with(|m| {
        for t in m.borrow().iter() {
            println!("NOT LOOKED UP: {t:?}");
        }
    });
    let _ = std::fs::remove_dir_all(&root);
}

/// Report a problem > Send to the Homeport team with a controller: the
/// report is made and shown first (nothing sent yet), Send it has the
/// controller, Cancel goes back; once sent, the code and Copy.
#[test]
fn pad_sends_a_report_to_the_team() {
    let (root, games) = library("sendreport");
    let mut d = Pad::new();
    let mut app = couch_app(&mut d, &games);
    app.open_report(games[0].clone());
    d.frames(&mut app, 5);
    next_to(&mut d, &mut app, "Send to the Homeport team");
    d.press(&mut app, Nav::Ok);
    d.frames(&mut app, 5);
    assert!(matches!(app.report_send, Some(ReportSend::Ask { with_save: false, .. })), "asked first");
    assert!(says(&d, "Send this report to the Homeport team?") && says(&d, "report.txt"));
    assert_eq!(d.focused().as_deref(), Some("Send it"), "focus; focusable {:?}", d.stage.focusable);
    // A report with a save: the save stays out unless ticked.
    if let Some(ReportSend::Ask { files, .. }) = &mut app.report_send {
        files.push(("save/0/main.sav".into(), 10));
    }
    d.frames(&mut app, 3);
    assert!(says(&d, "Also send the copy of my save"));
    next_to(&mut d, &mut app, "Cancel");
    d.press(&mut app, Nav::Ok);
    assert!(app.report_send.is_none() && app.reporting.is_some());
    app.report_send = Some(ReportSend::Sent("HP-7K3Q".into(), 4));
    d.frames(&mut app, 5);
    assert!(says(&d, "HP-7K3Q") && says(&d, "Discord post"));
    assert_eq!(d.focused().as_deref(), Some("Copy"));
    // Back closes the window and forgets the code.
    d.press(&mut app, Nav::Back);
    assert!(app.reporting.is_none());
    app.open_report(games[0].clone());
    assert!(app.report_send.is_none());
    let _ = std::fs::remove_dir_all(&root);
}

/// Run by hand (a GPU, HOMEPORT_PICTURES): the send steps at 1280x800.
#[test]
#[ignore]
fn pictures_of_sending_a_report() {
    let (root, games) = library("sendpics");
    let mut d = Pad::drawn();
    let mut app = couch_app(&mut d, &games);
    for (name, open) in dialogs().into_iter().filter(|(n, _)| n.starts_with("report")) {
        home(&mut app);
        open(&mut app);
        d.shot(&mut app, &format!("send_{name}"));
    }
    home(&mut app);
    app.open_report(games[0].clone());
    app.report_send = Some(ReportSend::Failed("No connection to Homeport's server. Check your internet connection and try again.".into()));
    d.shot(&mut app, "send_report_failed");
    let _ = std::fs::remove_dir_all(&root);
}

/// Advanced (60 fps, mods, OpenCourse World…) is reached from the game's
/// page: in the window a collapsed header on the page itself, opened with a
/// click; in full screen an item in the game's menu that opens it, ready for
/// the controller. A game that isn't prepared has none. (With
/// HOMEPORT_PICTURES=folder: pictures.)
#[test]
fn advanced_is_on_the_game_page() {
    const OCW: &str = "Import ocw-config.json…";
    let (root, mut games) = library("advpage");
    crate::ocw::DIR.with(|d| *d.borrow_mut() = Some(root.join("settings")));
    let smm2 = root.join("Super Mario Maker 2");
    std::fs::create_dir_all(smm2.join("recomp")).unwrap();
    std::fs::write(smm2.join("meta.json"), r#"{"title_id": "01009B90006DC000"}"#).unwrap();
    std::fs::write(games::module_path(&smm2), b"x").unwrap();
    games.push(smm2.clone());
    let mut d = if std::env::var_os("HOMEPORT_PICTURES").is_some() { Pad::drawn() } else { Pad::new() };
    let mut app = couch_app(&mut d, &games);
    let ctx = d.stage.ctx.clone();
    let click = |d: &mut Pad, app: &mut SwrcApp, label: &str| {
        let at = d.stage.find(label, None).unwrap_or_else(|| panic!("no {label:?} on the page")).center();
        for events in pictures::Stage::click_events(at) {
            d.stage.frame(events, false, &mut |ctx| app.frame(ctx));
        }
        d.frames(app, 5);
    };

    // Full screen: the game's menu (More) lists it.
    let e = app.blocks.iter().flatten().find(|e| e.folder == smm2).unwrap().clone();
    app.couch.menus.push(couch::Menu::new(&e.name, app.game_items(&e)));
    d.shot(&mut app, "advanced_full_game_menu");
    app.couch.menus.clear();

    // The window: the game's page has it, closed.
    app.full_screen(&ctx, false);
    d.stage.set_size((1280, 800));
    d.frames(&mut app, 5);
    app.shown = Some(smm2.clone());
    app.page = Page::Game;
    d.frames(&mut app, 5);
    d.shot(&mut app, "advanced_window_game_page");
    assert!(d.stage.find(OCW, None).is_none(), "Advanced is open to begin with");
    click(&mut d, &mut app, "Advanced");
    assert!(d.stage.find(OCW, None).is_some(), "OpenCourse World under Advanced on the game's page");
    d.shot(&mut app, "advanced_window_game_page_open");
    // A game that isn't prepared yet: nothing to set there.
    app.shown = Some(games[3].clone());
    d.frames(&mut app, 5);
    assert!(d.stage.find("Advanced", None).is_none(), "Advanced on a game that isn't prepared");

    // Full screen: the game's menu has it, and it opens with the controller
    // on it.
    home(&mut app);
    app.full_screen(&ctx, true);
    d.frames(&mut app, 5);
    let item = app.game_items(&e).into_iter().find(|i| i.label.starts_with("Advanced")).expect("Advanced in the game's menu");
    assert!(item.label.contains("OpenCourse World") && item.label.contains("mods"), "{}", item.label);
    let kirby = app.blocks.iter().flatten().find(|e| e.folder == games[3]).unwrap().clone();
    assert!(!app.game_items(&kirby).iter().any(|i| i.label.starts_with("Advanced")), "Advanced for a game that isn't prepared");
    app.carry_out(&ctx, item.what);
    d.frames(&mut app, 5);
    assert_eq!(app.couch.screen, Screen::SetUp);
    assert!(d.stage.find(OCW, None).is_some(), "Advanced isn't open");
    assert!(d.focused().is_some_and(|f| f.contains("Advanced")), "the controller isn't on Advanced: {:?}", d.focused());
    d.shot(&mut app, "advanced_full_screen");
    next_to(&mut d, &mut app, OCW);
    crate::ocw::DIR.with(|d| *d.borrow_mut() = None);
    let _ = std::fs::remove_dir_all(&root);
}
