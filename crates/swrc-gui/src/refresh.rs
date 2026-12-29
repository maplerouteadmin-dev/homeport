//! The one-time shader step (games::shader_refresh) of a game started from
//! Steam or a desktop shortcut, with a small window that says what it is
//! and how far it is: without one the game seemed to hang for minutes.
//!
//! It's a process of its own (`swrc-gui --refresh-shaders FOLDER`), so a
//! window that can't be opened, or fails, never keeps the game from
//! starting.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use eframe::egui;

use crate::{JobEvent, PhaseState, REFRESHING_SHADERS, StepBar, brand, games, look, runtimes};

/// How the step's window process ends when the player skipped it.
const SKIPPED: i32 = 3;

/// Before the game in `folder` starts: the step, in its window. False: the
/// player asked to stop meanwhile (Steam's Exit game), so no game.
pub fn before_launch(folder: &Path) -> bool {
    let window = std::env::current_exe().and_then(|exe| {
        let mut c = Command::new(exe);
        c.arg("--refresh-shaders").arg(folder).current_dir(folder);
        wait(c)
    });
    // It broke before the step was done (no window possible, say): the
    // step alone.
    if !matches!(window, Ok(0 | SKIPPED)) && !asked_to_stop() {
        let _ = Step::start(folder).work.join();
    }
    !asked_to_stop()
}

fn wait(mut c: Command) -> std::io::Result<i32> {
    let mut child = c.spawn()?;
    #[cfg(unix)]
    games::stop_signals::pass_on(child.id());
    let status = child.wait();
    #[cfg(unix)]
    games::stop_signals::ended();
    Ok(status?.code().unwrap_or(-1))
}

fn asked_to_stop() -> bool {
    #[cfg(unix)]
    return games::stop_signals::asked();
    #[cfg(not(unix))]
    false
}

/// The step, running in the background.
struct Step {
    work: std::thread::JoinHandle<()>,
    progress: Arc<Mutex<Progress>>,
    child: Arc<Mutex<Option<u32>>>,
    skipped: Arc<AtomicBool>,
}

impl Step {
    fn start(folder: &Path) -> Step {
        let log = std::fs::File::create(folder.join("shader_refresh.log")).ok();
        let progress = Arc::new(Mutex::new(Progress { phase: None, bar: StepBar::new(), log }));
        let (child, skipped): (Arc<Mutex<Option<u32>>>, Arc<AtomicBool>) = Default::default();
        let (tx, rx) = mpsc::channel();
        // Read whether or not there's a window: the step's output has to go
        // somewhere.
        let noted = progress.clone();
        std::thread::spawn(move || {
            for e in rx {
                noted.lock().unwrap().note(e);
            }
        });
        let (folder, its_child, was_skipped) = (folder.to_path_buf(), child.clone(), skipped.clone());
        let work = std::thread::spawn(move || {
            let (Ok(cli), Some(args)) = (crate::cli_path(), games::shader_refresh(&folder)) else { return };
            let ended = crate::run_step(&cli, &args, None, &[], &tx, &its_child);
            // One that fails isn't tried before every play: noted as done.
            // One that was stopped goes on the next time.
            let stopped = was_skipped.load(Ordering::SeqCst) || ended.as_ref().is_ok_and(|s| runtimes::End::from(*s) == runtimes::End::Stopped);
            if !stopped && !ended.is_ok_and(|s| s.success()) {
                games::mark_shaders_done(&folder);
            }
        });
        Step { work, progress, child, skipped }
    }

    fn skip(&self) {
        self.skipped.store(true, Ordering::SeqCst);
        if let Some(pid) = *self.child.lock().unwrap() {
            crate::stop_process_tree(pid);
        }
    }
}

/// How far it is; what the step says goes to shader_refresh.log.
struct Progress {
    phase: Option<PhaseState>,
    /// All of its parts as one bar.
    bar: StepBar,
    log: Option<std::fs::File>,
}

impl Progress {
    fn note(&mut self, e: JobEvent) {
        match e {
            JobEvent::Line(l) => {
                if let Some(f) = &mut self.log {
                    let _ = writeln!(f, "{l}");
                }
            }
            JobEvent::Progress { phase, done, total } => match &mut self.phase {
                Some(p) if p.phase == phase => p.report(done, total),
                _ => self.phase = Some(PhaseState::new(phase, done, total)),
            },
            JobEvent::Plan(parts) => self.bar.plan(&parts),
            _ => {}
        }
    }
}

/// `swrc-gui --refresh-shaders FOLDER`: the exit code.
pub fn command(folder: &Path) -> i32 {
    let folder = std::path::absolute(folder).unwrap_or_else(|_| folder.to_path_buf());
    let step = Arc::new(Step::start(&folder));
    let window = Window { name: games::name(&folder), step: step.clone(), since: std::time::Instant::now() };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(window.name.clone())
            .with_icon(Arc::new(icon(&folder)))
            .with_inner_size([560.0, 230.0])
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
    let shown = eframe::run_native(
        "Homeport",
        options,
        Box::new(move |context| {
            look::install(&context.egui_ctx);
            Ok(Box::new(window))
        }),
    );
    if shown.is_ok() && !step.work.is_finished() {
        // Closed, or Skip: the game starts now; what was translated is
        // kept, and the step goes on before its next start.
        step.skip();
        return SKIPPED;
    }
    // No window: the step alone.
    while !step.work.is_finished() {
        std::thread::sleep(Duration::from_millis(100));
    }
    0
}

fn icon(folder: &Path) -> egui::IconData {
    let game = || -> Option<egui::IconData> {
        let jpeg = crate::steam::icon_jpeg(folder)?;
        let i = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok()?.thumbnail(64, 64).to_rgba8();
        Some(egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() })
    };
    game().unwrap_or_else(crate::homeport_icon)
}

struct Window {
    name: String,
    step: Arc<Step>,
    since: std::time::Instant,
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.step.work.is_finished() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let mut p = self.step.progress.lock().unwrap();
        let p = &mut *p;
        p.bar.tick(p.phase.as_ref());
        if draw(ctx, &self.name, p.phase.as_ref(), &p.bar, self.since.elapsed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// The window's contents (`took`: since the step began). True: Skip was
/// pressed.
fn draw(ctx: &egui::Context, name: &str, phase: Option<&PhaseState>, bar: &StepBar, took: Duration) -> bool {
    let mut skip = false;
    egui::CentralPanel::default().frame(egui::Frame::new().fill(brand::PANEL).inner_margin(egui::Margin::same(22))).show(ctx, |ui| {
        ui.vertical_centered(|ui| {
            // In the middle of a whole screen (Game Mode).
            ui.add_space(((ui.available_height() - 190.0) / 2.0).max(0.0));
            ui.set_max_width(516.0);
            ui.label(look::strong(name, 19.0));
            ui.add_space(8.0);
            ui.label(egui::RichText::new(tr(format!("{REFRESHING_SHADERS}."))).color(brand::TEXT));
            let so_far = if took.as_secs() >= 5 { format!(" ({} so far)", crate::duration_text(took)) } else { String::new() };
            ui.label(egui::RichText::new(format!("{}{so_far}", t("This can take a few minutes. The game starts by itself."))).color(brand::MUTED));
            ui.add_space(12.0);
            // One bar for all of the step's parts (each part's own count
            // filled it to 100% in turn before 0.4.18), the part at hand
            // by name under it. One without a count moves the bar on its
            // expected time, and the bar shows it's busy.
            let what = phase.map_or("Reading the game's files", |p| crate::phase_text(&p.phase).0);
            let moving = phase.is_none_or(|p| p.uncounted());
            let shown = egui::ProgressBar::new(bar.fraction()).text(format!("{}%", bar.percent()));
            ui.add(if moving { shown.animate(true) } else { shown });
            ui.label(egui::RichText::new(tr(format!("{what}…{}", bar.left_text()))).color(brand::MUTED));
            ui.add_space(10.0);
            skip = ui.button(t("Skip for now")).on_hover_text(t("The game starts now. This goes on the next time you start it.")).clicked();
        });
    });
    skip
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run by hand: a picture of the window in the folder HOMEPORT_PICTURES.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn picture_of_the_window() {
        let out = std::path::PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let took = Duration::from_secs(84);
        let mut counted = PhaseState::new("shaders".into(), 0, 1000);
        counted.report(420, 1000);
        let mut saving = PhaseState::new("pipeline cache".into(), 0, 0);
        saving.started -= Duration::from_secs(12);
        let mut pipelines = PhaseState::new("pipelines".into(), 0, 1000);
        pipelines.report(500, 1000);
        // The bar where each would be after the parts before it.
        let at = |p: Option<&PhaseState>| {
            let mut b = StepBar::new();
            for part in ["shader archives", "shaders", "shader variants", "shader pack", "graphics driver", "pipelines", "pipeline cache"] {
                if p.is_some_and(|p| p.phase == part) {
                    break;
                }
                b.tick(Some(&PhaseState::new(part.into(), 1, 1)));
            }
            b.tick(p);
            b
        };
        for (file, size, p) in [
            ("refresh.png", (560, 230), Some(&counted)),
            ("refresh_deck.png", (1280, 800), Some(&counted)),
            ("refresh_pipelines.png", (560, 230), Some(&pipelines)),
            ("refresh_saving.png", (560, 230), Some(&saving)),
            ("refresh_start.png", (560, 230), None),
        ] {
            let bar = at(p);
            let mut stage = crate::pictures::Stage::new(size, 1.0);
            look::install(&stage.ctx);
            for _ in 0..5 {
                stage.frame(vec![], false, &mut |ctx| _ = draw(ctx, "Kirby and the Forgotten Land", p, &bar, took));
            }
            stage.frame(vec![], true, &mut |ctx| _ = draw(ctx, "Kirby and the Forgotten Land", p, &bar, took)).1.unwrap().save(out.join(file)).unwrap();
        }
    }
}
