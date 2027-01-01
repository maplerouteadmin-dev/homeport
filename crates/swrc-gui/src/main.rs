#![windows_subsystem = "windows"]

use eframe::egui;
use std::{
    ffi::OsString,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// What a running job reports to the window.
enum JobEvent {
    /// Step `index` of `count` started (an `swrc` subcommand).
    Step {
        index: usize,
        count: usize,
        name: String,
        at: Instant,
    },
    Line(String),
    Progress {
        phase: String,
        done: u64,
        total: u64,
    },
    /// The parts a step will do and how long each takes, about (an
    /// `@plan` line: swrc_profiles::onebar), for its one bar.
    Plan(Vec<(String, f64)>),
    Finished {
        success: bool,
        end: runtimes::End,
        code: Option<i32>,
    },
    Failed(String),
    /// Stopped by Cancel all (no error to show).
    Cancelled,
}

/// Progress of the current phase of the current step.
struct PhaseState {
    phase: String,
    done: u64,
    total: u64,
    started: Instant,
    /// Smoothed progress rate (units a second) and the estimate made at
    /// the last report (when, seconds left): shown counting down between
    /// reports instead of growing until the next chunk lands.
    rate: f64,
    eta: Option<(Instant, f64)>,
}

impl PhaseState {
    fn new(phase: String, done: u64, total: u64) -> Self {
        PhaseState {
            phase,
            done,
            total,
            started: Instant::now(),
            rate: 0.0,
            eta: None,
        }
    }

    fn report(&mut self, done: u64, total: u64) {
        // A part without a count that now has one: its count starts here.
        // (The same count from several threads can come out of order.)
        if self.total == 0 && total > 0 {
            *self = PhaseState::new(std::mem::take(&mut self.phase), done, total);
            return;
        }
        let done = if total == self.total { done.max(self.done) } else { done };
        let advanced = done > self.done;
        self.done = done;
        self.total = total;
        let secs = self.started.elapsed().as_secs_f64();
        if !advanced || done == 0 || secs < 2.0 || done >= total {
            return;
        }
        let rate = done as f64 / secs;
        self.rate = if self.rate > 0.0 { self.rate * 0.7 + rate * 0.3 } else { rate };
        let left = (total - done) as f64 / self.rate;
        // Keep it from bouncing back up by small amounts.
        let left = match self.eta {
            Some((at, old)) => {
                let counted = (old - at.elapsed().as_secs_f64()).max(0.0);
                if left > counted && left < counted * 1.15 { counted } else { left }
            }
            None => left,
        };
        self.eta = Some((Instant::now(), left));
    }

    /// Its part without a count, or one whose count is done while it
    /// still works (the shader step: what follows its last count): shown
    /// moving, with its own seconds, so it never looks stuck at 0% or 100%.
    fn uncounted(&self) -> bool {
        self.total == 0 || self.done >= self.total
    }

    /// The bar's fraction (0 without a count).
    fn fraction(&self) -> f32 {
        if self.total > 0 { (self.done as f32 / self.total as f32).clamp(0.0, 1.0) } else { 0.0 }
    }

    /// What it is and how far, for a line of its own: "Building the
    /// graphics pipelines: 42%", "Saving the graphics driver's cache · 12s"
    /// (an uncounted part's seconds once there are a few).
    fn status(&self) -> String {
        let name = phase_text(&self.phase).0;
        let secs = self.started.elapsed();
        match () {
            _ if self.uncounted() && secs >= Duration::from_secs(2) => format!("{name}… {}", duration_text(secs)),
            _ if self.uncounted() => format!("{name}…"),
            _ => format!("{name}: {:.0}%", self.fraction() * 100.0),
        }
    }

    /// Seconds left now (counting down since the last report).
    fn left(&self) -> Option<f64> {
        self.eta.map(|(at, left)| (left - at.elapsed().as_secs_f64()).max(0.0))
    }
}

/// The shader step's one bar (swrc_profiles::onebar): its parts' counts
/// made one 0 to 100%, where each part's own count used to fill the bar to
/// 100% five times or so. The part at hand is named beside it.
pub(crate) struct StepBar {
    bar: swrc_profiles::onebar::OneBar,
    started: Instant,
    /// The part last shown, and whether its value was a guess (no count).
    last: Option<(String, bool)>,
    left: Option<f64>,
}

impl StepBar {
    pub(crate) fn new() -> Self {
        StepBar { bar: swrc_profiles::onebar::OneBar::shader_step(), started: Instant::now(), last: None, left: None }
    }

    pub(crate) fn plan(&mut self, parts: &[(String, f64)]) {
        self.bar.plan(parts);
    }

    /// Up to date with the part at hand (called a few times a second: a
    /// part without a count moves on its expected time).
    pub(crate) fn tick(&mut self, p: Option<&PhaseState>) {
        if let Some(p) = p.filter(|p| swrc_profiles::onebar::in_shader_step(&p.phase)) {
            let guessed = p.total == 0;
            let f = if guessed {
                let expected = self.bar.expected(&p.phase).unwrap_or(5.0).max(1.0);
                swrc_profiles::onebar::guess(p.started.elapsed().as_secs_f64(), expected)
            } else {
                p.fraction() as f64
            };
            // A part that had no count and has one now: on from where the
            // guess got to.
            if self.last.as_ref().is_some_and(|(at, g)| *at == p.phase && *g && !guessed) {
                self.bar.rebase(f);
            }
            self.bar.part(&p.phase, f);
            self.last = Some((p.phase.clone(), guessed));
        }
        self.left = self.bar.left(self.started.elapsed().as_secs_f64());
    }

    pub(crate) fn finish(&mut self) {
        self.bar.finish();
        self.left = None;
    }

    pub(crate) fn fraction(&self) -> f32 {
        self.bar.fraction() as f32
    }

    pub(crate) fn percent(&self) -> u32 {
        self.bar.percent()
    }

    /// " · about 1m 20s left" (or nothing while too little is known).
    pub(crate) fn left_text(&self) -> String {
        time_left_text(self.left, self.fraction()).unwrap_or_default()
    }

    /// The part at hand by name, with the step's one percent: "Building
    /// the graphics pipelines — 63%".
    pub(crate) fn status(&self, p: Option<&PhaseState>) -> String {
        let name = p.map_or("Reading the game's files", |p| phase_text(&p.phase).0);
        format!("{name} — {}%", self.percent())
    }
}

/// What the progress bar adds about the time left (`left`: the guess in
/// seconds, counted down since the last progress; `fraction`: how far).
fn time_left_text(left: Option<f64>, fraction: f32) -> Option<String> {
    match left? {
        left if left >= 5.0 => Some(format!(" · about {} left", duration_text(Duration::from_secs_f64(left)))),
        // The guess ran out: "almost done" only near the end (it said so
        // at 47% of Animal Crossing's C, over an hour from the end, while
        // the largest files compiled).
        _ if fraction >= 0.9 => Some(" · almost done".to_string()),
        _ => Some(" · taking longer than expected".to_string()),
    }
}

/// Under the compile bar: what compiles now (`now`: files, the longest
/// for, on its own after the others) and, when no file has finished for a
/// while (`done` files so far, the last `quiet` ago), that Homeport is
/// still working. A Steam Deck's Prepare sat at "0 compiled" for half an
/// hour and was cancelled twice as stuck.
fn compiling_note(now: Option<(u64, Duration, bool)>, done: u64, quiet: Duration) -> Option<String> {
    use swrc_recomp::compile::{STILL_WORKING, compiling_now_text, still_working};
    let now = now.and_then(|(files, longest, alone)| compiling_now_text(files, longest, alone));
    match (now, still_working(done, quiet)) {
        (Some(n), true) => Some(format!("{n}. {STILL_WORKING}")),
        (Some(n), false) => Some(n),
        (None, true) => Some(STILL_WORKING.to_string()),
        (None, false) => None,
    }
}

/// The time left while compiling: no guess before a few files are done
/// (a first guess said 966 min), then as `time_left_text`.
fn compile_time_left(files_done: u64, left: Option<f64>, fraction: f32) -> Option<String> {
    if files_done < 3 { Some(" · working out the time left…".to_string()) } else { time_left_text(left, fraction) }
}

/// The Build step's note when it compiles fewer files at once to fit in
/// memory (level 1) or memory is almost full (2); `gb`: the PC's memory, 0
/// when unknown.
fn memory_note(level: u64, gb: u64) -> String {
    let size = if gb > 0 { format!(" ({gb} GB)") } else { String::new() };
    if level >= 2 {
        format!("Memory is almost full{size}: the build goes on, but slowly. Closing other programs (browsers, games) speeds it up.")
    } else {
        format!("Building fewer files at once to fit in memory{size}")
    }
}

/// Under the compile bar while a linked PC compiles ("Compile on: My PC"):
/// `at` files there, `waiting` of them for their turn.
fn pc_note(at: u64, waiting: u64) -> String {
    let files = |n: u64| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
    let busy = at - waiting.min(at);
    match (busy, waiting) {
        (0, 0) => "Your PC is ready for the next file".to_string(),
        (b, 0) => format!("Your PC is compiling {}", files(b)),
        (b, w) => format!("Waiting for your PC: {} queued there, {b} compiling", files(w)),
    }
}

/// Friendly name and a few rotating remarks per phase reported by `swrc`.
#[allow(unused_imports)]
use i18n::{t, tr};
mod advice;
mod afterplay;
mod amiibo;
mod amiibopics;
mod figure;
mod couch;
mod buildfiles;
mod discord;
mod discordlink;
mod discordstatus;
mod drvhint;
mod errors;
mod flow;
mod focus;
mod games;
mod gamestats;
mod i18n;
mod icon;
mod instance;
mod language;
mod lastrun;
mod library;
mod mods;
mod oldcode;
mod look;
mod mandatory;
mod net;
mod ocw;
mod pake;
mod online;
mod pad;
mod pick;
mod portable;
#[cfg(all(test, windows))]
mod padwalk;
#[cfg(all(test, windows))]
mod pictures;
mod queue;
mod refresh;
mod ready;
mod repeat;
mod report;
mod saveimport;
mod runtimes;
mod seal;
mod setup;
mod sgdb;
mod sixty;
mod start;
mod statsask;
mod steam;
mod sync;
mod sysblock;
mod updater;
mod warmshare;
mod window;

use swrc_profiles::support;
use window::Page;

/// A failed allocation is noted before Homeport ends (lastrun.rs): it is
/// said at the next start.
#[global_allocator]
static ALLOCATOR: lastrun::NoteOnFailure = lastrun::NoteOnFailure;

/// What the drive picker is choosing.
#[derive(Clone, PartialEq)]
enum PickFor {
    /// Where new games go (first run, or Change…).
    Library,
    /// Where to move this game.
    Move(PathBuf),
}

/// The drive picker, while it is open.
struct LibraryPick {
    purpose: PickFor,
    drives: Vec<library::Drive>,
    chosen: usize,
}

enum MoveMsg {
    Progress(u64, u64),
    Done(Result<PathBuf, String>),
}

/// A game being moved to another drive.
struct Moving {
    from: PathBuf,
    rx: Receiver<MoveMsg>,
    done: u64,
    total: u64,
}

/// Where the self-update stands.
enum UpdateState {
    Off,
    Checking,
    UpToDate,
    Available(updater::Release),
    Installing(usize, usize),
    Installed(String),
    /// The check failed.
    Failed(String),
    /// The update couldn't be installed: why, and the update to try again.
    NotInstalled(String, updater::Release),
}

enum UpdateMsg {
    Checked(Result<Option<updater::Release>, String>),
    Progress(usize, usize),
    Installed(Result<String, (String, updater::Release)>),
}

fn phase_text(phase: &str) -> (&'static str, &'static [&'static str]) {
    match phase {
        "romfs-image" => (
            "Copying the game's assets (RomFS image)",
            &["Boxing up every texture, model and tune…", "Bytes are on the move. Lots of bytes."],
        ),
        "romfs-files" => (
            "Unpacking asset files",
            &["Unfolding the RomFS so you can browse it later…", "Filing everything into folders…"],
        ),
        "load" => ("Loading the game's modules", &["Lining up rtld, main and the SDK the way the Switch does…"]),
        "analyze" => (
            "Hunting for functions",
            &[
                "Following every call and branch through the code…",
                "Mapping out the game's code, one function at a time…",
            ],
        ),
        "emit" => (
            "Translating ARM64 into C",
            &["Teaching your PC to speak Switch…", "Rewriting each instruction as portable C…"],
        ),
        "write" => ("Writing the C files", &["Saving the translation to disk…"]),
        "compiler.setup" if cfg!(windows) => (
            "Installing Microsoft's C++ Build Tools (once, 10 to 20 minutes, needs the internet)",
            &["Windows will ask you to allow it: choose Yes.", "Getting the compiler, linker and Windows SDK from Microsoft…"],
        ),
        "compiler.wait" => (
            "Waiting for Microsoft's Visual Studio Installer to finish",
            &["It is already running, perhaps from an earlier Prepare. If its window says it's done, close it."],
        ),
        "compiler.fast" => (
            "Setting up the fast compiler (once, a 280 MB download)",
            &["Getting LLVM's clang, which builds games several times faster than Microsoft's compiler…", "If it can't be set up, Homeport builds with Microsoft's compiler instead."],
        ),
        "compiler.unpack" => ("Setting up the fast compiler: unpacking", &["Keeping only the parts the compiler needs, about 200 MB…"]),
        "compiler.portable" => (
            "Setting up Homeport's own compiler (once, a 57 MB download)",
            &["Getting a small C compiler that needs nothing installed on the system…"],
        ),
        "compiler.portable.unpack" => ("Setting up Homeport's own compiler: unpacking", &["About 420 MB in Homeport's own folder…"]),
        "compiler.setup" => (
            "Setting up the compiler (once, about 5 minutes, needs the internet)",
            &["Making a small Ubuntu compiler box for Homeport..."],
        ),
        "shaders" => (
            "Preparing the game's shaders",
            &["Translating graphics programs now, so they don't hitch the first time you see them…"],
        ),
        "shader archives" => ("Looking through the game's files for shaders", &["Opening the game's archives one by one…"]),
        "shader variants" => (
            "Preparing the game's shader variants",
            &["Translating each graphics program for the ways the game draws with it…"],
        ),
        "pipelines" => (
            "Building the graphics pipelines",
            &["Your graphics driver is building them now, so the first play doesn't stop to wait…"],
        ),
        // The shader step's parts without a count (swrc shaders, prebuild).
        "shader pack" => ("Packing the shaders for a quick start", &["Putting every translation into one file the game reads at once…"]),
        "graphics driver" => ("Starting the graphics driver", &["Opening the graphics driver and reading its cache…"]),
        "compute shaders" => ("Building the compute shaders", &["Your graphics driver is building them now…"]),
        "pipeline cache" => ("Saving the graphics driver's cache", &["Writing what the driver built, so the game finds it…"]),
        "compile" => (
            "Compiling with the C compiler",
            &[
                "This is the slow part: a good time for a snack.",
                "Every CPU core is turning C into native code (at low priority, so your PC stays usable).",
                "Big games produce hundreds of MB of C. The compiler is chewing through it.",
            ],
        ),
        "link" => (
            "Linking everything into game.dll",
            &[
                "Stitching hundreds of object files into one module…",
                "Nearly there. The linker takes a few minutes on big games.",
            ],
        ),
        _ => ("Working", &["…"]),
    }
}

/// `<phase> <done> <total>` of an `@progress` line; the phase can be words
/// ("shader archives": read as one word before 0.4.14, such lines were
/// dropped, and the shader step's bar sat at 0% while the game's files were
/// read, minutes on a Steam Deck).
fn progress_line(rest: &str) -> Option<(String, u64, u64)> {
    let mut it = rest.trim().rsplitn(3, ' ');
    let total = it.next()?.parse().ok()?;
    let done = it.next()?.parse().ok()?;
    let phase = it.next()?.trim();
    (!phase.is_empty()).then(|| (phase.to_string(), done, total))
}

/// The step shown while a game's shader step runs again before it plays
/// (games::shader_refresh).
pub const REFRESHING_SHADERS: &str = "Getting the graphics ready for a smooth first play (once)";

/// "3m 05s", "42s".
fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 { format!("{}m {:02}s", s / 60, s % 60) } else { format!("{s}s") }
}

/// Reads the file a program writes until `ended`, then what is left of it.
/// Opened anew each time: wait_started_again looks who has it open.
struct Tail {
    path: PathBuf,
    at: u64,
    ended: Arc<AtomicBool>,
}

impl std::io::Read for Tail {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Seek;
        loop {
            let last = self.ended.load(Ordering::SeqCst);
            // The game cut its log short: on from its end.
            if let Ok(m) = std::fs::metadata(&self.path) {
                self.at = self.at.min(m.len());
            }
            if let Ok(mut f) = std::fs::File::open(&self.path)
                && f.seek(std::io::SeekFrom::Start(self.at)).is_ok()
                && let Ok(n) = f.read(buf)
                && n > 0
            {
                self.at += n as u64;
                return Ok(n);
            }
            if last {
                return Ok(0);
            }
            // All of it is read: the middle of a long one may go.
            if let Some(len) = games::cut_log(&self.path) {
                self.at = len;
            }
            thread::sleep(Duration::from_millis(250));
        }
    }
}

/// A step's environment: only a Prepare that carries on from one that
/// stopped keeps earlier results (swrc's resume.rs). Any other Prepare,
/// and Extract or Recompile pressed by themselves, do the step again, as
/// before 0.4.11.
fn resume_env(mut env: Vec<(String, String)>, prepare: bool, carry_on: bool) -> Vec<(String, String)> {
    if !(prepare && carry_on) {
        env.push(("SWRC_NO_RESUME".into(), "1".into()));
    }
    env
}

/// Runs `swrc` with `args`, forwarding its output and progress lines.
/// `play`: it plays the game in this folder, and runs in it (what the game
/// window writes, such as problem_reports/, is looked for there). A game
/// writes in a file (last_run.log, as when Steam starts it), not to a pipe:
/// it doesn't depend on Homeport then, however Homeport ends. With a pipe
/// every version up to 0.4.0 stopped at its next line once Homeport was gone.
fn run_step(cli: &Path, args: &[OsString], play: Option<&Path>, env: &[(String, String)], sender: &Sender<JobEvent>, child_id: &Mutex<Option<u32>>) -> Result<std::process::ExitStatus, String> {
    use std::io::BufRead;
    use std::process::Stdio;
    let mut command = Command::new(cli);
    if let Some(game) = play {
        command.current_dir(game);
    }
    command
        .args(args)
        .envs(env.iter().cloned())
        .env("SWRC_PROGRESS", "1")
        // Nothing to read: with Homeport started from Konsole, a step's
        // tools got the terminal, and the Steam Deck's container launcher,
        // reading it from a compile's process group, was stopped by the
        // system for good (0.4.15: Deck-only builds never ended).
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window; preparation runs below normal priority (the
        // compiler inherits it) so the desktop and this window stay smooth.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        command.creation_flags(if play.is_some() {
            CREATE_NO_WINDOW
        } else {
            CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        });
    }
    let log = play.map(|g| g.join("last_run.log"));
    let in_file = log.as_deref().is_some_and(|log| {
        // Written at its end, wherever that is (games::cut_log).
        // The last play's log stays as last_run.1.log (and .2).
        let Ok(out) = swrc_profiles::rotate_then(log, || std::fs::File::create(log)).and_then(|_| std::fs::OpenOptions::new().append(true).open(log)) else { return false };
        let Ok(err) = out.try_clone() else { return false };
        command.stdout(out).stderr(err).env("SWRC_LOG_FILE", log);
        true
    });
    #[cfg(unix)]
    if let Some(game) = play
        && !env.iter().any(|(k, _)| k == "SWRC_PLAY_LOCK")
    {
        net::pass_on(game, &mut command);
    }
    let mut child = command.spawn().map_err(|e| format!("Could not start swrc: {e}"))?;
    // Its copies of the file go: only the game has it open now.
    drop(command);
    *child_id.lock().unwrap() = Some(child.id());
    #[cfg(unix)]
    if play.is_some() {
        games::stop_signals::pass_on(child.id());
    }
    let forward = |stream: Box<dyn std::io::Read + Send>, sender: Sender<JobEvent>| {
        thread::spawn(move || {
            // By bytes: a line that isn't UTF-8 ended the reading (and with a
            // pipe, the program).
            for line in std::io::BufReader::new(stream).split(b'\n').map_while(Result::ok) {
                let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(&line)).into_owned();
                let event = match (line.strip_prefix("@progress "), line.strip_prefix("@plan ")) {
                    (Some(rest), _) => match progress_line(rest) {
                        Some((phase, done, total)) => JobEvent::Progress { phase, done, total },
                        None => continue,
                    },
                    (_, Some(plan)) => JobEvent::Plan(swrc_profiles::onebar::parse_plan(plan)),
                    _ => JobEvent::Line(line),
                };
                if sender.send(event).is_err() {
                    break;
                }
            }
        })
    };
    let ended = Arc::new(AtomicBool::new(false));
    let log = log.filter(|_| in_file);
    let readers = [
        child.stdout.take().map(|s| forward(Box::new(s), sender.clone())),
        child.stderr.take().map(|s| forward(Box::new(s), sender.clone())),
        log.clone().map(|path| forward(Box::new(Tail { path, at: 0, ended: ended.clone() }), sender.clone())),
    ];
    let status = child.wait().map_err(|e| format!("swrc did not finish: {e}"));
    #[cfg(unix)]
    if play.is_some() {
        games::stop_signals::ended();
    }
    if let Some(log) = &log {
        games::wait_started_again(log);
    }
    ended.store(true, Ordering::SeqCst);
    *child_id.lock().unwrap() = None;
    let status = status?;
    for r in readers.into_iter().flatten() {
        let _ = r.join();
    }
    Ok(status)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Info,
    Extract,
    Recompile,
    Build,
    Play,
    /// Extract, recompile and build in one go.
    Prepare,
    /// Build again the files an older Homeport built with the scheduler off
    /// (oldcode.rs).
    Mend,
}

struct ErrorNotice {
    /// What the player is told: the cause with its numbers, the steps for
    /// this system, when to ask for help (advice.rs).
    advice: advice::Advice,
    /// The step's exit code (errors::exit_code), for Copy details.
    exit: Option<i32>,
    /// The same, in game stats' fixed words (errors::reason).
    reason: errors::Reason,
    step: String,
    log: String,
    gpu: Option<String>,
    /// The program's own "error: …" line, when it said one.
    cause: Option<String>,
    include_details: bool,
    note: Option<&'static str>,
    /// The game it is about (its folder and dump), as when it happened.
    folder: PathBuf,
    nsp: String,
    /// The whole log when it happened ("Send the log" sends its end).
    full_log: String,
    /// How long the game had played (a Play that failed), and its folder.
    played_minutes: Option<u32>,
    game_folder: PathBuf,
    /// "Send the log": the text as it will be sent, shown first.
    log_preview: Option<String>,
    /// Its sending, then how it went.
    log_sent: Option<std::sync::Arc<std::sync::Mutex<Option<Result<(), String>>>>>,
    /// A random code for this report (B15): shown here, said in Copy
    /// details and at the top of a sent log, so a post in #help finds its
    /// log. New for every report; nothing else is in it.
    support: String,
}

/// What went wrong with the last game, until dismissed or something starts.
struct Problem {
    /// The game it is about: its report is made from here.
    folder: PathBuf,
    /// It was played; else it was being prepared.
    played: bool,
    /// The explanation, in plain words.
    text: String,
}

/// What `swrc control` read of a chosen game: its folder has its name and
/// icon now, and this is its title id.
struct Control {
    folder: PathBuf,
    nsp: String,
    title: Option<u64>,
}

impl ErrorNotice {
    /// Why, in a line: what the program said, else the general explanation.
    fn why(&self) -> String {
        self.cause.clone().unwrap_or_else(|| self.advice.what.clone())
    }
}

/// The game stats question, or only the example (from the settings).
pub struct StatsAsk {
    pub example: bool,
    pub asking: bool,
}

/// "Send to the Homeport team" in Report a problem.
enum ReportSend {
    /// What goes, for the player to read first (`fresh`: frames the Send
    /// button still takes the focus in, for a controller).
    Ask { zip: PathBuf, files: Vec<(String, u64)>, with_save: bool, fresh: u8 },
    Sending(std::sync::mpsc::Receiver<Result<String, String>>),
    /// The code (`fresh`: Copy takes the focus once).
    Sent(String, u8),
    Failed(String),
}

struct SwrcApp {
    /// Until when full screen keeps taking the keyboard focus (focus.rs), and the last try.
    focus_until: Option<Instant>,
    focus_tried: Option<Instant>,
    keys: String,
    title_keys: String,
    nsp: String,
    /// The game's update and DLC NSPs (optional).
    extras: Vec<String>,
    output: String,
    shared_fonts: String,
    /// The release feed Homeport checks for its own updates.
    update_feed: String,
    update_state: UpdateState,
    update_rx: Option<Receiver<UpdateMsg>>,
    /// The player asked for this check: say how it went.
    update_asked: bool,
    /// When to look for a new Homeport again (every few hours while open).
    update_next: Option<Instant>,
    /// The version the player said Later to: not offered again until
    /// Homeport starts again (or they ask).
    update_later: Option<String>,
    /// An update the feed requires before anything is prepared or played
    /// (mandatory.rs).
    update_must: Option<updater::Release>,
    /// "Play anyway this time", after an update that failed.
    update_skip: bool,
    /// The required update is put off until the next start (Update later,
    /// or found during the session): a banner instead of the screen.
    update_deferred: bool,
    /// Update later was pressed: its warning is on the screen.
    update_warn: bool,
    /// Prepare (or one of its steps) was pressed while an update is
    /// required: the Update required screen is up, and this goes on after
    /// Update later (mandatory.rs).
    update_at_prepare: Option<Action>,
    /// The feed was looked at once in this session already (a requirement
    /// found after that never brings the screen up).
    update_looked: bool,
    /// The last look at the feed didn't reach it.
    update_offline: bool,
    /// Opened by `--launch` for the game in this folder, which waits for a
    /// required update.
    launch: Option<PathBuf>,
    /// The last game played or prepared stopped with an error.
    problem: Option<Problem>,
    /// The game folder whose repeated Prepare failure was read, and it
    /// (repeat.rs): the Prepare button gives way to its steps.
    again: Option<(PathBuf, Option<repeat::Again>)>,
    /// A failed step, shown in plain words with copy/report actions.
    error_notice: Option<ErrorNotice>,
    /// Settings as last saved, and when they were last compared.
    saved: String,
    saved_at: Instant,
    /// The settings file is there but couldn't be read yet.
    settings_unread: bool,
    log: String,
    /// While a Prepare (or another step) runs: its log file in the game's
    /// folder, and how much of `log` is in it. Written as lines arrive, so
    /// the log is there to send us even if Homeport itself closes.
    job_log: Option<(std::fs::File, usize)>,
    /// A Prepare's note for the next start, should Homeport close during
    /// it (lastrun.rs): when it was last written.
    job_noted: Option<Instant>,
    running: bool,
    /// The version of swrc that plays the game (runtimes.rs).
    playing_with: String,
    receiver: Option<Receiver<JobEvent>>,
    job_started: Instant,
    /// The game folder and dump the running job is for (the steps may show
    /// another game meanwhile), and how to stop it: a flag its thread
    /// checks between steps, and the swrc it runs now.
    job_folder: PathBuf,
    job_nsp: String,
    job_stop: Arc<AtomicBool>,
    job_child: Arc<Mutex<Option<u32>>>,
    /// The game itself was started (Play: its shader step may come first),
    /// or won't be (stop_at_exit).
    job_game: Arc<AtomicBool>,
    /// Add to Steam in the background: what it did, once done.
    steam_adding: Option<Receiver<String>>,
    /// Games to prepare one after another (queue.rs); the Prepare several
    /// games window (games not prepared yet, and which are ticked).
    queue: queue::Queue,
    several: Option<Vec<(PathBuf, bool)>>,
    several_note: String,
    /// The computer is being kept from sleeping (while games prepare).
    awake: bool,
    step: (usize, usize, String),
    phase: Option<PhaseState>,
    /// The shader step's one bar, while it runs.
    shader_bar: Option<StepBar>,
    /// Files compiled and to compile, while compiling.
    files: Option<(u64, u64)>,
    /// The build compiles fewer files at once to fit in memory (level 1)
    /// or memory is almost full (2), and the machine's memory in GB (0:
    /// unknown).
    memory_limited: Option<(u64, u64)>,
    /// Compiling on a linked PC ("Compile on: My PC"): the files there now,
    /// and how many of them wait there for their turn.
    pc_files: Option<(u64, u64)>,
    /// What compiles here now: files, the longest of them for (when
    /// told), and whether it is one file on its own after the others.
    compiling_now: Option<(u64, Duration, Instant, bool)>,
    /// The files-done count, and since when it has been that.
    files_moved: (u64, Instant),
    /// What the last "Find automatically" said, per step (keys, game).
    keys_note: String,
    game_note: String,
    /// Games, updates and DLC found by "Find automatically", to pick from.
    found_games: Vec<PathBuf>,
    found_updates: Vec<PathBuf>,
    found_dlc: Vec<PathBuf>,
    /// Save import (saveimport.rs): the saves to pick from (with why one
    /// isn't for this game), the chosen folder or .zip, and what the last
    /// search or import said. Picking one imports it.
    found_saves: Vec<(saveimport::Found, Option<String>)>,
    save_source: String,
    save_note: String,
    /// The last save chosen (a typed path is taken once).
    save_picked: String,
    /// .zip files unpacked for `found_saves` (removed with the list).
    save_scans: Vec<saveimport::Scan>,
    /// A save chosen while Prepare runs (or before it): the game's folder
    /// and the save, imported when Prepare finishes there.
    save_waiting: Option<(PathBuf, PathBuf)>,
    /// The Saves window's list of backups, while it's open (for this game).
    backups: Option<(PathBuf, Vec<games::Backup>)>,
    /// Advanced > Mods: what the last action said, and a removal waiting
    /// for its yes, each with the game it is about (shown on that game's
    /// page only).
    mods_note: String,
    mods_note_for: PathBuf,
    mods_remove: Option<(PathBuf, String)>,
    /// The removal question was on screen this frame: one that isn't (the
    /// page or Advanced was left) is dropped, as Keep it.
    mods_remove_drawn: bool,
    /// A mod folder being copied in, and the game it goes to.
    mods_adding: Option<(PathBuf, std::sync::mpsc::Receiver<Result<String, String>>)>,
    /// The game whose mod folder Homeport's own picker is choosing (Game Mode).
    mods_pick_game: Option<PathBuf>,
    /// The game whose Advanced section opens (with the focus on it) when it
    /// is next drawn: its menu's "Advanced: …" item.
    pub advanced_open: Option<PathBuf>,
    /// Steam is installed here (for "Add to Steam").
    steam_found: bool,
    /// Console firmware (for the fonts); empty: found automatically.
    firmware: String,
    /// Prepared games' working folders (the list on the left).
    games: Vec<String>,
    /// The game Play starts (the working folder, or one from the list).
    play_target: PathBuf,
    /// The action running now.
    action: Option<Action>,
    /// Game icons for the list, by folder: (bright, grey); None: no icon.
    icons: std::collections::HashMap<PathBuf, Option<(egui::TextureHandle, egui::TextureHandle)>>,
    /// The list's blocks, the title ids in it, and when and for which
    /// games they were read (refresh_blocks).
    blocks: Vec<Vec<games::Entry>>,
    have: Vec<String>,
    /// Games hidden from the list and the full-screen shelf (title ids, or
    /// folders), and which games the list shows.
    hidden: std::collections::BTreeSet<String>,
    list_filter: games::ListFilter,
    blocks_of: Vec<String>,
    blocks_at: Option<Instant>,
    /// Where each game gets its own folder.
    games_root: String,
    /// The game file and extras last seen, to notice a new choice.
    seen_nsp: String,
    seen_extras: Vec<String>,
    /// Background reads of a chosen game's name and icon (folder when done).
    control_tx: Sender<Control>,
    control_rx: Receiver<Control>,
    /// The game file and keys the game's title id was last looked for with.
    id_asked: (String, String),
    /// A plain-words note on what to do next (clicking a grey game).
    guide: Option<String>,
    /// Choose a save: the game it's open for, the save being played, a
    /// rename in progress (slot, text), a removal awaiting yes.
    picker: Option<PathBuf>,
    play_slot: String,
    renaming: Option<(String, String)>,
    confirm_remove: Option<String>,
    /// The folder saves sync through (Syncthing's, or a cloud drive's).
    sync_folder: String,
    /// Where Prepare compiles: a linked PC's id, or empty for this machine.
    compile_on: String,
    /// The sync choices are showing in Choose a save; what linking said.
    sync_open: bool,
    sync_note: String,
    /// Delete build is asking about this game; Properties shows this one.
    confirm_delete: Option<PathBuf>,
    properties: Option<PathBuf>,
    /// Homeport version is open for this game; and a game that stopped
    /// early could go back to a version it worked with.
    versions: Option<PathBuf>,
    /// The Start with window (a title of several programs): its game.
    start_with: Option<PathBuf>,
    offer: Option<runtimes::Offer>,
    /// The offer of 60 fps in a game this computer can hold it in (sixty.rs),
    /// asked between sessions.
    sixty_offer: Option<sixty::Offer>,
    /// Report a problem: the game it is about, what the player wrote,
    /// whether the save goes in, and what building the report said.
    reporting: Option<PathBuf>,
    report_text: String,
    report_save: bool,
    report_done: Option<Result<PathBuf, String>>,
    /// "Send to the Homeport team": where that is (asking, sending, sent).
    report_send: Option<ReportSend>,
    /// The games library was chosen (first run asks once, as Steam does).
    library_chosen: bool,
    library_pick: Option<LibraryPick>,
    /// The saved library folder that isn't there any more, while the drive
    /// picker asks where games go instead (it is never made again unasked).
    library_gone: Option<String>,
    /// The library folder as it was last seen on disk (saved): one chosen
    /// but not made yet (a drive picked, nothing prepared) is not "gone".
    library_seen: String,
    /// Homeport's own file and folder picker (Game Mode, pick.rs).
    file_pick: Option<pick::Picker>,
    /// A library folder chosen there, for the drive picker.
    picked_library: Option<PathBuf>,
    moving: Option<Moving>,
    /// What the last move did.
    move_note: String,
    /// A portable copy being made (portable.rs); what the last one did
    /// (for this game); the game Homeport's own picker chooses a place for.
    portable: Option<Moving>,
    portable_note: (PathBuf, String),
    /// "Bring my SteamGridDB key along" for the next portable copy (off
    /// at every start).
    portable_bring_key: bool,
    portable_pick_game: Option<PathBuf>,
    /// Troubleshooting tools > Keep build files: Prepare leaves the C code
    /// and object files in recomp/ (normally removed when it's done).
    keep_build_files: bool,
    /// The player's own SteamGridDB API key (sgdb.rs): Add to Steam's
    /// pictures. Kept in the settings file only, never logged.
    sgdb_key: String,
    /// The one-time offer to remove older versions' build files was
    /// answered (or there was nothing worth asking about).
    old_builds_asked: bool,
    old_builds: buildfiles::OldBuilds,
    /// Games an older Homeport built with code that can be wrong on Linux
    /// (oldcode.rs).
    old_code: oldcode::OldCode,
    /// The Link another computer window is open.
    link_open: bool,
    /// Prepare was pressed for a game Homeport doesn't support yet: the
    /// warning shown before it starts (its title id).
    /// Why Prepare game won't prepare the chosen game (not supported, or
    /// not a version Homeport prepares), shown until closed.
    prepare_refusal: Option<String>,
    /// The Play online with friends window, and its servers found on this
    /// network (None: still looking), the address typed, and a note.
    online_open: bool,
    online_found: std::sync::Arc<std::sync::Mutex<Option<Vec<online::Found>>>>,
    online_addr: String,
    /// Shared warm-up lists (warmshare.json).
    warmshare: warmshare::Settings,
    /// Game stats: the player's answer, the question while it shows, and
    /// whether it is still to be shown at this start.
    stats_on: bool,
    stats_ask: Option<StatsAsk>,
    stats_due: bool,
    /// The Discord page (discord.rs): open, and open as the offer at the
    /// start (closing it then answers the offer); the card after the first
    /// prepared game.
    discord_open: bool,
    discord_offer: bool,
    discord_card: bool,
    /// What is asked at the first start and after an update, in order
    /// (flow.rs), and its What's new step.
    flow: flow::Flow,
    whats_new: bool,
    online_note: String,
    online_mode: online::Mode,
    /// The address typed for friends in other homes, and this computer's
    /// VPN address when the window opened.
    online_host: String,
    online_vpn: Option<std::net::Ipv4Addr>,
    /// Addresses being typed for linked computers (by their id).
    sync_places: std::collections::HashMap<String, String>,
    /// Homeport's profiles (players), as last read; the Profiles window is
    /// open; the profile being renamed and the name typed.
    profiles: swrc_profiles::Store,
    profiles_open: bool,
    /// The amiibo page.
    amiibo: amiibo::Page,
    profile_edit: Option<(swrc_profiles::Uid, String)>,
    /// Linking: the code shown here, the code typed in.
    link_code: Option<String>,
    link_input: String,
    /// Network sync running in the background, its results, when it last
    /// ran.
    net_busy: std::sync::Arc<std::sync::atomic::AtomicBool>,
    net_tx: Sender<net::Outcome>,
    net_rx: Receiver<net::Outcome>,
    net_last: Instant,
    /// Save thumbnails by file (and its time, to notice a new one).
    thumbs: std::collections::HashMap<PathBuf, (std::time::SystemTime, egui::TextureHandle)>,
    /// Console firmware found for the fonts (checked every few seconds).
    firmware_found: Option<PathBuf>,
    firmware_checked: Instant,
    anchor: Option<egui::TextureHandle>,
    /// The games' pictures and colours, and what is behind the page.
    arts: look::Arts,
    scene: couch::Scene,
    /// What the window's right side shows: the steps, or a game (None: the
    /// last one played).
    page: Page,
    shown: Option<PathBuf>,
    /// A supported game clicked before it was set up here.
    want: Option<String>,
    /// The last thing said to the player, and when.
    said: Option<(String, Instant)>,
    /// Full screen, and whether Homeport opens in it.
    couch: couch::Couch,
    full: bool,
}

impl Default for SwrcApp {
    fn default() -> Self {
        let (control_tx, control_rx) = mpsc::channel();
        let (net_tx, net_rx) = mpsc::channel();
        Self {
            focus_until: None,
            focus_tried: None,
            // Nothing is looked up until the player asks (Find automatically).
            keys: String::new(),
            title_keys: String::new(),
            nsp: String::new(),
            extras: Vec::new(),
            output: default_output().display().to_string(),
            steam_found: !steam::account_dirs().is_empty(),
            shared_fonts: String::new(),
            update_feed: updater::built_in_feed().unwrap_or_default().to_owned(),
            update_state: UpdateState::Off,
            update_must: None,
            update_skip: false,
            update_deferred: false,
            update_at_prepare: None,
            update_warn: false,
            update_looked: false,
            update_offline: false,
            launch: None,
            update_asked: false,
            update_next: None,
            update_later: None,
            update_rx: None,
            problem: None,
            again: None,
            error_notice: None,
            saved: String::new(),
            saved_at: Instant::now(),
            settings_unread: false,
            log: "Welcome to Homeport. Choose your keys and your game, then Prepare game and Play.\n\
                  No key contents are shown or stored by this interface."
                .to_owned(),
            job_log: None,
            job_noted: None,
            running: false,
            playing_with: String::new(),
            receiver: None,
            job_started: Instant::now(),
            job_folder: PathBuf::new(),
            job_nsp: String::new(),
            job_stop: Default::default(),
            job_child: Default::default(),
            job_game: Default::default(),
            steam_adding: None,
            queue: Default::default(),
            several: None,
            several_note: String::new(),
            awake: false,
            step: (0, 0, String::new()),
            phase: None,
            shader_bar: None,
            files: None,
            memory_limited: None,
            pc_files: None,
            compiling_now: None,
            files_moved: (0, Instant::now()),
            keys_note: String::new(),
            game_note: String::new(),
            found_games: Vec::new(),
            found_updates: Vec::new(),
            found_dlc: Vec::new(),
            found_saves: Vec::new(),
            save_source: String::new(),
            save_note: String::new(),
            save_picked: String::new(),
            save_scans: Vec::new(),
            save_waiting: None,
            backups: None,
            mods_note: String::new(),
            mods_note_for: PathBuf::new(),
            mods_remove: None,
            advanced_open: None,
            mods_remove_drawn: false,
            mods_adding: None,
            mods_pick_game: None,
            firmware: String::new(),
            games: Vec::new(),
            play_target: PathBuf::new(),
            action: None,
            icons: Default::default(),
            blocks: Vec::new(),
            have: Vec::new(),
            hidden: Default::default(),
            list_filter: games::ListFilter::All,
            blocks_of: Vec::new(),
            blocks_at: None,
            anchor: None,
            arts: Default::default(),
            scene: Default::default(),
            page: Page::Game,
            shown: None,
            want: None,
            said: None,
            couch: Default::default(),
            full: false,
            games_root: default_games_root().display().to_string(),
            seen_nsp: String::new(),
            seen_extras: Vec::new(),
            control_tx,
            control_rx,
            id_asked: Default::default(),
            guide: None,
            picker: None,
            play_slot: String::new(),
            sync_folder: String::new(),
            compile_on: String::new(),
            sync_open: false,
            sync_note: String::new(),
            link_open: false,
            prepare_refusal: None,
            online_open: false,
            online_found: Default::default(),
            online_addr: String::new(),
            warmshare: warmshare::load(),
            stats_on: gamestats::on(),
            stats_ask: None,
            stats_due: false,
            discord_open: false,
            discord_offer: false,
            discord_card: false,
            flow: flow::Flow::default(),
            whats_new: false,
            online_note: String::new(),
            online_mode: online::load(),
            online_host: String::new(),
            online_vpn: None,
            sync_places: Default::default(),
            profiles: swrc_profiles::Store::default(),
            profiles_open: false,
            amiibo: Default::default(),
            profile_edit: None,
            confirm_delete: None,
            properties: None,
            versions: None,
            start_with: None,
            offer: None,
            sixty_offer: None,
            reporting: None,
            report_text: String::new(),
            report_save: false,
            report_done: None,
            report_send: None,
            library_chosen: false,
            library_pick: None,
            library_gone: None,
            library_seen: String::new(),
            file_pick: None,
            picked_library: None,
            moving: None,
            move_note: String::new(),
            portable: None,
            portable_note: Default::default(),
            portable_bring_key: false,
            portable_pick_game: None,
            keep_build_files: false,
            sgdb_key: String::new(),
            old_builds_asked: false,
            old_builds: Default::default(),
            old_code: Default::default(),
            link_code: None,
            link_input: String::new(),
            net_busy: Default::default(),
            net_tx,
            net_rx,
            net_last: Instant::now() - Duration::from_secs(3600),
            renaming: None,
            confirm_remove: None,
            thumbs: Default::default(),
            firmware_found: games::find_firmware(),
            firmware_checked: Instant::now(),
        }
    }
}

impl SwrcApp {
    fn show_error(&mut self, step: impl Into<String>, exit_code: Option<i32>, technical: &str) {
        let step = step.into();
        let mut log = self.log.clone();
        if !technical.trim().is_empty() && !log.contains(technical) {
            log.push('\n');
            log.push_str(technical);
        }
        let folder = if self.action == Some(Action::Play) { self.play_target.clone() } else { PathBuf::from(self.output.trim()) };
        let measured = advice::Measured::now(&folder, Path::new(self.keys.trim()));
        self.error_notice = Some(ErrorNotice {
            advice: advice::advise(&step, exit_code, &log, &measured, advice::Platform::here()),
            exit: exit_code,
            reason: errors::reason(&step, exit_code, &log),
            step,
            gpu: errors::gpu_name(&log),
            cause: errors::cause(&log).or_else(|| Some(technical.trim().to_owned()).filter(|t| !t.is_empty())),
            log: errors::last_lines(&log, 40),
            include_details: false,
            note: None,
            folder: PathBuf::from(self.output.trim()),
            nsp: self.nsp.clone(),
            played_minutes: (self.action == Some(Action::Play)).then(|| (self.job_started.elapsed().as_secs() / 60) as u32),
            game_folder: if self.action == Some(Action::Play) { self.play_target.clone() } else { PathBuf::from(self.output.trim()) },
            full_log: log,
            log_preview: None,
            log_sent: None,
            support: errors::support_code(),
        });
    }

    fn browse_file(target: &mut String, label: &str, extensions: &[&str], to: pick::Target) {
        if pick::controller_only() {
            return pick::ask(to);
        }
        let mut dialog = rfd::FileDialog::new().set_title(label);
        if !extensions.is_empty() {
            dialog = dialog.add_filter(label, extensions);
        }
        if let Some(path) = dialog.pick_file() {
            *target = path.display().to_string();
        }
    }

    fn browse_folder(target: &mut String, to: pick::Target) {
        if pick::controller_only() {
            return pick::ask(to);
        }
        if let Some(path) = rfd::FileDialog::new().set_title("Choose a folder").pick_folder() {
            *target = path.display().to_string();
        }
    }

    /// The `swrc` command lines an action runs, in order, or why it cannot run.
    fn commands(&self, action: Action) -> Result<Vec<Vec<OsString>>, String> {
        let output = PathBuf::from(self.output.trim());
        // Play needs only the game's own folder (play_target): after Add a
        // game cleared the working folder, a prepared game still plays.
        if self.output.trim().is_empty() && action != Action::Play {
            return Err("Choose a working folder.".to_owned());
        }
        if !matches!(action, Action::Play | Action::Info) {
            self.not_copying(&output)?;
            net::not_running(&output)?;
        }
        let exefs = output.join("exefs");
        let recomp = output.join("recomp");
        let archive = |sub: &str| -> Result<Vec<OsString>, String> {
            let keys = PathBuf::from(self.keys.trim());
            let nsp = PathBuf::from(self.nsp.trim());
            if !keys.is_file() {
                return Err("Select a valid prod.keys file.".to_owned());
            }
            if !nsp.is_file() || !games::is_dump(&nsp) {
                return Err("Select your own dumped game: an uncompressed .nsp or .xci file.".to_owned());
            }
            let mut c: Vec<OsString> = vec![sub.into(), "--keys".into(), keys.into()];
            if !self.title_keys.trim().is_empty() {
                let t = PathBuf::from(self.title_keys.trim());
                if !t.is_file() {
                    return Err("The optional title.keys path is not a file.".to_owned());
                }
                c.extend(["--title-keys".into(), t.into()]);
            }
            c.extend(["--nsp".into(), nsp.into()]);
            self.append_extras(&mut c)?;
            if sub == "extract" {
                c.extend(["--out".into(), output.clone().into()]);
            }
            Ok(c)
        };
        // Code patches of the mods that are on (60 fps and the like) go
        // into the converted code.
        let patches = mods::recomp_args(&output);
        let mut recompile: Vec<OsString> = vec!["recomp".into(), "--input".into(), exefs.clone().into(), "--out".into(), recomp.clone().into()];
        recompile.extend(patches.iter().cloned());
        let build: Vec<OsString> = vec!["build".into(), "--recomp".into(), recomp.clone().into()];
        Ok(match action {
            Action::Info => vec![archive("info")?],
            Action::Extract => vec![archive("extract")?],
            Action::Prepare => {
                let blockers = self.prepare_blockers();
                if !blockers.is_empty() {
                    return Err(format!("Not ready to prepare yet:\n{}", blockers.join("\n")));
                }
                self.prepare_check()?;
                let mut c = Vec::new();
                // Room on the games folder's drive for all of it, checked
                // from the dump's own sizes before anything is written.
                let mut space = archive("extract")?;
                space[0] = "check-space".into();
                // A title of several programs: room for all of them now, not
                // hours later when the next one's turn comes.
                let programs = self.chosen_title().map_or(1, games::programs);
                if programs > 1 {
                    space.extend(["--programs".into(), programs.to_string().into()]);
                }
                c.push(space);
                // A working C compiler first (set up if missing: SteamOS's
                // box, Windows' Build Tools), so a missing one shows in
                // seconds rather than after the long steps. Needed when a
                // linked PC compiles too: this machine prepares each file
                // for it, and links.
                c.push(vec!["check-compiler".into()]);
                // The console's fonts before the game's files are copied:
                // firmware that can't be read stops Prepare in seconds, not
                // after the copy (game stats, 0.4.3: 15 minutes in).
                c.extend(self.fonts_step(&output)?);
                c.push(archive("extract")?);
                // The game's shaders, translated now rather than mid-game.
                c.push(vec![
                    "shaders".into(),
                    "--romfs".into(),
                    output.join("romfs.bin").into(),
                    "--out".into(),
                    output.join("shader_cache").into(),
                ]);
                // Games that load code of their own as they play (Smash's
                // fighters, Mario Golf's whole game): it's taken out now and
                // converted with the rest. Looked for too when the dump
                // doesn't say which game it is (a cartridge's .xci).
                let title = self.chosen_title();
                if title.is_none_or(|t| games::LOADS_NROS.contains(&t)) {
                    let mut n: Vec<OsString> = vec!["nros".into(), "--romfs".into(), output.join("romfs.bin").into(), "--out".into(), output.join("nro").into()];
                    if title.is_none() {
                        n.push("--optional".into());
                    }
                    c.push(n);
                }
                c.extend([recompile, build]);
                // A title of several programs (Kingdom Hearts HD 1.5+2.5
                // ReMIX: the launcher, then each game): the others too, each
                // in programs/<index>/, with its own space check.
                for index in 1..programs {
                    let dir = output.join("programs").join(index.to_string());
                    let program = |sub: &str| -> Result<Vec<OsString>, String> {
                        let mut a = archive(sub)?;
                        a.extend(["--program".into(), index.to_string().into()]);
                        if let Some(i) = a.iter().position(|x| x == "--out") {
                            a[i + 1] = dir.clone().into();
                        } else {
                            a.extend(["--out".into(), dir.clone().into()]);
                        }
                        Ok(a)
                    };
                    let mut space = program("extract")?;
                    space[0] = "check-space".into();
                    c.push(space);
                    c.push(program("extract")?);
                    // A program with code modules of its own (3D All-Stars'
                    // Sunshine): taken out of its RomFS before it's converted.
                    if title.is_some_and(|t| games::LOADS_NROS.contains(&(t + index as u64))) {
                        c.push(vec!["nros".into(), "--romfs".into(), dir.join("romfs.bin").into(), "--out".into(), dir.join("nro").into()]);
                    }
                    let r = dir.join("recomp");
                    let mut rc: Vec<OsString> = vec!["recomp".into(), "--input".into(), dir.join("exefs").into(), "--out".into(), r.clone().into()];
                    rc.extend(patches.iter().cloned());
                    c.push(rc);
                    c.push(vec!["build".into(), "--recomp".into(), r.into()]);
                }
                // What playing doesn't need goes (buildfiles.rs).
                if !self.keep_build_files {
                    c.push(vec!["remove-build-files".into(), "--game".into(), output.clone().into()]);
                }
                c
            }
            Action::Recompile => {
                if !exefs.is_dir() {
                    return Err(format!("{} does not exist yet: extract the game first.", exefs.display()));
                }
                vec![recompile]
            }
            Action::Build => {
                if !recomp.is_dir() {
                    return Err(format!("{} does not exist yet: recompile first.", recomp.display()));
                }
                vec![build]
            }
            Action::Mend => oldcode::commands(&output)?,
            Action::Play => {
                let slots = games::Slots::load(&self.play_target);
                let slot = slots
                    .get(&self.play_slot)
                    .or_else(|| slots.get(&slots.current))
                    .cloned()
                    .ok_or("no save slot")?;
                vec![games::play_args(&self.play_target, &slot)?]
            }
        })
    }

    /// Whether Homeport prepares the chosen game with the chosen update
    /// (games::prepare_check). Err: why not, in plain words.
    fn prepare_check(&self) -> Result<(), String> {
        let nsp = Path::new(self.nsp.trim());
        let updates: Vec<(Option<u32>, Option<String>)> = self
            .extras
            .iter()
            .map(|e| Path::new(e.trim()))
            // One whose kind isn't known may be the update: its version
            // can't be read here, so the check is left to swrc.
            .filter(|p| matches!(known_dump_kind(p), Some(DumpKind::Update) | None))
            .map(|p| (peek_version(p), p.file_name().and_then(|n| n.to_str()).and_then(support::version_in_name)))
            .collect();
        // The base game's own version, from an .nsp's content list (a game
        // card image may hold an update: `swrc extract` checks those).
        let base = nsp.extension().is_some_and(|x| x.eq_ignore_ascii_case("nsp")).then(|| peek_version(nsp)).flatten();
        let title = self.chosen_title();
        let checked = games::prepare_check(title, base, &updates, support::override_set());
        // Counted in game stats (when the player said yes): the game's
        // title ID and version, nothing else about the dump.
        if checked.is_err() {
            gamestats::after_refusal(title, games::prepare_version(base, &updates).map(|(v, _)| v));
        }
        checked
    }

    /// The tested setups for the chosen game, and what the chosen updates
    /// and DLC are missing (games::tested_note).
    fn tested_note(&self) -> Option<(String, bool)> {
        let game = self.chosen_title()?;
        let mut update = None;
        let mut dlc = Vec::new();
        for e in &self.extras {
            let p = Path::new(e.trim());
            match dump_kind(p) {
                DumpKind::Update => update = Some(peek_version(p).max(update.flatten())),
                DumpKind::Dlc => dlc.extend(peek_title_id(p)),
                DumpKind::Game => {}
            }
        }
        games::tested_note(game, update, &dlc)
    }

    /// Adds every chosen update and DLC to an archive command.
    fn append_extras(&self, command: &mut Vec<OsString>) -> Result<(), String> {
        for extra in &self.extras {
            let path = PathBuf::from(extra.trim());
            if !path.is_file() {
                return Err(format!("{} isn't there any more: remove it from the list.", path.display()));
            }
            // A file whose kind neither its ticket nor its name says (a
            // cartridge's update, a renamed dump) goes on as it is: swrc
            // reads what it holds and puts it in its place (sorted_roles).
            let option = match known_dump_kind(&path) {
                Some(DumpKind::Update) | None => "--update",
                Some(DumpKind::Dlc) => "--dlc",
                Some(DumpKind::Game) => return Err(format!("{} is a game, not an update or DLC.", path.display())),
            };
            command.extend([option.into(), path.into()]);
        }
        Ok(())
    }

    /// Makes sure the game's folder will have the console's fonts: copies
    /// them from the chosen fonts folder now, or returns the `swrc fonts`
    /// step that extracts them from the console firmware. They're required
    /// (games read them at start).
    fn fonts_step(&self, output: &Path) -> Result<Option<Vec<OsString>>, String> {
        let dest = output.join("fonts");
        // Fonts there, and the system data archives too (or no firmware to
        // take them from): nothing to do.
        if games::has_fonts(&dest) && (dest.join("sysdata").is_dir() || (self.firmware.trim().is_empty() && games::find_firmware().is_none())) {
            return Ok(None);
        }
        let chosen = PathBuf::from(self.shared_fonts.trim());
        if !self.shared_fonts.trim().is_empty() && games::has_fonts(&chosen) {
            std::fs::create_dir_all(&dest).map_err(|e| format!("copying the fonts: {}: {e}", dest.display()))?;
            for e in std::fs::read_dir(&chosen).map_err(|e| format!("copying the fonts: {}: {e}", chosen.display()))?.flatten() {
                if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("bfttf")) {
                    // The copy keeps the chosen file's read-only mark (a
                    // read-only drive or folder): cleared, so the next copy
                    // or `swrc fonts` can replace it.
                    let to = dest.join(e.file_name());
                    games::writable(&to);
                    std::fs::copy(e.path(), &to).map_err(|e| format!("copying the fonts: {}: {e}", to.display()))?;
                    games::writable(&to);
                }
            }
            return Ok(None);
        }
        let firmware = if self.firmware.trim().is_empty() {
            games::find_firmware()
        } else {
            Some(PathBuf::from(self.firmware.trim()))
        };
        let Some(firmware) = firmware.filter(|f| f.is_dir()) else {
            return Err(errors::NO_FIRMWARE_MESSAGE.to_owned());
        };
        Ok(Some(vec![
            "fonts".into(),
            "--keys".into(),
            PathBuf::from(self.keys.trim()).into(),
            "--firmware".into(),
            firmware.into(),
            "--out".into(),
            dest.into(),
        ]))
    }

    /// Notices a newly chosen game (or extras): gives the game its own
    /// folder, puts it in the list (grey until prepared) and reads its name
    /// and icon in the background.
    fn notice_choice(&mut self) {
        let asked = (self.nsp.clone(), self.keys.clone());
        if self.nsp == self.seen_nsp && self.extras == self.seen_extras {
            // The keys came after the game: its title id can be read now.
            if self.id_asked != asked {
                self.id_asked = asked;
                let folder = PathBuf::from(self.output.trim());
                if self.chosen_title().is_none() && games::GameFile::read(&folder).is_some_and(|f| f.nsp == self.nsp.trim()) {
                    self.read_control(folder);
                }
            }
            return;
        }
        self.id_asked = asked;
        let new_game = self.nsp != self.seen_nsp;
        let same_extras = self.extras == self.seen_extras;
        let none_before = self.seen_nsp.trim().is_empty();
        self.seen_nsp = self.nsp.clone();
        self.seen_extras = self.extras.clone();
        let nsp = PathBuf::from(self.nsp.trim());
        if !nsp.is_file() || !games::is_dump(&nsp) {
            return;
        }
        if new_game {
            // (A library folder deleted since the start isn't made again
            // unasked: beside Homeport, and the drive picker asks.)
            self.library_missing();
            // The folder this game already has, else a new one by its name.
            let known = self
                .games
                .iter()
                .map(PathBuf::from)
                .find(|g| games::GameFile::read(g).is_some_and(|f| Path::new(&f.nsp) == nsp));
            let folder = known.unwrap_or_else(|| new_game_folder(Path::new(self.games_root.trim()), &nsp));
            self.output = folder.display().to_string();
            // Browse…, or a path typed in: the last game's updates and DLC
            // go, and its own are looked for beside it.
            if same_extras {
                let title = self.chosen_title();
                let chosen: Vec<PathBuf> = self.extras.iter().map(PathBuf::from).filter(|p| none_before || extra_matches_game(title, p)).collect();
                self.match_extras();
                self.add_extras(chosen);
                self.seen_extras = self.extras.clone();
            }
        }
        let folder = PathBuf::from(self.output.trim());
        if std::fs::create_dir_all(&folder).is_err() {
            return;
        }
        self.write_game_file(&folder);
        self.remember_game(folder.clone());
        self.read_control(folder);
    }

    /// Reads the game's name and icon (`swrc control`, under a second)
    /// unless the folder has them.
    fn read_control(&self, folder: PathBuf) {
        let known = folder.join("control").join("control.nacp").is_file() && self.chosen_title().is_some();
        if known || !Path::new(self.keys.trim()).is_file() || !Path::new(self.nsp.trim()).is_file() {
            return;
        }
        let Ok(cli) = cli_path() else { return };
        let mut args: Vec<OsString> = vec!["control".into(), "--keys".into(), self.keys.trim().into()];
        if !self.title_keys.trim().is_empty() {
            args.extend(["--title-keys".into(), self.title_keys.trim().into()]);
        }
        args.extend(["--nsp".into(), self.nsp.trim().into()]);
        for extra in &self.extras {
            let path = Path::new(extra.trim());
            let option = match known_dump_kind(path) {
                Some(DumpKind::Update) | None if path.is_file() => "--update",
                Some(DumpKind::Dlc) if path.is_file() => "--dlc",
                _ => continue,
            };
            args.extend([option.into(), path.into()]);
        }
        args.extend(["--out".into(), folder.clone().into()]);
        let tx = self.control_tx.clone();
        let nsp = self.nsp.trim().to_owned();
        thread::spawn(move || {
            let mut c = Command::new(cli);
            c.args(args);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                c.creation_flags(0x0800_0000);
            }
            if let Ok(o) = c.output()
                && o.status.success()
            {
                let text = String::from_utf8_lossy(&o.stdout).into_owned();
                let title = text.lines().find_map(|l| u64::from_str_radix(l.strip_prefix("title ")?.trim(), 16).ok());
                let _ = tx.send(Control { folder, nsp, title });
            }
        });
    }

    /// The chosen game's title id: from its file, else as `swrc control`
    /// read it with the keys (a cartridge dump doesn't show it otherwise).
    fn chosen_title(&self) -> Option<u64> {
        peek_title_id(Path::new(self.nsp.trim())).or_else(|| recorded_title(Path::new(self.output.trim()), self.nsp.trim()))
    }

    /// `swrc control` has read a game: a title id its file doesn't show is
    /// noted in its folder, and its updates and DLC can be told now.
    fn note_control(&mut self, c: Control) {
        self.icons.remove(&c.folder);
        let Some(title) = c.title.filter(|_| peek_title_id(Path::new(&c.nsp)).is_none() && recorded_title(&c.folder, &c.nsp).is_none()) else {
            return;
        };
        let path = c.folder.join("homeport_game.json");
        let Some(mut v) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()) else {
            return;
        };
        if v.get("nsp").and_then(|n| n.as_str()) != Some(&c.nsp) {
            return;
        }
        v["title_id"] = format!("{title:016x}").into();
        let _ = swrc_profiles::write_atomic(&path, v.to_string().as_bytes());
        if self.nsp.trim() == c.nsp && Path::new(self.output.trim()) == c.folder {
            let chosen = self.extras.iter().map(PathBuf::from).collect();
            self.match_extras();
            self.add_extras(chosen);
        }
    }

    /// Makes `folder` the game the steps are about (its files from its
    /// homeport_game.json).
    fn select_game(&mut self, folder: &Path) {
        self.output = folder.display().to_string();
        if let Some(f) = games::GameFile::read(folder) {
            self.nsp = f.nsp;
            self.extras = read_game_extras(folder);
            if self.extras.is_empty() && !f.update.trim().is_empty() {
                self.extras.push(f.update);
            }
        }
        self.seen_nsp = self.nsp.clone();
        self.seen_extras = self.extras.clone();
    }

    /// Records all source files while retaining the old update field for
    /// Homeport versions which only understand one update.
    fn write_game_file(&self, folder: &Path) {
        let update = self
            .extras
            .iter()
            .find(|p| dump_kind(Path::new(p.trim())) == DumpKind::Update)
            .cloned()
            .unwrap_or_default();
        let title_id = peek_title_id(Path::new(self.nsp.trim())).or_else(|| recorded_title(folder, self.nsp.trim())).map(|id| format!("{id:016x}"));
        let text = serde_json::json!({ "nsp": self.nsp.trim(), "update": update, "extras": self.extras, "title_id": title_id }).to_string();
        let _ = swrc_profiles::write_atomic(&folder.join("homeport_game.json"), text.as_bytes());
    }

    /// What to do to make the game in `folder` playable, in plain words.
    fn what_to_do(&self, folder: &Path) -> String {
        let name = games::name(folder);
        let mut steps = Vec::new();
        if !Path::new(self.keys.trim()).is_file() {
            steps.push("Under \"1 Your keys\", click the green \"Find automatically\" button.".to_owned());
        }
        if !Path::new(self.nsp.trim()).is_file() {
            steps.push("Under \"2 Your game\", click \"Find automatically\" and click your game.".to_owned());
        }
        steps.push(format!("Scroll down and click the big \"Prepare game\" button. It takes {}. A bar shows how far along it is.", prepare_time()));
        let list: Vec<String> = steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
        format!(
            "{name} isn't ready to play yet.\n\n{}\n\nWhen it's done, {name}'s picture lights up. Choose it to play.",
            list.join("\n")
        )
    }

    /// Before preparing a game again in a new folder: the shaders and
    /// pipelines another folder of the same game built up (copied, so
    /// play there starts warm).
    fn carry_over_cache(&self, folder: &Path) {
        let id_of = |f: &Path| {
            game_title_id(&f.display().to_string()).or_else(|| {
                games::GameFile::read(f)
                    .and_then(|g| name_title_id(Path::new(&g.nsp)))
                    .map(|id| format!("{id:016x}"))
            })
        };
        let Some(mine) = id_of(folder) else { return };
        let dest = folder.join("shader_cache");
        for other in self.games.iter().map(PathBuf::from).filter(|g| g != folder) {
            if id_of(&other).as_deref() != Some(mine.as_str()) {
                continue;
            }
            let src = other.join("shader_cache");
            let Ok(entries) = std::fs::read_dir(&src) else { continue };
            let _ = std::fs::create_dir_all(&dest);
            for e in entries.flatten() {
                let name = e.file_name();
                let to = dest.join(&name);
                if name == "pipelines.list" {
                    // One pipeline a line: keep both lists' lines.
                    let mut lines: Vec<String> = std::fs::read_to_string(&to).unwrap_or_default().lines().map(str::to_owned).collect();
                    let have: std::collections::HashSet<String> = lines.iter().cloned().collect();
                    for l in std::fs::read_to_string(e.path()).unwrap_or_default().lines() {
                        if !l.is_empty() && !have.contains(l) {
                            lines.push(l.to_owned());
                        }
                    }
                    let _ = std::fs::write(&to, lines.join("\n") + "\n");
                } else if !to.exists()
                    || (name == "pipelines.vkcache" && e.metadata().map(|m| m.len()).unwrap_or(0) > to.metadata().map(|m| m.len()).unwrap_or(0))
                {
                    let _ = std::fs::copy(e.path(), &to);
                }
            }
        }
    }

    /// Where the console fonts will come from, or why there are none.
    fn fonts_status(&mut self) -> Result<String, String> {
        if self.firmware_checked.elapsed() > Duration::from_secs(3) {
            self.firmware_checked = Instant::now();
            self.firmware_found = if self.firmware.trim().is_empty() {
                games::find_firmware()
            } else {
                Some(PathBuf::from(self.firmware.trim())).filter(|p| p.is_dir())
            };
        }
        let output = PathBuf::from(self.output.trim());
        if games::has_fonts(&output.join("fonts")) {
            return Ok("Console fonts: ready (in this game's folder)".to_owned());
        }
        if !self.shared_fonts.trim().is_empty() && games::has_fonts(Path::new(self.shared_fonts.trim())) {
            return Ok("Console fonts: ready (from the fonts folder you chose)".to_owned());
        }
        match &self.firmware_found {
            Some(f) => Ok(format!("Console fonts: found in your emulator's console firmware ({})", f.display())),
            None => Err("Console fonts: not found. Games need your console's fonts. Install your console's firmware in Ryujinx or a yuzu-family emulator (Eden, Citron, …), or choose the firmware folder in Troubleshooting tools.".to_owned()),
        }
    }

    /// Why Prepare game can't start yet (empty: it can), in plain words.
    fn prepare_blockers(&self) -> Vec<String> {
        let mut b = Vec::new();
        if !Path::new(self.keys.trim()).is_file() {
            b.push("• Step 1: your keys (click Find automatically).".to_owned());
        }
        let has_fonts = games::has_fonts(&PathBuf::from(self.output.trim()).join("fonts"))
            || (!self.shared_fonts.trim().is_empty() && games::has_fonts(Path::new(self.shared_fonts.trim())))
            || self.firmware_found.is_some();
        if !has_fonts {
            b.push("• Step 1: your console's fonts (install your console firmware in an emulator).".to_owned());
        }
        if !Path::new(self.nsp.trim()).is_file() {
            b.push("• Step 2: your game (click Find automatically, then click your game).".to_owned());
        }
        b
    }

    /// Whether the game set up in `folder` can be prepared now: the checks
    /// Prepare game makes (keys, fonts, the dump, the supported versions),
    /// without changing the game the steps show.
    fn check_game(&mut self, folder: &Path) -> Result<(), String> {
        let Some(file) = games::GameFile::read(folder) else {
            return Err("Homeport doesn't know which game file this is: set the game up again (Add a game).".to_owned());
        };
        if !Path::new(file.nsp.trim()).is_file() {
            return Err(format!("Its game file isn't there any more ({}). Is its drive connected?", file.nsp.trim()));
        }
        // The console firmware (for the fonts) is otherwise looked for only
        // while the steps show; a queue runs whatever is on screen.
        if self.firmware_found.is_none() {
            self.firmware_found = if self.firmware.trim().is_empty() {
                games::find_firmware()
            } else {
                Some(PathBuf::from(self.firmware.trim())).filter(|p| p.is_dir())
            };
        }
        let stash = self.stash_choice();
        self.select_game(folder);
        let checked = self.commands(Action::Prepare).map(|_| ());
        self.restore_choice(stash);
        checked?;
        // The checklist's problems (setup.rs); one not checked yet is left
        // to Prepare's own steps.
        if !support::override_set()
            && let Some(l) = setup::first_problem(&self.checklist(Some(folder)))
        {
            return Err(format!("{}: {}", l.item, l.text));
        }
        Ok(())
    }

    fn stash_choice(&self) -> (String, String, Vec<String>, String, Vec<String>) {
        (self.output.clone(), self.nsp.clone(), self.extras.clone(), self.seen_nsp.clone(), self.seen_extras.clone())
    }

    fn restore_choice(&mut self, (output, nsp, extras, seen_nsp, seen_extras): (String, String, Vec<String>, String, Vec<String>)) {
        (self.output, self.nsp, self.extras, self.seen_nsp, self.seen_extras) = (output, nsp, extras, seen_nsp, seen_extras);
    }

    /// The running job failed: its error is about its own game, and a
    /// queued Prepare is noted as failed (the queue goes on).
    fn job_error(&mut self) {
        let (folder, nsp) = (self.job_folder.clone(), self.job_nsp.clone());
        if let Some(notice) = &mut self.error_notice
            && notice.step != "Play"
        {
            (notice.folder, notice.nsp) = (folder.clone(), nsp);
        }
        if self.action == Some(Action::Prepare) {
            let what = self.error_notice.as_ref().map_or("It stopped with an error.".to_owned(), ErrorNotice::why);
            self.queue.finished(&folder, queue::Outcome::Failed(what));
        }
    }

    /// Puts the game in `folder` on the Prepare queue, after checking it
    /// can be prepared. Ok: what to tell the player.
    fn queue_add(&mut self, folder: &Path) -> Result<String, String> {
        let name = games::name(folder);
        if self.queue.has(folder) || (self.running && self.action == Some(Action::Prepare) && self.job_folder == folder) {
            return Err(format!("{name} is already being prepared or waiting."));
        }
        self.check_game(folder).map_err(|why| format!("{name} can't be prepared:
{why}"))?;
        if self.running && self.action == Some(Action::Prepare) {
            self.queue.adopt(self.job_folder.clone(), games::name(&self.job_folder));
        }
        self.queue.add(folder.to_path_buf(), name.clone());
        Ok(match self.queue.waiting.len() {
            _ if !self.running => format!("Preparing {name} now."),
            1 => format!("{name} will be prepared next."),
            2 => format!("{name} is in the queue, after one other game."),
            n => format!("{name} is in the queue, after {} other games.", n - 1),
        })
    }

    /// Starts the next game on the queue when nothing else runs (checked
    /// again first; one that fails is skipped and the next one tried).
    fn run_queue(&mut self) {
        if self.running {
            return;
        }
        // A queued Prepare that ended without saying how (never expected).
        if let Some(item) = self.queue.current.clone() {
            self.queue.finished(&item.folder, queue::Outcome::Failed("It stopped.".to_owned()));
        }
        if self.queue.waiting.is_empty() || self.moving.is_some() {
            return;
        }
        let mut q = std::mem::take(&mut self.queue);
        let next = q.next(|item| self.check_game(&item.folder));
        self.queue = q;
        let Some(item) = next else { return };
        let stash = self.stash_choice();
        self.select_game(&item.folder);
        self.start(Action::Prepare);
        self.restore_choice(stash);
        if !self.running {
            let why = self.error_notice.as_ref().map_or("It didn't start.".to_owned(), ErrorNotice::why);
            self.queue.finished(&item.folder, queue::Outcome::Failed(why));
        }
    }

    /// Something of Prepare's is running (not a game).
    fn preparing(&self) -> bool {
        self.running && self.action != Some(Action::Play)
    }

    /// Cancel, and Cancel all: the waiting games come off the queue and the
    /// one being prepared stops (its folder stays; Prepare game starts it
    /// again).
    fn cancel_prepare(&mut self) {
        self.queue.cancel();
        if self.preparing() {
            self.say(format!("Stopped preparing {}. Prepare game carries on where it stopped.", games::name(&self.job_folder)));
            self.job_stop.store(true, Ordering::SeqCst);
            if let Some(pid) = *self.job_child.lock().unwrap() {
                stop_process_tree(pid);
            }
        }
    }

    /// Keeps the computer from going to sleep while games prepare.
    fn keep_awake(&mut self) {
        let want = self.queue.busy() || (self.running && self.action == Some(Action::Prepare));
        if want != self.awake {
            self.awake = want;
            set_keep_awake(want);
        }
    }

    /// Games set up here but not prepared yet (for Prepare several games).
    fn unprepared_games(&self) -> Vec<PathBuf> {
        self.games
            .iter()
            .map(PathBuf::from)
            .filter(|g| !games::is_prepared(g) && games::GameFile::read(g).is_some())
            .collect()
    }

    /// The queue: the game being prepared, the ones waiting, and at the
    /// end how they all went.
    fn queue_ui(&mut self, ui: &mut egui::Ui) {
        if self.queue.is_empty() {
            return;
        }
        let busy = self.queue.busy();
        let mut remove = None;
        let (mut cancel, mut more, mut ok) = (false, false, false);
        egui::Frame::new()
            .fill(brand::CARD)
            .stroke(egui::Stroke::new(2.0_f32, if busy { brand::TEAL } else { brand::SAND }))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let title = if busy { "Preparing games one after another" } else { "The queue is done" };
                ui.label(look::strong(title, 19.0).color(if busy { brand::TEXT } else { brand::SAND }));
                ui.add_space(4.0);
                let row = |ui: &mut egui::Ui, mark: &str, name: &str, words: &str, colour: egui::Color32| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(tr(mark)).size(15.0).color(colour));
                        ui.label(egui::RichText::new(tr(name)).size(15.0).strong().color(brand::TEXT));
                        ui.label(egui::RichText::new(tr(words)).size(15.0).color(brand::MUTED));
                    });
                };
                for (item, outcome) in &self.queue.done {
                    let (mark, words, colour) = match outcome {
                        queue::Outcome::Ready => ("✔", "ready to play".to_owned(), brand::TEAL),
                        queue::Outcome::Failed(why) => ("×", format!("didn't finish: {why}"), brand::WARN),
                        queue::Outcome::Skipped(why) => ("–", format!("skipped: {}", queue::plain(why)), brand::WARN),
                        queue::Outcome::Stopped => ("–", "stopped (Cancel all)".to_owned(), brand::MUTED),
                    };
                    row(ui, mark, &item.name, &words, colour);
                }
                if let Some(item) = &self.queue.current {
                    row(ui, "▶", &item.name, "being prepared now", brand::SAND);
                }
                for (i, item) in self.queue.waiting.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(tr(format!("{}.", i + 1))).size(15.0).color(brand::MUTED));
                        ui.label(egui::RichText::new(tr(&item.name)).size(15.0).strong().color(brand::TEXT));
                        ui.label(egui::RichText::new(t("waiting")).size(15.0).color(brand::MUTED));
                        if ui.small_button(t("Remove")).on_hover_text(t("Take it off the queue")).clicked() {
                            remove = Some(item.folder.clone());
                        }
                    });
                }
                ui.add_space(8.0);
                if busy {
                    if cfg!(windows) {
                        ui.label(egui::RichText::new(t("This computer stays awake until they're done. Homeport has to stay open.")).size(13.0).color(brand::MUTED));
                    } else {
                        ui.label(egui::RichText::new(t("Homeport has to stay open, and the computer awake, until they're done.")).size(13.0).color(brand::MUTED));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        more = ui.button(t("Add games…")).on_hover_text(t("Prepare more games after these")).clicked();
                        cancel = ui
                            .button(t("Cancel all"))
                            .on_hover_text(t("Stops the game being prepared now and takes the others off the queue. Their saves and folders stay."))
                            .clicked();
                    });
                } else {
                    ui.label(look::strong(&format!("Done: {}.", self.queue.counts()), 15.0).color(brand::TEXT));
                    ui.add_space(6.0);
                    ok = ui.add(Self::big("OK", brand::SAND)).clicked();
                }
            });
        ui.add_space(12.0);
        if let Some(folder) = remove {
            self.queue.remove(&folder);
        }
        if cancel {
            self.cancel_prepare();
        }
        if more {
            self.open_several();
        }
        if ok {
            self.queue.clear_done();
        }
    }

    fn open_several(&mut self) {
        let list = self
            .unprepared_games()
            .into_iter()
            .filter(|g| !self.queue.has(g) && !(self.running && self.job_folder == *g))
            .map(|g| (g, true))
            .collect();
        self.several = Some(list);
        self.several_note.clear();
    }

    /// Prepare several games: tick the ones to prepare, one after another.
    fn several_window(&mut self, ctx: &egui::Context) {
        let Some(list) = &mut self.several else { return };
        let mut open = true;
        let mut go = false;
        let note = self.several_note.clone();
        egui::Window::new(look::strong("Prepare several games", 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(480.0_f32.min(ctx.content_rect().width() - 60.0));
                ui.label(t("Homeport prepares them one after another, never two at once. Start it before bed: they're ready in the morning."));
                ui.add_space(8.0);
                if list.is_empty() {
                    ui.label(egui::RichText::new(t("Every game set up here is prepared already. To add another, use Add a game and choose its file.")).color(brand::MUTED));
                }
                for (folder, on) in list.iter_mut() {
                    ui.checkbox(on, tr(games::name(folder)));
                }
                if !note.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(&note)).color(brand::WARN));
                }
                ui.add_space(10.0);
                let n = list.iter().filter(|(_, on)| *on).count();
                let words = match n {
                    1 => "Prepare 1 game".to_owned(),
                    n => format!("Prepare {n} games"),
                };
                go = ui.add_enabled(n > 0, Self::big(&words, brand::TEAL)).clicked();
            });
        if go {
            let chosen: Vec<PathBuf> = list.iter().filter(|(_, on)| *on).map(|(f, _)| f.clone()).collect();
            let mut troubles = Vec::new();
            for folder in &chosen {
                if let Err(why) = self.queue_add(folder) {
                    troubles.push(why);
                }
            }
            if troubles.is_empty() {
                self.several = None;
            } else {
                // The ones that can't be prepared stay, with why.
                if let Some(list) = &mut self.several {
                    list.retain(|(f, _)| !self.queue.has(f));
                }
                self.several_note = troubles.join("\n\n");
            }
        } else if !open {
            self.several = None;
        }
    }

    /// Prepared games in the library folder (and in "games" beside
    /// Homeport) join the list: a library that was moved, renamed or
    /// restored from a backup is found again without preparing anything.
    fn find_library_games(&mut self) {
        let beside = default_games_root();
        let mut roots = vec![PathBuf::from(self.games_root.trim()), beside.clone()];
        // The library folder is gone (renamed with Homeport's): the one
        // beside Homeport takes its place.
        if !roots[0].is_dir() && beside.is_dir() {
            self.games_root = beside.display().to_string();
            roots.remove(0);
        } else {
            self.library_missing();
        }
        roots.dedup();
        for root in roots {
            // Not a folder set aside by a move (".<name>.moved-away").
            let mut found: Vec<PathBuf> = std::fs::read_dir(&root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .map(|e| e.path())
                .filter(|p| games::is_prepared(p))
                .collect();
            found.sort();
            for folder in found {
                self.adopt_game(folder);
            }
        }
    }

    /// The saved library folder is gone and there is none beside Homeport
    /// (it was deleted, its drive isn't connected, or this is a new copy of
    /// Homeport reading an older one's settings): it isn't made again
    /// unasked. New games go beside Homeport, and the drive picker says so
    /// and asks. Whether it was gone.
    fn library_missing(&mut self) -> bool {
        let old = self.games_root.trim().to_owned();
        let beside = default_games_root();
        let same = |a: &Path, b: &Path| a == b || std::path::absolute(a).is_ok_and(|a| std::path::absolute(b).is_ok_and(|b| a == b));
        // (Beside Homeport is where a first run starts: made by the first
        // Prepare, nothing to ask.)
        if Path::new(&old).is_dir() {
            self.library_seen = old;
            return false;
        }
        // It was there once: seen by Homeport (0.4.11 on), or a listed
        // game (or the one chosen last) is in it. One chosen and not made yet is made by Prepare.
        let was_there = self.library_seen.trim() == old || self.games.iter().map(String::as_str).chain([self.output.trim()]).any(|g| Path::new(g).starts_with(&old));
        if same(Path::new(&old), &beside) || (!old.is_empty() && !was_there) {
            return false;
        }
        self.games_root = beside.display().to_string();
        if old.is_empty() {
            return false;
        }
        // The game chosen last had its folder in there: not made again either.
        let output = PathBuf::from(self.output.trim());
        if !self.output.trim().is_empty() && output.starts_with(&old) && !output.exists() {
            self.rehome_output();
        }
        self.library_gone = Some(old);
        self.open_library_pick(PickFor::Library);
        true
    }

    /// The chosen game's folder, not made yet, goes in the library folder
    /// of now.
    fn rehome_output(&mut self) {
        let nsp = PathBuf::from(self.nsp.trim());
        self.output = if self.nsp.trim().is_empty() { String::new() } else { new_game_folder(Path::new(self.games_root.trim()), &nsp).display().to_string() };
    }

    /// Adds a prepared game found on disk. A listed game of the same folder
    /// name whose folder is gone moved here: its entry is updated.
    fn adopt_game(&mut self, folder: PathBuf) {
        let folder = std::path::absolute(&folder).unwrap_or(folder);
        if self.games.iter().any(|g| Path::new(g) == folder) {
            return;
        }
        if let Some(g) = self.games.iter_mut().find(|g| !Path::new(g.as_str()).exists() && Path::new(g.as_str()).file_name() == folder.file_name()) {
            *g = folder.display().to_string();
            return;
        }
        self.remember_game(folder);
    }

    /// "Add a prepared game…": a prepared game's folder, or a folder of them
    /// (a library from a backup).
    fn add_prepared_games(&mut self, picked: PathBuf) {
        let before = self.games.len();
        let gone_before = self.games.iter().filter(|g| !Path::new(g.as_str()).exists()).count();
        if games::is_prepared(&picked) {
            self.adopt_game(picked.clone());
        } else {
            let mut found: Vec<PathBuf> = std::fs::read_dir(&picked).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| games::is_prepared(p)).collect();
            found.sort();
            for folder in found {
                self.adopt_game(folder);
            }
        }
        let gone_after = self.games.iter().filter(|g| !Path::new(g.as_str()).exists()).count();
        let n = self.games.len() - before + gone_before - gone_after;
        self.game_note = match n {
            0 if games::is_prepared(&picked) => "That game is already in your list.".to_owned(),
            0 if prepared_elsewhere(&picked) => {
                let other = if cfg!(windows) { "Linux or a Steam Deck" } else { "Windows" };
                format!("That was prepared on {other}, and its build doesn't run here. Choose Add a game, pick its dump and press Prepare game.")
            }
            0 => "No prepared game in that folder. Choose a game's own folder (it has a recomp folder inside), or a folder of games.".to_owned(),
            1 => "Added 1 prepared game to your list.".to_owned(),
            n => format!("Added {n} prepared games to your list."),
        };
        // Also where it shows from the button (the note itself is up in
        // step 2, out of sight on a short screen).
        self.say(self.game_note.clone());
        self.save_settings();
    }

    /// Keep settings in Homeport's folder (portable) or in the user's
    /// profile: the settings folder's files are copied across.
    fn set_portable(&mut self, on: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let here = exe.parent().ok_or("no folder")?.join("settings");
        let user = swrc_profiles::user_config_dir().ok_or("no settings folder")?;
        if on {
            if user.is_dir() {
                copy_settings(&user, &here).map_err(|e| e.to_string())?;
            } else {
                std::fs::create_dir_all(&here).map_err(|e| e.to_string())?;
            }
        } else {
            copy_settings(&here, &user).map_err(|e| e.to_string())?;
            std::fs::remove_dir_all(&here).map_err(|e| e.to_string())?;
        }
        // Written to the new place at once.
        self.saved.clear();
        self.saved_at = Instant::now() - Duration::from_secs(2);
        self.save_settings();
        Ok(())
    }

    /// Adds a game's folder to the list on the left.
    fn remember_game(&mut self, folder: PathBuf) {
        if folder.as_os_str().is_empty() {
            return;
        }
        let folder = std::path::absolute(&folder).unwrap_or(folder).display().to_string();
        if !self.games.iter().any(|g| Path::new(g) == Path::new(&folder)) {
            self.games.push(folder);
        }
    }

    /// Opens Choose a save for the game in `folder`.
    fn play(&mut self, folder: PathBuf) {
        if let Err(why) = self.not_copying(&folder) {
            return self.say(why);
        }
        // Saves played on another computer come in first; the game window
        // then asks which save to play.
        if let Some(root) = self.sync_root() {
            let notes = sync::pull(&folder, &root);
            self.sync_note = notes.join(" ");
        }
        let current = games::Slots::load(&folder).current;
        self.play_slot(folder, current);
    }

    /// Opens the save manager (rename, copy, remove; sync).
    fn manage_saves(&mut self, folder: PathBuf) {
        self.renaming = None;
        self.confirm_remove = None;
        self.sync_open = false;
        self.sync_places.clear();
        self.kick_sync();
        if let Some(root) = self.sync_root() {
            let notes = sync::pull(&folder, &root);
            self.sync_note = notes.join(" ");
        }
        self.picker = Some(folder);
    }

    /// Syncs with linked computers in the background (Sync now, opening
    /// Choose a save, after playing, and every two minutes).
    fn kick_sync(&mut self) {
        use std::sync::atomic::Ordering;
        self.net_last = Instant::now();
        if net::peers().is_empty() || self.net_busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let (busy, tx) = (self.net_busy.clone(), self.net_tx.clone());
        thread::spawn(move || {
            let out = net::sync_now();
            busy.store(false, Ordering::SeqCst);
            let _ = tx.send(out);
        });
    }

    /// Results of background syncs, and saves other computers sent here.
    fn poll_sync(&mut self, ctx: &egui::Context) {
        if self.net_last.elapsed() > Duration::from_secs(120) && !self.running {
            self.kick_sync();
        }
        let mut notes: Vec<String> = std::mem::take(&mut *net::INCOMING.lock().unwrap());
        for out in self.net_rx.try_iter().collect::<Vec<_>>() {
            // Profiles may have come in.
            self.profiles = swrc_profiles::Store::load_default();
            notes.extend(out.notes);
            if !out.old.is_empty() {
                self.sync_note = format!("{} has an older Homeport, which only syncs at home. Update Homeport on both.", out.old.join(", "));
            } else if !out.missed.is_empty() && out.reached.is_empty() {
                self.sync_note = format!(
                    "Couldn't reach {} just now. It syncs by itself when both are on, on the same Wi-Fi or VPN.",
                    out.missed.join(", ")
                );
            } else if !out.waiting.is_empty() && self.sync_note.is_empty() {
                self.sync_note = format!("Some saves wait: a game is being played here or on {}.", out.waiting.join(", "));
            }
        }
        if !notes.is_empty() {
            self.sync_note = notes.join(" ");
            ctx.request_repaint();
        }
        if self.net_busy.load(std::sync::atomic::Ordering::SeqCst) {
            ctx.request_repaint_after(Duration::from_millis(300));
        }
        net::poll_linking();
        // The code on screen won't do any more.
        if let Some(words) = net::LINK_TROUBLE.lock().unwrap_or_else(|e| e.into_inner()).take() {
            if !net::showing_code() {
                self.link_code = None;
            }
            self.sync_note = words;
        }
        // The other computer typed this one's code.
        if let Some(name) = net::LINKED.lock().unwrap().take() {
            self.link_code = None;
            self.link_open = false;
            self.sync_note = match net::install_helper() {
                Ok(()) => format!("Linked with {name}! Your saves now sync by themselves whenever both are on the same Wi-Fi."),
                Err(e) => format!("Linked with {name}, but the background helper didn't start ({e}): saves sync while Homeport is open."),
            };
            self.kick_sync();
        }
    }

    /// The sync folder, when sync is on and the folder is there.
    fn sync_root(&self) -> Option<PathBuf> {
        Some(PathBuf::from(self.sync_folder.trim())).filter(|p| !self.sync_folder.trim().is_empty() && p.is_dir())
    }

    /// Turns sync on with `root`: every game's saves go there now.
    fn start_sync(&mut self, root: PathBuf) {
        self.sync_folder = root.display().to_string();
        for g in self.games.clone() {
            let g = PathBuf::from(g);
            sync::pull(&g, &root);
            sync::push_all(&g, &root);
        }
    }

    /// Plays save slot `id` of the game in `folder` (the log and crash card
    /// work as usual).
    fn play_slot(&mut self, folder: PathBuf, id: String) {
        if self.running {
            return;
        }
        if let Err(why) = self.not_copying(&folder).and_then(|_| net::start_playing(&folder)) {
            return self.say(why);
        }
        let lock = games::lock_saves(&folder);
        let mut slots = games::Slots::load(&folder);
        if let Err(why) = slots.known() {
            net::set_playing(&folder, false);
            return self.say(why);
        }
        slots.current = id.clone();
        slots.store(&folder);
        drop(lock);
        self.picker = None;
        self.play_slot = id;
        self.play_target = folder;
        self.start(Action::Play);
        // It didn't start (shown as an error): sync may use its saves.
        if !self.running {
            net::set_playing(&self.play_target, false);
        }
    }

    /// A save's thumbnail, reloaded when the game leaves a new one.
    fn thumb(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
        if let Some((t, tex)) = self.thumbs.get(path)
            && *t == modified
        {
            return Some(tex.clone());
        }
        let img = image::open(path).ok()?.to_rgba8();
        let (w, h) = img.dimensions();
        let tex = ctx.load_texture(
            format!("thumb {}", path.display()),
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &img),
            Default::default(),
        );
        self.thumbs.insert(path.to_path_buf(), (modified, tex.clone()));
        Some(tex)
    }

    /// The Choose a save window: every save with its picture, when it was
    /// last played and for how long; continue, start new, rename, copy,
    /// remove.
    fn save_picker(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.picker.clone() else { return };
        let mut slots = games::Slots::load(&folder);
        let name = games::name(&folder);
        let mut open = true;
        let mut action: Option<(&str, String)> = None;
        let anchor = self.anchor_texture(ctx);
        let mut thumbs = Vec::new();
        for s in &slots.slots {
            thumbs.push(self.thumb(ctx, &games::thumb_path(&folder, &s.id)));
        }
        let (renaming, confirm) = (self.renaming.clone(), self.confirm_remove.clone());
        let (sync_on, sync_open, sync_note, has_syncthing) = (self.sync_root().is_some(), self.sync_open, self.sync_note.clone(), sync::has_syncthing());
        let links = net::peers();
        let syncing = self.net_busy.load(std::sync::atomic::Ordering::SeqCst);
        let link_code = self.link_code.clone();
        let mut link_input = self.link_input.clone();
        let step = net::in_step();
        let mut places = std::mem::take(&mut self.sync_places);
        let mut rename_text = renaming.as_ref().map(|r| r.1.clone()).unwrap_or_default();
        let profiles = self.profiles.clone();
        let backups = self.backups.as_ref().filter(|b| b.0 == folder).map(|b| b.1.clone());
        egui::Window::new(look::strong(format!("Saves: {name}"), 19.0))
            .open(&mut open)
            .enabled(self.file_pick.is_none())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.set_width(640.0_f32.min(ctx.content_rect().width() - 80.0));
                egui::ScrollArea::vertical().max_height(ctx.content_rect().height() - 220.0).show(ui, |ui| {
                    // Most recently played first.
                    let mut order: Vec<usize> = (0..slots.slots.len()).collect();
                    order.sort_by_key(|&i| std::cmp::Reverse(slots.slots[i].played()));
                    for i in order {
                        let s = slots.slots[i].clone();
                        let last_used = s.id == slots.current;
                        egui::Frame::new()
                            .fill(brand::CARD)
                            .stroke(if last_used {
                                egui::Stroke::new(1.5_f32, brand::TEAL)
                            } else {
                                egui::Stroke::NONE
                            })
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let size = egui::vec2(192.0, 108.0);
                                    match &thumbs[i] {
                                        Some(t) => {
                                            ui.add(egui::Image::new(t).fit_to_exact_size(size).corner_radius(6));
                                        }
                                        None => {
                                            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                            ui.painter().rect_filled(rect, egui::CornerRadius::same(6), brand::NAVY);
                                            ui.painter().image(
                                                anchor.id(),
                                                egui::Rect::from_center_size(rect.center() - egui::vec2(0.0, 10.0), egui::vec2(44.0, 44.0)),
                                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                                egui::Color32::from_gray(140),
                                            );
                                            ui.painter().text(
                                                rect.center_bottom() - egui::vec2(0.0, 14.0),
                                                egui::Align2::CENTER_CENTER,
                                                t("No picture yet"),
                                                egui::FontId::proportional(12.0),
                                                brand::MUTED,
                                            );
                                        }
                                    }
                                    ui.add_space(8.0);
                                    ui.vertical(|ui| {
                                        if renaming.as_ref().is_some_and(|r| r.0 == s.id) {
                                            ui.horizontal(|ui| {
                                                let r = ui.add(egui::TextEdit::singleline(&mut rename_text).desired_width(200.0));
                                                text_menu(&r, &mut rename_text);
                                                if ui.button(t("Save name")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                                    action = Some(("renamed", s.id.clone()));
                                                }
                                            });
                                        } else {
                                            ui.label(look::strong(&s.name, 18.0).color(brand::TEXT));
                                        }
                                        let on = if s.device.is_empty() { String::new() } else { format!(" on {}", s.device) };
                                        let when = if s.played() == 0 {
                                            "Not played yet".to_owned()
                                        } else {
                                            format!("Last played {}{on}", ago_text(s.played()))
                                        };
                                        ui.label(egui::RichText::new(tr(when)).color(brand::MUTED));
                                        ui.label(egui::RichText::new(tr(format!("Play time: {}", games::play_time_text(s.play_secs)))).color(brand::MUTED));
                                        // Who plays it (profiles).
                                        let players: Vec<&swrc_profiles::Profile> = s
                                            .players
                                            .iter()
                                            .filter_map(|p| swrc_profiles::parse(p))
                                            .filter_map(|id| profiles.get(&id))
                                            .collect();
                                        if !players.is_empty() {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(egui::RichText::new(t("Played by")).color(brand::MUTED));
                                                for p in players {
                                                    profile_pic(ui, p.avatar, p.colour, p.look, 9.0);
                                                    ui.label(egui::RichText::new(tr(&p.name)).color(brand::TEXT));
                                                }
                                            });
                                        }
                                        if last_used {
                                            ui.label(egui::RichText::new(t("The save you played last")).size(12.0).color(brand::TEAL));
                                        }
                                        if !links.is_empty() && s.last_played > 0 {
                                            let names: Vec<&str> = links.iter().map(|p| p.name.as_str()).collect();
                                            if s.synced >= s.last_played {
                                                ui.label(
                                                    egui::RichText::new(tr(format!("✔ Synced with {}", names.join(", "))))
                                                        .size(12.0)
                                                        .color(brand::TEAL),
                                                );
                                            } else {
                                                ui.label(
                                                    egui::RichText::new(tr(format!("Not synced with {} since you last played", names.join(", "))))
                                                        .size(12.0)
                                                        .color(brand::SAND),
                                                );
                                            }
                                        }
                                        ui.add_space(4.0);
                                        if confirm.as_deref() == Some(s.id.as_str()) {
                                            ui.label(
                                                egui::RichText::new(tr(format!(
                                                    "Remove \"{}\"? It goes to the save_backups folder, so it can be brought back.",
                                                    s.name
                                                )))
                                                .color(brand::WARN),
                                            );
                                            ui.horizontal(|ui| {
                                                if ui.button(t("Yes, remove it")).clicked() {
                                                    action = Some(("remove", s.id.clone()));
                                                }
                                                if ui.button(t("Keep it")).clicked() {
                                                    action = Some(("keep", s.id.clone()));
                                                }
                                            });
                                        } else {
                                            ui.horizontal_wrapped(|ui| {
                                                let label = if s.last_played == 0 { "▶  Start" } else { "▶  Continue" };
                                                if ui.add(Self::big(label, brand::SAND).min_size(egui::vec2(150.0, 38.0))).clicked() {
                                                    action = Some(("play", s.id.clone()));
                                                }
                                                if ui.button(t("Rename")).clicked() {
                                                    action = Some(("rename", s.id.clone()));
                                                }
                                                if ui
                                                    .button(t("Make a copy"))
                                                    .on_hover_text(t("A copy to try something without risking this save"))
                                                    .clicked()
                                                {
                                                    action = Some(("copy", s.id.clone()));
                                                }
                                                if slots.slots.len() > 1 && ui.button(t("Remove")).clicked() {
                                                    action = Some(("ask_remove", s.id.clone()));
                                                }
                                            });
                                        }
                                    });
                                });
                            });
                        ui.add_space(8.0);
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(Self::big("+  New save", brand::TEAL))
                        .on_hover_text(t("Start the game from the beginning, keeping your other saves"))
                        .clicked()
                    {
                        action = Some(("new", String::new()));
                    }
                    if ui.button(t("Cancel")).clicked() {
                        action = Some(("cancel", String::new()));
                    }
                    if backups.is_none()
                        && ui
                            .button(t("Restore a backup…"))
                            .on_hover_text(t("Homeport copies your saves before each session, before sync or an import replaces one, and when you remove one"))
                            .clicked()
                    {
                        action = Some(("backups", String::new()));
                    }
                });
                if let Some(list) = &backups {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(tr(if list.is_empty() {
                            "No backups yet: Homeport makes one each time you play."
                        } else {
                            "A backup comes back as a new save beside the others: nothing you have now is replaced."
                        }))
                        .size(13.0)
                        .color(brand::MUTED),
                    );
                    egui::ScrollArea::vertical().id_salt("backups").max_height(180.0).show(ui, |ui| {
                        for b in list {
                            ui.horizontal(|ui| {
                                if ui.button(t("Restore")).clicked() {
                                    action = Some(("restore", b.dir.display().to_string()));
                                }
                                ui.label(egui::RichText::new(tr(format!("{}, {}", b.save, ago_text(b.at)))).color(brand::TEXT));
                                ui.label(egui::RichText::new(tr(format!("({})", b.why))).size(12.0).color(brand::MUTED));
                            });
                        }
                    });
                    if ui.button(t("Close backups")).clicked() {
                        action = Some(("backups_close", String::new()));
                    }
                }
                ui.add_space(8.0);
                ui.separator();
                if !links.is_empty() {
                    // Linked: whether all matches, when it last synced, and
                    // Sync now.
                    if let Some((words, good)) = &step {
                        ui.label(egui::RichText::new(tr(words)).strong().color(if *good { brand::TEAL } else { brand::SAND }));
                    }
                    ui.horizontal_wrapped(|ui| {
                        for p in &links {
                            let when = if p.last_sync == 0 {
                                "not synced yet".to_owned()
                            } else {
                                format!("last synced {}", ago_text(p.last_sync))
                            };
                            ui.label(egui::RichText::new(tr(format!("🔄  Linked with {}: {when}", p.name))).color(brand::TEAL));
                            if p.older_link() {
                                ui.label(egui::RichText::new(tr(net::LINK_AGAIN)).size(12.0).color(brand::WARN)).on_hover_text(tr(net::HOW_TO_LINK_AGAIN));
                            }
                            if ui
                                .small_button(t("Unlink"))
                                .on_hover_text(t("Stop syncing with this computer (your saves stay as they are)"))
                                .clicked()
                            {
                                action = Some(("unlink", p.id.clone()));
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if syncing {
                            ui.spinner();
                            ui.label(t("Syncing…"));
                        } else if ui.add(Self::big("Sync now", brand::TEAL).min_size(egui::vec2(130.0, 34.0))).clicked() {
                            action = Some(("sync_now", String::new()));
                        }
                        ui.label(
                            egui::RichText::new(t("It also syncs by itself whenever both are on the same Wi-Fi or VPN."))
                                .size(12.0)
                                .color(brand::MUTED),
                        );
                    });
                    ui.collapsing(egui::RichText::new(t("Away from home")).size(12.0).color(brand::MUTED), |ui| {
                        ui.label(
                            egui::RichText::new(
                                t("Before you leave, check that saves are up to date. To sync from elsewhere, use a VPN such as Tailscale on both computers: after one sync at home with it on, they find each other by themselves. With another VPN, type the other computer's address in it:"),
                            )
                            .size(12.0)
                            .color(brand::MUTED),
                        );
                        for p in &links {
                            let text = places.entry(p.id.clone()).or_insert_with(|| p.typed.join(", "));
                            ui.horizontal(|ui| {
                                ui.label(tr(&p.name));
                                let r = ui.add(egui::TextEdit::singleline(text).hint_text(t("address")).desired_width(220.0));
                                text_menu(&r, text);
                                if *text != p.typed.join(", ") && ui.button(t("Keep")).clicked() {
                                    action = Some(("places", p.id.clone()));
                                }
                            });
                        }
                    });
                } else if sync_on {
                    ui.label(egui::RichText::new(t("🔄  Your saves sync through a shared folder.")).color(brand::TEAL));
                } else if !sync_open && ui.add(Self::big("🔄  Use your saves on another computer too", brand::TEAL)).clicked() {
                    action = Some(("sync_open", String::new()));
                }
                if !sync_note.is_empty() {
                    ui.label(egui::RichText::new(tr(&sync_note)).size(13.0).color(brand::SAND));
                }
                if sync_open && links.is_empty() && !sync_on {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(t("Link your two computers once (a PC and a Steam Deck, say). Both need Homeport, on the same Wi-Fi."))
                            .color(brand::TEXT),
                    );
                    match &link_code {
                        Some(code) => {
                            ui.label(egui::RichText::new(t("On your other computer, open Choose a save, click \"Enter a code\" and type:")).color(brand::MUTED));
                            ui.label(
                                egui::RichText::new(tr(net::code_words(code)))
                                    .size(44.0)
                                    .strong()
                                    .monospace()
                                    .color(brand::SAND),
                            );
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(egui::RichText::new(t("Waiting for your other computer… (the code works for 5 minutes)")).color(brand::MUTED));
                            });
                            ui.label(egui::RichText::new(tr(OLDER_HOMEPORT)).size(12.0).color(brand::MUTED));
                            if cfg!(windows) {
                                ui.label(
                                    egui::RichText::new(t("If Windows asks whether Homeport may use the network, click Allow."))
                                        .size(12.0)
                                        .color(brand::MUTED),
                                );
                            }
                            if ui.button(t("Cancel")).clicked() {
                                action = Some(("code_cancel", String::new()));
                            }
                        }
                        None => {
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add(Self::big("Show a code", brand::TEAL))
                                    .on_hover_text(t("This computer shows 8 numbers; you type them on the other one"))
                                    .clicked()
                                {
                                    action = Some(("code_show", String::new()));
                                }
                                ui.label(egui::RichText::new(t("or")).color(brand::MUTED));
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut link_input)
                                        .hint_text(t("8 numbers"))
                                        .desired_width(110.0)
                                        .font(egui::TextStyle::Heading),
                                );
                                text_menu(&r, &mut link_input);
                                if ui.add(Self::big("Enter a code", brand::SAND).min_size(egui::vec2(140.0, 40.0))).clicked() {
                                    action = Some(("code_enter", String::new()));
                                }
                            });
                            ui.add_space(4.0);
                            ui.collapsing(
                                egui::RichText::new(t("Other ways (Syncthing, OneDrive, Dropbox)")).size(12.0).color(brand::MUTED),
                                |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        if has_syncthing && ui.button(t("Link with Syncthing")).clicked() {
                                            action = Some(("syncthing", String::new()));
                                        }
                                        if ui.button(t("Choose a shared folder")).clicked() {
                                            action = Some(("sync_folder", String::new()));
                                        }
                                    });
                                },
                            );
                        }
                    }
                }
            });
        if let Some(r) = &mut self.renaming {
            r.1 = rename_text.clone();
        }
        self.link_input = link_input;
        self.sync_places = places;
        let note = |e: String| e;
        // A change: made to the list as it is now, under its lock (the sync
        // helper may have changed it since this frame read it).
        let _saves = action.is_some().then(|| games::lock_saves(&folder)).flatten();
        if action.is_some() {
            slots = games::Slots::load(&folder);
        }
        match action {
            Some(("play", id)) => self.play_slot(folder, id),
            Some(("new", _)) => {
                let n = slots.slots.len() + 1;
                let id = slots.add(&folder, &format!("Save {n}"));
                slots.store(&folder);
                self.renaming = Some((id.clone(), format!("Save {n}")));
            }
            Some(("rename", id)) => {
                let current = slots.get(&id).map(|s| s.name.clone()).unwrap_or_default();
                self.renaming = Some((id, current));
            }
            Some(("renamed", id)) => {
                // (With when: the name goes to linked computers.)
                if slots.rename(&id, &rename_text) {
                    slots.store(&folder);
                }
                self.renaming = None;
            }
            Some(("copy", id)) => match slots.copy(&folder, &id) {
                Ok(_) => slots.store(&folder),
                Err(e) => self.log = note(e),
            },
            Some(("ask_remove", id)) => self.confirm_remove = Some(id),
            Some(("keep", _)) => self.confirm_remove = None,
            Some(("remove", id)) => {
                match slots.remove(&folder, &id) {
                    Ok(()) => slots.store(&folder),
                    Err(e) => self.say(e),
                }
                self.confirm_remove = None;
            }
            Some(("backups", _)) => self.backups = Some((folder.clone(), games::backups(&folder))),
            Some(("backups_close", _)) => self.backups = None,
            Some(("restore", dir)) => {
                if let Some(b) = backups.iter().flatten().find(|b| b.dir.display().to_string() == dir) {
                    let words = match games::Slots::restore(&folder, b) {
                        Ok(name) => format!("Restored as \"{name}\". Your other saves are as they were."),
                        Err(e) => e,
                    };
                    self.say(words);
                }
                self.backups = None;
            }
            Some(("cancel", _)) => self.picker = None,
            Some(("sync_open", _)) => self.sync_open = true,
            Some(("unlink", id)) => {
                net::unlink(&id);
                self.sync_note = "Unlinked. Your saves on this computer stay as they are.".to_owned();
            }
            Some(("places", id)) => match net::set_addresses(&id, self.sync_places.get(&id).map(String::as_str).unwrap_or_default()) {
                Ok(()) => {
                    // Shown again as it was kept.
                    self.sync_places.clear();
                    self.sync_note.clear();
                    self.kick_sync();
                }
                Err(e) => self.sync_note = e,
            },
            Some(("sync_now", _)) => {
                self.sync_note.clear();
                self.kick_sync();
            }
            Some(("code_show", _)) => {
                self.sync_note.clear();
                self.link_code = Some(net::start_pairing());
            }
            Some(("code_cancel", _)) => {
                net::stop_pairing();
                self.link_code = None;
            }
            Some(("code_enter", _)) => {
                self.sync_note = match net::pair_with_code(&self.link_input) {
                    Ok(name) => {
                        self.link_input.clear();
                        let helper = net::install_helper()
                            .err()
                            .map(|e| format!(" (The background helper didn't start: {e}; saves sync while Homeport is open.)"))
                            .unwrap_or_default();
                        self.kick_sync();
                        format!("Linked with {name}! Your saves now sync by themselves whenever both are on the same Wi-Fi.{helper}")
                    }
                    Err(e) => e,
                };
            }
            Some(("syncthing", _)) => match sync::link_syncthing() {
                Ok(root) => {
                    self.start_sync(root);
                    self.sync_note =
                        "Linked. Do the same on your other computer (open Choose a save there and press Link with Syncthing); then your saves follow you."
                            .to_owned();
                }
                Err(e) => self.sync_note = format!("Couldn't link with Syncthing: {e}"),
            },
            Some(("sync_folder", _)) if pick::controller_only() => pick::ask(pick::Target::SyncFolder),
            Some(("sync_folder", _)) => {
                if let Some(root) = rfd::FileDialog::new().set_title("A folder your computers share").pick_folder() {
                    self.start_sync(root);
                    self.sync_note = "Sync is on. Choose the same shared folder on your other computer.".to_owned();
                }
            }
            _ => {}
        }
        if !open {
            self.picker = None;
        }
    }

    /// The game in `folder` as a Steam shortcut: Homeport's launcher
    /// (`swrc-gui --launch`, no console window) on every system, which also
    /// sends the session's game stats when the game ends.
    fn steam_shortcut(&self, folder: &Path) -> Result<steam::Shortcut, String> {
        let start_dir = std::path::absolute(folder).map_err(|e| e.to_string())?;
        if !games::is_prepared(&start_dir) {
            return Err("Prepare the game first.".into());
        }
        // Homeport's launcher: the last save played, no console window, the
        // log in a file, play time and picture recorded.
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let args = vec!["--launch".to_owned(), start_dir.display().to_string()];
        // The name: as Homeport spells a supported game, else the game's own
        // (control.nacp), else its file's.
        let name = games::supported_name(&start_dir).or_else(|| steam::nacp_name(&start_dir)).unwrap_or_else(|| {
            if Path::new(self.output.trim()) == folder && !self.nsp.trim().is_empty() {
                steam::name_from_file(Path::new(self.nsp.trim()))
            } else {
                games::name(&start_dir)
            }
        });
        // The icon Steam shows in lists (a PNG beside the game).
        let icon = steam::icon_jpeg(&start_dir).and_then(|jpeg| {
            let path = start_dir.join("control").join("icon.png");
            image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).ok()?.save(&path).ok()?;
            Some(path)
        });
        Ok(steam::Shortcut {
            name,
            exe,
            start_dir,
            args,
            icon,
        })
    }

    /// Adds the game to Steam (named `name`, when given); says what happened.
    fn add_to_steam_text(&self, folder: &Path, name: Option<String>) -> Result<String, String> {
        let mut sc = self.steam_shortcut(folder)?;
        if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
            sc.name = n.trim().to_owned();
        }
        let icon = steam::icon_jpeg(&sc.start_dir);
        steam::add(&sc, icon.as_deref(), Some(self.sgdb_key.as_str()))
    }

    /// Add to Steam, in the background (its pictures may be downloaded, up
    /// to minutes on a bad connection): poll_steam says what happened. What
    /// to say now.
    fn add_to_steam(&mut self, folder: &Path) -> String {
        const FAILED: &str = "Could not add the game to Steam:";
        if self.steam_adding.is_some() {
            return "Still adding the last game to Steam. Try again in a moment.".into();
        }
        self.problem = None;
        let sc = match self.steam_shortcut(folder) {
            Ok(sc) => sc,
            Err(e) => return format!("{FAILED} {e}"),
        };
        let (key, name) = (self.sgdb_key.clone(), sc.name.clone());
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let icon = steam::icon_jpeg(&sc.start_dir);
            let _ = tx.send(steam::add(&sc, icon.as_deref(), Some(key.as_str())).unwrap_or_else(|e| format!("{FAILED} {e}")));
        });
        self.steam_adding = Some(rx);
        format!("Adding {name} to Steam…")
    }

    fn poll_steam(&mut self, context: &egui::Context) {
        let Some(rx) = &self.steam_adding else { return };
        let words = match rx.try_recv() {
            Ok(words) => words,
            Err(mpsc::TryRecvError::Empty) => return context.request_repaint_after(Duration::from_millis(250)),
            Err(mpsc::TryRecvError::Disconnected) => "Could not add the game to Steam.".into(),
        };
        self.steam_adding = None;
        // (While a game runs or is prepared, the log is its own.)
        if !self.running {
            self.log = words.clone();
        }
        self.say(words);
    }

    fn desktop_shortcut(&mut self, folder: &Path) {
        let words = games::desktop_shortcut(folder).unwrap_or_else(|e| format!("Could not make the shortcut: {e}"));
        // (While a game runs or is prepared, the log is its own.)
        if !self.running {
            self.log = words.clone();
        }
        self.say(words);
    }

    fn start(&mut self, action: Action) {
        if self.running {
            return;
        }
        // A required update comes before a Prepare (never before playing):
        // its screen is up now, and the Prepare goes on from there.
        if !matches!(action, Action::Play | Action::Info) && self.update_before(action) {
            return;
        }
        let play = action == Action::Play;
        let mut commands = match self.commands(action) {
            Ok(c) => c,
            Err(message) => {
                self.log = message.clone();
                let step = match action {
                    Action::Info => "Inspect",
                    Action::Extract => "Extract",
                    Action::Recompile => "Recompile",
                    Action::Build => "Build",
                    Action::Mend => "Rebuild",
                    // Before the steps start: no firmware for the fonts, or
                    // the chosen fonts not copied.
                    Action::Prepare if message == errors::NO_FIRMWARE_MESSAGE || message.starts_with("copying the fonts") => "Console fonts",
                    Action::Prepare => "Prepare",
                    Action::Play => "Play",
                };
                self.show_error(step, None, &message);
                if let Some(n) = &mut self.error_notice {
                    n.advice = advice::before_start(&message);
                }
                // Counted as a Prepare that failed at its fonts step (the
                // other errors here are the player's choices: no game, no
                // keys chosen).
                if step == "Console fonts"
                    && let Some(n) = &self.error_notice
                {
                    gamestats::after_prepare(&PathBuf::from(self.output.trim()), 0, Some(n.reason), "");
                }
                return;
            }
        };
        // A game may stay on an older swrc; all else is done by the newest.
        let mut version_env = Vec::new();
        let cli = if play {
            runtimes::pick(&self.play_target, &commands[0]).map(|p| {
                runtimes::starting(&self.play_target, &p);
                let holds = p.holds_its_own();
                version_env = p.env;
                if holds {
                    net::holds_its_own(&self.play_target);
                    version_env.push(("SWRC_PLAY_LOCK".into(), self.play_target.join(net::RUNNING).display().to_string()));
                }
                commands[0] = p.args;
                self.playing_with = p.version;
                self.offer = None;
                self.sixty_offer = None;
                if let Some(note) = p.note {
                    self.say(note);
                }
                p.exe
            })
        } else {
            cli_path()
        };
        let cli = match cli {
            Ok(path) => path,
            Err(message) => {
                self.log = message.clone();
                self.show_error(if play { "Play" } else { "Prepare" }, None, &message);
                return;
            }
        };
        // Shaders from an older Prepare (games::shader_refresh): the shader
        // step again before the game, with the newest swrc.
        if play
            && cli_path().is_ok_and(|c| c == cli)
            && let Some(step) = games::shader_refresh(&self.play_target)
        {
            commands.insert(0, step);
        }
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.running = true;
        self.problem = None;
        self.log = match action {
            Action::Info => "Inspecting archive…".to_owned(),
            Action::Extract => "Extracting… Large archives can take a while.".to_owned(),
            Action::Recompile => "Recompiling…".to_owned(),
            Action::Build => "Building with the C compiler… This can take several minutes for a large game.".to_owned(),
            Action::Prepare => "Extracting, recompiling and building… This can take a long time for a large game.".to_owned(),
            Action::Mend => "Building the files an older Homeport got wrong again, then linking the game…".to_owned(),
            Action::Play => "Running the game in its own window. Its log appears here when it exits.\n\
                             Keyboard: arrows = D-pad, L/K/I/J = A/B/X/Y, Enter = +, WASD = left stick, F1 = controllers."
                .to_owned(),
        };

        self.action = Some(action);
        self.job_log = None;
        self.job_folder = if play { self.play_target.clone() } else { PathBuf::from(self.output.trim()) };
        self.job_nsp = self.nsp.clone();
        self.job_stop = Default::default();
        self.job_child = Default::default();
        self.job_game = Default::default();
        let (stop, child_id, game_started) = (self.job_stop.clone(), self.job_child.clone(), self.job_game.clone());
        if action != Action::Play && action != Action::Info {
            let folder = PathBuf::from(self.output.trim());
            if !self.output.trim().is_empty() && std::fs::create_dir_all(&folder).is_ok()
                // A rebuild has its own log: prepare.log says what it fixes.
                // The one before is kept (prepare.1.log, prepare.2.log).
                && let log = folder.join(if action == Action::Mend { oldcode::LOG } else { "prepare.log" })
                && let Ok(mut f) = swrc_profiles::rotate_then(&log, || std::fs::File::create(&log))
            {
                use std::io::Write;
                let _ = writeln!(f, "Homeport {} ({})\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS);
                // What the computer is, as players were asked for it.
                let _ = writeln!(f, "{}", sysblock::block(&folder));
                self.job_log = Some((f, 0));
            }
            self.job_noted = None;
            self.note_job();
        }
        if action == Action::Prepare {
            self.carry_over_cache(&PathBuf::from(self.output.trim()));
        }
        self.job_started = Instant::now();
        self.step = (0, commands.len(), String::new());
        self.phase = None;
        let helper = Some(self.compile_on.clone()).filter(|id| !id.is_empty() && net::peers().iter().any(|p| &p.id == id));
        let play_folder = self.play_target.clone();
        let played_with = self.playing_with.clone();
        let preparing = (action == Action::Prepare).then(|| PathBuf::from(self.output.trim()).join(games::PREPARING));
        // A Prepare that was stopped (it failed, was cancelled, or the
        // computer went off) left its marker: this one goes on from there,
        // keeping each step's results that are still whole (swrc's
        // resume.rs). A game that isn't prepared yet, or one whose Prepare
        // finished, is done from the start.
        let carry_on = preparing.as_ref().is_some_and(|p| p.exists());
        thread::spawn(move || {
            let count = commands.len();
            let mut held = None;
            if carry_on {
                let _ = sender.send(JobEvent::Line("The last Prepare of this game stopped before it finished: this one carries on from there, and keeps what is already done.".into()));
            }
            for (index, args) in commands.iter().enumerate() {
                if stop.load(Ordering::SeqCst) {
                    let _ = sender.send(JobEvent::Cancelled);
                    return;
                }
                let name = args.first().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
                // From the first step that changes the game's files (all
                // but the checks), it isn't ready until the last one has
                // finished. Not written (a read-only folder, a full disk):
                // stopped part way it would still look ready, so it stops now.
                if !name.starts_with("check-")
                    && let Some(p) = &preparing
                    && !p.exists()
                {
                    let marked = p.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(p, b""));
                    if let Err(e) = marked {
                        let _ = sender.send(JobEvent::Failed(format!("could not write in {}: {e}", p.parent().unwrap_or(p).display())));
                        return;
                    }
                    // Another Homeport began a portable copy of it since.
                    if let Err(why) = net::not_copying(p.parent().unwrap_or(p)) {
                        let _ = std::fs::remove_file(p);
                        let _ = sender.send(JobEvent::Failed(why));
                        return;
                    }
                }
                // Held locked while this goes on (net::preparing): the game
                // isn't moved meanwhile. A marker left by one that stopped
                // is taken over.
                if let Some(p) = &preparing
                    && held.is_none()
                    && let Ok(f) = std::fs::OpenOptions::new().write(true).open(p)
                {
                    let _ = f.try_lock();
                    held = Some(f);
                }
                let _ = sender.send(JobEvent::Step {
                    index,
                    count,
                    name: name.clone(),
                    at: Instant::now(),
                });
                // Compiling on a linked PC: found now, just before the
                // build (the earlier steps can take a while). If it can't
                // be reached, this machine compiles, as it would anyway.
                // Before a game: its shader step again (shader_refresh).
                // One that fails leaves the game as it was.
                let refresh = play && name == "shaders";
                let game = play && !refresh;
                if game {
                    // Closed during the shader step (on_exit): no game.
                    if game_started.swap(true, Ordering::SeqCst) {
                        let _ = sender.send(JobEvent::Cancelled);
                        return;
                    }
                }
                let env = match (&helper, name.as_str()) {
                    _ if game => online::game_env()
                        .into_iter()
                        .chain(version_env.iter().cloned())
                        .chain(warmshare::game_env(&play_folder))
                        .chain(gamestats::game_env(&play_folder, &played_with))
                        .chain(amiibo::game_env(&play_folder))
                        .chain(ocw::game_env(&play_folder))
                        .chain(discordstatus::game_env())
                        .collect(),
                    (Some(id), "build") => match net::compile_helper_env(id) {
                        Ok(env) => env,
                        Err(e) => {
                            let _ = sender.send(JobEvent::Line(format!("{e} Compiling on this machine instead.")));
                            Vec::new()
                        }
                    },
                    _ => Vec::new(),
                };
                let env = if game { env } else { resume_env(env, preparing.is_some(), carry_on) };
                let began = Instant::now();
                let before = if game { games::Before::look(&play_folder) } else { Default::default() };
                // Its work after it, done also if this window is ended with
                // the game or before it (afterplay.rs).
                let pending = if game { afterplay::begin(&play_folder) } else { None };
                // Game stats: the least free memory while a Prepare step runs.
                let watch = (!game).then(|| gamestats::StepWatch::start(child_id.clone()));
                let mut result = run_step(&cli, args, game.then_some(play_folder.as_path()), &env, &sender, &child_id);
                // A build that ran out of memory is run again by itself, up
                // to twice, with fewer compilers at once: what is built is
                // kept, so it goes on where it stopped. (swrc has by then
                // tried each lost file alone; another program may have held
                // the memory, or swrc itself was killed.)
                if name == "build" {
                    let folder = args.get(2).map(PathBuf::from);
                    let lost = |r: &Result<std::process::ExitStatus, String>| match r {
                        Ok(s) if !s.success() => errors::build_lost_to_memory(errors::exit_code(s), folder.as_deref()),
                        _ => None,
                    };
                    let mut again = 0;
                    while again < errors::MEMORY_RETRIES
                        && !stop.load(Ordering::SeqCst)
                        && let Some(jobs) = lost(&result)
                    {
                        again += 1;
                        let _ = sender.send(JobEvent::Line(errors::memory_retry_line(again)));
                        // A moment for the memory to come back.
                        for _ in 0..40 {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(500));
                        }
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let mut env = env.clone();
                        if let Some(jobs) = jobs.map(|j| (j >> (again - 1)).max(1)) {
                            env.push(("SWRC_BUILD_JOBS".into(), jobs.to_string()));
                        }
                        result = run_step(&cli, args, None, &env, &sender, &child_id);
                    }
                }
                drop(watch);
                if game {
                    // Its session is recorded here, not when the window hears
                    // of it: the window may be closed by now. Before sync may
                    // touch the save again (until then a copy from elsewhere
                    // could pass for newer).
                    if result.is_ok() {
                        let slot = games::Slots::load(&play_folder).current;
                        games::Slots::finish_session(&play_folder, &slot, began.elapsed().as_secs(), &before);
                    }
                    net::set_playing(&play_folder, false);
                    gamestats::game_over();
                    // The pipelines it built, shared (when that's on), beside.
                    if let Ok(s) = &result {
                        gamestats::after_play(&play_folder, (*s).into(), errors::exit_code(s), &played_with, began.elapsed().as_secs());
                    }
                    // Steam's Exit game, or signing out, asked Homeport to
                    // close as well, and the watcher runs: the rest is its
                    // (it outlives this process, which Steam ends next).
                    #[cfg(unix)]
                    if games::stop_signals::asked() && !WINDOW_CLOSED.load(Ordering::SeqCst) && pending.as_ref().is_some_and(afterplay::Pending::hand_over) {
                        std::process::exit(0);
                    }
                    let folder = play_folder.clone();
                    let (sent_tx, sent) = std::sync::mpsc::channel::<()>();
                    let share = thread::spawn(move || {
                        // The stats first: small, and Homeport may be about
                        // to end (Steam's Exit game, below).
                        gamestats::send_waiting();
                        let _ = sent_tx.send(());
                        warmshare::after_play(&folder);
                        // (The save into the sync folder is the window's, when
                        // it hears the game ended.)
                        pending.map(afterplay::Pending::done);
                    });
                    *SHARING.lock().unwrap_or_else(|e| e.into_inner()) = Some(share);
                    #[cfg(not(unix))]
                    drop(sent);
                    #[cfg(unix)]
                    if games::stop_signals::asked() {
                        // Steam's Exit game, or signing out, asked Homeport
                        // to close as well: it does now.
                        if !WINDOW_CLOSED.load(Ordering::SeqCst) {
                            after_session(&play_folder);
                            // The report has a moment to go (else it waits
                            // for the next start of Homeport's window).
                            let _ = sent.recv_timeout(Duration::from_secs(3));
                            std::process::exit(0);
                        }
                    } else {
                        games::stop_signals::put_back();
                    }
                }
                match result {
                    Ok(s) if s.success() => {}
                    _ if refresh && !stop.load(Ordering::SeqCst) => {
                        games::mark_shaders_done(&play_folder);
                        let _ = sender.send(JobEvent::Line("The shader step stopped; the game builds what it needs while it plays.".into()));
                    }
                    _ if stop.load(Ordering::SeqCst) => {
                        let _ = sender.send(JobEvent::Cancelled);
                        return;
                    }
                    Ok(s) => {
                        // On Linux a signal is 128 plus its number: SIGKILL
                        // that Homeport didn't send (the out-of-memory killer:
                        // the kernel's, systemd-oomd or earlyoom) is 137,
                        // which errors.rs reads as out of memory; it was
                        // "other" before.
                        let code = errors::exit_code(&s);
                        let _ = sender.send(JobEvent::Finished {
                            success: false,
                            end: s.into(),
                            code,
                        });
                        return;
                    }
                    Err(message) => {
                        let _ = sender.send(JobEvent::Failed(message));
                        return;
                    }
                }
            }
            if let Some(p) = &preparing {
                // The conversion it was prepared with (conversion.rs in
                // swrc-profiles): an update that changes it says so.
                if let Some(folder) = p.parent() {
                    games::stamp_conversion(folder);
                }
                let _ = std::fs::remove_file(p);
            }
            drop(held);
            let _ = sender.send(JobEvent::Finished {
                success: true,
                end: runtimes::End::Closed,
                code: Some(0),
            });
        });
    }

    fn poll(&mut self, context: &egui::Context) {
        if !self.running {
            return;
        }
        // Nothing moves here while a game plays: its time is the game's.
        let playing = self.action == Some(Action::Play);
        context.request_repaint_after(Duration::from_millis(if playing { 1000 } else { 250 }));
        let Some(receiver) = &self.receiver else {
            return;
        };
        let events: Vec<JobEvent> = receiver.try_iter().collect();
        for event in events {
            match event {
                JobEvent::Step { index, count, name, at } => {
                    // The time played is the game's own, without a shader
                    // step before it.
                    if name == "run" {
                        self.job_started = at;
                    }
                    let title = match name.as_str() {
                        "extract" => "Extract",
                        "recomp" => "Recompile",
                        "build" => "Build",
                        "fonts" => "Console fonts",
                        "check-compiler" => "C compiler",
                        "check-space" => "Disk space",
                        "shaders" if self.action == Some(Action::Play) => REFRESHING_SHADERS,
                        "shaders" => "Shaders",
                        "nros" => "Code modules",
                        "remove-build-files" => "Tidy up",
                        "run" => "Play",
                        "info" => "Inspect",
                        other => other,
                    };
                    self.step = (index, count, title.to_owned());
                    self.phase = None;
                    self.shader_bar = (name == "shaders").then(StepBar::new);
                    self.memory_limited = None;
                    self.pc_files = None;
                    self.compiling_now = None;
                    self.files_moved = (0, Instant::now());
                    self.log.push_str(&format!("\n── {title} ──\n"));
                }
                JobEvent::Line(line) => {
                    self.log.push_str(&line);
                    self.log.push('\n');
                }
                JobEvent::Progress { phase, done, total } if phase == "compile.files" => {
                    if done != self.files_moved.0 || self.files.is_none() {
                        self.files_moved = (done, Instant::now());
                    }
                    self.files = Some((done, total));
                }
                // What compiles now (files, seconds the longest has run),
                // and one file on its own after the others (seconds; 0
                // when it's done). The solo try's word wins while it runs.
                JobEvent::Progress { phase, done, total } if phase == "compile.now" => {
                    if !self.compiling_now.is_some_and(|c| c.3) {
                        self.compiling_now = Some((done, Duration::from_secs(total), Instant::now(), false));
                    }
                }
                JobEvent::Progress { phase, done, .. } if phase == "compile.alone" => {
                    if done == 0 {
                        self.compiling_now = None;
                        // Nothing else moves the count now: its wait starts.
                        self.files_moved.1 = Instant::now();
                    } else {
                        self.compiling_now = Some((1, Duration::from_secs(done), Instant::now(), true));
                    }
                }
                JobEvent::Progress { phase, done, total } if phase == "compile.remote" => self.pc_files = Some((done, total)),
                JobEvent::Progress { phase, done, total } if phase == "compile.memory" => self.memory_limited = (done > 0).then_some((done, total)),
                JobEvent::Progress { phase, done, total } => match &mut self.phase {
                    Some(p) if p.phase == phase => p.report(done, total),
                    _ => {
                        self.files = None;
                        self.phase = Some(PhaseState::new(phase, done, total))
                    }
                },
                JobEvent::Plan(parts) => {
                    if let Some(b) = &mut self.shader_bar {
                        b.plan(&parts);
                    }
                }
                JobEvent::Finished { success, end, code } => {
                    if let Some(b) = &mut self.shader_bar {
                        b.finish();
                    }
                    let success = success && !(self.step.2 == "Play" && errors::game_log_failed(&self.log));
                    self.running = false;
                    self.phase = None;
                    if !success && self.step.2 == "Play" {
                        let _ = self.crash_report();
                    }
                    if self.action == Some(Action::Play) {
                        // Back in front when the game closes, so the
                        // controller (and keyboard) drive Homeport again
                        // without a click.
                        context.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.focus_until = Some(Instant::now() + Duration::from_secs(3));
                        // The save chosen in the game window (its session
                        // is recorded already: see `start`).
                        self.play_slot = games::Slots::load(&self.play_target).current;
                        self.offer = runtimes::finished(&self.play_target, &self.playing_with, self.job_started.elapsed().as_secs(), end, &self.log);
                        // What the game just measured (sixty.rs).
                        self.sixty_offer = sixty::pending(&self.games);
                        self.kick_sync();
                        if let Some(root) = self.sync_root()
                            && let Err(e) = sync::push(&self.play_target, &root, &self.play_slot)
                        {
                            self.log.push_str(&format!("\nSave sync: {e}\n"));
                        }
                    }
                    let folder = self.job_folder.clone();
                    if success && self.action == Some(Action::Prepare) {
                        self.remember_game(folder.clone());
                        self.icons.remove(&folder);
                        // The game's window and taskbar icon, made now.
                        let _ = games::game_ico(&folder);
                        self.guide = None;
                        self.prepared(folder.clone());
                        self.log.push_str("\nThe game is ready: press Play.\n");
                        self.import_waiting_save(&folder);
                        repeat::clear(&folder);
                        self.again = None;
                        self.queue.finished(&folder, queue::Outcome::Ready);
                    }
                    if !success && self.action == Some(Action::Prepare) && self.save_waiting.as_ref().is_some_and(|(g, _)| *g == folder) {
                        self.save_note = "Prepare didn't finish, so your save isn't imported yet: it will be as soon as Prepare succeeds.".into();
                    }
                    if success && self.action == Some(Action::Prepare) {
                        gamestats::after_prepare(&self.job_folder, self.job_started.elapsed().as_secs(), None, "");
                    }
                    // A Prepare may have set a compiler up: the next log says it.
                    if self.action == Some(Action::Prepare) {
                        sysblock::compiler_changed();
                    }
                    let took = duration_text(self.job_started.elapsed());
                    self.log.push_str(&if success {
                        format!("\n✔ Done in {took}.\n")
                    } else {
                        format!("\n✘ Stopped after {took}: the step above failed (details just above).\n")
                    });
                    if !success {
                        let step = self.step.2.clone();
                        self.show_error(step, code, "");
                        self.prepare_failed_stats();
                        self.failed_again();
                        self.job_error();
                        self.problem = self.error_notice.as_ref().map(|notice| Problem {
                            folder: folder.clone(),
                            played: self.action == Some(Action::Play),
                            text: notice.advice.text(),
                        });
                    }
                }
                JobEvent::Failed(message) => {
                    self.running = false;
                    self.phase = None;
                    if self.action == Some(Action::Play) {
                        net::set_playing(&self.play_target, false);
                    }
                    self.log.push_str(&format!("\n✘ {message}\n"));
                    let step = self.step.2.clone();
                    self.show_error(step, None, &message);
                    self.prepare_failed_stats();
                    self.failed_again();
                    self.job_error();
                }
                JobEvent::Cancelled => {
                    self.running = false;
                    self.phase = None;
                    if self.action == Some(Action::Play) {
                        net::set_playing(&self.play_target, false);
                    }
                    let took = duration_text(self.job_started.elapsed());
                    self.log.push_str(&format!("\n■ Stopped after {took}: you pressed Cancel.\n"));
                    // Counted (when the player said yes): at which step.
                    if self.action == Some(Action::Prepare) {
                        gamestats::prepare_cancelled(&self.job_folder, self.job_started.elapsed().as_secs(), &self.step.2);
                    }
                }
            }
        }
        if let Some(b) = &mut self.shader_bar {
            b.tick(self.phase.as_ref());
        }
        if let Some((f, saved)) = &mut self.job_log {
            use std::io::Write;
            if let Some(new) = self.log.get(*saved..).filter(|n| !n.is_empty()) {
                let _ = f.write_all(new.as_bytes());
            }
            *saved = self.log.len();
        }
        if !self.running {
            self.job_log = None;
        }
        // The note for the next start: up to date every few seconds while
        // a Prepare runs, gone once it has ended in any way seen here.
        if self.running && self.job_noted.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
            self.note_job();
        } else if !self.running && self.job_noted.take().is_some()
            && let Some(dir) = note_dir()
        {
            lastrun::done(&dir);
        }
        // Keep the log from growing without bound on very chatty runs.
        const MAX_LOG: usize = 400_000;
        if self.log.len() > MAX_LOG {
            let cut = self.log.len() - MAX_LOG;
            let cut = (cut..self.log.len()).find(|i| self.log.is_char_boundary(*i)).unwrap_or(0);
            self.log.drain(..cut);
            if let Some((_, saved)) = &mut self.job_log {
                *saved = saved.saturating_sub(cut);
            }
        }
        if !self.running {
            self.receiver = None;
        }
    }

    /// What compiles now and whether Homeport is still working, while
    /// compiling (see the free `compiling_note`).
    fn compiling_note(&self) -> Option<String> {
        if self.phase.as_ref().is_none_or(|p| p.phase != "compile") || !self.running {
            return None;
        }
        let now = self.compiling_now.map(|(n, longest, at, alone)| (n, longest + at.elapsed(), alone));
        compiling_note(now, self.files.map_or(0, |f| f.0), self.files_moved.1.elapsed())
    }

    /// Notes the running Prepare for the next start (lastrun.rs).
    fn note_job(&mut self) {
        let Some(dir) = note_dir() else { return };
        let folder = self.job_folder.clone();
        let at = match (&self.phase, self.files) {
            (Some(p), Some((done, total))) if p.phase == "compile" && total > 0 => format!("{}: {done} of {total} files", phase_text(&p.phase).0),
            (Some(p), _) if p.total > 0 && p.phase != "analyze" => format!("{}: {:.0}%", phase_text(&p.phase).0, p.done as f64 * 100.0 / p.total as f64),
            (Some(p), _) => phase_text(&p.phase).0.to_string(),
            (None, _) => String::new(),
        };
        let (lowest, peak) = gamestats::step_memory();
        let memory = swrc_recomp::compile::memory_status();
        let started = lastrun::now().saturating_sub(self.job_started.elapsed().as_secs());
        lastrun::note(
            &dir,
            &lastrun::Job {
                version: updater::VERSION.to_string(),
                game: games::name(&folder),
                folder,
                step: self.step.2.clone(),
                at,
                started,
                updated: lastrun::now(),
                memory_total: memory.map(|m| m.0),
                memory_free: memory.map(|m| m.1),
                memory_lowest_free: lowest,
                step_peak: peak,
            },
        );
        self.job_noted = Some(Instant::now());
    }

    /// A Prepare that Homeport closed during, last time: said now, with what
    /// can be found out about why (`oom`: the window's out-of-memory note).
    fn closed_last_time(&mut self, oom: Option<&str>) {
        let Some(dir) = note_dir() else { return };
        let Some(job) = lastrun::take(&dir) else { return };
        // (Shown in the log just before, it was renamed .seen.log.)
        let panic = crash_note_path().map(|p| if p.exists() { p } else { p.with_extension("seen.log") }).and_then(|p| {
            let at = std::fs::metadata(&p).and_then(|m| m.modified()).ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            Some((std::fs::read_to_string(&p).ok()?, at))
        });
        let found = lastrun::find(&job, oom, panic.as_ref().map(|(t, at)| (t.as_str(), *at)));
        self.closed_notice(&job, &found);
    }

    /// The message for a Prepare Homeport closed during (`closed_last_time`).
    fn closed_notice(&mut self, job: &lastrun::Job, found: &lastrun::Found) {
        let log = std::fs::read_to_string(job.folder.join("prepare.log")).unwrap_or_default();
        let step = lastrun::STEP.to_string();
        self.error_notice = Some(ErrorNotice {
            advice: lastrun::advice(job, found, advice::Platform::here()),
            exit: None,
            reason: errors::reason(&job.step, None, ""),
            step,
            gpu: None,
            cause: None,
            log: errors::last_lines(&log, 40),
            include_details: false,
            note: None,
            folder: job.folder.clone(),
            nsp: String::new(),
            played_minutes: None,
            game_folder: job.folder.clone(),
            full_log: log,
            log_preview: None,
            log_sent: None,
            support: errors::support_code(),
        });
    }

    /// What the game said before it stopped: the log's last lines, saved
    /// as crash_reports/<time>.txt in the working folder.
    fn crash_report(&self) -> String {
        let tail: Vec<&str> = self.log.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect();
        let important: Vec<&str> = tail
            .iter()
            .copied()
            .filter(|l| {
                let l = l.to_ascii_lowercase();
                l.contains("crash") || l.contains("fatal") || l.contains("error") || l.contains("panicked") || l.contains("abort")
            })
            .collect();
        let summary = if important.is_empty() {
            tail[tail.len().saturating_sub(6)..].join("\n")
        } else {
            important[important.len().saturating_sub(6)..].join("\n")
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let dir = self.play_target.join("crash_reports");
        let file = dir.join(format!("crash_{stamp}.txt"));
        let saved = std::fs::create_dir_all(&dir)
            .and_then(|_| {
                std::fs::write(
                    &file,
                    format!(
                        "Homeport {} ({}) on {} {}, the game with {}\n\n{}\n",
                        updater::VERSION,
                        updater::GIT,
                        std::env::consts::OS,
                        std::env::consts::ARCH,
                        self.playing_with,
                        tail.join("\n")
                    ),
                )
            })
            .map(|_| format!("\n\nThe full report is in {}", file.display()))
            .unwrap_or_default();
        // Code the converter didn't find: the run recorded it, and
        // preparing again adds it. Said in plain words first.
        let hint = if self.log.contains("no recompiled function") {
            "The game reached a piece of its code Homeport hadn't converted. Homeport has noted it: press Prepare again, and this spot will work the next time.\n\n"
        } else {
            ""
        };
        format!("{hint}{summary}{saved}")
    }

    /// The settings worth keeping between runs (paths only, never key
    /// contents).
    fn settings_json(&self) -> String {
        let mut v = serde_json::json!({
            "keys": self.keys, "title_keys": self.title_keys, "nsp": self.nsp,
            "extras": self.extras, "output": self.output,
            "shared_fonts": self.shared_fonts,
            "firmware": self.firmware, "games": self.games, "games_root": self.games_root,
            "sync_folder": self.sync_folder, "library_chosen": self.library_chosen, "games_root_seen": self.library_seen,
            "compile_on": self.compile_on, "full_screen": self.full,
            "hidden_games": self.hidden, "list_filter": self.list_filter.key(),
            "keep_build_files": self.keep_build_files, "old_builds_asked": self.old_builds_asked,
            "amiibo_pictures": !self.amiibo.pictures_off,
            "steamgriddb_key": self.sgdb_key,
        });
        // The update feed only when the player chose one: the one built in
        // is read from this build each time (updater::PAST_FEEDS).
        if let Some(f) = updater::feed_to_save(&self.update_feed) {
            v["update_feed"] = f.into();
        }
        v.to_string()
    }

    fn load_settings(&mut self) {
        let Some(path) = settings_path() else { return };
        // There, but not to be read just now (another program has it open):
        // looked at again before anything is saved over it.
        let text = match swrc_profiles::read_text(&path) {
            Ok(t) => t.unwrap_or_default(),
            Err(_) => {
                self.settings_unread = true;
                return;
            }
        };
        self.settings_unread = false;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            // Damaged: kept aside, as the next save writes over it.
            if !text.trim().is_empty() {
                let _ = std::fs::copy(&path, path.with_extension("json.damaged"));
            }
            return;
        };
        let get = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
        for (k, field) in [
            ("keys", &mut self.keys),
            ("title_keys", &mut self.title_keys),
            ("nsp", &mut self.nsp),
            ("output", &mut self.output),
            ("shared_fonts", &mut self.shared_fonts),
            ("firmware", &mut self.firmware),
            ("games_root", &mut self.games_root),
            ("games_root_seen", &mut self.library_seen),
            ("sync_folder", &mut self.sync_folder),
            ("compile_on", &mut self.compile_on),
            ("steamgriddb_key", &mut self.sgdb_key),
        ] {
            if let Some(x) = get(k) {
                *field = x;
            }
        }
        // (A built-in feed saved by 0.4.8 and older is dropped here; the
        // next save leaves it out.)
        if let Some(f) = updater::feed_from_settings(get("update_feed").as_deref()) {
            self.update_feed = f;
        }
        self.full = v.get("full_screen").and_then(|x| x.as_bool()).unwrap_or(false);
        self.keep_build_files = v.get("keep_build_files").and_then(|x| x.as_bool()).unwrap_or(false);
        self.amiibo.pictures_off = !v.get("amiibo_pictures").and_then(|x| x.as_bool()).unwrap_or(true);
        self.old_builds_asked = v.get("old_builds_asked").and_then(|x| x.as_bool()).unwrap_or(false);
        if let Some(list) = v.get("hidden_games").and_then(|x| x.as_array()) {
            self.hidden = list.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        }
        self.list_filter = get("list_filter").map_or(games::ListFilter::All, |k| games::ListFilter::from_key(&k));
        self.library_chosen = v.get("library_chosen").and_then(|x| x.as_bool()).unwrap_or(false);
        if let Some(list) = v.get("games").and_then(|g| g.as_array()) {
            self.games = list.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        }
        if let Some(list) = v.get("extras").and_then(|x| x.as_array()) {
            self.extras = list.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        } else {
            self.extras.extend(get("update_nsp").filter(|x| !x.trim().is_empty()));
            if let Some(list) = v.get("dlc").and_then(|x| x.as_array()) {
                self.extras.extend(list.iter().filter_map(|x| x.as_str().map(str::to_owned)));
            }
        }
        self.extras.dedup();
        // A game prepared before the list existed.
        let output = PathBuf::from(self.output.trim());
        if games::is_prepared(&output) {
            if games::GameFile::read(&output).is_none() && !self.nsp.trim().is_empty() {
                self.write_game_file(&output);
            }
            self.remember_game(output);
        }
        self.find_library_games();
        self.seen_nsp = self.nsp.clone();
        self.seen_extras = self.extras.clone();
        // What's on disk: anything added while loading (a game found in the
        // list) is written at the next save check.
        self.saved = text;
    }

    /// Saves the settings when they changed (checked about once a second).
    fn save_settings(&mut self) {
        if self.saved_at.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.saved_at = Instant::now();
        if self.settings_unread {
            self.load_settings();
            if self.settings_unread {
                return;
            }
        }
        if Path::new(self.games_root.trim()).is_dir() {
            self.library_seen = self.games_root.trim().to_owned();
        }
        let now = self.settings_json();
        if now != self.saved
            && let Some(path) = settings_path()
        {
            let _ = std::fs::create_dir_all(path.parent().unwrap());
            // Whole or not at all: on a full disk the file was emptied.
            if swrc_profiles::write_atomic(&path, now.as_bytes()).is_ok() {
                self.saved = now;
            }
        }
    }

    /// Checks the release feed in the background.
    fn check_for_updates(&mut self) {
        let feed = self.update_feed.trim().to_owned();
        if feed.is_empty() {
            self.update_state = UpdateState::Off;
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Checking;
        self.update_next = Some(Instant::now() + update_every());
        thread::spawn(move || {
            let _ = tx.send(UpdateMsg::Checked(updater::check(&feed)));
        });
    }

    /// A game being played, from this window or one started before it.
    fn game_on(&self) -> bool {
        (self.running && self.action == Some(Action::Play)) || self.games.iter().any(|g| net::being_played(Path::new(g)))
    }

    /// Looks for a new Homeport again when it's time (every 6 hours or so
    /// while Homeport is open): not while a game plays, nor while an update
    /// is being looked for, installed, or waits for an answer. Quiet: a
    /// failure is only shown under Troubleshooting.
    fn check_again_when_due(&mut self, context: &egui::Context) {
        let Some(next) = self.update_next else { return };
        let now = Instant::now();
        if now < next {
            context.request_repaint_after(next - now);
            return;
        }
        let idle = matches!(self.update_state, UpdateState::UpToDate | UpdateState::Failed(_));
        if !idle || self.game_on() {
            // Looked at again in a while (an answer, a game that ends).
            self.update_next = Some(now + Duration::from_secs(600));
            return;
        }
        self.check_for_updates();
    }

    /// Check for updates, chosen by the player: how it went is said.
    fn ask_for_updates(&mut self) {
        self.update_asked = true;
        self.check_for_updates();
        self.say(match self.update_state {
            UpdateState::Off => "No update feed is set (Troubleshooting tools).",
            _ => "Looking for a new Homeport…",
        });
    }

    fn install_update(&mut self, release: updater::Release) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        self.update_state = UpdateState::Installing(0, release.files.len());
        thread::spawn(move || {
            let result = updater::install_dir().and_then(|dir| {
                let progress = tx.clone();
                updater::install(&release, &dir, move |i, n| {
                    let _ = progress.send(UpdateMsg::Progress(i, n));
                })
                .map(|_| release.version.clone())
            });
            let _ = tx.send(UpdateMsg::Installed(result.map_err(|e| (e, release))));
        });
    }

    fn poll_updates(&mut self) {
        let Some(rx) = &self.update_rx else { return };
        for msg in rx.try_iter().collect::<Vec<_>>() {
            let asked = matches!(msg, UpdateMsg::Checked(_)) && self.update_asked;
            match &msg {
                UpdateMsg::Checked(r) => {
                    self.note_required(r);
                    self.update_looked = true;
                    if std::mem::take(&mut self.update_asked) {
                        self.say(match r {
                            Ok(Some(r)) => format!("Homeport {} is out. You have {}.", r.version, updater::VERSION),
                            Ok(None) => format!("You have the newest Homeport ({}).", updater::VERSION),
                            Err(e) => format!("Couldn't look for a new Homeport: {e}"),
                        });
                    }
                }
                UpdateMsg::Progress(..) => {}
                UpdateMsg::Installed(Ok(v)) => self.say(if self.game_on() {
                    format!("Homeport {v} is installed. Restart Homeport when the game is over to use it.")
                } else {
                    format!("Homeport {v} is installed. Restart Homeport to use it.")
                }),
                UpdateMsg::Installed(Err((e, _))) => self.say(format!("Homeport couldn't update: {e}")),
            }
            self.update_state = match msg {
                // Later was said to it: until the next start, unless asked.
                UpdateMsg::Checked(Ok(Some(r))) if !asked && self.update_later.as_deref() == Some(r.version.as_str()) => UpdateState::UpToDate,
                UpdateMsg::Checked(Ok(Some(r))) => UpdateState::Available(r),
                UpdateMsg::Checked(Ok(None)) => UpdateState::UpToDate,
                UpdateMsg::Checked(Err(e)) => UpdateState::Failed(e),
                UpdateMsg::Installed(Err((e, release))) => UpdateState::NotInstalled(e, release),
                UpdateMsg::Progress(i, n) => UpdateState::Installing(i, n),
                UpdateMsg::Installed(Ok(v)) => UpdateState::Installed(v),
            };
        }
    }

    /// Later, to the offer of `version`: hidden until Homeport starts again.
    fn later(&mut self, version: &str) {
        self.update_later = Some(version.to_owned());
        self.update_state = UpdateState::UpToDate;
    }

    /// Closes Homeport and opens the new one (`main` starts it once this
    /// window is gone). Not while a game plays: it would end.
    fn restart(&mut self, context: &egui::Context) {
        if self.game_on() {
            return self.say("Restart Homeport when the game is over.");
        }
        *RESTART.lock().unwrap_or_else(|e| e.into_inner()) = true;
        context.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The update banner (only when there is something to say).
    fn update_banner(&mut self, ui: &mut egui::Ui) {
        let mut install = None;
        // A required update put off (Update later): stays until it is in,
        // with no Later of its own.
        let recommended = self.update_recommended().cloned();
        let (text, color) = if let Some(r) = &recommended {
            install = Some(r.clone());
            (format!("Update available (recommended): Homeport {} is out with fixes. You have {}.", r.version, updater::VERSION), brand::SAND)
        } else {
            match &self.update_state {
                UpdateState::Available(r) => {
                    install = Some(r.clone());
                    (
                        format!(
                            "Homeport {} is available (you have {}).{}",
                            r.version,
                            updater::VERSION,
                            if r.notes.is_empty() { String::new() } else { format!("\n{}", r.notes) }
                        ),
                        brand::TEAL,
                    )
                }
                UpdateState::Installing(i, n) => (format!("Downloading the update: {i} of {n} files..."), brand::TEAL),
                UpdateState::Installed(v) => (
                    format!(
                        "Homeport {v} is installed. {} If the notes say so, press Prepare game once more.",
                        if self.game_on() { "Restart Homeport when the game is over to use it." } else { "Restart Homeport to use it." }
                    ),
                    brand::SAND,
                ),
                UpdateState::NotInstalled(why, r) => {
                    install = Some(r.clone());
                    (format!("Homeport couldn't update to {}: {why}\nYou can go on using {}.", r.version, updater::VERSION), brand::WARN)
                }
                // Offline: nothing stops play, a small note says so.
                UpdateState::Failed(_) => {
                    ui.label(egui::RichText::new(t("Couldn't check for updates.")).small().color(brand::MUTED));
                    return;
                }
                _ => return,
            }
        };
        let again = matches!(self.update_state, UpdateState::NotInstalled(..));
        let restart = matches!(self.update_state, UpdateState::Installed(_)) && !self.game_on();
        egui::Frame::new()
            .fill(brand::CARD)
            .stroke(egui::Stroke::new(1.5_f32, color))
            .corner_radius(egui::CornerRadius::same(10))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new(tr(text)).color(brand::TEXT));
                if let Some(r) = install {
                    ui.horizontal(|ui| {
                        if ui.button(tr(if again { "Try again" } else { "Update now" })).clicked() {
                            self.install_update(r.clone());
                        }
                        if recommended.is_none() && ui.button(t("Later")).clicked() {
                            self.later(&r.version);
                        }
                    });
                }
                if restart && ui.button(t("Restart Homeport now")).clicked() {
                    self.restart(ui.ctx());
                }
            });
        ui.add_space(8.0);
    }

    /// Picks every update and DLC found for the chosen game.
    /// Updates and DLC chosen (each once).
    fn add_extras(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let path = path.display().to_string();
            if !self.extras.contains(&path) {
                self.extras.push(path);
            }
        }
    }

    /// Homeport's own file picker: opened by a Browse button in Game Mode,
    /// and what was chosen put where it belongs.
    fn file_pick_window(&mut self, ctx: &egui::Context) {
        if let Some(t) = pick::asked() {
            use pick::Target as T;
            let now = match t {
                T::Keys => self.keys.clone(),
                T::TitleKeys => self.title_keys.clone(),
                T::Game => self.nsp.clone(),
                T::Extras => self.extras.last().cloned().unwrap_or_else(|| self.nsp.clone()),
                T::Save => self.save_source.clone(),
                T::Fonts => self.shared_fonts.clone(),
                T::Firmware => self.firmware.clone(),
                T::Prepared | T::Library => self.games_root.clone(),
                T::SyncFolder | T::ModFolder | T::Portable | T::Amiibo | T::AmiiboKeys => String::new(),
            };
            let mut p = pick::Picker::new(t, &now);
            p.came_from = ctx.memory(|m| m.focused());
            self.file_pick = Some(p);
        }
        let Some(p) = &mut self.file_pick else { return };
        match p.show(ctx) {
            pick::Outcome::Open => {}
            pick::Outcome::Cancel => {
                if let Some(id) = p.came_from {
                    ctx.memory_mut(|m| m.request_focus(id));
                }
                self.file_pick = None;
            }
            pick::Outcome::Done(paths) => {
                let t = p.target;
                if let Some(id) = p.came_from {
                    ctx.memory_mut(|m| m.request_focus(id));
                }
                self.file_pick = None;
                self.picked(t, paths);
            }
        }
    }

    fn picked(&mut self, t: pick::Target, paths: Vec<PathBuf>) {
        use pick::Target as T;
        let Some(first) = paths.first().cloned() else { return };
        let text = first.display().to_string();
        match t {
            T::Keys => self.keys = text,
            T::TitleKeys => self.title_keys = text,
            T::Game => {
                self.nsp = text;
                self.extras.clear();
                self.match_extras();
            }
            T::Extras => self.add_extras(paths),
            T::Save => self.pick_save(&first),
            T::Fonts => self.shared_fonts = text,
            T::Firmware => self.firmware = text,
            T::Prepared => self.add_prepared_games(first),
            T::Library => self.picked_library = Some(first),
            T::Portable => {
                if let Some(game) = self.portable_pick_game.take() {
                    self.start_portable(game, first);
                }
            }
            T::SyncFolder => {
                self.start_sync(first);
                self.sync_note = "Sync is on. Choose the same shared folder on your other computer.".to_owned();
            }
            T::ModFolder => {
                if let Some(game) = self.mods_pick_game.take() {
                    self.add_mod(game, first);
                }
            }
            T::Amiibo | T::AmiiboKeys => self.amiibo_picked(t, paths),
        }
    }

    fn match_extras(&mut self) {
        let title = self.chosen_title();
        let game = Path::new(self.nsp.trim());
        let mut candidates = self.found_updates.clone();
        candidates.extend(self.found_dlc.clone());
        if let Some(folder) = game.parent()
            && let Ok(entries) = std::fs::read_dir(folder)
        {
            candidates.extend(
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("nsp"))),
            );
        }
        candidates.sort();
        candidates.dedup();
        self.extras = candidates
            .into_iter()
            .filter(|p| p != game && extra_matches_game(title, p))
            .map(|p| p.display().to_string())
            .collect();
    }

    /// The progress panel shown while a job runs, and its Cancel.
    fn progress_ui(&mut self, ui: &mut egui::Ui) {
        self.progress_bar(ui);
        if self.preparing() {
            ui.add_space(6.0);
            let label = if self.queue.waiting.is_empty() { "Cancel" } else { "Cancel all" };
            if ui
                .button(tr(label))
                .on_hover_text(t("Stops preparing. Your saves stay, and Prepare game carries on where it stopped."))
                .clicked()
            {
                self.cancel_prepare();
            }
        }
    }

    fn progress_bar(&self, ui: &mut egui::Ui) {
        let (index, count, title) = &self.step;
        let elapsed = self.job_started.elapsed();
        ui.horizontal(|ui| {
            ui.spinner();
            if *count > 1 {
                ui.label(egui::RichText::new(tr(format!("Step {} of {count}: {title}", index + 1))).strong().color(brand::TEXT));
            } else {
                ui.label(egui::RichText::new(tr(title.as_str())).strong().color(brand::TEXT));
            }
            ui.label(tr(format!("· {} elapsed", duration_text(elapsed))));
        });
        // The shader step: one bar for all of its parts, the part at hand
        // by name beside it.
        if let Some(b) = &self.shader_bar {
            let p = self.phase.as_ref();
            let bar = egui::ProgressBar::new(b.fraction()).text(tr(format!("{}{}", b.status(p), b.left_text())));
            ui.add(if p.is_none_or(|p| p.uncounted()) { bar.animate(true) } else { bar });
            let (_, remarks) = phase_text(p.map_or("", |p| p.phase.as_str()));
            let in_phase = p.map_or(elapsed, |p| p.started.elapsed());
            ui.weak(tr(remarks[(in_phase.as_secs() / 8) as usize % remarks.len()]));
            return;
        }
        let Some(p) = &self.phase else { return };
        let (name, remarks) = phase_text(&p.phase);
        let in_phase = p.started.elapsed();
        let fraction = p.fraction();
        let mut text = if p.total > 0 && !(p.uncounted() && in_phase >= Duration::from_secs(2)) {
            format!("{name}: {:.0}%", fraction * 100.0)
        } else if p.total > 0 || in_phase >= Duration::from_secs(2) {
            // At 100% and still at it, or without a count: its seconds.
            format!("{name} · {}", duration_text(in_phase))
        } else {
            name.to_owned()
        };
        if p.phase == "analyze" {
            text = format!("{name}: {} found so far", p.done);
        }
        // Compiling: in files, and honest about the slow tail (a few large
        // files can take minutes each while the bar barely moves).
        let tail = match self.files {
            Some((done, total)) if p.phase == "compile" && total > 0 => {
                text = format!("{name}: {done} of {total} files");
                let left = total - done;
                let cores = std::thread::available_parallelism().map_or(4, |n| n.get()) as u64;
                (left > 0 && left <= cores).then_some(left)
            }
            _ => None,
        };
        if let Some(left) = tail {
            text.push_str(&if left == 1 { " · the last file is large and can take several minutes".to_owned() } else { format!(" · the last {left} files are large and can take several minutes") });
        } else if p.phase != "analyze" && p.done < p.total {
            let t = match self.files {
                Some((done, _)) if p.phase == "compile" => compile_time_left(done, p.left(), fraction),
                _ => time_left_text(p.left(), fraction),
            };
            if let Some(t) = t {
                text.push_str(&t);
            }
        }
        let bar = egui::ProgressBar::new(fraction).text(tr(text));
        ui.add(if p.uncounted() || p.phase == "analyze" { bar.animate(true) } else { bar });
        if p.phase == "compile"
            && let Some((level, gb)) = self.memory_limited
        {
            let color = if level >= 2 { brand::WARN } else { brand::TEXT };
            ui.label(egui::RichText::new(tr(memory_note(level, gb))).color(color));
        }
        if p.phase == "compile"
            && let Some((at, waiting)) = self.pc_files
        {
            ui.label(tr(pc_note(at, waiting)));
        }
        if let Some(note) = self.compiling_note() {
            ui.label(tr(note));
            // Counted up every second, not only when swrc says.
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let remark = remarks[(in_phase.as_secs() / 8) as usize % remarks.len()];
        ui.weak(tr(remark));
    }

    /// Shared shader caches (warm-up lists): the switch, on unless the
    /// player turns it off.
    fn warmshare_ui(&mut self, ui: &mut egui::Ui) {
        let before = self.warmshare.clone();
        ui.checkbox(&mut self.warmshare.on, t("Share shader caches with other players"));
        ui.label(
            egui::RichText::new(
                t("On unless you untick it. Shares only each game's build id and the list of shader pipelines it built, and gets other players' lists, so new areas stutter less the first time. No saves, no game files, no names. The server sees your internet address while it answers, as any website does, and doesn't keep it. Without internet, games start as usual."),
            )
            .size(12.0)
            .color(brand::MUTED),
        );
        // Another server than Homeport's (set from the command line, or
        // SWRC_WARMSHARE_URL for testing): said, so it isn't a surprise.
        if self.warmshare.on
            && let Some(url) = warmshare::server_of(&self.warmshare, std::env::var("SWRC_WARMSHARE_URL").ok().as_deref())
            && url != warmshare::DEFAULT_SERVER
        {
            ui.label(egui::RichText::new(tr(format!("Server: {url}"))).size(12.0).color(brand::MUTED));
        }
        if self.warmshare != before
            && let Err(e) = warmshare::save(&self.warmshare)
        {
            // Still in effect for this session (off stays off); said.
            self.game_note = format!("Couldn't save the shader sharing setting ({e}); it applies until Homeport closes.");
        }
    }

    /// The files a Prepare is about: the dump, its update and DLC.
    fn prepare_files(&self) -> Vec<String> {
        std::iter::once(self.nsp.clone()).chain(self.extras.iter().cloned()).collect()
    }

    /// A Prepare failed: counted with the ones before it (repeat.rs). From
    /// the second time the same way with the same files, its window shows
    /// the steps only, without "press Prepare game again".
    fn failed_again(&mut self) {
        if self.action != Some(Action::Prepare) {
            return;
        }
        let files = self.prepare_files();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let folder = self.job_folder.clone();
        let Some(n) = &mut self.error_notice else { return };
        if n.reason.error == swrc_profiles::gamestats::PrepareError::Cancelled {
            return;
        }
        let a = repeat::failed(&folder, &repeat::key(&n.reason, &files), &n.advice);
        if a.holds(&files) {
            n.advice.steps = a.steps.clone();
        }
        self.again = Some((folder, Some(a)));
    }

    /// The repeated failure of the game in `folder` that still holds for
    /// the files chosen now (read once per folder).
    fn again_for(&mut self, folder: &Path) -> Option<repeat::Again> {
        if self.again.as_ref().is_none_or(|(f, _)| f != folder) {
            self.again = Some((folder.to_path_buf(), repeat::load(folder)));
        }
        let files = self.prepare_files();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        self.again.as_ref().and_then(|(_, a)| a.clone()).filter(|a| a.holds(&files))
    }

    /// A Prepare that failed, for game stats (when the player said yes).
    fn prepare_failed_stats(&self) {
        if self.action == Some(Action::Prepare)
            && let Some(n) = &self.error_notice
        {
            gamestats::after_prepare(&self.job_folder, self.job_started.elapsed().as_secs(), Some(n.reason), &self.log);
        }
    }

    /// Keeps the answer about game stats; the words to say.
    fn set_stats(&mut self, yes: bool) -> String {
        let kept = gamestats::set(yes);
        self.stats_on = yes && kept.is_ok();
        match kept {
            Ok(()) if yes => "Game stats are on. Thank you!".into(),
            Ok(()) => "Game stats are off. Nothing is sent.".into(),
            Err(e) if yes => format!("Couldn't save the setting, so game stats stay off ({e})."),
            Err(e) => format!("Couldn't save the setting ({e}); game stats are off until Homeport closes."),
        }
    }

    /// Homeport's language setting: the system language of every game
    /// (language.rs).
    fn language_ui(&mut self, ui: &mut egui::Ui) {
        let now = language::system();
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(t("Language"));
            egui::ComboBox::from_id_salt("system-language").selected_text(tr(language::name(now))).show_ui(ui, |ui| {
                for (code, name) in language::choices() {
                    if ui.selectable_label(code == now, tr(name)).clicked() {
                        pick = Some(code);
                    }
                }
            });
        });
        ui.label(
            egui::RichText::new(t("Homeport's own words, and the language of Homeport's console: games that follow the console's language start in it, or in the closest one they have. Each game can have its own under Advanced on its page."))
                .size(12.0)
                .color(brand::MUTED),
        );
        if let Some(code) = pick.filter(|c| *c != now) {
            let words = language::set_system(code).unwrap_or_else(|e| e);
            self.say(words);
        }
        // Homeport's words in another language than the games' (cheap to
        // have: language.json's "app").
        let app = language::app();
        let choices = language::app_choices();
        let mut pick_app = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(t("Homeport's words"));
            let shown = choices.iter().find(|c| c.0 == app).map_or(String::new(), |c| c.1.clone());
            egui::ComboBox::from_id_salt("app-language").selected_text(tr(shown)).show_ui(ui, |ui| {
                for (code, name) in &choices {
                    if ui.selectable_label(*code == app, tr(name)).clicked() {
                        pick_app = Some(*code);
                    }
                }
            });
        });
        if let Some(code) = pick_app.filter(|c| *c != app) {
            let words = language::set_app(code).unwrap_or_else(|e| e);
            self.say(words);
        }
    }

    /// Advanced > Language: the game's own, or Homeport's setting.
    fn game_language_ui(&mut self, ui: &mut egui::Ui, game: &Path) {
        ui.label(egui::RichText::new(t("Language")).strong());
        let own = language::for_game(game);
        let homeport = format!("Use Homeport's setting ({})", language::name(language::system()));
        let mut pick: Option<Option<&'static str>> = None;
        egui::ComboBox::from_id_salt(("game-language", game))
            .selected_text(tr(own.map_or(homeport.clone(), |c| language::name(c).to_owned())))
            .show_ui(ui, |ui| {
                if ui.selectable_label(own.is_none(), tr(&homeport)).clicked() {
                    pick = Some(None);
                }
                for (code, name) in language::choices() {
                    if ui.selectable_label(own == Some(code), tr(name)).clicked() {
                        pick = Some(Some(code));
                    }
                }
            });
        let has = language::game_has(game);
        let mut about = format!("{}.", language::about(game));
        if !has.is_empty() {
            about += &format!(" Its languages: {}.", has.join(", "));
        }
        about += " Some games ask for their language at the start of a new game, or have it in their own options.";
        ui.label(egui::RichText::new(tr(about)).size(12.0).color(brand::MUTED));
        if let Some(code) = pick.filter(|c| *c != own) {
            let words = language::set_game(game, code).unwrap_or_else(|e| e);
            self.say(words);
        }
    }

    /// Game stats: the switch, off unless the player turns it on.
    fn stats_ui(&mut self, ui: &mut egui::Ui) {
        let mut on = self.stats_on;
        if ui.checkbox(&mut on, tr(gamestats::SWITCH)).changed() {
            let words = self.set_stats(on);
            self.say(words);
        }
        ui.label(egui::RichText::new(tr(gamestats::SWITCH_MORE)).size(12.0).color(brand::MUTED));
        if ui.button(tr(gamestats::SEE)).clicked() {
            self.stats_ask = Some(StatsAsk { example: true, asking: false });
        }
    }

    /// The Discord status: the switch, on unless the player turns it off.
    fn discord_status_ui(&mut self, ui: &mut egui::Ui) {
        let mut on = discordstatus::on();
        if ui.checkbox(&mut on, t(discordstatus::SWITCH)).changed() {
            let words = discordstatus::set(on);
            self.say(words);
        }
        ui.label(egui::RichText::new(t(discordstatus::SWITCH_MORE)).size(12.0).color(brand::MUTED));
    }

    /// The question about game stats: once nothing else is open, never while
    /// a game plays (one that starts closes it), and not in the way of
    /// anything: Homeport works on behind it.
    fn stats_window(&mut self, ctx: &egui::Context) {
        if !self.stats_due && self.stats_ask.is_none() {
            return;
        }
        if (self.running && self.action == Some(Action::Play)) || self.games.iter().any(|g| net::being_played(Path::new(g))) {
            self.stats_ask = None;
            return;
        }
        if self.stats_due && !self.dialog_open() && !self.running && self.couch.menus.is_empty() {
            self.stats_due = false;
            // Counted before it shows (gamestats::showing).
            if gamestats::showing() {
                self.stats_ask = Some(StatsAsk { example: false, asking: true });
            }
        }
        let place = self.flow.place(flow::Step::Stats);
        let Some(ask) = &mut self.stats_ask else { return };
        let (mut open, mut answer, mut back) = (true, None, false);
        let mut skip = false;
        let title = if ask.example { gamestats::SEE } else { gamestats::TITLE };
        egui::Window::new(look::strong(title, 19.0))
            .id(egui::Id::new("game stats"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(560.0_f32.min(ctx.content_rect().width() - 60.0));
                // (Skip closes it, as its close button does: no answer.)
                skip = !ask.example && flow::header(ui, place.filter(|_| ask.asking));
                if ask.example {
                    ui.label(egui::RichText::new(tr(gamestats::EXAMPLE)).color(brand::TEXT));
                    ui.add_space(6.0);
                    // (Room left for the words under it, which consent 3 made longer.)
                    let most = (ctx.content_rect().height() - 340.0).max(120.0);
                    egui::ScrollArea::vertical().max_height(most).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new(gamestats::example()).monospace().size(11.5).color(brand::SAND));
                    });
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(gamestats::EXAMPLE_MORE)).size(12.0).color(brand::MUTED));
                    ui.add_space(10.0);
                    back = ui.add(Self::big(if ask.asking { "Back" } else { "Close" }, brand::MUTED)).clicked();
                    return;
                }
                ui.label(egui::RichText::new(tr(gamestats::QUESTION)).size(15.0).color(brand::TEXT));
                ui.add_space(6.0);
                ui.label(look::strong(gamestats::NEVER, 15.0).color(brand::TEXT));
                ui.add_space(6.0);
                ui.label(egui::RichText::new(tr(gamestats::LATER)).size(12.0).color(brand::MUTED));
                ui.add_space(10.0);
                // First for a controller: a button still held down from
                // before answers nothing.
                if ui.button(tr(gamestats::SEE)).clicked() {
                    ask.example = true;
                }
                ui.add_space(12.0);
                // The same size and colour: neither is the one to press.
                ui.columns(2, |c| {
                    for (c, (words, yes)) in c.iter_mut().zip([(gamestats::YES, true), (gamestats::NO, false)]) {
                        if c.add_sized([c.available_width(), 44.0], Self::big(words, brand::TEAL)).clicked() {
                            answer = Some(yes);
                        }
                    }
                });
            });
        if back {
            ask.example = false;
            open &= ask.asking;
        }
        open &= !skip;
        if let Some(yes) = answer {
            let words = self.set_stats(yes);
            self.say(words);
            open = false;
        }
        if !open {
            self.stats_ask = None;
        }
    }

    fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String, browse: impl FnOnce(&mut String)) {
        ui.label(tr(label));
        // Leave room for the Browse button beside the text box.
        ui.horizontal(|ui| {
            // (Measured: "Browse…" is longer in some languages.)
            let words = ui.painter().layout_no_wrap(t("Browse…").to_owned(), egui::TextStyle::Button.resolve(ui.style()), egui::Color32::WHITE).size().x;
            let button = (words + 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x + 24.0).max(104.0);
            let width = (ui.available_width() - button).max(120.0);
            let resp = ui.add(egui::TextEdit::singleline(value).desired_width(width));
            text_menu(&resp, value);
            if ui.button(t("Browse…")).clicked() {
                browse(value);
            }
        });
    }
}

/// Homeport's colours.
mod brand {
    use eframe::egui::Color32;
    pub const NAVY: Color32 = Color32::from_rgb(0x0f, 0x1b, 0x2d);
    pub const PANEL: Color32 = Color32::from_rgb(0x16, 0x25, 0x3b);
    pub const CARD: Color32 = Color32::from_rgb(0x1c, 0x2e, 0x48);
    pub const TEAL: Color32 = Color32::from_rgb(0x2e, 0xc4, 0xb6);
    pub const SAND: Color32 = Color32::from_rgb(0xff, 0xd1, 0x66);
    pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xee, 0xf6);
    pub const MUTED: Color32 = Color32::from_rgb(0x9a, 0xab, 0xc4);
    pub const STEAM: Color32 = Color32::from_rgb(0x8f, 0xb8, 0xe8);
    pub const WARN: Color32 = Color32::from_rgb(0xF0, 0x9A, 0x8A);
    pub const EDGE: Color32 = Color32::from_rgb(0x2a, 0x40, 0x60);
    pub const BUTTON: Color32 = Color32::from_rgb(0x2c, 0x44, 0x66);
    pub const BUTTON_HOT: Color32 = Color32::from_rgb(0x38, 0x56, 0x80);
}

impl SwrcApp {
    /// A numbered step: a card with a title, a hint and its contents.
    fn step_card(ui: &mut egui::Ui, number: u32, title: &str, hint: &str, contents: impl FnOnce(&mut egui::Ui)) {
        egui::Frame::new()
            .fill(brand::CARD.gamma_multiply(0.95))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 13.0, brand::TEAL);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(number.to_string()),
                        look::bold(15.0),
                        brand::NAVY,
                    );
                    ui.add_space(4.0);
                    ui.label(look::strong(title, 18.0).color(brand::TEXT));
                });
                ui.label(egui::RichText::new(tr(hint)).color(brand::MUTED));
                ui.add_space(6.0);
                contents(ui);
            });
        ui.add_space(10.0);
    }

    /// Step 4: a save from anywhere. Picking one (found, chosen, typed or
    /// dropped) imports it at once; the save that was there goes to
    /// save_backups first.
    fn save_step(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if Self::find_button(ui) {
                self.find_saves_here();
            }
            let choose = egui::Button::new(look::strong("Choose a save (folder or .zip)…", 14.0).color(brand::TEXT)).corner_radius(egui::CornerRadius::same(16));
            if pick::controller_only() {
                if ui.add(choose).clicked() {
                    pick::ask(pick::Target::Save);
                }
            } else {
                let mut chosen = None;
                ui.menu_button(look::strong("Choose a save (folder or .zip)…", 14.0).color(brand::TEXT), |ui| {
                    ui.set_min_width(200.0);
                    if ui.button(t("A folder…")).clicked() {
                        ui.close();
                        chosen = rfd::FileDialog::new().set_title("Choose the save folder").pick_folder();
                    }
                    if ui.button(t("A .zip file…")).clicked() {
                        ui.close();
                        chosen = rfd::FileDialog::new().set_title("Choose the save's .zip").add_filter("ZIP", &["zip"]).pick_file();
                    }
                });
                if let Some(p) = chosen {
                    self.pick_save(&p);
                }
            }
        });
        ui.label(egui::RichText::new(t("From an emulator, a Switch backup (JKSV/Checkpoint) or a copied folder. You can also drop it on this window.")).color(brand::MUTED));
        // A folder or .zip dropped on the window.
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if let Some(p) = dropped.into_iter().find(|p| p.is_dir() || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))) {
            self.pick_save(&p);
        }
        if let Some(save) = self.save_waiting.as_ref().map(|(_, s)| s.display().to_string()) {
            let words = tr(format!("Will import when Prepare finishes: {}", save));
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(words).color(brand::SAND));
                if ui.small_button(t("Cancel")).clicked() {
                    self.save_waiting = None;
                    self.save_note = "The save won't be imported.".into();
                }
            });
        }
        Self::note(ui, &self.save_note);
        let mut import = None;
        for (i, (f, why)) in self.found_saves.iter().enumerate() {
            let text = match why {
                None => saveimport::label(f),
                Some(w) => format!("⚠ {} — {w}", saveimport::label(f)),
            };
            let r = ui.selectable_label(false, tr(text)).on_hover_text(tr(f.dir.display().to_string()));
            if r.clicked() {
                import = Some(i);
            }
        }
        if let Some(i) = import {
            let f = self.found_saves[i].0.clone();
            self.import_found_here(&f);
        }
        ui.add_space(4.0);
        ui.label(egui::RichText::new(t("Or paste where it is, then press Enter:")).color(brand::MUTED));
        let mut browsed = None;
        let r = ui
            .horizontal(|ui| {
                let words = ui.painter().layout_no_wrap(t("Browse…").to_owned(), egui::TextStyle::Button.resolve(ui.style()), egui::Color32::WHITE).size().x;
                let button = (words + 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x + 24.0).max(104.0);
                let r = ui.add(egui::TextEdit::singleline(&mut self.save_source).desired_width((ui.available_width() - button).max(120.0)));
                text_menu(&r, &mut self.save_source);
                if ui.button(t("Browse…")).clicked() {
                    if pick::controller_only() {
                        pick::ask(pick::Target::Save);
                    } else {
                        browsed = rfd::FileDialog::new().set_title("Choose the save folder").pick_folder();
                    }
                }
                r
            })
            .inner;
        if let Some(p) = browsed {
            self.pick_save(&p);
            return;
        }
        let typed = self.save_source.trim().trim_matches('"').to_owned();
        if r.lost_focus() && !typed.is_empty() && typed != self.save_picked {
            self.pick_save(Path::new(&typed));
        }
    }

    /// Removes what was unpacked for the list of saves, and the list.
    fn forget_found_saves(&mut self) {
        for mut s in self.save_scans.drain(..) {
            s.forget();
        }
        self.found_saves.clear();
    }

    /// Find automatically: this game's saves on this computer.
    fn find_saves_here(&mut self) {
        self.forget_found_saves();
        let Some(tid) = game_title_id(&self.output) else {
            self.save_note = "Prepare the game first, so Homeport knows which game's save to look for. Or choose your save now: it is imported when Prepare finishes.".to_owned();
            return;
        };
        let found = find_saves(&tid, Path::new(self.output.trim()));
        self.save_note = match found.len() {
            0 => "No save for this game in Ryujinx or yuzu-family emulators (Eden, Citron ...). If your save is somewhere else (copied from another computer, or a JKSV or Checkpoint backup from your Switch), use Choose a save.".to_owned(),
            1 => "Found 1 save. Click it to import it:".to_owned(),
            n => format!("Found {n} saves (newest first). Click the one to import:"),
        };
        self.found_saves = found.into_iter().map(|f| (f, None)).collect();
    }

    /// A save was chosen (a folder or .zip): imported now, or when Prepare
    /// finishes; several in it: listed to pick from.
    fn pick_save(&mut self, source: &Path) {
        self.save_source = source.display().to_string();
        self.save_picked = self.save_source.trim().to_owned();
        let game = PathBuf::from(self.output.trim());
        if self.output.trim().is_empty() {
            self.save_note = "Choose the game first (step 2): the save is for it.".into();
            return;
        }
        let preparing = self.running && self.action == Some(Action::Prepare) && self.job_folder == game;
        if preparing || game_title_id(&self.output).is_none() {
            if !source.exists() {
                self.save_note = format!("Nothing is at {}: choose the folder (or .zip) that holds the save.", source.display());
                return;
            }
            self.save_waiting = Some((game, source.to_path_buf()));
            self.save_note = if preparing {
                "Will import when Prepare finishes.".into()
            } else {
                "Will import when the game is prepared: press Prepare game.".into()
            };
            return;
        }
        self.save_waiting = None;
        self.import_now(&self.output.clone(), source);
    }

    /// Imports the save in `source` into the game in `output` now.
    fn import_now(&mut self, output: &str, source: &Path) {
        self.forget_found_saves();
        self.save_note = match choose_save(output, source, &mut self.save_scans) {
            Ok(SaveChoice::Done(msg)) => msg,
            Ok(SaveChoice::Several(list, note)) => {
                self.found_saves = list;
                note
            }
            Err(e) => e,
        };
        // An island's residents may have become profiles (saveimport).
        self.profiles = swrc_profiles::Store::load_default();
    }

    /// Prepare finished in `folder`: a save chosen meanwhile is imported now.
    fn import_waiting_save(&mut self, folder: &Path) {
        if let Some((game, save)) = self.save_waiting.take_if(|(g, _)| *g == *folder) {
            self.import_now(&game.display().to_string(), &save);
            let said = self.save_note.clone();
            self.log.push_str(&format!("\nYour save: {said}\n"));
            self.say(said);
        }
    }

    /// One save from the list, picked.
    fn import_found_here(&mut self, f: &saveimport::Found) {
        if self.running && self.action == Some(Action::Prepare) && self.job_folder == Path::new(self.output.trim()) {
            self.save_waiting = Some((PathBuf::from(self.output.trim()), f.dir.clone()));
            self.save_note = "Will import when Prepare finishes.".into();
            return;
        }
        let output = self.output.clone();
        self.save_note = match import_found(&output, f) {
            Ok(msg) => {
                self.forget_found_saves();
                msg
            }
            Err(e) => e,
        };
        self.profiles = swrc_profiles::Store::load_default();
    }

    /// The "Find automatically" button of a step.
    fn find_button(ui: &mut egui::Ui) -> bool {
        let b = egui::Button::new(look::strong("🔍  Find automatically", 14.0).color(brand::NAVY))
            .fill(brand::TEAL)
            .corner_radius(egui::CornerRadius::same(16));
        let r = ui.add(b);
        ui.add_space(4.0);
        r.clicked()
    }

    /// Advanced > OpenCourse World (Super Mario Maker 2 only, ocw.rs).
    fn ocw_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(t("OpenCourse World")).strong());
        ui.label(egui::RichText::new(t(ocw::ABOUT)).size(12.0).color(brand::MUTED));
        ui.hyperlink_to(t("opencourse.world"), "https://opencourse.world");
        let domain = ocw::domain();
        let mut on = ocw::on();
        if ui.add_enabled(domain.is_some(), egui::Checkbox::new(&mut on, t("Use OpenCourse World for Course World"))).changed() {
            let words = ocw::set(on).map_or_else(|e| e, str::to_owned);
            self.say(words);
        }
        ui.horizontal(|ui| {
            match &domain {
                Some(d) => {
                    ui.label(egui::RichText::new(tr(format!("Imported: {d} (token set)"))).size(12.0).color(brand::MUTED));
                }
                None => {
                    ui.label(egui::RichText::new(t("No ocw-config.json imported.")).size(12.0).color(brand::MUTED));
                }
            }
            if ui.small_button(t("Import ocw-config.json…")).clicked()
                && let Some(f) = rfd::FileDialog::new().set_title("Import ocw-config.json").add_filter("ocw-config.json", &["json"]).pick_file()
            {
                let words = match ocw::import(&f) {
                    Ok(d) => format!("Imported the OpenCourse World file for {d}. Turn the option on to use it."),
                    Err(e) => e,
                };
                self.say(words);
            }
            if domain.is_some() && ui.small_button(t("Remove")).on_hover_text(t("Forget the imported file")).clicked() {
                ocw::remove();
                self.say("The OpenCourse World file is removed from Homeport.".to_owned());
            }
        });
    }

    /// A step's result line (nothing when empty).
    /// Advanced, on the game's page and on Set up: 60 fps, OpenCourse World,
    /// language, mods... (most people never open it). Closed, it says in a
    /// quiet line what it has, so it can be found.
    pub fn mods_ui(&mut self, ui: &mut egui::Ui, game: &Path) {
        let mut header = egui::CollapsingHeader::new(egui::RichText::new(t("Advanced")).color(brand::MUTED)).id_salt("advanced-mods");
        let opening = self.advanced_open.as_deref() == Some(game);
        if opening {
            header = header.open(Some(true));
        }
        let r = crate::couch::header(ui, header, |ui| {
            // A title of several programs: what Play starts.
            if !start::choices(game).is_empty() {
                ui.label(egui::RichText::new(t("Start with")).strong());
                let mut chosen = None;
                Self::start_choices(ui, game, &mut chosen);
                if let Some(index) = chosen {
                    let words = match start::choose(game, index) {
                        Ok(()) => start::said(game, index),
                        Err(e) => e,
                    };
                    self.say(words);
                }
                ui.add_space(6.0);
            }
            if sixty::offered(game) {
                ui.label(egui::RichText::new(t("Frame rate")).strong());
                let mut on = sixty::on(game);
                if ui.checkbox(&mut on, t("60 fps (experimental)")).changed() {
                    let words = sixty::set(game, on).map_or_else(|e| e, str::to_owned);
                    self.say(words);
                }
                ui.label(
                    egui::RichText::new(tr(sixty::about(game)))
                        .size(12.0)
                        .color(brand::MUTED),
                );
                if let Some(c) = sixty::caution(game) {
                    ui.label(egui::RichText::new(t(c)).size(12.0).color(brand::SAND));
                }
                ui.add_space(6.0);
            }
            self.game_language_ui(ui, game);
            ui.add_space(6.0);
            if ocw::offered(game) {
                self.ocw_ui(ui);
                ui.add_space(6.0);
            }
            ui.label(egui::RichText::new(t("Mods")).strong());
            ui.label(
                egui::RichText::new(
                    t("Mods replace the game's files (button pictures, textures, text) or patch its code (60 fps patches and the like). Add a mod's folder as you downloaded and unpacked it: one with a romfs folder in it, or .ips/.pchtxt code patches (in exefs or atmosphere\\exefs_patches). Mods lower in the list win when two change the same file. File changes apply the next time the game starts; code patches when the game is prepared again."),
                )
                .size(12.0)
                .color(brand::MUTED),
            );
            ui.label(
                egui::RichText::new(t("Code patches can do anything a program can do on this computer: read and change your files, or go online. Only use ones you trust, from people you trust."))
                    .size(12.0)
                    .color(brand::WARN),
            );
            ui.add_space(4.0);
            if let Some(why) = mods::refused(game) {
                ui.label(egui::RichText::new(tr(why)).color(brand::WARN));
            }
            let mut mods = mods::list(game);
            let mut changed = false;
            let mut remove = None;
            let n = mods.len();
            if n == 0 {
                ui.label(egui::RichText::new(t("No mods.")).color(brand::MUTED));
            }
            for i in 0..n {
                ui.horizontal(|ui| {
                    let m = &mut mods[i];
                    if ui.checkbox(&mut m.on, tr(&m.name)).changed() {
                        changed = true;
                    }
                    let mut what = Vec::new();
                    if m.romfs.is_some() {
                        what.push("changes files");
                    }
                    if m.has_code() {
                        what.push("code patch (needs Prepare again)");
                    }
                    match &m.patches {
                        Err(e) => {
                            ui.label(egui::RichText::new(t("(its code patches can't be read)")).size(12.0).color(brand::WARN)).on_hover_text(tr(e));
                        }
                        Ok(_) if what.is_empty() => {
                            ui.label(egui::RichText::new(t("(no romfs folder or code patches: changes nothing)")).size(12.0).color(brand::WARN));
                        }
                        Ok(_) => {
                            ui.label(egui::RichText::new(tr(format!("({})", what.join(", ")))).size(12.0).color(brand::MUTED));
                        }
                    }
                    if ui.add_enabled(i > 0, egui::Button::new(t("Up")).small()).on_hover_text(t("Earlier: other mods win over it")).clicked() {
                        mods.swap(i, i - 1);
                        changed = true;
                    } else if ui.add_enabled(i + 1 < n, egui::Button::new(t("Down")).small()).on_hover_text(t("Later: it wins over the mods above")).clicked() {
                        mods.swap(i, i + 1);
                        changed = true;
                    } else if ui.small_button(t("Remove")).clicked() {
                        remove = Some(mods[i].name.clone());
                    }
                });
            }
            if changed && let Err(e) = mods::store(game, &mods) {
                self.mods_say(game, e);
            }
            // Code patches go in when the game is prepared: say when the
            // ones on now aren't the ones it was prepared with.
            match mods::code_state(game, &mods) {
                mods::CodeState::Changed => {
                    ui.label(egui::RichText::new(tr(format!("Code patches changed: Prepare again to apply them.{}", mods::quick_note(game)))).color(brand::WARN));
                }
                mods::CodeState::Current { unmatched, left_out } => {
                    for (f, why) in left_out {
                        ui.label(egui::RichText::new(tr(format!("{f} was left out: {why}."))).size(12.0).color(brand::WARN));
                    }
                    for f in unmatched {
                        ui.label(
                            egui::RichText::new(tr(format!("{f} matches none of this game's code (it's for another version or game), so it changes nothing.")))
                                .size(12.0)
                                .color(brand::WARN),
                        );
                    }
                }
            }
            if let Some(name) = remove {
                self.mods_remove = Some((game.to_path_buf(), name));
            }
            // Asked on another game's page: not this one's to answer.
            if self.mods_remove.as_ref().is_some_and(|(g, _)| g != game) {
                self.mods_remove = None;
            }
            if let Some((_, name)) = self.mods_remove.clone() {
                self.mods_remove_drawn = true;
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(tr(format!("Delete the mod {name} and its files from the game's mods folder? This can't be undone."))).color(brand::WARN));
                    if ui.button(t("Delete")).clicked() {
                        let said = match mods::remove(game, &name) {
                            Ok(()) => format!("Removed {name}."),
                            Err(e) => e,
                        };
                        self.mods_say(game, said);
                        self.mods_remove = None;
                    }
                    if ui.button(t("Keep it")).clicked() {
                        self.mods_remove = None;
                    }
                });
            }
            ui.add_space(4.0);
            if let Some((to, rx)) = &self.mods_adding {
                match rx.try_recv() {
                    Ok(r) => {
                        // The game it was added to, which may not be this one.
                        let to = to.clone();
                        let said = match r {
                            Ok(name) if mods::list(&to).iter().any(|m| m.name == name && m.has_code()) => {
                                format!("Added {name}: its code patches go in when you Prepare again.{}", mods::quick_note(&to))
                            }
                            Ok(name) => format!("Added {name}: it's on the next time the game starts."),
                            Err(e) => e,
                        };
                        self.mods_say(&to, said);
                        self.mods_adding = None;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(Duration::from_millis(200)),
                    Err(_) => self.mods_adding = None,
                }
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.mods_adding.is_none(), egui::Button::new(t("Add a mod folder…")))
                    .on_hover_text(t("Copies the folder into the game's mods folder"))
                    .clicked()
                {
                    if pick::controller_only() {
                        self.mods_pick_game = Some(game.to_path_buf());
                        pick::ask(pick::Target::ModFolder);
                    } else if let Some(from) = rfd::FileDialog::new().set_title("A mod's folder (with a romfs folder or code patches in it)").pick_folder() {
                        self.add_mod(game.to_path_buf(), from);
                    }
                }
                // No file manager in Game Mode.
                if !pick::controller_only() && ui.button(t("Open mods folder")).on_hover_text(t("Mod folders put here by hand show up in the list, turned on")).clicked() {
                    let dir = mods::dir(game);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&dir).spawn();
                }
            });
            if self.mods_note_for == game {
                Self::note(ui, &self.mods_note);
            }
        });
        if opening {
            // Opened from the game's menu: the controller (or the keys) on it.
            self.advanced_open = None;
            r.header_response.request_focus();
            r.header_response.scroll_to_me(Some(egui::Align::TOP));
        }
        if r.openness < 0.5 {
            ui.label(egui::RichText::new(tr(advanced_summary(game))).size(12.0).color(brand::MUTED));
        }
    }

    fn mods_say(&mut self, game: &Path, text: String) {
        self.mods_note = text;
        self.mods_note_for = game.to_path_buf();
    }

    /// Copies a mod into the game's mods folder on the side (a texture pack
    /// can be gigabytes); mods_ui shows how it went.
    fn add_mod(&mut self, game: PathBuf, from: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        let to = game.clone();
        std::thread::spawn(move || {
            let _ = tx.send(mods::add(&to, &from));
        });
        self.mods_say(&game, "Copying the mod…".into());
        self.mods_adding = Some((game, rx));
    }

    fn note(ui: &mut egui::Ui, text: &str) {
        if !text.is_empty() {
            ui.label(egui::RichText::new(tr(pick::words(text))).color(brand::SAND));
        }
    }

    /// A big filled button (add it with `ui.add_enabled` to grey it out).
    fn big(text: &str, fill: egui::Color32) -> egui::Button<'static> {
        egui::Button::new((egui::Atom::grow(), look::strong(text, 17.0).color(brand::NAVY), egui::Atom::grow()))
            .fill(fill)
            .corner_radius(egui::CornerRadius::same(22))
            .min_size(egui::vec2(180.0, 44.0))
    }

    /// The anchor as a texture (games without an icon of their own).
    fn anchor_texture(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.anchor
            .get_or_insert_with(|| {
                ctx.load_texture(
                    "anchor",
                    egui::ColorImage::from_rgba_unmultiplied([96, 96], &icon::anchor_rgba(96)),
                    Default::default(),
                )
            })
            .clone()
    }

    /// A game's icon (from its control data), loaded once; grey when the
    /// game isn't ready yet.
    fn icon_for(&mut self, ctx: &egui::Context, folder: &Path, ready: bool) -> egui::TextureHandle {
        if !self.icons.contains_key(folder) {
            let t = steam::icon_jpeg(folder)
                .and_then(|j| image::load_from_memory_with_format(&j, image::ImageFormat::Jpeg).ok())
                .map(|img| {
                    let img = img.resize_exact(96, 96, image::imageops::FilterType::Triangle).to_rgba8();
                    let mut grey = img.clone();
                    for p in grey.pixels_mut() {
                        let l = ((p[0] as u32 * 30 + p[1] as u32 * 59 + p[2] as u32 * 11) / 100 / 2 + 40) as u8;
                        *p = image::Rgba([l, l, l, p[3]]);
                    }
                    let load =
                        |name: String, i: &image::RgbaImage| ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied([96, 96], i), Default::default());
                    (
                        load(format!("icon {}", folder.display()), &img),
                        load(format!("grey {}", folder.display()), &grey),
                    )
                });
            self.icons.insert(folder.to_path_buf(), t);
        }
        match self.icons[folder].clone().filter(|_| ready || games::shows_picture(folder)) {
            Some((bright, grey)) => {
                if ready {
                    bright
                } else {
                    grey
                }
            }
            None => self.anchor_texture(ctx),
        }
    }

    /// Profiles: add, rename, picture, colour, remove (here only).
    fn profiles_window(&mut self, ctx: &egui::Context) {
        if !self.profiles_open {
            return;
        }
        enum Op {
            Colour(swrc_profiles::Uid, u32),
            Avatar(swrc_profiles::Uid, u8),
            Look(swrc_profiles::Uid, u32),
            Rename(swrc_profiles::Uid, String),
            Hide(swrc_profiles::Uid),
            Show(swrc_profiles::Uid, String),
            Add,
        }
        let mut ops = Vec::new();
        let mut open = true;
        let editing = self.profile_edit.as_ref().map(|e| e.0);
        let mut edit_text = self.profile_edit.as_ref().map(|e| e.1.clone()).unwrap_or_default();
        let mut start_edit = None;
        let mut stop_edit = false;
        let store = &self.profiles;
        egui::Window::new(look::strong("Profiles", 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.set_width(440.0_f32.min(ctx.content_rect().width() - 80.0));
                ui.label(
                    egui::RichText::new(
                        t("Each profile is one player, as on a Switch: the same in every game and on your linked computers. \
                         When a game starts you choose who's playing, then one of their saves."),
                    )
                    .size(12.0)
                    .color(brand::MUTED),
                );
                ui.add_space(8.0);
                let shown = store.visible();
                for p in &shown {
                    egui::Frame::new()
                        .fill(brand::CARD)
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let pic = profile_pic(ui, p.avatar, p.colour, p.look, 26.0).on_hover_text(tr(format!(
                                    "{}: click for the next picture",
                                    swrc_profiles::avatar::NAMES[p.avatar as usize % swrc_profiles::avatar::NAMES.len()]
                                )));
                                if pic.clicked() {
                                    ops.push(Op::Avatar(p.id, (p.avatar + 1) % swrc_profiles::avatar::COUNT));
                                }
                                if profile_dot(ui, p.colour, 7.0).on_hover_text(t("Change the colour")).clicked() {
                                    let at = swrc_profiles::COLOURS.iter().position(|c| *c == p.colour).map(|i| i + 1).unwrap_or(0);
                                    ops.push(Op::Colour(p.id, swrc_profiles::COLOURS[at % swrc_profiles::COLOURS.len()]));
                                }
                                if editing == Some(p.id) {
                                    let r = ui.add(egui::TextEdit::singleline(&mut edit_text).desired_width(180.0).char_limit(32));
                                    text_menu(&r, &mut edit_text);
                                    if ui.button(t("Save name")).clicked() || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                        ops.push(Op::Rename(p.id, edit_text.clone()));
                                        stop_edit = true;
                                    }
                                } else {
                                    ui.vertical(|ui| {
                                        ui.label(egui::RichText::new(tr(&p.name)).size(16.0).strong().color(brand::TEXT));
                                        let when = if p.last_played == 0 || p.last_game.is_empty() {
                                            "Not played yet".to_owned()
                                        } else {
                                            format!("Last played {} {}", p.last_game, ago_text(p.last_played))
                                        };
                                        ui.label(egui::RichText::new(tr(when)).size(12.0).color(brand::MUTED));
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if shown.len() > 1
                                            && ui
                                                .small_button(t("Remove"))
                                                .on_hover_text(t("Removes it from this computer only; its saves stay"))
                                                .clicked()
                                        {
                                            ops.push(Op::Hide(p.id));
                                        }
                                        if ui.small_button(t("Rename")).clicked() {
                                            start_edit = Some((p.id, p.name.clone()));
                                        }
                                    });
                                }
                            });
                            if p.avatar == swrc_profiles::avatar::HERO {
                                let look = p.look.unwrap_or(swrc_profiles::avatar::DEFAULT_LOOK);
                                ui.horizontal_wrapped(|ui| {
                                    ui.add_space(54.0);
                                    ui.label(egui::RichText::new(t("Customise")).size(11.0).color(brand::MUTED));
                                    let body = swrc_profiles::avatar::look_body(look);
                                    if ui
                                        .small_button(egui::RichText::new(tr(swrc_profiles::avatar::BODY_NAMES[body as usize])).color(brand::TEAL))
                                        .on_hover_text(t("Switch between boy and girl"))
                                        .clicked()
                                    {
                                        ops.push(Op::Look(p.id, swrc_profiles::avatar::with_look_body(look, body + 1)));
                                    }
                                    let hair = swrc_profiles::avatar::look_hair(look);
                                    if ui
                                        .small_button(egui::RichText::new(tr(format!("Hair {}", hair + 1))).color(brand::TEAL))
                                        .on_hover_text(t("Next hair style"))
                                        .clicked()
                                    {
                                        ops.push(Op::Look(p.id, swrc_profiles::avatar::with_look_hair(look, hair + 1)));
                                    }
                                    let hair_colour = swrc_profiles::avatar::look_hair_colour(look);
                                    if ui
                                        .small_button(
                                            egui::RichText::new(tr(swrc_profiles::avatar::HAIR_COLOUR_NAMES[hair_colour as usize])).color(brand::TEAL),
                                        )
                                        .on_hover_text(t("Next hair colour"))
                                        .clicked()
                                    {
                                        ops.push(Op::Look(
                                            p.id,
                                            swrc_profiles::avatar::with_look_hair_colour(look, hair_colour + 1),
                                        ));
                                    }
                                    let skin = swrc_profiles::avatar::look_skin(look);
                                    if ui
                                        .small_button(
                                            egui::RichText::new(tr(swrc_profiles::avatar::SKIN_NAMES[skin as usize])).color(brand::TEAL),
                                        )
                                        .on_hover_text(t("Next skin tone"))
                                        .clicked()
                                    {
                                        ops.push(Op::Look(p.id, swrc_profiles::avatar::with_look_skin(look, skin + 1)));
                                    }
                                });
                            }
                        });
                    ui.add_space(4.0);
                }
                ui.add_space(4.0);
                if shown.len() < swrc_profiles::MAX && ui.add(Self::big("Add a profile", brand::TEAL)).clicked() {
                    ops.push(Op::Add);
                }
                let removed: Vec<&swrc_profiles::Profile> = store.profiles.iter().filter(|p| p.hidden).collect();
                if !removed.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(t("Removed from this computer")).size(12.0).color(brand::MUTED));
                    for p in removed {
                        ui.horizontal(|ui| {
                            profile_pic(ui, p.avatar, p.colour, p.look, 9.0);
                            ui.label(egui::RichText::new(tr(&p.name)).size(12.0).color(brand::MUTED));
                            if shown.len() < swrc_profiles::MAX && ui.small_button(t("Bring back")).clicked() {
                                ops.push(Op::Show(p.id, p.name.clone()));
                            }
                        });
                    }
                }
            });
        if stop_edit {
            self.profile_edit = None;
        } else if let Some(e) = start_edit {
            self.profile_edit = Some(e);
        } else if let Some(e) = &mut self.profile_edit {
            e.1 = edit_text;
        }
        if !ops.is_empty() {
            // On the file as it is now (a sync may have changed it).
            let mut s = swrc_profiles::Store::load_default();
            for op in ops {
                match op {
                    Op::Colour(id, c) => s.set_colour(&id, c),
                    Op::Avatar(id, a) => s.set_avatar(&id, a),
                    Op::Look(id, look) => s.set_look(&id, look),
                    Op::Rename(id, name) => s.rename(&id, &name),
                    Op::Hide(id) => s.hide(&id),
                    Op::Show(id, name) => {
                        s.add_with_id(id, &name);
                    }
                    Op::Add => {
                        let id = s.add();
                        self.profile_edit = s.get(&id).map(|p| (id, p.name.clone()));
                    }
                }
            }
            if let Some(p) = swrc_profiles::store_path() {
                let _ = s.save(&p);
            }
            self.profiles = s;
        }
        if !open {
            self.profiles_open = false;
            self.profile_edit = None;
        }
    }

    /// Opens Play online with friends and starts looking for servers.
    fn open_online(&mut self) {
        self.online_open = true;
        self.online_note.clear();
        if let online::Mode::Host { address } = &self.online_mode {
            self.online_host = address.clone();
        }
        self.online_vpn = net::vpn_ip();
        self.look_for_servers();
    }

    fn look_for_servers(&mut self) {
        let found = self.online_found.clone();
        *found.lock().unwrap() = None;
        thread::spawn(move || {
            let list = online::discover(Duration::from_millis(2500));
            *found.lock().unwrap() = Some(list);
        });
    }

    /// Keeps a new online play choice (hosting: the server starts now).
    fn set_online(&mut self, mode: online::Mode) {
        self.online_note.clear();
        let hosts = |m: &online::Mode| matches!(m, online::Mode::Host { .. });
        if hosts(&mode) {
            if let Err(e) = online::host(&mode) {
                self.online_note = e;
                return;
            }
        } else if hosts(&self.online_mode) {
            online::stop_server();
        }
        online::store(&mode);
        // A host stays here: the invite is shown now.
        self.online_open = hosts(&mode);
        self.online_mode = mode;
    }

    /// Play online with friends: host, or join a server found on this
    /// network (or at an address a friend sent).
    fn online_window(&mut self, ctx: &egui::Context) {
        if !self.online_open {
            return;
        }
        let mut open = true;
        let mut choice: Option<online::Mode> = None;
        let mut again = false;
        let found = self.online_found.lock().unwrap().clone();
        let mut addr = self.online_addr.clone();
        let mut typed = None;
        let mut host_at = self.online_host.clone();
        let vpn = self.online_vpn.map(|ip| ip.to_string());
        let hosting = match &self.online_mode {
            online::Mode::Host { address } => Some(address.clone()),
            _ => None,
        };
        let note = self.online_note.clone();
        let me = online::lan_ip();
        egui::Window::new(look::strong("Play online with friends", 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.label(
                    egui::RichText::new(t("One computer hosts; everyone else joins it. Then just play: visit with a Dodo Code as usual."))
                        .color(brand::TEXT),
                );
                ui.add_space(10.0);
                if let Some(address) = &hosting {
                    Self::hosting_part(ui, address, vpn.as_deref(), &mut host_at, &mut choice);
                    if !note.is_empty() {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(tr(&note)).color(brand::SAND));
                    }
                    return;
                }
                // Join: servers on this network, as big buttons.
                ui.label(egui::RichText::new(t("JOIN A FRIEND")).size(13.0).strong().color(brand::MUTED));
                match &found {
                    None => {
                        ui.horizontal(|ui| {
                            // No spinner: it would draw all the time the window is open.
                            ui.label(t("🔍"));
                            ui.label(egui::RichText::new(t("Looking on your Wi-Fi…")).color(brand::MUTED));
                        });
                    }
                    Some(list) => {
                        let others: Vec<_> = list.iter().filter(|f| me.is_none_or(|ip| !f.addr.starts_with(&format!("{ip}:")))).collect();
                        if others.is_empty() {
                            ui.label(
                                egui::RichText::new(t("No one is hosting on your Wi-Fi yet. On the computer that hosts, pick Host for friends first."))
                                    .size(12.0)
                                    .color(brand::MUTED),
                            );
                        }
                        for f in others {
                            let name = if f.name.is_empty() { f.addr.clone() } else { f.name.clone() };
                            if ui
                                .add(Self::big(&format!("Join {name}"), brand::TEAL).min_size(egui::vec2(ui.available_width(), 40.0)))
                                .clicked()
                            {
                                choice = Some(online::Mode::Join { name: f.name.clone(), addr: f.addr.clone(), pin: f.pin.clone(), key: f.key.clone() });
                            }
                        }
                        if ui.small_button(t("Look again")).clicked() {
                            again = true;
                        }
                    }
                }
                ui.add_space(4.0);
                ui.collapsing(egui::RichText::new(t("Friend not on your Wi-Fi? Paste the invite they sent")).size(12.0).color(brand::MUTED), |ui| {
                    ui.horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(&mut addr).hint_text(t("invite or address")).desired_width(330.0));
                        text_menu(&r, &mut addr);
                        if ui.add_enabled(!addr.trim().is_empty(), egui::Button::new(t("Join"))).clicked() {
                            typed = Some(addr.clone());
                        }
                    });
                });
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                // Host: one button.
                ui.label(egui::RichText::new(t("OR HOST")).size(13.0).strong().color(brand::MUTED));
                ui.label(
                    egui::RichText::new(t("Pick this on one computer only. It runs the server while it's on, even with Homeport closed."))
                        .size(12.0)
                        .color(brand::MUTED),
                );
                if ui.add(Self::big("Host for friends", brand::SAND).min_size(egui::vec2(ui.available_width(), 40.0))).clicked() {
                    choice = Some(online::Mode::Host { address: String::new() });
                }
                if cfg!(windows) {
                    ui.label(
                        egui::RichText::new(t("If Windows asks whether Homeport may use the network, click Allow."))
                            .size(12.0)
                            .color(brand::MUTED),
                    );
                }
                if !note.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(&note)).color(brand::SAND));
                }
            });
        self.online_addr = addr;
        self.online_host = host_at;
        if let Some(text) = typed {
            // Looked at first: what's wrong is said here, not in the game.
            match online::join(&text) {
                Ok((mode, warning)) => {
                    self.set_online(mode);
                    self.online_addr.clear();
                    self.online_note = warning;
                }
                Err(e) => self.online_note = e,
            }
        }
        if again {
            self.look_for_servers();
        }
        if let Some(mode) = choice {
            self.set_online(mode);
        }
        if !open {
            self.online_open = false;
        }
        if self.online_open {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    /// The online window while this computer hosts: the invite, and what
    /// friends in other homes need.
    fn hosting_part(ui: &mut egui::Ui, address: &str, vpn: Option<&str>, typed: &mut String, choice: &mut Option<online::Mode>) {
        let small = |t: String| egui::RichText::new(tr(t)).size(12.0).color(brand::MUTED);
        let host = |a: &str| Some(online::Mode::Host { address: a.trim().to_owned() });
        let said = egui::Id::new("players-anew");
        ui.label(egui::RichText::new(t("YOU ARE HOSTING")).size(13.0).strong().color(brand::MUTED));
        if online::is_vpn(address) {
            ui.label(t("Everyone joins with the invite, over your VPN: friends on your Wi-Fi too."));
        } else {
            ui.label(t("Friends on your Wi-Fi find this computer by themselves."));
        }
        ui.add_space(6.0);
        if !address.is_empty() {
            ui.label(tr(format!("Friends in other homes join {address}.")));
            if let Some(invite) = online::invite(address) {
                ui.horizontal(|ui| {
                    if ui.add(Self::big("Copy invite", brand::TEAL).min_size(egui::vec2(140.0, 34.0))).clicked() {
                        ui.ctx().copy_text(invite.clone());
                    }
                    ui.label(tr(small("Send it to them; they paste it under Play online.".into())));
                });
                ui.label(tr(small("Only send it to people you want to play with: whoever has it can join. They need Homeport 0.4.4 or newer.".into())));
            }
            if ui.small_button(t("Only my Wi-Fi again")).clicked() {
                *choice = host("");
            }
            ui.add_space(6.0);
        }
        crate::couch::header(ui, egui::CollapsingHeader::new(t("Friends in other homes")).default_open(address.is_empty() && vpn.is_some()), |ui| {
            ui.label(egui::RichText::new(t("With a VPN (easiest)")).strong().color(brand::TEXT));
            ui.label(tr(small("Everyone who plays needs the same VPN, such as Tailscale, switched on. Nothing to change on your router.".into())));
            match vpn {
                Some(ip) if ip != address && ui.button(tr(format!("Use this computer's VPN address ({ip})"))).clicked() => {
                    *choice = host(ip);
                }
                _ => {}
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(t("Without a VPN")).strong().color(brand::TEXT));
            let udp = online::UDP_PORTS.map(|p| p.to_string()).join(", ");
            let here = online::lan_ip().map(|ip| ip.to_string()).unwrap_or_default();
            ui.label(tr(small(format!(
                "In your router's settings, forward TCP port {} and UDP ports {udp} to this computer ({here}). Then anyone on the internet can reach this server (only the invite signs them in): remove them when you're done. Some providers don't allow this; use a VPN then.",
                online::HTTPS_PORT
            ))));
            ui.label(tr(small("Then type your home's internet address (your router shows it), or the VPN address if it isn't above:".into())));
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(typed).hint_text(t("address")).desired_width(220.0));
                text_menu(&r, typed);
                if ui.add_enabled(!typed.trim().is_empty() && typed.trim() != address, egui::Button::new(t("Use this address"))).clicked() {
                    *choice = host(typed);
                }
            });
        });
        crate::couch::header(ui, egui::CollapsingHeader::new(t("Who can join")), |ui| {
            let mut on = online::old_invites();
            if ui.checkbox(&mut on, t("Let in friends who joined before Homeport 0.4.4")).changed() {
                online::set_old_invites(on);
            }
            ui.label(tr(small("Older Homeports and older invites have no key: with this on, whoever finds this server can sign in. Send everyone a new invite, then switch it off.".into())));
            if ui.small_button(t("Let players sign in anew")).on_hover_text(t("The server knows every player again, so that nobody can play as someone else. A friend with a new computer or lost settings can't sign in until you press this.")).clicked() {
                let words = online::forget_players().err().unwrap_or_else(|| "Done: everyone can sign in again.".into());
                ui.data_mut(|d| d.insert_temp(said, words));
            }
            if let Some(words) = ui.data(|d| d.get_temp::<String>(said)) {
                ui.label(tr(small(words)));
            }
        });
        ui.add_space(6.0);
        ui.label(tr(small("To join someone else instead, turn online play off first.".into())));
    }

    /// Link another computer: show a code here, or type the other's code.
    fn link_window(&mut self, ctx: &egui::Context) {
        if !self.link_open {
            return;
        }
        let mut open = true;
        let mut action = None;
        let code = self.link_code.clone();
        let mut input = self.link_input.clone();
        let note = self.sync_note.clone();
        let mut trouble = None;
        egui::Window::new(look::strong("Link another computer", 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    egui::RichText::new(
                        t("Your saves will follow you between this computer and another one (a Steam Deck, say). Both need Homeport and the same Wi-Fi."),
                    )
                    .color(brand::TEXT),
                );
                ui.add_space(10.0);
                match &code {
                    Some(c) => {
                        ui.label(egui::RichText::new(t("On the other computer, click \"Link another computer\", then type these numbers:")).color(brand::MUTED));
                        ui.label(
                            egui::RichText::new(tr(net::code_words(c)))
                                .size(48.0)
                                .strong()
                                .monospace()
                                .color(brand::SAND),
                        );
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(egui::RichText::new(t("Waiting for the other computer… (5 minutes)")).color(brand::MUTED));
                        });
                        ui.label(egui::RichText::new(tr(OLDER_HOMEPORT)).size(12.0).color(brand::MUTED));
                        if cfg!(windows) {
                            ui.label(
                                egui::RichText::new(t("If Windows asks whether Homeport may use the network, click Allow."))
                                    .size(12.0)
                                    .color(brand::MUTED),
                            );
                        }
                        if ui.button(t("Cancel")).clicked() {
                            action = Some("cancel");
                        }
                    }
                    None => {
                        ui.label(egui::RichText::new(t("1. On ONE computer, click Show a code.")).strong().color(brand::TEXT));
                        if ui.add(Self::big("Show a code", brand::TEAL)).clicked() {
                            action = Some("show");
                        }
                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new(t("2. On the OTHER computer, type that code here:"))
                                .strong()
                                .color(brand::TEXT),
                        );
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut input)
                                    .hint_text(t("8 numbers"))
                                    .desired_width(140.0)
                                    .font(egui::TextStyle::Heading),
                            );
                            text_menu(&r, &mut input);
                            if ui.add(Self::big("Link", brand::SAND).min_size(egui::vec2(110.0, 40.0))).clicked() {
                                action = Some("enter");
                            }
                        });
                    }
                }
                if !note.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tr(&note)).color(brand::SAND));
                }
                for p in net::peers().iter().filter(|p| p.older_link()) {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(format!("{}: {}", p.name, net::LINK_AGAIN))).color(brand::WARN)).on_hover_text(tr(net::HOW_TO_LINK_AGAIN));
                }
                // (A Deck asks others to compile; nobody asks it.)
                if !steam_deck() {
                    ui.add_space(10.0);
                    ui.separator();
                    let mut on = net::let_compile();
                    if ui.checkbox(&mut on, t("Let linked computers compile on this PC")).changed()
                        && let Err(e) = net::set_let_compile(on)
                    {
                        trouble = Some(e);
                    }
                    ui.label(
                        egui::RichText::new(
                            t("For a Steam Deck, say: it prepares games many times faster when this PC does the compiling. Leave it off if you don't need it: linked computers could then only sync saves. Code they send is compiled, never run here."),
                        )
                        .size(12.0)
                        .color(brand::MUTED),
                    );
                }
            });
        self.link_input = input;
        if let Some(e) = trouble {
            self.sync_note = e;
        }
        match action {
            Some("show") => {
                self.sync_note.clear();
                self.link_code = Some(net::start_pairing());
            }
            Some("cancel") => {
                net::stop_pairing();
                self.link_code = None;
            }
            Some("enter") => {
                self.sync_note = match net::pair_with_code(&self.link_input) {
                    Ok(name) => {
                        self.link_input.clear();
                        self.link_open = false;
                        let helper = net::install_helper()
                            .err()
                            .map(|e| format!(" (The background helper didn't start: {e}; saves sync while Homeport is open.)"))
                            .unwrap_or_default();
                        self.kick_sync();
                        format!("Linked with {name}! Your saves now sync by themselves whenever both are on the same Wi-Fi.{helper}")
                    }
                    Err(e) => e,
                };
            }
            _ => {}
        }
        // Linked from the other side: poll_sync takes it from here.
        if self.link_code.is_some() && !net::peers().is_empty() && net::LINKED.lock().unwrap().is_some() {
            self.link_open = false;
        }
        if !open {
            net::stop_pairing();
            self.link_code = None;
            self.link_open = false;
        }
    }

    /// Reads the games' folders for the list, at most once a second: the
    /// window redraws at the screen's rate while the mouse moves.
    fn refresh_blocks(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(1);
        if self.blocks_of == self.games
            && let Some(left) = self.blocks_at.and_then(|t| EVERY.checked_sub(t.elapsed())).filter(|d| !d.is_zero())
        {
            // What changed since shows without waiting for the mouse.
            // (A little later: egui takes a frame off, and the rest of the
            // second would be drawn without a pause.)
            ctx.request_repaint_after(left + Duration::from_millis(25));
            return;
        }
        games::migrate_hidden(&mut self.hidden, &self.games);
        self.blocks = games::blocks(&self.games);
        self.have = self.games.iter().filter_map(|g| games::title_id(Path::new(g))).collect();
        // One started from Steam or the desktop may have stopped early, and
        // the question may have been answered there.
        if !self.running {
            self.offer = runtimes::pending(&self.games);
            self.sixty_offer = sixty::pending(&self.games);
        }
        self.blocks_of = self.games.clone();
        self.blocks_at = Some(Instant::now());
    }

    /// Delete build (asks first): the converted game goes (recomp/, the
    /// unpacked files); the saves, pictures and settings stay, and Prepare
    /// game makes it again.
    fn delete_build_window(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.confirm_delete.clone() else { return };
        let name = games::name(&folder);
        let mut answer = None;
        egui::Window::new(look::strong("Delete build", 19.0))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(
                    egui::RichText::new(tr(format!(
                        "Delete the converted {name}? This frees its space. Your saves stay, and Prepare game makes it again ({}).",
                        prepare_time()
                    )))
                    .color(brand::TEXT),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(Self::big("Delete build", brand::WARN)).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(t("Keep it")).clicked() {
                        answer = Some(false);
                    }
                });
            });
        match answer {
            Some(true) => {
                self.log = match self.not_copying(&folder).and_then(|_| games::delete_build(&folder)) {
                    Ok(freed) => format!("Deleted the build of {name} ({freed}). Your saves are still there; Prepare game makes it again."),
                    Err(e) => format!("Could not delete the build: {e}"),
                };
                self.icons.remove(&folder);
                self.say(self.log.clone());
                self.confirm_delete = None;
            }
            Some(false) => self.confirm_delete = None,
            None => {}
        }
    }

    fn open_report(&mut self, folder: PathBuf) {
        self.reporting = Some(folder);
        self.report_done = None;
        self.report_send = None;
    }

    /// "Send to the Homeport team": what goes, asked first; the upload; the
    /// code to paste in a Discord post.
    fn report_send_panel(&mut self, ui: &mut egui::Ui) {
        let Some(step) = &mut self.report_send else { return };
        let mut next = None;
        egui::Frame::new().fill(brand::CARD).corner_radius(egui::CornerRadius::same(12)).inner_margin(egui::Margin::same(14)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match step {
                ReportSend::Ask { zip, files, with_save, fresh } => {
                    ui.label(egui::RichText::new(t("Send this report to the Homeport team?")).strong().size(17.0).color(brand::TEXT));
                    ui.label(
                        egui::RichText::new(t("Only the team sees it, and it is deleted after 7 days. The server sees your internet address while it answers, as any website does, and doesn't keep it."))
                            .color(brand::MUTED),
                    );
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(t("What it holds:")).color(brand::TEXT));
                    let (saves, others): (Vec<&(String, u64)>, Vec<&(String, u64)>) = files.iter().partition(|f| report::is_save(&f.0));
                    let kb = |n: u64| if n >= 1 << 20 { format!("{:.1} MB", n as f64 / (1u64 << 20) as f64) } else { format!("{} KB", n.div_ceil(1024).max(1)) };
                    egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                        for (name, size) in others.iter().take(30) {
                            ui.label(egui::RichText::new(format!("  •  {name}  ({})", kb(*size))).color(brand::MUTED));
                        }
                        if others.len() > 30 {
                            ui.label(egui::RichText::new(tr(format!("  •  and {} more files", others.len() - 30))).color(brand::MUTED));
                        }
                    });
                    if !saves.is_empty() {
                        let total: u64 = saves.iter().map(|f| f.1).sum();
                        let what = if saves.len() == 1 { "1 file".to_owned() } else { format!("{} files", saves.len()) };
                        ui.checkbox(with_save, tr(format!("Also send the copy of my save ({what}, {}; it shows your character's names)", kb(total))));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let send = ui.button(egui::RichText::new(t("Send it")).strong().color(brand::TEXT));
                        // A few frames: the window settles to its new size first.
                        if *fresh > 0 {
                            send.request_focus();
                            *fresh -= 1;
                        }
                        if send.clicked() {
                            let zip = zip.clone();
                            let lean = !saves.is_empty() && !*with_save;
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let sent = if lean { report::without_saves(&zip).and_then(|z| report::send(&z)) } else { report::send(&zip) };
                                let _ = tx.send(sent);
                            });
                            next = Some(Some(ReportSend::Sending(rx)));
                        }
                        if ui.button(t("Cancel")).clicked() {
                            next = Some(None);
                        }
                    });
                }
                ReportSend::Sending(rx) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(egui::RichText::new(t("Sending the report to the Homeport team…")).color(brand::TEXT));
                    });
                    match rx.try_recv() {
                        Ok(Ok(code)) => next = Some(Some(ReportSend::Sent(code, 4))),
                        Ok(Err(e)) => next = Some(Some(ReportSend::Failed(e))),
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => next = Some(Some(ReportSend::Failed(t("Sending stopped. Try again.").to_owned()))),
                        Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(200)),
                    }
                }
                ReportSend::Sent(code, fresh) => {
                    ui.label(egui::RichText::new(t("Sent! Your report code:")).strong().color(brand::TEAL));
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(code.as_str()).size(28.0).strong().monospace().color(brand::SAND));
                        ui.add_space(10.0);
                        let copy = ui.button(t("Copy"));
                        if *fresh > 0 {
                            copy.request_focus();
                            *fresh -= 1;
                        }
                        if copy.clicked() {
                            ui.ctx().copy_text(code.clone());
                        }
                    });
                    let how = if pick::controller_only() {
                        "Write this code in your Discord post (in #help or your thread) so the team can find your report."
                    } else {
                        "Paste this code in your Discord post (in #help or your thread) so the team can find your report."
                    };
                    ui.label(egui::RichText::new(t(how)).color(brand::TEXT));
                }
                ReportSend::Failed(e) => {
                    ui.label(egui::RichText::new(tr(format!("{} {e}", t("Couldn't send the report.")))).color(brand::WARN));
                    if ui.button(t("Try again")).clicked() {
                        next = Some(None);
                    }
                }
            }
        });
        if let Some(n) = next {
            self.report_send = n;
        }
    }

    /// Report a problem: what the player saw, and one zip with what is
    /// needed to look into it (report.rs).
    fn report_window(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.reporting.clone() else { return };
        let mut open = true;
        egui::Window::new(look::strong(format!("Report a problem: {}", games::name(&folder)), 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.label(egui::RichText::new(t("What happened, and what were you doing just before?")).color(brand::TEXT));
                ui.add(
                    egui::TextEdit::multiline(&mut self.report_text)
                        .desired_width(f32::INFINITY)
                        .desired_rows(5)
                        .hint_text(t("For example: the screen went black when I walked into the museum, right after talking to Blathers.")),
                );
                ui.add_space(6.0);
                let marks = report::marked(&folder).len();
                let tip = if marks == 0 {
                    "Tip: when something looks wrong while you play, open the game's menu (F1, or − and + together on a controller) and choose Report a problem here. It keeps the picture and your save at that moment, which is what lets us see it ourselves."
                } else {
                    "The moments you marked in the game are included."
                };
                let sending = self.report_send.is_some();
                if !sending {
                    ui.label(egui::RichText::new(tr(tip)).color(brand::MUTED));
                    ui.add_space(6.0);
                }
                ui.checkbox(
                    &mut self.report_save,
                    t("Include a copy of my save (lets us load the same spot; it shows your character's and island's names, and an issue page is public)"),
                );
                ui.add_space(6.0);
                if !sending {
                    ui.label(egui::RichText::new(t("The report will hold:")).color(brand::TEXT));
                    for line in report::contents(&folder, self.report_save) {
                        ui.label(egui::RichText::new(tr(format!("  •  {line}"))).color(brand::MUTED));
                    }
                }
                ui.label(
                    egui::RichText::new(t("Never your keys or the game's files. Your user name is taken out of file paths. Nothing is sent unless you choose to send it."))
                        .color(brand::MUTED),
                );
                ui.add_space(8.0);
                let busy = matches!(self.report_send, Some(ReportSend::Sending(_)));
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new(egui::RichText::new(t("Send to the Homeport team")).strong().color(brand::TEXT))).clicked() {
                        let built = report::build(&folder, &self.report_text, &self.log, self.report_save);
                        self.report_send = Some(match built.as_ref().map_err(String::clone).and_then(|p| report::entries(p).map(|f| (p.clone(), f))) {
                            Ok((zip, files)) => ReportSend::Ask { zip, files, with_save: false, fresh: 4 },
                            Err(e) => ReportSend::Failed(e),
                        });
                        self.report_done = Some(built);
                    }
                    if ui.button(t("Make the report")).clicked() {
                        self.report_done = Some(report::build(&folder, &self.report_text, &self.log, self.report_save));
                        self.report_send = None;
                    }
                });
                if self.report_send.is_some() {
                    ui.add_space(6.0);
                    // Its own id: the controls above it change as it opens,
                    // and the controller must stay on Send it / Copy.
                    ui.push_id("report-send", |ui| self.report_send_panel(ui));
                }
                match self.report_done.as_ref().filter(|_| self.report_send.is_none()) {
                    Some(Ok(path)) => {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(tr(format!("Made {}", path.display()))).color(brand::TEAL));
                        let how = match report::address() {
                            Some(_) if pick::controller_only() => {
                                "On a phone or computer, open this page and attach the file (Desktop Mode's file manager finds it in the folder above):"
                            }
                            Some(_) => "Open the report page and attach this file.",
                            None => "Send this file to whoever you got Homeport from.",
                        };
                        ui.label(egui::RichText::new(tr(how)).color(brand::TEXT));
                        // Game Mode: no file manager or browser to open; the
                        // address to type on a phone or computer instead.
                        if pick::controller_only() {
                            if let Some(url) = report::address() {
                                ui.label(egui::RichText::new(tr(url)).size(17.0).strong().color(brand::SAND));
                            }
                        } else {
                            ui.horizontal(|ui| {
                                if ui.button(t("Show the file")).clicked()
                                    && let Some(dir) = path.parent()
                                {
                                    let _ = Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(dir).spawn();
                                }
                                if let Some(url) = report::address()
                                    && ui.button(t("Open the report page")).clicked()
                                {
                                    ctx.open_url(egui::OpenUrl::new_tab(url));
                                }
                            });
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(egui::RichText::new(tr(format!("Could not make the report: {e}"))).color(brand::WARN));
                    }
                    None => {}
                }
                if discord::address().is_some() && !matches!(self.report_done, Some(Ok(_))) {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t("Not sure it's a bug?")).color(brand::MUTED));
                        self.discord_link(ui, "Ask on Discord", 14.0);
                    });
                }
            });
        if !open {
            self.reporting = None;
            self.report_send = None;
        }
    }

    /// The steps that fix a Prepare that failed the same way twice with the
    /// same files (repeat.rs), in place of the Prepare button, and a small
    /// button for when they are done (`clicked`: 5).
    fn again_steps(ui: &mut egui::Ui, a: &repeat::Again, clicked: &mut Option<u8>) {
        egui::Frame::new().fill(brand::CARD).corner_radius(egui::CornerRadius::same(8)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.label(egui::RichText::new(tr(format!("It stopped the same way {} times with these files.", a.times))).strong().color(brand::WARN));
            if !a.what.is_empty() {
                ui.label(egui::RichText::new(tr(&a.what)).color(brand::TEXT));
            }
            ui.add_space(4.0);
            ui.label(egui::RichText::new(t("Preparing again won't change that. Do this first:")).color(brand::TEXT));
            for (i, step) in a.steps.iter().enumerate() {
                ui.label(egui::RichText::new(tr(format!("{}. {step}", i + 1))).color(brand::TEXT));
            }
            ui.add_space(6.0);
            if ui.small_button(t("I've done these steps")).on_hover_text(t("Brings back Prepare game")).clicked() {
                *clicked = Some(5);
            }
        });
        ui.add_space(8.0);
    }

    fn error_report_text(&self, notice: &ErrorNotice) -> String {
        let folder = if notice.step == "Play" { &self.play_target } else { &notice.folder };
        let prepared_id = games::title_id(folder);
        let title_id = prepared_id
            .clone()
            .or_else(|| peek_title_id(Path::new(notice.nsp.trim())).map(|id| format!("{id:016x}")));
        let game_version = if prepared_id.is_some() {
            Some(games::version_name(folder))
        } else {
            peek_version(Path::new(notice.nsp.trim())).map(|version| format!("{version}"))
        };
        let details = notice.include_details.then_some(errors::Details {
            title_id: title_id.as_deref(),
            game_version: game_version.as_deref(),
            os: if steam_deck() {
                "Steam Deck"
            } else if cfg!(windows) {
                "Windows"
            } else {
                "Linux"
            },
            gpu: notice.gpu.as_deref(),
            log: &notice.log,
        });
        let text = advice::report(updater::VERSION, &notice.step, notice.exit, &notice.advice, notice.cause.as_deref(), details);
        format!("{text}\n{}", errors::support_line(&notice.support))
    }

    fn error_window(&mut self, ctx: &egui::Context) {
        let linked = self.discord_linked();
        let Some(notice) = &mut self.error_notice else { return };
        let mut open = true;
        let mut copy = false;
        let mut report = false;
        let mut guide = false;
        let mut link_offer = false;
        let title = if notice.step == lastrun::STEP { "Homeport closed unexpectedly" } else { "Homeport could not finish" };
        egui::Window::new(look::strong(title, 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(560.0_f32.min(ctx.content_rect().width() - 60.0));
                let a = &notice.advice;
                ui.label(look::strong(&a.what, 17.0).color(brand::TEXT));
                ui.add_space(7.0);
                ui.label(egui::RichText::new(format!("{} {}", if a.known { t("Why:") } else { t("What Homeport knows:") }, tr(&a.cause))).color(brand::SAND));
                // The program's own words, when they add to the cause.
                if let Some(cause) = notice.cause.as_ref().filter(|c| !a.cause.contains(c.as_str()) && c.len() < 600) {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(tr(format!("Homeport said: {cause}"))).size(12.0).color(brand::MUTED));
                }
                ui.add_space(8.0);
                ui.label(egui::RichText::new(t("What to do:")).strong().color(brand::TEXT));
                for (index, step) in a.steps.iter().enumerate() {
                    ui.label(egui::RichText::new(tr(format!("{}. {step}", index + 1))).color(brand::TEXT));
                }
                ui.add_space(8.0);
                ui.label(egui::RichText::new(tr(a.help())).color(brand::MUTED));
                // B15: says which sent log a post in #help is about.
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new(t("Support code:")).color(brand::MUTED));
                    ui.label(look::strong(&notice.support, 16.0).color(brand::SAND));
                    ui.label(egui::RichText::new(t("Say it when you ask for help: it finds the log you send, and nothing else.")).size(12.0).color(brand::MUTED));
                });
                ui.add_space(12.0);
                ui.checkbox(&mut notice.include_details, t("Include details that help us fix it"));
                ui.label(
                    egui::RichText::new(t("Off by default. When on, this adds game and system details plus the last 40 log lines."))
                        .size(12.0)
                        .color(brand::MUTED),
                );
                ui.add_space(10.0);
                // Wraps: four buttons (with Send the log) don't fit one row.
                ui.horizontal_wrapped(|ui| {
                    copy = ui.add(Self::big("Copy details", brand::MUTED)).clicked();
                    report = ui.add(Self::big("Report error", brand::TEAL)).clicked();
                    // The guide's section with the same steps (no browser
                    // in Game Mode: its address is shown instead).
                    guide = !pick::controller_only() && ui.add(Self::big("Open the guide", brand::MUTED)).clicked();
                    // For players who said yes to game stats: the log goes
                    // to us privately, after they have read it.
                    if gamestats::sending() && notice.log_preview.is_none() && notice.log_sent.is_none() && ui.add(Self::big("Send the log", brand::TEAL)).clicked() {
                        // The system block of the game's own log (sysinfo.rs).
                        let log = notice.game_folder.join(if notice.played_minutes.is_some() { "last_run.log" } else { "prepare.log" });
                        let text = std::fs::read_to_string(log).unwrap_or_default();
                        notice.log_preview = Some(gamestats::log_to_send(&notice.full_log, &notice.support, swrc_profiles::sysinfo::find_block(&text)));
                    }
                });
                Self::send_log_part(ui, notice);
                link_offer = Self::discord_offer_row(ui, linked);
                if let Some(note) = notice.note {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tr(note)).color(brand::SAND));
                    // Game Mode opens no browser: where to post it, to type
                    // on a phone or computer.
                    if pick::controller_only() && note.contains("#error-reports") {
                        ui.label(egui::RichText::new(tr(errors::DISCORD_ERROR_CHANNEL_URL)).size(15.0).strong().color(brand::TEXT));
                    }
                }
            });
        if guide && let Some(notice) = &self.error_notice {
            ctx.open_url(egui::OpenUrl::new_tab(notice.advice.link()));
        }
        if copy || report {
            if let Some(notice) = &self.error_notice {
                ctx.copy_text(self.error_report_text(notice));
            }
            if let Some(notice) = &mut self.error_notice {
                notice.note = Some(if report {
                    "Make a new post in #error-reports and paste it in. Posts are public: check pictures for anything personal."
                } else {
                    "Copied: what happened, why, the steps above and Homeport's version (and the details, if ticked). Paste it in #help on our Discord."
                });
            }
            if report && !pick::controller_only() {
                ctx.open_url(egui::OpenUrl::new_tab(errors::DISCORD_ERROR_CHANNEL_URL));
            }
        }
        if link_offer {
            self.open_discord_page(ctx);
        }
        if !open {
            self.error_notice = None;
        }
    }

    /// "Send the log": the text as it will be sent (names, paths and
    /// addresses taken out), Send and Cancel; then how the sending went.
    fn send_log_part(ui: &mut egui::Ui, notice: &mut ErrorNotice) {
        if let Some(sent) = &notice.log_sent {
            let said = match &*sent.lock().unwrap_or_else(|e| e.into_inner()) {
                None => "Sending the log…".to_string(),
                Some(Ok(())) => format!(
                    "Log sent with support code {}. Thank you: it goes only to the Homeport team, and helps us find out what went wrong. Asking in #help? Say the code.",
                    notice.support
                ),
                Some(Err(e)) => format!("The log wasn't sent: {e}"),
            };
            ui.add_space(8.0);
            ui.label(egui::RichText::new(tr(said)).color(brand::SAND));
            return;
        }
        let Some(text) = &notice.log_preview else { return };
        ui.add_space(10.0);
        ui.label(egui::RichText::new(tr(format!("Sent with support code {}.", notice.support))).strong().color(brand::SAND));
        ui.label(egui::RichText::new(t("This is exactly what will be sent, with this error's report (the same kind of numbers game stats send). Your name, your computer's name, folders and file names, and network addresses are replaced by <user>, <computer>, <path> and <ip>. It goes only to the Homeport team's private channel and is deleted after 30 days.")).size(12.0).color(brand::MUTED));
        egui::ScrollArea::vertical().max_height(260.0).stick_to_bottom(true).show(ui, |ui| {
            let mut shown = text.as_str();
            ui.add(egui::TextEdit::multiline(&mut shown).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY));
        });
        let mut send = false;
        let mut cancel = false;
        ui.horizontal(|ui| {
            send = ui.add(Self::big("Send", brand::TEAL)).clicked();
            cancel = ui.add(Self::big("Cancel", brand::MUTED)).clicked();
        });
        if cancel {
            notice.log_preview = None;
        } else if send {
            let folder = notice.game_folder.clone();
            let report = gamestats::log_report(&folder, notice.reason, notice.played_minutes, &notice.full_log);
            let text = text.clone();
            let result = std::sync::Arc::new(std::sync::Mutex::new(None));
            let into = result.clone();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let r = gamestats::send_log(&report, &text);
                *into.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                ctx.request_repaint();
            });
            notice.log_sent = Some(result);
            notice.log_preview = None;
        }
    }

    /// Homeport version: the swrc a game plays with (full screen has a menu).
    fn versions_window(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.versions.clone() else { return };
        let mut open = true;
        let mut chosen = None;
        egui::Window::new(look::strong(format!("Homeport version: {}", games::name(&folder)), 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                let words = "If an update ever gives this game trouble, it can stay on a version that works. Homeport and your other games still update.";
                ui.label(egui::RichText::new(tr(words)).color(brand::TEXT));
                ui.add_space(10.0);
                for c in runtimes::choices(&folder) {
                    if ui.radio(c.now, egui::RichText::new(tr(&c.label)).size(15.0).color(brand::TEXT)).clicked() && !c.now {
                        chosen = Some(c.version);
                    }
                    ui.indent(&c.label, |ui| ui.label(egui::RichText::new(tr(&c.hint)).color(brand::MUTED)));
                    ui.add_space(6.0);
                }
                let words = "Before an older version opens your saves, Homeport copies them to save_backups.";
                ui.label(egui::RichText::new(tr(words)).color(brand::MUTED));
            });
        if let Some(v) = chosen {
            self.use_version(&folder, v);
        }
        if !open {
            self.versions = None;
        }
    }

    /// Start with: what Play starts in a title of several programs (full
    /// screen has a menu).
    fn start_with_window(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.start_with.clone() else { return };
        let mut open = true;
        let mut chosen = None;
        egui::Window::new(look::strong(format!("Start with: {}", games::name(&folder)), 19.0))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                Self::start_choices(ui, &folder, &mut chosen);
            });
        if let Some(index) = chosen {
            let words = match start::choose(&folder, index) {
                Ok(()) => start::said(&folder, index),
                Err(e) => e,
            };
            self.say(words);
        }
        if !open {
            self.start_with = None;
        }
    }

    /// The choices of what Play starts, as radio buttons; `chosen` is set
    /// to the one clicked.
    fn start_choices(ui: &mut egui::Ui, folder: &Path, chosen: &mut Option<u32>) {
        let words = "This collection's games each start from its menu. Play can start one of them directly instead (the same saves).";
        ui.label(egui::RichText::new(tr(words)).color(brand::TEXT));
        ui.add_space(10.0);
        for c in start::choices(folder) {
            let r = ui.add_enabled(c.ready, egui::RadioButton::new(c.now, egui::RichText::new(tr(&c.label)).size(15.0).color(brand::TEXT)));
            if r.clicked() && !c.now {
                *chosen = Some(c.index);
            }
            ui.indent(&c.label, |ui| ui.label(egui::RichText::new(tr(&c.hint)).color(brand::MUTED)));
            ui.add_space(6.0);
        }
    }

    /// From its next start, the game plays with `version` (None: the newest).
    fn use_version(&mut self, folder: &Path, version: Option<String>) {
        let name = games::name(folder);
        let words = match &version {
            Some(v) => format!("{name} now plays with {v}. More > Homeport version changes it back."),
            None => format!("{name} now plays with the newest version."),
        };
        self.offer = self.offer.take().filter(|o| o.folder != folder);
        match runtimes::choose(folder, version) {
            Ok(()) => self.say(words),
            Err(e) => self.say(e),
        }
    }

    /// Properties: where the game is, what it's made from, how much space.
    fn properties_window(&mut self, ctx: &egui::Context) {
        let Some(folder) = self.properties.clone() else { return };
        let mut open = true;
        let file = games::GameFile::read(&folder);
        egui::Window::new(look::strong(format!("Properties: {}", games::name(&folder)), 19.0))
            .open(&mut open)
            .enabled(self.library_pick.is_none() && self.file_pick.is_none())
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                let row = |ui: &mut egui::Ui, k: &str, v: String| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(tr(format!("{k}:"))).strong().color(brand::TEXT));
                        ui.label(egui::RichText::new(tr(v)).color(brand::MUTED));
                    });
                };
                row(ui, "Folder", folder.display().to_string());
                row(ui, "Title ID", games::title_id(&folder).unwrap_or_else(|| "(not prepared yet)".into()));
                if let Some(f) = &file {
                    row(ui, "Game file", f.nsp.clone());
                    if !f.update.is_empty() {
                        row(ui, "Update", f.update.clone());
                    }
                }
                row(ui, "Prepared", if games::is_prepared(&folder) { "yes".into() } else { "no".into() });
                row(ui, "Saves", games::Slots::load(&folder).slots.len().to_string());
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if !pick::controller_only() && ui.button(t("Open its folder")).clicked() {
                        let _ = Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(&folder).spawn();
                    }
                    let can = !self.running && self.moving.is_none();
                    let copying = self.not_copying(&folder).and_then(|_| library::free_to_move(&folder)).err();
                    if ui
                        .add_enabled(can && copying.is_none(), egui::Button::new(t("Move to another drive…")))
                        .on_disabled_hover_text(tr(copying.unwrap_or_else(|| "Not while a game is running or being prepared.".into())))
                        .clicked()
                    {
                        self.move_note.clear();
                        self.open_library_pick(PickFor::Move(folder.clone()));
                    }
                    let can = can && self.portable.is_none() && games::is_prepared(&folder);
                    if ui
                        .add_enabled(can, egui::Button::new(t("Make a portable copy…")))
                        .on_hover_text(
                            t("A folder with this game, its saves and the program that plays it, to play without Homeport \
                             (on a USB drive, or another computer): you choose where it goes."),
                        )
                        .on_disabled_hover_text(t("For a prepared game, and not while a game is running or being prepared."))
                        .clicked()
                    {
                        self.portable_note = (folder.clone(), String::new());
                        if pick::controller_only() {
                            self.portable_pick_game = Some(folder.clone());
                            pick::ask(pick::Target::Portable);
                        } else if let Some(to) = rfd::FileDialog::new().set_title("Choose where the portable copy goes").pick_folder() {
                            self.start_portable(folder.clone(), to);
                        }
                    }
                });
                if !self.sgdb_key.trim().is_empty() && self.portable.is_none() && games::is_prepared(&folder) {
                    ui.checkbox(&mut self.portable_bring_key, t("Bring my SteamGridDB key along")).on_hover_text(
                        t("The portable copy keeps your SteamGridDB key, so its --add-to-steam gets the game's pictures without asking. \
                         Anyone with the copy can read the key."),
                    );
                }
                self.portable_ui(ui, &folder);
                if let Some(m) = &self.moving
                    && m.from == folder
                {
                    ui.add_space(6.0);
                    let f = if m.total > 0 { m.done as f32 / m.total as f32 } else { 0.0 };
                    ui.add(egui::ProgressBar::new(f).text(tr(format!("Moving: {} of {}", library::size_text(m.done), library::size_text(m.total)))));
                }
                if !self.move_note.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(&self.move_note)).color(brand::MUTED));
                }
            });
        if !open {
            self.properties = None;
        }
    }

    fn open_library_pick(&mut self, purpose: PickFor) {
        let mut drives = library::drives();
        // Moving: not to the drive it's already on.
        if let PickFor::Move(folder) = &purpose {
            let here = std::path::absolute(folder).unwrap_or(folder.clone());
            drives.retain(|d| !here.starts_with(&d.root));
        }
        // The current library's drive is selected once one was chosen; else
        // the one with most room (first).
        let current = Path::new(self.games_root.trim()).to_path_buf();
        let chosen = match purpose {
            PickFor::Library if self.library_chosen => drives.iter().position(|d| current.starts_with(&d.root)).unwrap_or(0),
            _ => 0,
        };
        self.library_pick = Some(LibraryPick { purpose, drives, chosen });
    }

    /// The drive picker: where new games go, or where to move one.
    fn library_pick_window(&mut self, ctx: &egui::Context) {
        let picked = self.picked_library.take();
        // Homeport's own file picker over it has the controller.
        let covered = self.file_pick.is_some();
        let place = self.flow.place(flow::Step::Library);
        let Some(pick) = &mut self.library_pick else { return };
        let mut open = true;
        let mut choose: Option<PathBuf> = picked;
        let mut cancel = false;
        let gone = self.library_gone.clone().filter(|_| pick.purpose == PickFor::Library);
        let (title, hint) = match &pick.purpose {
            PickFor::Library if gone.is_some() => (
                "Your games folder isn't there any more".to_owned(),
                format!(
                    "{} was deleted or moved, or its drive isn't connected. Homeport hasn't made it again. \
                     New games now go in the folder next to Homeport ({}) unless you pick another place: a drive below, or a folder of your choice.",
                    gone.as_deref().unwrap_or_default(),
                    self.games_root.trim()
                ),
            ),
            PickFor::Library => (
                "Where should Homeport keep your games?".to_owned(),
                "Pick a drive for your games library. Each game takes 15 to 25 GB, so the one with the most room is a good choice. You can change this later, and move games between drives.".to_owned(),
            ),
            PickFor::Move(f) => (
                format!("Move {} to another drive", games::name(f)),
                format!(
                    "The game needs {}. Its saves, pictures and settings move with it; Steam and desktop shortcuts are updated.",
                    library::size_text(library::folder_size(f))
                ),
            ),
        };
        egui::Window::new(look::strong(title, 19.0))
            .open(&mut open)
            .enabled(!covered)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .frame(egui::Frame::window(&ctx.style()).fill(brand::PANEL).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                // (Skip keeps it as it is, as closing does.)
                if flow::header(ui, place.filter(|_| pick.purpose == PickFor::Library)) {
                    cancel = true;
                }
                ui.label(egui::RichText::new(tr(&hint)).color(brand::MUTED));
                ui.add_space(10.0);
                if pick.drives.is_empty() {
                    ui.label(t("No other drive to use."));
                }
                for (i, d) in pick.drives.iter().enumerate() {
                    let used = if d.total > 0 { 1.0 - d.free as f32 / d.total as f32 } else { 0.0 };
                    if ui.radio(pick.chosen == i, egui::RichText::new(tr(d.label())).size(15.0)).clicked() {
                        pick.chosen = i;
                    }
                    ui.add(egui::ProgressBar::new(used).desired_height(6.0).desired_width(500.0));
                    ui.add_space(6.0);
                }
                if let Some(d) = pick.drives.get(pick.chosen) {
                    ui.label(
                        egui::RichText::new(tr(format!("Games will go in {}", d.library().display())))
                            .size(12.0)
                            .color(brand::MUTED),
                    );
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let label = if matches!(pick.purpose, PickFor::Move(_)) {
                        "Move here"
                    } else {
                        "Use this drive"
                    };
                    if ui.add_enabled(!pick.drives.is_empty(), Self::big(label, brand::TEAL)).clicked() {
                        choose = pick.drives.get(pick.chosen).map(library::Drive::library);
                    }
                    if ui.button(t("Choose a folder…")).clicked() {
                        if pick::controller_only() {
                            pick::ask(pick::Target::Library);
                        } else if let Some(p) = rfd::FileDialog::new().set_title("Choose a folder for your games").pick_folder() {
                            choose = Some(p);
                        }
                    }
                    if gone.is_none()
                        && ui
                            .button(tr(if matches!(pick.purpose, PickFor::Library) {
                                "Keep it as it is"
                            } else {
                                "Cancel"
                            }))
                            .clicked()
                    {
                        cancel = true;
                    }
                });
                if let Some(old) = &gone {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button(t("Use the folder next to Homeport")).clicked() {
                            cancel = true;
                        }
                        if ui.button(t("Make the old folder again")).on_hover_text(tr(old.as_str())).clicked() {
                            choose = Some(PathBuf::from(old));
                        }
                    });
                }
            });
        let purpose = pick.purpose.clone();
        if let Some(target) = choose {
            self.library_pick = None;
            match purpose {
                PickFor::Library => {
                    // The old folder again: made now, as asked (its drive
                    // may be the thing that is missing).
                    if self.library_gone.take().is_some_and(|old| Path::new(&old) == target)
                        && let Err(e) = std::fs::create_dir_all(&target)
                    {
                        self.say(format!("Couldn't make {}: {e}. New games go in {}.", target.display(), self.games_root.trim()));
                    } else {
                        self.games_root = target.display().to_string();
                        // (The chosen game's folder, where it isn't made yet.)
                        if gone.is_some() && !self.output.trim().is_empty() && !Path::new(self.output.trim()).exists() {
                            self.rehome_output();
                        }
                    }
                    self.library_chosen = true;
                    self.save_settings();
                }
                PickFor::Move(folder) => self.start_move(folder, target),
            }
        } else if cancel || !open {
            self.library_pick = None;
            self.library_gone = None;
            if purpose == PickFor::Library {
                // Asked once; Change… is there later.
                self.library_chosen = true;
                self.save_settings();
            }
        }
    }

    /// Moves the game in `folder` into the library `to` in the background.
    fn start_move(&mut self, folder: PathBuf, to: PathBuf) {
        if let Err(why) = self.not_copying(&folder).and_then(|_| library::free_to_move(&folder)) {
            self.move_note = why;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let from = folder.clone();
        let name = games::file_name_for(&games::name(&folder));
        thread::spawn(move || {
            let mut last = Instant::now();
            let progress_tx = tx.clone();
            let result = library::move_game(&from, &to, &name, &mut |done, total| {
                if last.elapsed() > Duration::from_millis(200) {
                    last = Instant::now();
                    let _ = progress_tx.send(MoveMsg::Progress(done, total));
                }
            });
            let _ = tx.send(MoveMsg::Done(result));
        });
        self.move_note = "Moving…".into();
        self.moving = Some(Moving {
            from: folder,
            rx,
            done: 0,
            total: 0,
        });
    }

    /// Progress of a move; when done, everything that pointed at the old
    /// folder points at the new one.
    fn poll_move(&mut self, ctx: &egui::Context) {
        let Some(m) = &mut self.moving else { return };
        let mut finished = None;
        while let Ok(msg) = m.rx.try_recv() {
            match msg {
                MoveMsg::Progress(d, t) => (m.done, m.total) = (d, t),
                MoveMsg::Done(r) => finished = Some(r),
            }
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let Some(result) = finished else { return };
        let from = m.from.clone();
        self.moving = None;
        match result {
            Err(e) => self.move_note = e,
            Ok(to) => {
                self.moved(&from, &to);
            }
        }
    }

    /// After a game moved from `from` to `to`: Homeport's list, the current
    /// game, Steam's shortcut and the desktop shortcut follow it.
    fn moved(&mut self, from: &Path, to: &Path) {
        let same = |g: &str| Path::new(g) == from || std::path::absolute(g).is_ok_and(|a| a == from);
        games::move_hidden(&mut self.hidden, from, to);
        for g in self.games.iter_mut().filter(|g| same(g)) {
            *g = to.display().to_string();
        }
        if same(self.output.trim()) {
            self.output = to.display().to_string();
        }
        if self.properties.as_deref() == Some(from) {
            self.properties = Some(to.to_path_buf());
        }
        let mut note = format!("Moved to {}.", to.display());
        if let Ok(n) = steam::retarget(from, to)
            && n > 0
        {
            note.push_str(" Its Steam shortcut points there now (restart Steam to pick it up).");
        }
        if games::has_desktop_shortcut(to) && games::desktop_shortcut(to).is_ok() {
            note.push_str(" Its desktop shortcut too.");
        }
        self.move_note = note;
        self.save_settings();
    }

    fn header(ui: &mut egui::Ui) {
        ui.label(look::strong("Bring a game home", 32.0).color(egui::Color32::WHITE));
        ui.label(
            egui::RichText::new(
                t("Homeport turns a game you dumped from your own Switch into a native PC program. Fill in the steps, press Prepare game once, then play: at home on PC, on the go on Steam Deck."),
            )
            .size(15.0)
            .color(egui::Color32::WHITE.gamma_multiply(0.85)),
        );
        ui.add_space(14.0);
    }
}

impl eframe::App for SwrcApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(context);
    }

    /// Full screen's controller drives the dialogs as a keyboard does; the
    /// keyboard's arrows move on the Set up page as the controller does.
    fn raw_input_hook(&mut self, context: &egui::Context, input: &mut egui::RawInput) {
        self.couch_key_hook(context, &mut input.events);
        input.events.append(&mut self.couch.keys);
    }

    /// Closed while a game is being prepared: its step stops too. Left
    /// running, it went on changing the game's folder with nothing to see it
    /// through, and a Prepare started again meanwhile ran beside it. (A game
    /// being played goes on; one still at its shader step doesn't start.)
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Closed by the player: a Prepare stops here, seen (not a crash).
        if self.action != Some(Action::Play)
            && let Some(dir) = note_dir()
        {
            lastrun::done(&dir);
        }
        // The game goes on: `main` sees it through without the window.
        if self.stop_at_exit()
            && let Some(events) = self.receiver.take()
        {
            WINDOW_CLOSED.store(true, Ordering::SeqCst);
            *LEFT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Left { events, folder: self.play_target.clone(), version: self.playing_with.clone() });
        }
    }
}

/// A game still playing when Homeport's window closed.
struct Left {
    events: Receiver<JobEvent>,
    folder: PathBuf,
    /// The version of swrc that plays it.
    version: String,
}

static LEFT: std::sync::Mutex<Option<Left>> = std::sync::Mutex::new(None);
/// Restart Homeport now was chosen: the new one starts once the window is gone.
static RESTART: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// How long until the next look for a new Homeport: 6 hours, give or take
/// half an hour (so not every Homeport asks at once).
/// HOMEPORT_UPDATE_EVERY_SECS=N for tests.
fn update_every() -> Duration {
    if let Some(n) = std::env::var("HOMEPORT_UPDATE_EVERY_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        return Duration::from_secs(n.max(1));
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos() as u64);
    Duration::from_secs(6 * 3600 - 1800 + nanos % 3600)
}

/// HOMEPORT_TEST_RESTART_SECS=N (tests): Restart Homeport now, N seconds
/// after the window opened, as after an update. The new one doesn't.
fn test_restart(app: &mut SwrcApp, context: &egui::Context) {
    static OPENED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    static DONE: AtomicBool = AtomicBool::new(false);
    let Some(secs) = std::env::var("HOMEPORT_TEST_RESTART_SECS").ok().and_then(|v| v.trim().parse::<u64>().ok()) else { return };
    let opened = *OPENED.get_or_init(Instant::now);
    if opened.elapsed() >= Duration::from_secs(secs) && !DONE.swap(true, Ordering::SeqCst) {
        app.restart(context);
    }
    context.request_repaint_after(Duration::from_millis(250));
}

/// Starts Homeport again, from its folder (the new program is there now,
/// whatever this one was called when it started), as it was started.
///
/// On Windows it must leave this process's job: building puts Homeport in a
/// job that ends everything in it when Homeport ends (swrc-recomp
/// `stop_children_with_us`), and the new Homeport, started inside it, was
/// ended a moment after it started: Restart Homeport now closed Homeport and
/// nothing opened (0.4.22). Where a job of whoever started Homeport allows
/// no breakaway, Windows' own process service starts it (outside every job).
fn start_again() {
    let name = if cfg!(windows) { "swrc-gui.exe" } else { "swrc-gui" };
    let Ok(dir) = updater::install_dir() else { return };
    let exe = dir.join(name);
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut c = Command::new(&exe);
    c.args(&args).env(instance::RESTARTED, "1").env_remove("HOMEPORT_TEST_RESTART_SECS");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const NEW_GROUP_DETACHED: u32 = 0x0000_0200 | 0x0000_0008;
        const BREAKAWAY: u32 = 0x0100_0000;
        c.creation_flags(NEW_GROUP_DETACHED | BREAKAWAY);
        if c.spawn().is_ok() {
            return;
        }
        if start_outside_job(&exe, &args) {
            return;
        }
        // As before (it may still live, if no job ends it).
        c.creation_flags(NEW_GROUP_DETACHED);
    }
    if let Err(e) = c.spawn() {
        note_crash(&format!("Homeport could not start again after its update: {e}"));
    }
}

/// Starts `exe args` through WMI (Win32_Process.Create): in no job of
/// this process, with its environment (and HOMEPORT_RESTARTED), in this
/// process's working folder (as a plain start).
#[cfg(windows)]
fn start_outside_job(exe: &Path, args: &[std::ffi::OsString]) -> bool {
    use std::os::windows::process::CommandExt;
    let line = windows_command_line(std::iter::once(exe.as_os_str()).chain(args.iter().map(|a| a.as_os_str())));
    let script = "$e = [string[]](Get-ChildItem env: | Where-Object { $_.Name -ne 'HP_LINE' -and $_.Name -ne 'HP_DIR' } | ForEach-Object { \"$($_.Name)=$($_.Value)\" }); \
                  $si = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ EnvironmentVariables = $e }; \
                  $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = $env:HP_LINE; CurrentDirectory = $env:HP_DIR; ProcessStartupInformation = $si }; \
                  if ($r.ReturnValue -ne 0) { exit 1 }";
    let dir = std::env::current_dir().unwrap_or_else(|_| exe.parent().map(Path::to_path_buf).unwrap_or_default());
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("HP_LINE", line)
        .env("HP_DIR", dir)
        .env(instance::RESTARTED, "1")
        .env_remove("HOMEPORT_TEST_RESTART_SECS")
        .creation_flags(0x0800_0000)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A Windows command line that gives back `parts` (the C runtime's rules,
/// which Rust's own `args` follows).
#[cfg(any(windows, test))]
fn windows_command_line<'a>(parts: impl IntoIterator<Item = &'a std::ffi::OsStr>) -> String {
    let mut line = String::new();
    for p in parts {
        let p = p.to_string_lossy();
        if !line.is_empty() {
            line.push(' ');
        }
        line.push('"');
        let mut slashes = 0;
        for ch in p.chars() {
            match ch {
                '\\' => slashes += 1,
                '"' => {
                    line.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
                    slashes = 0;
                }
                _ => {
                    line.extend(std::iter::repeat_n('\\', slashes));
                    slashes = 0;
                }
            }
            if ch != '\\' {
                line.push(ch);
            }
        }
        line.extend(std::iter::repeat_n('\\', slashes * 2));
        line.push('"');
    }
    line
}
static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
/// Sharing what the last game built, in the background.
static SHARING: std::sync::Mutex<Option<thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// The saves of a game that has just ended go to the other computers, now
/// (Homeport ends after it).
fn after_session(folder: &Path) {
    net::sync_now();
    if let Some(root) = sync::folder() {
        let _ = sync::push(folder, &root, &games::Slots::load(folder).current);
    }
    // Sharing gets 3 seconds more: an unreachable server holds nothing up.
    let share = SHARING.lock().unwrap_or_else(|e| e.into_inner()).take();
    let until = Instant::now() + Duration::from_secs(3);
    while share.as_ref().is_some_and(|s| !s.is_finished()) && Instant::now() < until {
        thread::sleep(Duration::from_millis(50));
    }
}

impl Left {
    /// Waits for the game to end, as `--launch` does: its session is
    /// recorded (by the thread that started it) and its saves are synced.
    /// Nothing of Homeport shows meanwhile, and nothing is left after: this
    /// lasts exactly as long as the game's process.
    fn see_through(self) {
        let mut began = Instant::now();
        let mut ended = None;
        for e in self.events {
            match e {
                JobEvent::Step { at, .. } => began = at,
                JobEvent::Finished { end, .. } => ended = Some(end),
                _ => {}
            }
        }
        if let Some(end) = ended {
            // After a crash the question waits for Homeport's next start.
            let log = std::fs::read(self.folder.join("last_run.log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            let _ = runtimes::finished(&self.folder, &self.version, began.elapsed().as_secs(), end, &log);
        }
        // Syncing has time limits of its own; this process ends whatever
        // happens there (the next sync goes on with it).
        let (done, all) = mpsc::channel::<()>();
        thread::spawn(move || {
            after_session(&self.folder);
            drop(done);
        });
        let _ = all.recv_timeout(Duration::from_secs(600));
    }
}

impl SwrcApp {
    /// Whether a game goes on playing.
    fn stop_at_exit(&mut self) -> bool {
        let play = self.action == Some(Action::Play);
        // Whoever sets job_game first decides: this, or the game's start.
        if self.running && !(play && self.job_game.swap(true, Ordering::SeqCst)) {
            self.job_stop.store(true, Ordering::SeqCst);
            if let Some(pid) = *self.job_child.lock().unwrap_or_else(|e| e.into_inner()) {
                stop_process_tree(pid);
            }
            if play {
                net::set_playing(&self.play_target, false);
            }
            return false;
        }
        self.running && play
    }

    /// In full screen, for a few seconds after it starts or a game closes:
    /// make sure the window really has the focus, so the controller works
    /// without a click.
    fn keep_focus(&mut self, context: &egui::Context) {
        let Some(until) = self.focus_until else { return };
        let now = Instant::now();
        if !self.couch.on || now > until || context.input(|i| i.viewport().focused) == Some(true) {
            if now > until || !self.couch.on {
                self.focus_until = None;
            }
            return;
        }
        if self.focus_tried.is_none_or(|t| now - t > Duration::from_millis(400)) {
            self.focus_tried = Some(now);
            focus::take();
        }
        context.request_repaint_after(Duration::from_millis(200));
    }

    /// One frame of the window.
    fn frame(&mut self, context: &egui::Context) {
        if !std::mem::take(&mut self.mods_remove_drawn) {
            self.mods_remove = None;
        }
        // Homeport was started again: this window comes to the front.
        // A newer Homeport was started and the player chose it.
        if instance::take_close() {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if instance::take_show() {
            context.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            context.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            context.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        setup::set_context(context);
        self.poll(context);
        self.run_queue();
        self.keep_awake();
        self.poll_updates();
        test_restart(self, context);
        self.check_again_when_due(context);
        self.poll_sync(context);
        self.notice_choice();
        for c in self.control_rx.try_iter().collect::<Vec<_>>() {
            self.note_control(c);
            context.request_repaint();
        }
        self.save_settings();
        self.keep_focus(context);
        // One started before this window opened: shown until it ends.
        if !self.running && self.games.iter().any(|g| net::being_played(Path::new(g))) {
            context.request_repaint_after(Duration::from_secs(1));
        }
        if matches!(self.update_state, UpdateState::Checking | UpdateState::Installing(..)) {
            context.request_repaint_after(Duration::from_millis(250));
        }
        if context.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11)) && !(self.couch.on && game_mode()) {
            let on = !self.couch.on;
            self.full_screen(context, on);
        }
        if self.update_screen_due() {
            self.update_screen(context);
        } else if self.launch.is_some() && !matches!(self.update_state, UpdateState::Checking) {
            // A game from Steam that waited for an update that isn't needed
            // after all (the feed changed): it starts now.
            *mandatory::PLAY_AFTER.lock().unwrap_or_else(|e| e.into_inner()) = true;
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if self.couch.on {
            self.couch_frame(context);
        } else {
            self.window_frame(context);
        }
        self.save_picker(context);
        self.link_window(context);
        self.online_window(context);
        self.profiles_window(context);
        self.amiibo_window(context);
        self.delete_build_window(context);
        self.properties_window(context);
        self.versions_window(context);
        self.start_with_window(context);
        self.report_window(context);
        self.error_window(context);
        self.flow_tick();
        self.whats_new_window(context);
        self.discord_window(context);
        self.stats_window(context);
        self.several_window(context);
        self.poll_move(context);
        self.poll_portable(context);
        self.poll_steam(context);
        self.poll_build_files();
        self.poll_old_code();
        self.library_pick_window(context);
        self.file_pick_window(context);
    }

    /// The steps that set a game up, the progress of what runs, and the log.
    fn set_up_page(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.running, |ui| {
            Self::step_card(ui, 1, "Your keys", "prod.keys dumped from your console. Let Homeport look for it, or pick it yourself.", |ui| {
                if Self::find_button(ui) {
                    match detect_keys() {
                        Some(k) => {
                            self.keys_note = format!("Found prod.keys in {}", k.parent().map(|d| d.display().to_string()).unwrap_or_default());
                            self.keys = k.display().to_string();
                            if let Some(t) = detect_title_keys() {
                                self.title_keys = t.display().to_string();
                                self.keys_note.push_str(" (and title.keys beside it)");
                            }
                        }
                        None => self.keys_note = "No prod.keys in the usual places (emulator folders, ~/.switch). Use Browse to pick it.".to_owned(),
                    }
                }
                Self::note(ui, &self.keys_note);
                Self::path_row(ui, "Console keys (prod.keys)", &mut self.keys, |value| {
                    Self::browse_file(value, "prod.keys", &["keys"], pick::Target::Keys);
                });
                ui.add_space(6.0);
                match self.fonts_status() {
                    Ok(t) => ui.label(egui::RichText::new(tr(format!("✔  {t}"))).color(brand::TEAL)),
                    Err(t) => ui.label(egui::RichText::new(tr(format!("!  {t}"))).color(brand::WARN)),
                };
            });
            Self::step_card(ui, 2, "Your game", "The .xci you dumped from your own cartridge, or the .nsp from your account. Let Homeport look for it, or pick it yourself.", |ui| {
                if Self::find_button(ui) {
                    let all = find_games();
                    self.found_games = all.iter().filter(|p| dump_kind(p) == DumpKind::Game).cloned().collect();
                    self.found_updates = all.iter().filter(|p| dump_kind(p) == DumpKind::Update).cloned().collect();
                    self.found_dlc = all.iter().filter(|p| dump_kind(p) == DumpKind::Dlc).cloned().collect();
                    let extras = match (self.found_updates.len(), self.found_dlc.len()) {
                        (0, 0) => String::new(),
                        (1, d) => format!(" (and 1 update, {d} DLC)"),
                        (u, d) => format!(" (and {u} updates, {d} DLC)"),
                    };
                    self.game_note = match self.found_games.len() {
                        0 => "No .nsp or .xci files in your emulators' game folders, Downloads, Desktop, Documents or Games. Use Browse to pick it.".to_owned(),
                        1 => format!("Found one game{extras}:"),
                        n => format!("Found {n} games{extras}; click the one to use:"),
                    };
                    if all.len() >= MOST_DUMPS {
                        self.game_note.push_str(" There are more files than Homeport lists. If yours isn't here, use Browse to pick it.");
                    }
                    if self.found_games.len() == 1 {
                        self.nsp = self.found_games[0].display().to_string();
                    }
                    self.match_extras();
                }
                Self::note(ui, &self.game_note);
                for g in self.found_games.clone() {
                    let name = g.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let chosen = self.nsp == g.display().to_string();
                    if ui.selectable_label(chosen, tr(format!("{name}   ({})", g.parent().map(|d| d.display().to_string()).unwrap_or_default()))).clicked() {
                        self.nsp = g.display().to_string();
                        self.extras.clear();
                        self.match_extras();
                    }
                }
                Self::path_row(ui, "Game dump (.nsp or .xci)", &mut self.nsp, |value| {
                    Self::browse_file(value, "Game dump", &["nsp", "xci"], pick::Target::Game);
                });
                ui.add_space(6.0);
                ui.label(egui::RichText::new(t("Updates and DLC (optional)")).color(brand::TEXT));
                let mut remove = None;
                for (i, extra) in self.extras.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let path = Path::new(extra);
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| extra.clone());
                        let kind = match dump_kind(path) {
                            DumpKind::Update => "Update",
                            DumpKind::Dlc => "DLC",
                            DumpKind::Game => "Game",
                        };
                        ui.label(egui::RichText::new(tr(format!("{name}  —  {kind}"))).color(brand::MUTED)).on_hover_text(tr(extra));
                        if ui.small_button(t("Remove")).clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    self.extras.remove(i);
                }
                if ui.button(t("Add…")).clicked() {
                    if pick::controller_only() {
                        pick::ask(pick::Target::Extras);
                    } else if let Some(paths) = rfd::FileDialog::new().set_title("Updates and DLC").add_filter("NSP", &["nsp"]).pick_files() {
                        self.add_extras(paths);
                    }
                }
                if let Some((text, ok)) = self.tested_note() {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(tr(text)).color(if ok { brand::MUTED } else { brand::WARN }));
                }
            });
            Self::step_card(ui, 3, "Where to keep your games", "Your games library: each game gets a folder here, with its saves (15 to 25 GB a game). Change it any time; games already prepared can move from their Properties.", |ui| {
                ui.horizontal_wrapped(|ui| {
                    let root = self.games_root.trim().to_owned();
                    let free = library::free_at(Path::new(&root)).map(|f| format!("   {} free", library::size_text(f))).unwrap_or_default();
                    ui.label(egui::RichText::new(tr(&root)).strong().color(brand::TEXT));
                    ui.label(egui::RichText::new(tr(free)).color(brand::MUTED));
                    if ui.button(t("Change…")).clicked() {
                        self.open_library_pick(PickFor::Library);
                    }
                    if ui
                        .button(t("Add a prepared game…"))
                        .on_hover_text(t("A game prepared before, for example restored from a backup or moved: no need to prepare it again"))
                        .clicked()
                    {
                        if pick::controller_only() {
                            pick::ask(pick::Target::Prepared);
                        } else if let Some(p) = rfd::FileDialog::new().set_title("Choose a prepared game's folder, or a folder of games").pick_folder() {
                            self.add_prepared_games(p);
                        }
                    }
                });
                let mut portable = swrc_profiles::portable_dir().is_some();
                if ui
                    .checkbox(&mut portable, t("Keep Homeport's settings in its own folder"))
                    .on_hover_text(t("Settings, profiles and controls go in a settings folder beside Homeport, so backing up Homeport's folder backs up everything"))
                    .changed()
                    && let Err(e) = self.set_portable(portable)
                {
                    self.game_note = format!("Couldn't move the settings: {e}");
                }
                ui.add_space(4.0);
                self.warmshare_ui(ui);
                ui.add_space(4.0);
                self.stats_ui(ui);
                ui.add_space(4.0);
                self.discord_status_ui(ui);
                ui.add_space(4.0);
                self.language_ui(ui);
                if !self.output.trim().is_empty() {
                    ui.label(egui::RichText::new(tr(format!("This game's folder: {}", self.output.trim()))).size(12.0).color(brand::MUTED));
                }
            });

            Self::step_card(ui, 4, "Your save (optional)", "Carry on from your Switch or an emulator. Your current Homeport save is backed up first.", |ui| {
                self.save_step(ui);
            });

            let output = PathBuf::from(self.output.trim());
            let prepared = games::is_prepared(&output);
            let deck = steam_deck();
            let improved_hint = games::title_id(&output).filter(|_| prepared).and_then(|tid| games::improved(&output, &tid)).map(|what| games::improved_note(&what));
            let hint = if let Some(note) = &improved_hint {
                note.as_str()
            } else if prepared {
                "Ready to play. Prepare again after choosing a different game or changing updates or DLC."
            } else if deck {
                "First press Prepare game: it converts the game for this Deck (once). On the Deck itself a big game takes hours: plugged in, overnight, or let your PC do the compiling. Then Play."
            } else {
                "First press Prepare game: it converts the game for your PC (once; 10 to 30 minutes). Then Play."
            };
            // Linux (a Steam Deck): a linked PC can do the compiling.
            let helpers: Vec<(String, String)> = if cfg!(windows) {
                Vec::new()
            } else {
                net::peers().into_iter().map(|p| (p.id, p.name)).collect()
            };
            let mut compile_on = self.compile_on.clone();
            let mut open_link = false;
            let running = self.running;
            let steam_found = self.steam_found;
            let mut blockers = self.prepare_blockers();
            // The checklist (setup.rs): keys, fonts, the files and their
            // version, the folder, room, the compiler. Prepare waits for it.
            if blockers.is_empty() && !prepared
                && let Some(why) = self.setup_holds(None)
            {
                blockers.push(why);
            }
            let several = self.unprepared_games().len() >= 2;
            // The same failure twice with these files: the steps instead
            // of the Prepare button.
            let again = if prepared || self.running { None } else { self.again_for(&output) };
            let mut clicked = None;
            let mut fix = None;
            Self::step_card(ui, 5, "Prepare, then play", hint, |ui| {
                if !prepared {
                    ui.label(egui::RichText::new(t("Before you prepare")).strong().color(brand::TEXT));
                    ui.add_space(2.0);
                    fix = self.checklist_ui(ui, None);
                    ui.add_space(8.0);
                }
                if !cfg!(windows) {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("Compile on:"));
                        let here = if deck { "This Deck" } else { "This computer" };
                        let known = helpers.iter().any(|(id, _)| *id == compile_on);
                        if ui
                            .add_enabled(!running, egui::RadioButton::new(!known, here))
                            .on_hover_text(t("Everything happens here. On a Steam Deck a big game takes hours: keep it plugged in and awake (overnight is best)."))
                            .clicked()
                        {
                            compile_on.clear();
                        }
                        for (id, name) in &helpers {
                            if ui
                                .add_enabled(!running, egui::RadioButton::new(compile_on == *id, format!("My PC ({name})")))
                                .on_hover_text(t("This machine converts the game and sends its code to that PC, which compiles it many times faster and sends it back. Homeport (or its save sync helper) must be running there, on the same network, with a game prepared there once (that sets up its compiler)."))
                                .clicked()
                            {
                                compile_on = id.clone();
                            }
                        }
                        if helpers.is_empty()
                            && ui
                                .small_button(t("Use my PC…"))
                                .on_hover_text(t("Have a PC with Homeport? Link it once and it can compile games for this machine many times faster."))
                                .clicked()
                        {
                            open_link = true;
                        }
                    });
                    ui.add_space(6.0);
                }
                if let Some(a) = &again {
                    Self::again_steps(ui, a, &mut clicked);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                    let prepare = if prepared { "Prepare again" } else { "Prepare game" };
                    if again.is_none()
                        && ui
                        .add_enabled(blockers.is_empty(), Self::big(prepare, brand::TEAL))
                        .on_hover_text(t("Extract, convert and build (the first time takes a while)"))
                        .on_disabled_hover_text(tr(blockers.join("\n")))
                        .clicked()
                    {
                        clicked = Some(0);
                    }
                    if several
                        && ui
                            .add(Self::big("Prepare several…", brand::MUTED))
                            .on_hover_text(t("Choose a few games set up here and prepare them one after another (overnight, say)"))
                            .clicked()
                    {
                        clicked = Some(4);
                    }
                    if ui.add_enabled(prepared, Self::big("▶  Play", brand::SAND)).on_disabled_hover_text(t("Prepare the game first")).clicked() {
                        clicked = Some(1);
                    }
                    if steam_found
                        && ui
                            .add_enabled(prepared, Self::big("Add to Steam", brand::STEAM))
                            .on_hover_text(t("Adds the game to your Steam library as a non-Steam game, to play from Big Picture or a Steam Deck's Game Mode"))
                            .on_disabled_hover_text(t("Prepare the game first"))
                            .clicked()
                    {
                        clicked = Some(2);
                    }
                    if !pick::controller_only()
                        && ui
                        .add_enabled(prepared, Self::big("Desktop shortcut", brand::MUTED))
                        .on_hover_text(t("A shortcut on your desktop that starts the game"))
                        .on_disabled_hover_text(t("Prepare the game first"))
                        .clicked()
                    {
                        clicked = Some(3);
                    }
                });
                if !blockers.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(tr(pick::words(&format!("Before you can prepare the game:\n{}", blockers.join("\n"))))).color(brand::WARN));
                }
            });
            self.compile_on = compile_on;
            if let Some(f) = fix {
                self.do_fix(ui.ctx(), f);
            }
            if open_link {
                self.link_open = true;
            }
            if let Some(message) = self.prepare_refusal.clone() {
                let mut close = false;
                let mut discord = false;
                egui::Window::new(t("Homeport can't prepare this game"))
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_max_width(460.0);
                        ui.label(tr(&message));
                        ui.add_space(6.0);
                        // Players pressed Prepare again and again (0.4.4).
                        ui.label(egui::RichText::new(t("Pressing Prepare game again with the same files gives the same answer.")).size(12.0).color(brand::MUTED));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.add(Self::big("OK", brand::TEAL)).clicked() {
                                close = true;
                            }
                            if (message.contains("#game-requests") || message.contains("#supported-games"))
                                && discord::address().is_some()
                                && ui.add(Self::big("Open Discord", brand::MUTED)).clicked()
                            {
                                discord = true;
                            }
                        });
                    });
                if discord {
                    self.open_discord(ui.ctx());
                }
                if close || discord {
                    self.prepare_refusal = None;
                }
            }
            match clicked {
                // A game or version Homeport doesn't prepare: say why, and
                // don't start (`swrc extract` checks again, with the code's
                // build ID).
                Some(0) => match self.prepare_check() {
                    Err(message) => self.prepare_refusal = Some(message),
                    Ok(()) => self.start(Action::Prepare),
                },
                // The steps are done: Prepare is back.
                Some(5) => {
                    repeat::clear(&output);
                    self.again = None;
                }
                Some(1) => self.play(output.clone()),
                Some(2) => {
                    let words = self.add_to_steam(&output);
                    self.say(words);
                }
                Some(3) => self.desktop_shortcut(&output),
                Some(4) => self.open_several(),
                _ => {}
            }

            if prepared {
                self.mods_ui(ui, &output);
            }
            crate::couch::header(ui, egui::CollapsingHeader::new(egui::RichText::new(t("Troubleshooting tools")).color(brand::MUTED)), |ui| {
                Self::path_row(ui, "Optional title keys (title.keys)", &mut self.title_keys, |value| {
                    Self::browse_file(value, "title.keys", &["keys"], pick::Target::TitleKeys)
                });
                ui.add_space(6.0);
                Self::path_row(ui, "Console fonts folder (.bfttf files), if you have them already", &mut self.shared_fonts, |v| Self::browse_folder(v, pick::Target::Fonts));
                ui.add_space(6.0);
                Self::path_row(ui, "Console firmware folder, for the fonts (found by itself in Ryujinx and yuzu-family emulators)", &mut self.firmware, |v| Self::browse_folder(v, pick::Target::Firmware));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(tr(format!("Homeport {} ({})", updater::VERSION, updater::GIT)));
                    if ui.button(t("Check for updates")).clicked() {
                        self.ask_for_updates();
                    }
                    let status = match &self.update_state {
                        UpdateState::Off if self.update_feed.trim().is_empty() => "No update feed is set.".to_owned(),
                        UpdateState::Off => String::new(),
                        UpdateState::Checking => "Checking...".to_owned(),
                        UpdateState::UpToDate => "Up to date.".to_owned(),
                        UpdateState::Failed(e) => format!("Update check failed: {e}"),
                        _ => String::new(),
                    };
                    ui.label(egui::RichText::new(tr(status)).color(brand::MUTED));
                });
                Self::path_row(ui, "Update feed (https address of Homeport's release feed)", &mut self.update_feed, |_| {});
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(t("SteamGridDB API key (optional)"));
                    ui.add(egui::TextEdit::singleline(&mut self.sgdb_key).password(true).desired_width(280.0))
                        .on_hover_text(t("Add to Steam then takes the game's pictures from SteamGridDB instead of making them from its icon"));
                });
                ui.label(
                    egui::RichText::new(t("For Add to Steam's pictures. A free key: sign in at steamgriddb.com, then Preferences > API."))
                        .size(12.0)
                        .color(brand::MUTED),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.keep_build_files, t("Keep build files (for troubleshooting)")).on_hover_text(
                        t("Prepare normally removes the game's code as C and the compiler's output when it's done (about 1 GB a game): \
                         playing doesn't need them. Keep them to look into a build, or to make a second Prepare of the same game faster."),
                    );
                    if ui
                        .add_enabled(!self.keep_build_files, egui::Button::new(t("Remove build files now")))
                        .on_hover_text(t("From every prepared game in the list that still has them (you're asked first)"))
                        .clicked()
                    {
                        self.ask_build_files_now();
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(t("Single steps:"));
                    if ui.button(t("Inspect archive")).clicked() {
                        self.start(Action::Info);
                    }
                    if ui.button(t("Extract")).clicked() {
                        self.start(Action::Extract);
                    }
                    if ui.button(t("Convert")).clicked() {
                        self.start(Action::Recompile);
                    }
                    if ui.button(t("Build")).clicked() {
                        self.start(Action::Build);
                    }
                });
            });
        });

        // Another game is being prepared: this one can wait its turn.
        let chosen = PathBuf::from(self.output.trim());
        if self.running
            && self.action == Some(Action::Prepare)
            && !self.output.trim().is_empty()
            && chosen != self.job_folder
            && !self.queue.has(&chosen)
            && games::GameFile::read(&chosen).is_some()
        {
            ui.add_space(10.0);
            let mut add = false;
            egui::Frame::new()
                .fill(brand::CARD)
                .stroke(egui::Stroke::new(2.0_f32, brand::TEAL))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(tr(format!(
                        "Homeport is preparing {} now. {} can be prepared right after it, by itself.",
                        games::name(&self.job_folder),
                        games::name(&chosen)
                    )));
                    ui.add_space(6.0);
                    add = ui.add(Self::big("Add to queue", brand::TEAL)).on_hover_text(t("Prepares it when the game before it is done")).clicked();
                });
            if add {
                match self.queue_add(&chosen) {
                    Ok(words) => self.say(words),
                    Err(why) => self.prepare_refusal = Some(why),
                }
            }
        }
        if self.running {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(brand::CARD)
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    self.progress_ui(ui);
                });
        }

        ui.add_space(10.0);
        crate::couch::header(ui, egui::CollapsingHeader::new(egui::RichText::new(t("Show log")).color(brand::MUTED)).default_open(false), |ui| {
            // Its height from the window's, not from the room left below it
            // on the page: inside the page's own scrolling that is often
            // none, which left two or three lines. About a third of the
            // window, so a taller window shows more.
            let row = ui.text_style_height(&egui::TextStyle::Monospace);
            let height = (ui.ctx().content_rect().height() * 0.3).clamp(row * 12.0, 700.0);
            let rows = ((height / row) as usize).saturating_sub(1).max(12);
            egui::ScrollArea::vertical()
                .id_salt("log")
                .min_scrolled_height(height)
                .max_height(height)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    // Read-only (selectable for copying), cheap to draw.
                    let resp = ui.add(egui::TextEdit::multiline(&mut self.log.as_str()).code_editor().desired_width(f32::INFINITY).desired_rows(rows));
                    read_only_menu(&resp, &self.log);
                });
        });
    }
}

/// The selected characters (start, end) of a text box, if any are.
fn selection(ctx: &egui::Context, id: egui::Id) -> Option<(usize, usize)> {
    let r = egui::text_edit::TextEditState::load(ctx, id)?.cursor.char_range()?;
    Some((r.primary.index.min(r.secondary.index), r.primary.index.max(r.secondary.index)))
}

fn select(ctx: &egui::Context, id: egui::Id, from: usize, to: usize) {
    let mut s = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    s.cursor.set_char_range(Some(egui::text::CCursorRange::two(
        egui::text::CCursor::new(from),
        egui::text::CCursor::new(to),
    )));
    s.store(ctx, id);
}

fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map(|(b, _)| b).unwrap_or(text.len())
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

/// Right-click menu for a text box: Cut, Copy, Paste, Select all.
fn text_menu(resp: &egui::Response, value: &mut String) {
    let (ctx, id) = (resp.ctx.clone(), resp.id);
    resp.context_menu(|ui| {
        let n = value.chars().count();
        // No selection: the whole box (Copy), or replace it (Paste).
        let (a, b) = selection(&ctx, id).filter(|(a, b)| a != b).unwrap_or((0, n));
        let (ba, bb) = (byte_at(value, a), byte_at(value, b));
        if ui.add_enabled(bb > ba, egui::Button::new(t("Cut"))).clicked() {
            ctx.copy_text(value[ba..bb].to_owned());
            value.replace_range(ba..bb, "");
            select(&ctx, id, a, a);
            ui.close();
        }
        if ui.add_enabled(bb > ba, egui::Button::new(t("Copy"))).clicked() {
            ctx.copy_text(value[ba..bb].to_owned());
            ui.close();
        }
        if ui.button(t("Paste")).clicked() {
            if let Some(t) = clipboard_text() {
                // One line; Explorer's "Copy as path" adds quotes.
                let t = t.lines().next().unwrap_or("").trim().trim_matches('"').to_owned();
                value.replace_range(ba..bb, &t);
                let end = a + t.chars().count();
                select(&ctx, id, end, end);
            }
            ui.close();
        }
        if ui.button(t("Select all")).clicked() {
            select(&ctx, id, 0, n);
            ui.close();
        }
    });
}

/// Right-click menu for read-only text (the log): Copy, Select all.
fn read_only_menu(resp: &egui::Response, text: &str) {
    let (ctx, id) = (resp.ctx.clone(), resp.id);
    resp.context_menu(|ui| {
        let n = text.chars().count();
        let (a, b) = selection(&ctx, id).filter(|(a, b)| a != b).unwrap_or((0, n));
        if ui.button(tr(if (a, b) == (0, n) { "Copy all" } else { "Copy" })).clicked() {
            ctx.copy_text(text[byte_at(text, a)..byte_at(text, b)].to_owned());
            ui.close();
        }
        if ui.button(t("Select all")).clicked() {
            select(&ctx, id, 0, n);
            ui.close();
        }
    });
}

/// Keeps Windows from sleeping while games prepare (the screen may still
/// turn off). Other systems: nothing yet (a Steam Deck should stay plugged
/// in, with its sleep settings off, while it prepares).
fn set_keep_awake(on: bool) {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetThreadExecutionState(flags: u32) -> u32;
        }
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        // Called on the window's thread, which lives as long as Homeport.
        unsafe { SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS }) };
    }
    #[cfg(not(windows))]
    let _ = on;
}

/// Stops a process and everything it started (Cancel all: swrc and its
/// compilers).
fn stop_process_tree(pid: u32) {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    } else {
        // Its children first (the compilers), then swrc.
        let _ = Command::new("pkill").args(["-TERM", "-P", &pid.to_string()]).status();
        let mut c = Command::new("kill");
        c.args(["-TERM", &pid.to_string()]);
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let _ = c.status();
}

/// The window icon: Homeport's anchor (icon.rs; the .exe has it too).
fn homeport_icon() -> egui::IconData {
    let n = 64;
    egui::IconData {
        rgba: icon::anchor_rgba(n),
        width: n as u32,
        height: n as u32,
    }
}

/// Tells the player something when there is no Homeport window (the
/// launcher): a message box on Windows, stderr elsewhere.
fn message_box(title: &str, text: &str) {
    #[cfg(windows)]
    {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), 0x30) };
    }
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}

/// A newer Homeport was started while an older one is open (the update
/// was downloaded by hand, or the old window was left open): the old window
/// came to the front, which looked as if the update had failed. Offers to
/// close the older one; whether this window may open now.
fn replace_older_window(other: &instance::Other) -> bool {
    if !other.is_older() {
        return false;
    }
    let ours = env!("CARGO_PKG_VERSION");
    let older = other.version.as_deref().map_or("An older version of Homeport".to_owned(), |v| format!("An older Homeport ({v})"));
    // A game played from it would end with it: not offered then.
    let playing = settings_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("games").and_then(|g| g.as_array()).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|g| g.as_str())
        .any(|g| net::being_played(Path::new(g)));
    if playing {
        message_box(
            "Homeport",
            &format!(
                "{older} is still open, and a game is being played from it. \
                 Close the game and the older Homeport, then start Homeport {ours} again."
            ),
        );
        return false;
    }
    let question = format!(
        "{older} is still open, so Homeport {ours} can't open yet.\n\n\
         Close the older one and open {ours}? If the older one is preparing a game, that Prepare stops \
         (you can start it again)."
    );
    if ask_anywhere("Homeport", &question) != Some(true) {
        return false;
    }
    if instance::replace(other) {
        return true;
    }
    message_box("Homeport", &format!("The older Homeport could not be closed. Close it yourself, then start Homeport {ours} again."));
    false
}

/// `ask_box`, and on Linux the desktop's own question box (KDE's kdialog,
/// as on the Steam Deck's desktop, or zenity) when there is one.
fn ask_anywhere(title: &str, text: &str) -> Option<bool> {
    #[cfg(unix)]
    for (tool, args) in [("kdialog", vec!["--title", title, "--yesno", text]), ("zenity", vec!["--question", "--title", title, "--text", text])] {
        if let Ok(s) = Command::new(tool).args(&args).stdin(std::process::Stdio::null()).status()
            && let Some(code) = s.code()
            && code <= 1
        {
            return Some(code == 0);
        }
    }
    ask_box(title, text)
}

/// A yes or no question, where Homeport has no window open. None: not
/// asked (only Windows always has a box for it).
fn ask_box(title: &str, text: &str) -> Option<bool> {
    #[cfg(windows)]
    {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(hwnd: *mut std::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
        }
        // Yes and No, with a question mark; No is the default.
        Some(unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide(title).as_ptr(), 0x124) } == 6)
    }
    #[cfg(not(windows))]
    {
        eprintln!("{title}: {text} (Open Homeport to answer.)");
        None
    }
}

fn cli_path() -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|error| format!("Could not locate this program: {error}"))?;
    let directory = current.parent().ok_or_else(|| "Could not locate the application folder.".to_owned())?;
    let windows = directory.join("swrc.exe");
    if windows.is_file() {
        return Ok(windows);
    }
    let portable = directory.join("swrc");
    if portable.is_file() {
        return Ok(portable);
    }
    Err(format!(
        "swrc was not found beside Homeport. Expected: {}",
        if cfg!(windows) { windows.display() } else { portable.display() }
    ))
}

fn module_file_name() -> &'static str {
    if cfg!(windows) {
        "game.dll"
    } else if cfg!(target_os = "macos") {
        "game.dylib"
    } else {
        "game.so"
    }
}

/// Finds a prod.keys in the usual places emulators and dumping tools keep it.
fn detect_keys() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from);
    let mut places: Vec<PathBuf> = emu_roots()
        .iter()
        .flat_map(|root| {
            [
                "Ryujinx/system",
                "yuzu/keys",
                "fritchii/keys",
                "eden/keys",
                "suyu/keys",
                "sudachi/keys",
                "citron/keys",
            ]
            .map(|d| root.join(d))
        })
        .collect();
    places.extend(home.map(|h| h.join(".switch")));
    places.into_iter().map(|d| d.join("prod.keys")).find(|path| path.is_file())
}

/// The most dumps Find automatically takes (games, updates and DLC
/// together: one game can have 50 DLC files). It says so when it stops there.
const MOST_DUMPS: usize = 5000;

/// The .nsp and .xci files in `dir`, `depth` folders deep.
fn find_dumps(dir: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        if found.len() >= MOST_DUMPS {
            return;
        }
        let p = e.path();
        if p.is_dir() {
            if depth > 0 && !e.file_name().to_string_lossy().starts_with('.') {
                find_dumps(&p, depth - 1, found);
            }
        } else if games::is_dump(&p) {
            found.push(p);
        }
    }
}

/// .nsp files in the usual places (Downloads, Desktop, Documents, a Games
/// folder), a few folders deep, newest first.
fn find_games() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from) else {
        return Vec::new();
    };
    // (folder, how deep): the game folders emulators were given first.
    let mut roots: Vec<(PathBuf, u32)> = emulator_game_dirs().into_iter().map(|d| (d, 3)).collect();
    roots.extend(["Downloads", "Desktop", "Documents", "Games", "Videos"].iter().map(|d| (home.join(d), 3)));
    if cfg!(windows) {
        roots.extend(["C:\\Games", "D:\\Games", "E:\\Games"].iter().map(|d| (PathBuf::from(d), 3)));
        roots.extend(["D:\\", "E:\\"].iter().map(|d| (PathBuf::from(d), 1)));
    } else {
        // EmuDeck's ROM folder, and SD cards and drives (Steam Deck).
        roots.push((home.join("Emulation/roms/switch"), 2));
        roots.push((PathBuf::from("/run/media"), 4));
    }
    let mut found = Vec::new();
    for (r, depth) in roots {
        find_dumps(&r, depth, &mut found);
    }
    found.sort();
    found.dedup();
    found.sort_by_key(|p| std::cmp::Reverse(std::fs::metadata(p).and_then(|m| m.modified()).ok()));
    found
}

/// The game folders the player gave Ryujinx (Config.json "game_dirs") and
/// yuzu-family emulators (qt-config.ini "Paths\gamedirs\N\path").
fn emulator_game_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for roaming in emu_roots() {
        emulator_game_dirs_in(&roaming, &mut dirs);
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Where emulators keep their files: %APPDATA% on Windows; on Linux the XDG
/// config and data folders (Ryujinx: ~/.config/Ryujinx; yuzu family:
/// ~/.local/share/<name> and ~/.config/<name>), and the same inside
/// Flatpak sandboxes (~/.var/app/<id>/config and data).
fn emu_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::env::var_os("APPDATA").map(PathBuf::from).into_iter().collect();
    if !cfg!(windows) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        v.extend(
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".config"))),
        );
        v.extend(
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|h| h.join(".local/share"))),
        );
        if let Some(h) = &home {
            for e in std::fs::read_dir(h.join(".var/app")).into_iter().flatten().flatten() {
                v.push(e.path().join("config"));
                v.push(e.path().join("data"));
            }
        }
    }
    v
}

fn emulator_game_dirs_in(roaming: &Path, dirs: &mut Vec<PathBuf>) {
    if let Ok(text) = std::fs::read_to_string(roaming.join("Ryujinx").join("Config.json"))
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
    {
        for key in ["game_dirs", "autoload_dirs"] {
            for d in v.get(key).and_then(|x| x.as_array()).into_iter().flatten() {
                if let Some(s) = d.as_str() {
                    dirs.push(PathBuf::from(s));
                }
            }
        }
    }
    for emu in ["yuzu", "eden", "suyu", "sudachi", "citron", "fritchii"] {
        // Windows: <emu>\config\qt-config.ini; Linux: ~/.config/<emu>/qt-config.ini.
        let text = [roaming.join(emu).join("config").join("qt-config.ini"), roaming.join(emu).join("qt-config.ini")]
            .iter()
            .find_map(|p| std::fs::read_to_string(p).ok());
        let Some(text) = text else { continue };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            if key.starts_with("Paths\\gamedirs\\") && key.ends_with("\\path") && (value.contains('/') || value.contains('\\')) {
                dirs.push(PathBuf::from(value));
            }
        }
    }
}

/// A profile's picture, `radius` points across half (clickable).
fn profile_pic(ui: &mut egui::Ui, avatar: u8, colour: u32, look: Option<u32>, radius: f32) -> egui::Response {
    let d = radius * 2.0;
    let px = ((d * ui.ctx().pixels_per_point()).ceil() as usize).clamp(16, 256);
    let look = look.unwrap_or(swrc_profiles::avatar::DEFAULT_LOOK);
    let id = egui::Id::new(("profile_pic", avatar, colour, look, px));
    let tex = ui.ctx().data(|m| m.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let rgb = swrc_profiles::avatar::render_look(avatar, colour, look, px, px);
        let pixels = rgb.iter().map(|p| egui::Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, *p as u8)).collect();
        let tex = ui.ctx().load_texture(
            format!("profile_pic_{avatar}_{colour:06x}_{look}_{px}"),
            egui::ColorImage::new([px, px], pixels),
            egui::TextureOptions::LINEAR,
        );
        ui.ctx().data_mut(|m| m.insert_temp(id, tex.clone()));
        tex
    });
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(d, d), egui::Sense::click());
    // Round: the corners (the darker shade around the disc) masked off by
    // drawing the image with fully rounded corners.
    egui::Image::new(&tex).corner_radius(egui::CornerRadius::same(radius as u8)).paint_at(ui, rect);
    resp
}

/// A profile's colour as a dot (clickable).
fn profile_dot(ui: &mut egui::Ui, colour: u32, radius: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(radius * 2.0 + 2.0, radius * 2.0 + 2.0), egui::Sense::click());
    let c = egui::Color32::from_rgb((colour >> 16) as u8, (colour >> 8) as u8, colour as u8);
    ui.painter().circle_filled(rect.center(), radius, c);
    resp
}

/// Homeport's settings file: homeport.json in its settings folder
/// (`settings` beside Homeport when portable, else %APPDATA%\\swrc or
/// ~/.config/swrc).
fn settings_path() -> Option<PathBuf> {
    Some(swrc_profiles::config_dir()?.join("homeport.json"))
}

/// Copies a settings folder's files (and folders) into another.
fn copy_settings(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_settings(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DumpKind {
    Game,
    Update,
    Dlc,
}

/// The title ID in a dump's file name ("Game [0100ABCD12345000][v0].nsp").
fn name_title_id(p: &Path) -> Option<u64> {
    let n = p.file_name()?.to_str()?.to_ascii_uppercase();
    let w = n
        .as_bytes()
        .windows(16)
        .find(|w| w.starts_with(b"01") && w.iter().all(|c| c.is_ascii_hexdigit()))?;
    u64::from_str_radix(std::str::from_utf8(w).ok()?, 16).ok()
}

/// The title ID of an NSP: from its ticket, else its content list
/// (`.cnmt.xml`, which cartridge dumps have), else its file name.
fn peek_title_id(p: &Path) -> Option<u64> {
    peek_nsp(p).0.or_else(|| name_title_id(p))
}

/// The version in an NSP's content list (`<Version>`), when it has one.
fn peek_version(p: &Path) -> Option<u32> {
    peek_nsp(p).1
}

/// An NSP's title ID and version, read once per unchanged file (the list is
/// drawn every frame, and dumps may be on a network drive).
fn peek_nsp(p: &Path) -> (Option<u64>, Option<u32>) {
    type Key = (PathBuf, u64, std::time::SystemTime);
    type Seen = std::collections::HashMap<Key, (Option<u64>, Option<u32>)>;
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let key = std::fs::metadata(p)
        .ok()
        .and_then(|m| Some((p.to_path_buf(), m.len(), m.modified().ok()?)));
    if let Some(key) = &key {
        if let Some(v) = SEEN.lock().unwrap().get_or_insert_with(Default::default).get(key) {
            return *v;
        }
    }
    // A failed read is remembered too (an unreadable file would otherwise be
    // read again every frame), but only for this size and time: a file that
    // is replaced or finishes copying gets a new key and is read again. A
    // missing file has no key and is never remembered.
    let v = read_nsp_ids(p).unwrap_or_default();
    // Do not cache bytes read while the file was being replaced.
    let current_key = std::fs::metadata(p)
        .ok()
        .and_then(|m| Some((p.to_path_buf(), m.len(), m.modified().ok()?)));
    if key == current_key {
        if let Some(key) = key {
            SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(key, v);
        }
    }
    v
}

/// The title ID inside an NSP (no keys needed): a ticket's name, else the
/// `<Id>` of its `.cnmt.xml`; and that file's `<Version>`.
fn read_nsp_ids(p: &Path) -> Option<(Option<u64>, Option<u32>)> {
    if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("nsp")) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(p).ok()?.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    if bytes.get(..4)? != b"PFS0" {
        return None;
    }
    let u32_at = |at: usize| -> Option<u32> { Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?)) };
    let count = u32_at(4)? as usize;
    let strings_size = u32_at(8)? as usize;
    let strings_at = 16usize.checked_add(count.checked_mul(24)?)?;
    let strings_end = strings_at.checked_add(strings_size)?;
    let strings = bytes.get(strings_at..strings_end)?;
    let name_of = |i: usize| -> Option<&[u8]> {
        let name = strings.get(u32_at(16 + i * 24 + 16)? as usize..)?;
        Some(&name[..name.iter().position(|b| *b == 0)?])
    };
    let mut ticket = None;
    let mut xml = None;
    for i in 0..count {
        let name = name_of(i)?;
        if ticket.is_none() && name.len() == 36 && name[..32].iter().all(u8::is_ascii_hexdigit) && name[32..].eq_ignore_ascii_case(b".tik") {
            ticket = u64::from_str_radix(std::str::from_utf8(&name[..16]).ok()?, 16).ok();
        }
        if xml.is_none() && name.to_ascii_lowercase().ends_with(b".cnmt.xml") {
            let entry = 16 + i * 24;
            let offset = u64::from_le_bytes(bytes.get(entry..entry + 8)?.try_into().ok()?);
            let size = u64::from_le_bytes(bytes.get(entry + 8..entry + 16)?.try_into().ok()?).min(64 * 1024);
            let mut f = std::fs::File::open(p).ok()?;
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(strings_end as u64 + offset)).ok()?;
            let mut text = String::new();
            f.take(size).read_to_string(&mut text).ok()?;
            xml = Some(text);
        }
    }
    let tag = |t: &str| -> Option<String> {
        let x = xml.as_deref()?;
        Some(x.split(&format!("<{t}>")).nth(1)?.split('<').next()?.trim().to_owned())
    };
    let xml_id = tag("Id").and_then(|id| u64::from_str_radix(id.trim_start_matches("0x").trim_start_matches("0X"), 16).ok());
    let version = tag("Version").and_then(|v| v.parse().ok());
    Some((ticket.or(xml_id), version))
}

/// The game a DLC title ID belongs to.
fn dlc_base(id: u64) -> u64 {
    id.wrapping_sub(0x1000) & !0xFFF
}

/// The folder in the library `root` for a newly chosen dump: named after its
/// file, numbered when that folder holds another game (dumps called
/// `base.nsp`, say).
fn new_game_folder(root: &Path, nsp: &Path) -> PathBuf {
    let name = games::file_name_for(&steam::name_from_file(nsp));
    (1..)
        .map(|n| root.join(if n == 1 { name.clone() } else { format!("{name} ({n})") }))
        .find(|f| !holds_another_game(f, nsp))
        .unwrap_or_else(|| root.join(&name))
}

/// Whether the game folder `folder` was made from another game's dump than
/// `nsp`. By their title ids; where one isn't known, the same game is a file
/// of the same name and size, or the same name moved from where it was.
fn holds_another_game(folder: &Path, nsp: &Path) -> bool {
    let there = games::title_id(folder).and_then(|t| u64::from_str_radix(&t, 16).ok());
    if let (Some(a), Some(b)) = (there, peek_title_id(nsp)) {
        return a != b;
    }
    let Some(f) = games::GameFile::read(folder).filter(|f| !f.nsp.is_empty()) else { return false };
    let old = Path::new(&f.nsp);
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
    old.file_name() != nsp.file_name() || size(old).is_some_and(|s| Some(s) != size(nsp))
}

/// Whether `picked` is a game prepared on another system (Windows' game.dll
/// on a Steam Deck), or a folder with one in it.
fn prepared_elsewhere(picked: &Path) -> bool {
    let other = |g: &Path| ["game.dll", "game.so"].iter().any(|m| *m != module_file_name() && g.join("recomp").join(m).is_file());
    other(picked) || std::fs::read_dir(picked).into_iter().flatten().flatten().any(|e| other(&e.path()))
}

/// How long a Prepare takes, for a sentence ("It takes …").
fn prepare_time() -> &'static str {
    if steam_deck() { "hours for a big game on a Deck" } else { "10 to 30 minutes" }
}

/// The title id noted in a game's folder, when it is about the dump `nsp`.
fn recorded_title(folder: &Path, nsp: &str) -> Option<u64> {
    games::GameFile::read(folder).filter(|f| f.nsp == nsp).and_then(|f| u64::from_str_radix(&f.title_id?, 16).ok())
}

/// Whether an update or DLC belongs with this game (its title id). By the
/// ids only: a folder of dumps holds other games' updates too, and one of
/// those stops Prepare.
fn extra_matches_game(game: Option<u64>, extra: &Path) -> bool {
    let (Some(game), Some(id)) = (game, peek_title_id(extra)) else { return false };
    match dump_kind(extra) {
        DumpKind::Update => id == (game | 0x800),
        DumpKind::Dlc => dlc_base(id) == game,
        DumpKind::Game => false,
    }
}

/// A game, its update (title ID ending 800) or DLC (another nonzero ending),
/// by ticket, then file name and finally a name hint.
fn dump_kind(p: &Path) -> DumpKind {
    known_dump_kind(p).unwrap_or(DumpKind::Game)
}

/// `dump_kind`, or None when neither a ticket, the content list nor the
/// name says what the file is (swrc finds out from the file itself).
fn known_dump_kind(p: &Path) -> Option<DumpKind> {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_uppercase();
    Some(match peek_title_id(p) {
        Some(id) if id & 0xFFF == 0x800 => DumpKind::Update,
        Some(id) if id & 0xFFF != 0 => DumpKind::Dlc,
        Some(_) => DumpKind::Game,
        _ if n.contains("[UPD]") || n.contains("UPDATE") => DumpKind::Update,
        _ if n.contains("[DLC]") => DumpKind::Dlc,
        _ => return None,
    })
}

/// Extras recorded beside a prepared game.
fn read_game_extras(folder: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(folder.join("homeport_game.json")) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    value
        .get("extras")
        .and_then(|x| x.as_array())
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_owned))
        .collect()
}

/// The save account Homeport's games use (sdk.rs USER_ID).
const SAVE_USER: &[u8; 16] = b"swrc-local-user1";

/// The prepared game's title ID (meta.json in the working folder).
fn game_title_id(output: &str) -> Option<String> {
    let text = std::fs::read_to_string(Path::new(output.trim()).join("meta.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let tid = v.get("title_id")?.as_str()?.to_ascii_lowercase();
    (tid.len() == 16).then_some(tid)
}

/// "today at 14:05", "yesterday", "3 days ago" for a Unix time.
fn ago_text(secs: u64) -> String {
    let ago = games::now_secs().saturating_sub(secs);
    match ago {
        0..60 => "just now".to_owned(),
        60..120 => "a minute ago".to_owned(),
        120..3600 => format!("{} minutes ago", ago / 60),
        3600..7200 => "an hour ago".to_owned(),
        7200..86_400 => format!("{} hours ago", ago / 3600),
        86_400..172_800 => "yesterday".to_owned(),
        _ => format!("{} days ago", ago / 86_400),
    }
}

/// Saves of game `tid` (lowercase) on this computer: in Ryujinx and the
/// yuzu family's folders (saveimport::scan reads their layouts), and save
/// files that were put into the game's own save folders by hand (moved to
/// save_backups/repair_... by saveimport::repair). Newest first.
fn find_saves(tid: &str, game: &Path) -> Vec<saveimport::Found> {
    let mut places = Vec::new();
    for roaming in emu_roots() {
        places.push(roaming.join("Ryujinx"));
        for emu in ["yuzu", "eden", "suyu", "sudachi", "citron", "fritchii", "torzu"] {
            places.push(roaming.join(emu).join("nand").join("user").join("save"));
        }
    }
    // The game's save folders, repaired first (the game isn't running).
    if game.is_dir() && net::not_running(game).is_ok() && net::not_copying(game).is_ok() {
        let _lock = games::lock_saves(game);
        let _ = saveimport::repair(game);
    }
    for e in std::fs::read_dir(game.join("save_backups")).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with("repair_") {
            places.push(e.path());
        }
    }
    let mut found: Vec<saveimport::Found> = Vec::new();
    for p in places.into_iter().filter(|p| p.is_dir()) {
        // (No .zip in these: nothing is unpacked.)
        let Ok(mut s) = saveimport::scan(&p, &std::env::temp_dir()) else { continue };
        s.forget();
        for mut f in s.found {
            if p.starts_with(game) {
                f.from = "files put into Homeport's save folder by hand".into();
            }
            if saveimport::other_game(&f, tid).is_none() && !found.iter().any(|g| g.dir == f.dir) {
                found.push(f);
            }
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.newest));
    found
}

/// What choosing a save led to.
#[derive(Debug)]
enum SaveChoice {
    /// Imported: what to tell the player.
    Done(String),
    /// Several saves there, or one of another game: the player picks one
    /// (those of other games last, with why), told by the note.
    Several(Vec<(saveimport::Found, Option<String>)>, String),
}

/// The save chosen (a folder or .zip) for the prepared game in `output`:
/// imported at once when it holds one save for this game; else the saves
/// it holds, to pick from. Err: why nothing could be imported.
fn choose_save(output: &str, source: &Path, scans: &mut Vec<saveimport::Scan>) -> Result<SaveChoice, String> {
    let tid = game_title_id(output).ok_or("Prepare the game first, so Homeport knows which game the save is for.")?;
    let out = Path::new(output.trim());
    let mut scan = saveimport::scan(source, out)?;
    let mut all: Vec<(saveimport::Found, Option<String>)> = scan.found.iter().map(|f| (f.clone(), saveimport::other_game(f, &tid))).collect();
    // This game's first (newest first), then the others.
    all.sort_by_key(|(_, why)| why.is_some());
    let good = all.iter().filter(|(_, why)| why.is_none()).count();
    if good == 1 {
        let f = all[0].0.clone();
        let done = import_found(output, &f);
        scan.forget();
        return done.map(SaveChoice::Done);
    }
    let note = if good == 0 {
        let why = all.first().and_then(|(_, w)| w.clone()).unwrap_or_default();
        if all.len() == 1 {
            format!("{why} Nothing was imported. If it is the right save after all, click it below.")
        } else {
            format!("None of the {} saves there is for this game. Nothing was imported; click one below to import it anyway.", all.len())
        }
    } else {
        format!("Found {good} saves for this game there. Click the one to import (newest first):")
    };
    scans.push(scan);
    Ok(SaveChoice::Several(all, note))
}

/// Imports save `f` into the prepared game in `output`; what to tell the player.
fn import_found(output: &str, f: &saveimport::Found) -> Result<String, String> {
    let tid = game_title_id(output).ok_or("Prepare the game first, so Homeport knows which game the save is for.")?;
    let out = Path::new(output.trim());
    let profiles = swrc_profiles::Store::load_default();
    let done = saveimport::import(out, &tid, f, |slot| import_user(slot, &profiles))?;
    Ok(done.summary(out))
}

/// Imports the save in `source` (a folder or .zip holding one save for
/// the game) into the working folder's game, backing up the current save.
#[cfg(test)]
fn import_save(output: &str, source: &Path) -> Result<String, String> {
    match choose_save(output, source, &mut Vec::new())? {
        SaveChoice::Done(msg) => Ok(msg),
        SaveChoice::Several(_, note) => Err(note),
    }
}

/// Whose save an imported one becomes: the only profile that plays `slot`,
/// else the one chosen last here, else the first.
fn import_user(slot: &games::Slot, profiles: &swrc_profiles::Store) -> String {
    let shown = profiles.visible();
    let known = |id: &swrc_profiles::Uid| shown.iter().any(|p| p.id == *id);
    let players: Vec<swrc_profiles::Uid> = slot.players.iter().filter_map(|p| swrc_profiles::parse(p)).filter(|p| known(p)).collect();
    let id = match players.as_slice() {
        [one] => *one,
        _ => profiles.last.filter(known).or_else(|| shown.first().map(|p| p.id)).unwrap_or(*SAVE_USER),
    };
    swrc_profiles::hex(&id)
}

/// title.keys beside the detected prod.keys, if there is one.
fn detect_title_keys() -> Option<PathBuf> {
    detect_keys()?.parent().map(|d| d.join("title.keys")).filter(|p| p.is_file())
}

/// Whether this is a Steam Deck (LCD or OLED).
/// This machine has clang, so it can compile for a linked Steam Deck
/// (looked up once).
fn can_compile_for_deck() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| swrc_recomp::remote::helper_clang().is_some())
}

/// Beside a code being shown: what an older Homeport makes of it.
const OLDER_HOMEPORT: &str = "Both need Homeport 0.4.4 or newer. If the other one says the code has 6 numbers, update it first.";

fn steam_deck() -> bool {
    let read = |f: &str| {
        std::fs::read_to_string(format!("/sys/class/dmi/id/{f}"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    cfg!(target_os = "linux") && read("board_vendor") == "Valve" && matches!(read("product_name").as_str(), "Jupiter" | "Galileo")
}

/// Steam's Game Mode (gamescope shows one program at a time, full screen).
fn game_mode() -> bool {
    let is = |k: &str, v: &str| std::env::var(k).is_ok_and(|x| x == v);
    cfg!(target_os = "linux") && (is("SteamGamepadUI", "1") || is("XDG_CURRENT_DESKTOP", "gamescope"))
}

/// Where games get their folders by default: "games" beside Homeport.
fn default_games_root() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = BESIDE_FOR_TEST.with(|b| b.borrow().clone()) {
        return p;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("games")
}

#[cfg(test)]
thread_local! {
    /// A test's own "games beside Homeport" (other tests make the real one).
    static BESIDE_FOR_TEST: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn default_output() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("out")
}

/// Where Homeport notes what it is doing for the next start (lastrun.rs).
fn note_dir() -> Option<PathBuf> {
    Some(settings_path()?.parent()?.to_path_buf())
}

/// Where a crash is noted (beside the settings), shown at the next start.
fn crash_note_path() -> Option<PathBuf> {
    Some(settings_path()?.parent()?.join("homeport_crash.log"))
}

/// Notes `what` (with the time and version) for the next start.
fn note_crash(what: &str) {
    use std::io::Write;
    let Some(path) = crash_note_path() else { return };
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "Homeport {} on {}, at {secs} (Unix time):\n{what}\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS);
    }
}

fn main() -> eframe::Result {
    // `swrc-gui --add-to-steam [--name NAME]`: Add to Steam with the saved
    // settings, no window (for scripts, or over SSH on a Steam Deck). NAME
    // is for a game prepared without its name (no control data).
    let args: Vec<String> = std::env::args().collect();
    // `swrc-gui --after-play MARKER`: a game's after-play work, done
    // however the game and its Homeport ended (afterplay.rs); started by
    // Homeport itself, through `--after-play-start` where systemd can't.
    if args.get(1).map(String::as_str) == Some("--after-play") {
        std::process::exit(args.get(2).map_or(2, |m| afterplay::watch(Path::new(m))));
    }
    if args.get(1).map(String::as_str) == Some("--after-play-start") {
        std::process::exit(args.get(2).map_or(2, |m| afterplay::start_middle(Path::new(m))));
    }
    // `swrc-gui --launch FOLDER`: plays a prepared game with no window of
    // Homeport's own (desktop shortcuts and Steam on Windows use this).
    if args.get(1).map(String::as_str) == Some("--launch") {
        let Some(folder) = args.get(2) else { std::process::exit(2) };
        // Never held up by an update the feed requires (not even waiting to
        // look): the game starts. The Homeport window asks for the update
        // the next time it opens, and the game's stats say which Homeport
        // played it.
        match games::launch(Path::new(folder)) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                message_box("Homeport", &e);
                std::process::exit(1);
            }
        }
    }
    // `swrc-gui --ask-stats`: the game stats question before a game started
    // in Steam Deck Game Mode (statsask.rs), when it is due.
    if args.get(1).map(String::as_str) == Some("--ask-stats") {
        std::process::exit(statsask::command());
    }
    // `swrc-gui --refresh-shaders FOLDER`: the one-time shader step before a
    // game started that way, with a small window (refresh.rs).
    if args.get(1).map(String::as_str) == Some("--refresh-shaders") {
        std::process::exit(args.get(2).map_or(2, |f| refresh::command(Path::new(f))));
    }
    // `swrc-gui --online host|off|status|join ADDR`: online play, no window
    // (for scripts, over SSH, or a computer without a screen hosting).
    if args.get(1).map(String::as_str) == Some("--online") {
        std::process::exit(online::command(&args[2..]));
    }
    // `swrc-gui --warmshare on URL|off|status|upload FOLDER`: shared
    // warm-up lists, no window.
    if args.get(1).map(String::as_str) == Some("--warmshare") {
        std::process::exit(warmshare::command(&args[2..]));
    }
    // `swrc-gui --game-stats on|off|status|example`: the switch, no window.
    if args.get(1).map(String::as_str) == Some("--game-stats") {
        std::process::exit(gamestats::command(&args[2..]));
    }
    // `swrc-gui --sync-helper`: keeps saves in sync in the background.
    if args.get(1).map(String::as_str) == Some("--sync-helper") {
        net::helper();
    }
    // `swrc-gui --link CODE`: links with the computer showing CODE (for
    // scripts, or over SSH on a Steam Deck); `--sync-now` syncs once.
    if args.get(1).map(String::as_str) == Some("--link") {
        match net::pair_with_code(args.get(2).map(String::as_str).unwrap_or("")) {
            Ok(name) => {
                println!("Linked with {name}.");
                if let Err(e) = net::install_helper() {
                    eprintln!("The background helper didn't start: {e}");
                }
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `swrc-gui --show-code`: shows a code and waits (5 minutes) for the
    // other computer to type it.
    if args.get(1).map(String::as_str) == Some("--show-code") {
        let code = net::start_pairing();
        println!("Type this code on your other computer: {}", net::code_words(&code));
        println!("{OLDER_HOMEPORT}");
        let until = Instant::now() + Duration::from_secs(300);
        while Instant::now() < until {
            net::poll_linking();
            if let Some(name) = net::LINKED.lock().unwrap().take() {
                println!("Linked with {name}.");
                if let Err(e) = net::install_helper() {
                    eprintln!("The background helper didn't start: {e}");
                }
                return Ok(());
            }
            if let Some(words) = net::LINK_TROUBLE.lock().unwrap_or_else(|e| e.into_inner()).take() {
                eprintln!("{words}");
                std::process::exit(1);
            }
            thread::sleep(Duration::from_millis(250));
        }
        eprintln!("Nobody typed the code in time.");
        std::process::exit(1);
    }
    // `swrc-gui --let-compile on|off`: whether linked computers may compile
    // here (neither: says so).
    if args.get(1).map(String::as_str) == Some("--let-compile") {
        let set = match args.get(2).map(String::as_str) {
            Some("on") => net::set_let_compile(true),
            Some("off") => net::set_let_compile(false),
            _ => Ok(()),
        };
        if let Err(e) = set {
            eprintln!("{e}");
            std::process::exit(1);
        }
        println!("Let linked computers compile on this PC: {}", if net::let_compile() { "on" } else { "off" });
        return Ok(());
    }
    if args.get(1).map(String::as_str) == Some("--sync-now") {
        // (A computer updated and used without the window.)
        net::replace_old_helper();
        let out = net::sync_now();
        println!("reached: {:?}; missed: {:?}", out.reached, out.missed);
        if !out.old.is_empty() {
            println!("update Homeport on both to sync outside the home network: {:?}", out.old);
        }
        if let Some((words, _)) = net::in_step() {
            println!("{words}");
        }
        for n in out.notes {
            println!("{n}");
        }
        return Ok(());
    }
    // `swrc-gui --unlink NAME`: stops syncing with a linked computer.
    if args.get(1).map(String::as_str) == Some("--unlink") {
        let name = args.get(2).map(String::as_str).unwrap_or_default();
        let Some(p) = net::peers().into_iter().find(|p| p.name == name) else {
            eprintln!("No linked computer is called \"{name}\".");
            std::process::exit(1);
        };
        net::unlink(&p.id);
        println!("Unlinked from {name}.");
        return Ok(());
    }
    // `swrc-gui --sync-status`: whether the saves here are in step.
    if args.get(1).map(String::as_str) == Some("--sync-status") {
        println!("{}", net::in_step().map_or_else(|| "No computer is linked.".into(), |s| s.0));
        return Ok(());
    }
    // `swrc-gui --sync-address NAME [ADDRESS,...]`: where else to look for
    // a linked computer (a VPN's address); none: forget them.
    if args.get(1).map(String::as_str) == Some("--sync-address") {
        let name = args.get(2).map(String::as_str).unwrap_or_default();
        let kept = match net::peers().into_iter().find(|p| p.name == name) {
            Some(p) => net::set_addresses(&p.id, args.get(3).map(String::as_str).unwrap_or_default()),
            None => Err(format!("No linked computer is called \"{name}\".")),
        };
        if let Err(e) = kept {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    // `swrc-gui --move-game FOLDER LIBRARY`: moves a game as Properties >
    // Move to another drive does (Homeport closed, so it can't save the
    // old folder back).
    if args.get(1).map(String::as_str) == Some("--move-game") {
        let (Some(folder), Some(to)) = (args.get(2), args.get(3)) else {
            eprintln!("usage: swrc-gui --move-game FOLDER LIBRARY");
            std::process::exit(2);
        };
        let mut app = SwrcApp::default();
        app.load_settings();
        let from = std::path::absolute(folder).unwrap_or_else(|_| PathBuf::from(folder));
        let name = games::file_name_for(&games::name(&from));
        let mut shown = 0;
        let result = library::move_game(&from, Path::new(to), &name, &mut |done, total| {
            let pct = (done * 100).checked_div(total).unwrap_or(0);
            if pct >= shown + 10 {
                shown = pct;
                println!("{pct}% ({} of {})", library::size_text(done), library::size_text(total));
            }
        });
        match result {
            Ok(new) => {
                app.moved(&from, &new);
                println!("{}", app.move_note);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `swrc-gui --report FOLDER [--text WORDS] [--no-save] [--send | --send-save]`: makes the
    // problem report for the game in FOLDER with no window (over SSH on a
    // Steam Deck) and prints where the zip is.
    if args.get(1).map(String::as_str) == Some("--report") {
        let Some(folder) = args.get(2) else {
            eprintln!("usage: swrc-gui --report FOLDER [--text WORDS] [--no-save] [--send | --send-save]");
            std::process::exit(2);
        };
        let text = args
            .iter()
            .position(|a| a == "--text")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_default();
        let save = !args.iter().any(|a| a == "--no-save");
        let folder = std::path::absolute(folder).unwrap_or_else(|_| PathBuf::from(folder));
        match report::build(&folder, &text, "", save) {
            // --send: to the Homeport team too, as the window's button does
            // (the saves only with --send-save); prints the code.
            Ok(path) if args.iter().any(|a| a == "--send" || a == "--send-save") => {
                println!("{}", path.display());
                let with_save = args.iter().any(|a| a == "--send-save");
                let has_save = report::entries(&path).is_ok_and(|f| f.iter().any(|f| report::is_save(&f.0)));
                let sent = if has_save && !with_save { report::without_saves(&path).and_then(|z| report::send(&z)) } else { report::send(&path) };
                match sent {
                    Ok(code) => println!("Sent to the Homeport team. Your report code: {code}"),
                    Err(e) => {
                        eprintln!("Couldn't send the report. {e}");
                        std::process::exit(1);
                    }
                }
            }
            Ok(path) => println!("{}", path.display()),
            Err(e) => {
                eprintln!("Could not make the report: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // A portable copy's `Play.bat --add-to-steam` (portable.rs). What it
    // did goes in steam.txt beside this program too (the script shows it:
    // on Windows this program has no console to print to).
    if args.get(1).map(String::as_str) == Some("--add-portable-to-steam") {
        let copy = PathBuf::from(args.get(2).cloned().unwrap_or_else(|| ".".into()));
        // --key KEY (or --key=KEY): the SteamGridDB key, saved in the copy.
        let rest = args.get(3..).unwrap_or_default();
        let key = rest.iter().enumerate().find_map(|(i, a)| match a.strip_prefix("--key") {
            Some("") => Some(rest.get(i + 1).cloned().unwrap_or_default()),
            Some(k) => k.strip_prefix('=').map(str::to_owned),
            None => None,
        });
        let mut term = portable::terminal();
        let (text, ok) = match portable::add_to_steam(&copy, key.as_deref(), term.as_mut().map(|t| &mut **t as &mut dyn portable::Terminal)) {
            Ok(m) => (m, true),
            Err(e) => (format!("Could not add the game to Steam: {e}"), false),
        };
        println!("{text}");
        if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
            let _ = std::fs::write(dir.join("steam.txt"), format!("{text}\n"));
        }
        std::process::exit(if ok { 0 } else { 1 });
    }
    if args.get(1).map(String::as_str) == Some("--add-to-steam") {
        let name = args.iter().position(|a| a == "--name").and_then(|i| args.get(i + 1)).cloned();
        let mut app = SwrcApp::default();
        app.load_settings();
        // --folder <game folder>: that game; else the last one prepared.
        let folder = args
            .iter()
            .position(|a| a == "--folder")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(app.output.trim()));
        match app.add_to_steam_text(&folder, name) {
            Ok(m) => println!("{m}"),
            Err(e) => {
                eprintln!("Could not add the game to Steam: {e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // One window: a second one brings the first to the front and closes.
    // (A --launch waiting for an update has claimed it already.)
    let launching = mandatory::LAUNCH.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    if !launching
        && let instance::Start::Second(other) = instance::claim()
        && !replace_older_window(&other)
    {
        return Ok(());
    }
    // `swrc-gui --full-screen`: opens for a controller (couch.rs).
    let full = args.iter().any(|a| a == "--full-screen");
    // The window's own out of memory, noted for the next start (and what
    // the last run noted).
    let oom_last_time = note_dir().and_then(|d| lastrun::arm(&d));
    // A window with no console closes without a word when something goes
    // wrong: note what happened, to show the next time it opens.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        note_crash(&format!("{info}\n{}", std::backtrace::Backtrace::force_capture()));
        default_hook(info);
    }));
    // Profiles: made from the players of earlier versions the first time.
    let profiles = swrc_profiles::Store::load_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Homeport")
            .with_icon(std::sync::Arc::new(homeport_icon()))
            .with_inner_size([1080.0, 880.0])
            .with_min_inner_size([760.0, 560.0]),
        #[cfg(windows)]
        renderer: eframe::Renderer::Wgpu,
        #[cfg(windows)]
        wgpu_options: directx(),
        ..Default::default()
    };
    // The background helper of the version before an update.
    thread::spawn(net::replace_old_helper);
    // The graphics cards and compiler for prepare.log, looked up now.
    sysblock::warm();
    // Homeport's words in the player's language (language.rs, i18n.rs).
    language::apply();
    let result = eframe::run_native(
        "Homeport",
        options,
        Box::new(move |context| {
            look::install(&context.egui_ctx);
            instance::set_context(&context.egui_ctx);
            let mut app = SwrcApp::default();
            app.load_settings();
            app.profiles = profiles;
            if let Some(path) = crash_note_path()
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                let _ = std::fs::rename(&path, path.with_extension("seen.log"));
                app.log = format!(
                    "Homeport closed unexpectedly last time. This is what it noted; please send it to us \
                     (Discord #help or a GitHub issue), it tells us what went wrong:\n\n{}",
                    text.chars().take(6000).collect::<String>()
                );
            }
            // A Prepare Homeport closed during: what happened, and what to do.
            app.closed_last_time(oom_last_time.as_deref());
            // Full screen: asked for, as it was left, or in Steam's Game
            // Mode, where a window has no place.
            if full || app.full || game_mode() {
                let chosen = app.full;
                app.full_screen(&context.egui_ctx, true);
                // Game Mode is not a choice: the desktop opens as it was left.
                app.full = chosen || (full && !game_mode());
            }
            // What the first start and an update ask, one after the other
            // (flow.rs): where games go, what's new, game stats, Discord.
            app.plan_flow();
            app.discord_card = discordlink::card_due();
            if discordlink::local().linked {
                // Unlinked on Discord meanwhile? (Then no report carries the id.)
                let c = context.egui_ctx.clone();
                discordlink::refresh(move || c.request_repaint());
            }
            // Sessions that were cut off (the computer went down with a game open).
            for g in &app.games {
                net::settle(Path::new(g));
            }
            // Files an earlier update set aside, and a look for a new one.
            if let Ok(dir) = updater::install_dir() {
                let games: Vec<PathBuf> = app.games.iter().map(PathBuf::from).collect();
                updater::clean_up(&dir, &games);
            }
            // A required update known from the last feed read (offline), or
            // from --launch's look just now.
            app.launch = mandatory::LAUNCH.lock().unwrap_or_else(|e| e.into_inner()).clone();
            app.update_must = LAUNCH_MUST.lock().unwrap_or_else(|e| e.into_inner()).take().or_else(updater::remembered_required);
            app.check_for_updates();
            // Shader sharing is on by default since 0.4.0: said once, in
            // passing (no box to answer), with where to turn it off.
            if warmshare::notice_due() {
                app.say(warmshare::NOTICE);
                warmshare::noticed();
            }
            // Game stats: asked at its turn (flow.rs); for those who said
            // yes, what waits is sent.
            if !app.games.iter().any(|g| net::being_played(Path::new(g))) {
                thread::spawn(gamestats::send_waiting);
            }
            // A game's after-play work cut off (Steam's Exit game, a crash,
            // the power): done now (afterplay.rs).
            thread::spawn(|| afterplay::finish_left(None, false));
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = &result {
        note_crash(&format!("The window could not run: {e}"));
    }
    // Closed while a game plays: this process stays, without a window, until
    // the game has ended. Homeport can be opened again meanwhile.
    let left = LEFT.lock().unwrap_or_else(|e| e.into_inner()).take();
    if left.is_none() && *RESTART.lock().unwrap_or_else(|e| e.into_inner()) {
        // Its place is free first: the new one would only bring this one
        // to the front.
        instance::release();
        thread::sleep(Duration::from_millis(300));
        start_again();
    }
    if let Some(left) = left {
        instance::release();
        without_a_window(move || left.see_through());
    }
    // "Play anyway this time" in a game started from Steam: it starts now.
    if *mandatory::PLAY_AFTER.lock().unwrap_or_else(|e| e.into_inner())
        && let Some(folder) = mandatory::LAUNCH.lock().unwrap_or_else(|e| e.into_inner()).take()
    {
        instance::release();
        match games::launch(&folder) {
            Ok(code) => std::process::exit(code),
            Err(e) => {
                message_box("Homeport", &e);
                std::process::exit(1);
            }
        }
    }
    result
}

/// The required update `--launch` found, for the window it opens.
static LAUNCH_MUST: std::sync::Mutex<Option<updater::Release>> = std::sync::Mutex::new(None);

/// Runs `work` (long) once the window has closed, and returns when it's done.
/// On Windows the window toolkit leaves a hidden window behind on this
/// thread: its messages are answered meanwhile, so that signing out (or any
/// program that asks every window) doesn't wait for this one.
#[cfg(windows)]
fn without_a_window(work: impl FnOnce() + Send + 'static) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, EnumThreadWindows, MSG, PM_REMOVE, PeekMessageW, SW_HIDE, ShowWindow, TranslateMessage};
    unsafe extern "system" fn hide(w: HWND, _: LPARAM) -> BOOL {
        unsafe { ShowWindow(w, SW_HIDE) };
        1
    }
    let work = thread::spawn(work);
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(hide), 0) };
    while !work.is_finished() {
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(not(windows))]
fn without_a_window(work: impl FnOnce() + Send + 'static) {
    work();
}

/// DirectX 12 for the window (Cargo.toml says why). WGPU_BACKEND picks
/// another one, such as vulkan.
#[cfg(windows)]
fn directx() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::{egui_wgpu, wgpu};
    let mut setup = egui_wgpu::WgpuSetupCreateNew::default();
    setup.instance_descriptor.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
    egui_wgpu::WgpuConfiguration {
        wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Restart's command line through WMI gives back the same arguments.
    #[test]
    fn command_line_quotes_as_windows_reads_it() {
        let line = |parts: &[&str]| windows_command_line(parts.iter().map(std::ffi::OsStr::new));
        assert_eq!(line(&[r"C:\Program Files\Homeport\swrc-gui.exe"]), r#""C:\Program Files\Homeport\swrc-gui.exe""#);
        assert_eq!(line(&["a", "--full-screen"]), r#""a" "--full-screen""#);
        assert_eq!(line(&[r#"say "hi""#]), r#""say \"hi\"""#);
        assert_eq!(line(&[r"D:\games\"]), r#""D:\games\\""#);
        assert_eq!(line(&[r#"a\"b"#]), r#""a\\\"b""#);
    }

    /// The shader step's parts: counted ones in percent, one without a
    /// count or done counting and still at it with its seconds (it sat at
    /// 0% and 100% for minutes, Steam Deck, 0.4.13); a count arriving for a
    /// part that had none starts its time there; out-of-order counts from
    /// several threads don't go back.
    #[test]
    fn progress_lines_with_words_for_a_phase() {
        assert_eq!(progress_line("shaders 1 2"), Some(("shaders".into(), 1, 2)));
        assert_eq!(progress_line("shader archives 415 1313"), Some(("shader archives".into(), 415, 1313)));
        assert_eq!(progress_line("pipeline cache 0 0"), Some(("pipeline cache".into(), 0, 0)));
        assert_eq!(progress_line("compile.files 3 9"), Some(("compile.files".into(), 3, 9)));
        assert_eq!(progress_line("shaders 1"), None);
        assert_eq!(progress_line("1 2"), None);
        assert_eq!(progress_line("shaders x 2"), None);
    }

    #[test]
    fn shader_step_parts_never_look_stuck() {
        let mut p = PhaseState::new("pipelines".into(), 0, 200);
        p.report(84, 200);
        assert_eq!(p.status(), "Building the graphics pipelines: 42%");
        assert!(!p.uncounted());
        p.report(80, 200);
        assert_eq!(p.done, 84, "a smaller count from another thread");
        p.report(200, 200);
        assert!(p.uncounted());
        p.started -= Duration::from_secs(12);
        assert_eq!(p.status(), "Building the graphics pipelines… 12s");
        let mut c = PhaseState::new("pipeline cache".into(), 0, 0);
        assert_eq!(c.status(), "Saving the graphics driver's cache…");
        c.started -= Duration::from_secs(75);
        assert_eq!(c.status(), "Saving the graphics driver's cache… 1m 15s");
        let mut v = PhaseState::new("shader variants".into(), 0, 0);
        v.started -= Duration::from_secs(30);
        v.report(10, 100);
        assert!(v.started.elapsed() < Duration::from_secs(5) && v.total == 100 && v.phase == "shader variants");
        assert_eq!(v.status(), "Preparing the game's shader variants: 10%");
    }

    /// The shader step's parts, each counted to its own end, and parts
    /// without a count: one bar that only goes up, 100% once at the end.
    #[test]
    fn the_shader_step_is_one_bar() {
        let mut b = StepBar::new();
        let mut last = 0;
        let mut seen = |b: &StepBar| {
            assert!(b.percent() >= last, "{} after {last}", b.percent());
            assert!(b.percent() < 100);
            last = b.percent();
        };
        for (part, total) in [("shader archives", 1000), ("shaders", 9220), ("shader variants", 0), ("shader variants", 6619), ("shader pack", 100), ("graphics driver", 0), ("pipelines", 61785), ("pipeline cache", 0)] {
            let mut p = PhaseState::new(part.into(), 0, total);
            if total == 0 {
                p.started -= Duration::from_secs(30);
                b.tick(Some(&p));
                seen(&b);
                continue;
            }
            for i in 0..=10 {
                p.report(total * i / 10, total);
                b.tick(Some(&p));
                seen(&b);
            }
            assert!(b.status(Some(&p)).starts_with(&format!("{} — ", phase_text(part).0)), "{}", b.status(Some(&p)));
        }
        assert_eq!(last, 99);
        // A plan without the pipelines (a game that doesn't build them
        // ahead): the bar is near its end once the pack is done.
        let mut b = StepBar::new();
        b.plan(&[("graphics driver".into(), 0.0), ("pipelines".into(), 0.0), ("pipeline cache".into(), 0.0)]);
        for part in ["shader archives", "shaders", "shader variants", "shader pack"] {
            b.tick(Some(&PhaseState::new(part.into(), 1, 1)));
        }
        assert_eq!(b.percent(), 99);
        b.finish();
        assert_eq!((b.percent(), b.status(None)), (100, "Reading the game's files — 100%".to_string()));
    }

    /// The update feed is saved only when the player chose one (0.4.9): a
    /// default Homeport's settings hold none, and a chosen one is kept.
    #[test]
    fn settings_keep_only_a_chosen_update_feed() {
        let mut app = SwrcApp::default();
        let v: serde_json::Value = serde_json::from_str(&app.settings_json()).unwrap();
        assert!(v.get("update_feed").is_none(), "{v}");
        app.update_feed = updater::PAST_FEEDS[0].into();
        let v: serde_json::Value = serde_json::from_str(&app.settings_json()).unwrap();
        assert!(v.get("update_feed").is_none(), "{v}");
        app.update_feed = "https://example.org/mine/homeport-feed.json".into();
        let v: serde_json::Value = serde_json::from_str(&app.settings_json()).unwrap();
        assert_eq!(v["update_feed"], "https://example.org/mine/homeport-feed.json");
    }

    #[test]
    fn almost_done_only_near_the_end() {
        assert_eq!(time_left_text(None, 0.5), None);
        assert!(time_left_text(Some(90.0), 0.5).unwrap().contains("left"));
        // The guess counted down to nothing at 47%: not "almost done".
        assert_eq!(time_left_text(Some(0.0), 0.47).as_deref(), Some(" · taking longer than expected"));
        assert_eq!(time_left_text(Some(2.0), 0.95).as_deref(), Some(" · almost done"));
    }

    #[test]
    fn a_compile_whose_count_sits_still_says_what_it_is_doing() {
        let min = |m: u64| Duration::from_secs(m * 60);
        // No guess before three files are done (a first one said 966 min).
        assert_eq!(compile_time_left(0, Some(57_960.0), 0.01).as_deref(), Some(" · working out the time left…"));
        assert_eq!(compile_time_left(2, Some(600.0), 0.05).as_deref(), Some(" · working out the time left…"));
        assert!(compile_time_left(3, Some(600.0), 0.05).unwrap().contains("left"));
        // Just started: what compiles, nothing more.
        assert_eq!(compiling_note(Some((6, Duration::from_secs(20), false)), 0, Duration::from_secs(20)).as_deref(), Some("Compiling 6 files now"));
        // Nothing finished for 28 minutes (Arceus on a Steam Deck).
        let n = compiling_note(Some((6, min(14), false)), 0, min(28)).unwrap();
        assert!(n.starts_with("Compiling 6 files now (the longest for 14 min). "), "{n}");
        assert!(n.contains("Homeport is still working"), "{n}");
        // One file on its own after the others, 12 minutes in.
        let n = compiling_note(Some((1, min(12), true)), 240, min(12)).unwrap();
        assert!(n.starts_with("Compiling a large file on its own (12 min so far). "), "{n}");
        // Files finishing: no reassurance needed.
        assert_eq!(compiling_note(Some((4, min(2), false)), 50, min(1)).as_deref(), Some("Compiling 4 files now (the longest for 2 min)"));
        // Nothing compiling here (all on a linked PC), quiet a while.
        assert!(compiling_note(None, 10, min(5)).unwrap().contains("still working"));
        assert_eq!(compiling_note(None, 10, min(1)), None);
    }

    #[test]
    fn pc_note_says_where_the_files_are() {
        assert_eq!(pc_note(0, 0), "Your PC is ready for the next file");
        assert_eq!(pc_note(1, 0), "Your PC is compiling 1 file");
        assert_eq!(pc_note(14, 9), "Waiting for your PC: 9 files queued there, 5 compiling");
    }

    #[test]
    fn memory_note_names_the_memory() {
        assert_eq!(memory_note(1, 16), "Building fewer files at once to fit in memory (16 GB)");
        assert_eq!(memory_note(1, 0), "Building fewer files at once to fit in memory");
        assert!(memory_note(2, 16).starts_with("Memory is almost full (16 GB)"));
    }

    /// Closed during the shader step before a game: the game won't start,
    /// so its saves are free for sync again. Closed while it plays: they
    /// stay its own.
    #[test]
    fn closing_during_the_shader_step_frees_the_game() {
        let g = std::env::temp_dir().join(format!("hp_exit_{}", std::process::id()));
        std::fs::create_dir_all(&g).unwrap();
        for started in [false, true] {
            net::set_playing(&g, true);
            let mut app = SwrcApp { running: true, action: Some(Action::Play), play_target: g.clone(), ..Default::default() };
            app.job_game.store(started, Ordering::SeqCst);
            assert_eq!(app.stop_at_exit(), started);
            assert_eq!(net::playing(&g), started);
            assert_eq!(app.job_stop.load(Ordering::SeqCst), !started);
            // The job's own look before it starts the game.
            assert!(app.job_game.swap(true, Ordering::SeqCst));
        }
        let _ = std::fs::remove_dir_all(&g);
    }

    /// A game writes in last_run.log, not to a pipe of Homeport's: all of it
    /// is still read, as it's written.
    #[test]
    fn a_game_writes_in_its_log_file() {
        let g = std::env::temp_dir().join(format!("hp_runlog_{}", std::process::id()));
        std::fs::create_dir_all(&g).unwrap();
        let (shell, args) = if cfg!(windows) { ("cmd", ["/C", "echo one&echo two 1>&2&echo @progress shaders 1 2"]) } else { ("sh", ["-c", "echo one; echo two >&2; echo @progress shaders 1 2"]) };
        let args: Vec<OsString> = args.iter().map(Into::into).collect();
        for play in [Some(g.as_path()), None] {
            let (tx, rx) = mpsc::channel();
            assert!(run_step(Path::new(shell), &args, play, &[], &tx, &Mutex::new(None)).unwrap().success());
            drop(tx);
            let (mut lines, mut progress) = (Vec::new(), 0);
            for e in rx {
                match e {
                    JobEvent::Line(l) => lines.push(l.trim().to_owned()),
                    JobEvent::Progress { done: 1, total: 2, .. } => progress += 1,
                    _ => {}
                }
            }
            lines.sort();
            assert_eq!((lines, progress), (vec!["one".to_owned(), "two".to_owned()], 1), "{play:?}");
        }
        assert!(std::fs::read_to_string(g.join("last_run.log")).unwrap().starts_with("one"));
        let _ = std::fs::remove_dir_all(&g);
    }

    /// The minutes of the shader step aren't time played.
    #[test]
    fn time_played_starts_with_the_game() {
        let mut app = SwrcApp { running: true, action: Some(Action::Play), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        app.receiver = Some(rx);
        let start = app.job_started;
        let at = start + Duration::from_secs(300);
        for (name, want) in [("shaders", start), ("run", at)] {
            tx.send(JobEvent::Step { index: 0, count: 2, name: name.into(), at }).unwrap();
            app.poll(&egui::Context::default());
            assert_eq!(app.job_started, want, "{name}");
        }
    }

    /// A library that moved (its folder renamed) is found again: from the
    /// library folder at start, or by "Add a prepared game…" on the folder.
    #[test]
    fn moved_library_is_found_again() {
        let t = std::env::temp_dir().join(format!("swrc-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let new_lib = t.join("New").join("games");
        for g in ["GameA", "GameB"] {
            let m = games::module_path(&new_lib.join(g));
            std::fs::create_dir_all(m.parent().unwrap()).unwrap();
            std::fs::write(&m, b"x").unwrap();
        }
        std::fs::create_dir_all(new_lib.join("NotPrepared")).unwrap();
        let old_a = t.join("Old").join("games").join("GameA").display().to_string();
        let new_a = std::path::absolute(new_lib.join("GameA")).unwrap();
        let new_b = std::path::absolute(new_lib.join("GameB")).unwrap();

        // At start, with the library folder pointing at the new place.
        let mut app = SwrcApp::default();
        app.saved_at = Instant::now() + Duration::from_secs(3600);
        app.games = vec![old_a.clone()];
        app.games_root = new_lib.display().to_string();
        app.find_library_games();
        let listed: Vec<PathBuf> = app.games.iter().map(PathBuf::from).collect();
        assert_eq!(listed, vec![new_a.clone(), new_b.clone()]);

        // By the button, on the library folder; then again: nothing new.
        let mut app = SwrcApp::default();
        app.saved_at = Instant::now() + Duration::from_secs(3600);
        app.games = vec![old_a];
        app.add_prepared_games(new_lib.clone());
        assert_eq!(app.games.iter().map(PathBuf::from).collect::<Vec<_>>(), vec![new_a.clone(), new_b]);
        assert!(app.game_note.contains("2 prepared games"), "{}", app.game_note);
        app.add_prepared_games(new_a);
        assert!(app.game_note.contains("already"), "{}", app.game_note);
        app.add_prepared_games(new_lib.join("NotPrepared"));
        assert!(app.game_note.starts_with("No prepared game"), "{}", app.game_note);
        let _ = std::fs::remove_dir_all(&t);
    }

    /// A saved library folder that is gone, with none beside Homeport (a
    /// new copy of Homeport reading the settings of one whose games folder
    /// was deleted): it is not made again unasked. New games go beside
    /// Homeport, the drive picker asks, and the chosen game's folder
    /// follows the answer.
    #[test]
    fn a_deleted_library_isnt_made_again() {
        let t = std::env::temp_dir().join(format!("swrc-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        let old = t.join("Old").join("games");
        let nsp = t.join("Some Game.nsp");
        std::fs::write(&nsp, b"PFS0").unwrap();
        let beside = t.join("Homeport").join("games");
        BESIDE_FOR_TEST.with(|b| *b.borrow_mut() = Some(beside.clone()));
        let ctx = egui::Context::default();
        look::install(&ctx);

        let mut app = SwrcApp::default();
        app.saved_at = Instant::now() + Duration::from_secs(3600);
        app.library_chosen = true;
        app.games_root = old.display().to_string();
        // Chosen, never made (a drive picked, nothing prepared yet): Prepare
        // makes it, nothing to ask.
        assert!(!app.library_missing() && app.library_pick.is_none());
        assert_eq!(Path::new(&app.games_root), old);
        // It had a game in it.
        app.games = vec![old.join("Other Game").display().to_string()];
        app.nsp = nsp.display().to_string();
        app.output = old.join("Some Game").display().to_string();
        app.find_library_games();
        assert!(!old.exists() && !t.join("Old").exists());
        assert_eq!(app.library_gone.as_deref(), Some(old.display().to_string().as_str()));
        assert_eq!(Path::new(&app.games_root), beside);
        assert_eq!(Path::new(&app.output), beside.join("Some Game"));
        assert!(app.library_pick.as_ref().is_some_and(|p| p.purpose == PickFor::Library));
        // Nothing made by asking, either.
        let _ = ctx.run(Default::default(), |ctx| app.library_pick_window(ctx));
        assert!(app.library_pick.is_some() && !old.exists() && !beside.exists());

        // Another folder chosen: the game goes there.
        let new = t.join("New");
        app.picked_library = Some(new.clone());
        let _ = ctx.run(Default::default(), |ctx| app.library_pick_window(ctx));
        assert!(app.library_pick.is_none() && app.library_gone.is_none());
        assert_eq!(Path::new(&app.games_root), new);
        assert_eq!(Path::new(&app.output), new.join("Some Game"));
        assert!(!old.exists() && !beside.exists());

        // "Make the old folder again": made then, because it was asked for.
        app.games_root = old.display().to_string();
        app.games.clear();
        app.library_seen = old.display().to_string();
        assert!(app.library_missing());
        assert!(!old.exists());
        app.picked_library = Some(old.clone());
        let _ = ctx.run(Default::default(), |ctx| app.library_pick_window(ctx));
        assert!(old.is_dir());
        assert_eq!(Path::new(&app.games_root), old);
        // There now: nothing to ask.
        assert!(!app.library_missing() && app.library_pick.is_none());

        // A first run (the folder beside Homeport, not made yet) asks nothing.
        let mut app = SwrcApp::default();
        app.saved_at = Instant::now() + Duration::from_secs(3600);
        app.find_library_games();
        assert!(app.library_gone.is_none() && app.library_pick.is_none());
        assert_eq!(Path::new(&app.games_root), beside);
        let _ = std::fs::remove_dir_all(&t);
    }

    /// The window drawn without a window (pictures.rs), driven by clicks
    /// on its widgets found by their words, as a player would.
    #[cfg(windows)]
    struct Drive {
        stage: pictures::Stage,
        out: PathBuf,
    }

    #[cfg(windows)]
    impl Drive {
        fn new(size: (u32, u32)) -> Drive {
            let stage = pictures::Stage::new(size, 1.0);
            look::install(&stage.ctx);
            stage.ctx.enable_accesskit();
            let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
            Drive { stage, out }
        }

        fn frames(&mut self, app: &mut SwrcApp, n: usize) {
            for _ in 0..n {
                let keys = std::mem::take(&mut app.couch.keys);
                self.stage.frame(keys, false, &mut |ctx| app.frame(ctx));
            }
        }

        /// Clicks the widget labelled `label` (the one in line with the
        /// widget labelled `row`, when given).
        fn click(&mut self, app: &mut SwrcApp, label: &str, row: Option<&str>) {
            let at = self.reveal(app, label, row);
            for events in pictures::Stage::click_events(at.center()) {
                self.stage.frame(events, false, &mut |ctx| app.frame(ctx));
            }
            self.frames(app, 3);
        }

        /// Scrolls the widget labelled `label` into sight, as a player would.
        fn reveal(&mut self, app: &mut SwrcApp, label: &str, row: Option<&str>) -> egui::Rect {
            self.frames(app, 3);
            let (w, h) = self.stage.size();
            let mut at = None;
            // Scrolled into sight first, as a player would.
            for _ in 0..30 {
                let y = row.and_then(|r| self.stage.find(r, None)).map(|r| r.center().y);
                let Some(r) = self.stage.find(label, y) else { break };
                let off = if r.center().y > h as f32 - 30.0 {
                    300.0
                } else if r.center().y < 30.0 {
                    -300.0
                } else {
                    at = Some(r);
                    break;
                };
                // Over the page (or a window), not the list on the left.
                self.scroll(app, egui::pos2(r.center().x.clamp(w as f32 * 0.5, w as f32 - 40.0), h as f32 / 2.0), off);
            }
            at.unwrap_or_else(|| panic!("no {label:?} to click; there are {:?}", self.stage.nodes.iter().map(|n| &n.0).collect::<Vec<_>>()))
        }

        /// Turns the mouse wheel over the page (down: positive).
        fn scroll(&mut self, app: &mut SwrcApp, at: egui::Pos2, down: f32) {
            for _ in 0..10 {
                let e = vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -down / 10.0), modifiers: Default::default() },
                ];
                self.stage.frame(e, false, &mut |ctx| app.frame(ctx));
            }
            self.frames(app, 20);
        }

        fn shot(&mut self, app: &mut SwrcApp, name: &str) {
            self.frames(app, 30);
            let p = self.stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
            let path = self.out.join(format!("{name}.png"));
            p.save(&path).unwrap();
            println!("picture: {}", path.display());
        }

        /// Frames (about 20 a second) until `done`, or false after `secs`.
        fn wait(&mut self, app: &mut SwrcApp, secs: u64, done: impl Fn(&SwrcApp) -> bool) -> bool {
            let until = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < until {
                if done(app) {
                    return true;
                }
                self.frames(app, 1);
                std::thread::sleep(Duration::from_millis(50));
            }
            done(app)
        }
    }

    /// Run by hand (HOMEPORT_PICTURES=folder): step 4 with a folder of two
    /// saves chosen, then one clicked, as a player does.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn pictures_of_the_save_step() {
        let root = std::env::temp_dir().join(format!("homeport_save_step_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("Animal Crossing");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("meta.json"), r#"{"title_id": "01006F8002326000"}"#).unwrap();
        for (who, what) in [("Player - 2026.11.01 @ 10.00.00", "one"), ("Player - 2026.12.01 @ 10.00.00", "two")] {
            let d = root.join("JKSV").join("Animal Crossing_ New Horizons").join(who);
            std::fs::create_dir_all(d.join("Villager0")).unwrap();
            std::fs::write(d.join("main.dat"), what).unwrap();
            std::fs::write(d.join("mainHeader.dat"), b"h").unwrap();
            std::fs::write(d.join("Villager0").join("personal.dat"), b"me").unwrap();
        }
        let mut d = Drive::new((1280, 900));
        let mut app = SwrcApp::default();
        app.library_chosen = true;
        app.page = Page::SetUp;
        app.guide = None;
        app.output = out.display().to_string();
        d.frames(&mut app, 5);
        d.reveal(&mut app, "Choose a save (folder or .zip)…", None);
        d.shot(&mut app, "save_step_empty");
        app.pick_save(&root.join("JKSV"));
        d.reveal(&mut app, "Choose a save (folder or .zip)…", None);
        d.shot(&mut app, "save_step_two_found");
        let first = saveimport::label(&app.found_saves[0].0);
        d.click(&mut app, &first, None);
        assert!(app.save_note.starts_with("Imported 3 save file(s)"), "{}", app.save_note);
        d.reveal(&mut app, "Choose a save (folder or .zip)…", None);
        d.shot(&mut app, "save_step_imported");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    fn test_game(app: &SwrcApp, ends: &str) -> PathBuf {
        app.games.iter().map(PathBuf::from).find(|g| g.ends_with(ends)).unwrap_or_else(|| panic!("no game folder {ends}"))
    }

    /// Run by hand, with APPDATA on a test folder and swrc
    /// beside the test program: the log while a game prepares, at the
    /// window's first size and a Steam Deck's. HOMEPORT_TAG names the
    /// pictures (before / after a change).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn log_while_preparing() {
        let tag = std::env::var("HOMEPORT_TAG").unwrap_or_else(|_| "now".into());
        let mut d = Drive::new((1080, 880));
        let mut app = SwrcApp::default();
        app.load_settings();
        let game = test_game(&app, "Links Awakening");
        app.carry_out(&d.stage.ctx.clone(), couch::Do::SetUp(game));
        app.guide = None;
        // The console firmware chosen in the settings is looked at every few seconds.
        assert!(d.wait(&mut app, 10, |a| a.prepare_blockers().is_empty()));
        d.click(&mut app, "Prepare game", None);
        assert!(app.running, "{}", app.log);
        // Some way into its extraction, with a log to read.
        d.wait(&mut app, 240, |a| a.log.lines().count() > 60 || !a.running);
        assert!(app.running, "{}", app.log);
        d.scroll(&mut app, egui::pos2(700.0, 500.0), 5000.0);
        d.click(&mut app, "Show log", None);
        for (w, h) in [(1080, 880), (1280, 800)] {
            d.stage.set_size((w, h));
            d.scroll(&mut app, egui::pos2(w as f32 - 300.0, h as f32 / 2.0), 5000.0);
            d.shot(&mut app, &format!("log_{tag}_{w}x{h}"));
        }
        app.job_stop.store(true, Ordering::SeqCst);
        if let Some(pid) = *app.job_child.lock().unwrap() {
            stop_process_tree(pid);
        }
        assert!(d.wait(&mut app, 60, |a| !a.running));
    }

    /// Run by hand, with APPDATA on a copy of the settings: the tick box
    /// moves the settings beside Homeport and back (HOMEPORT_PICTURES=folder).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn portable_tick_box_for_real() {
        let mut d = Drive::new((1080, 880));
        let mut app = SwrcApp::default();
        app.load_settings();
        let game = app.games.iter().map(PathBuf::from).find(|g| games::is_prepared(g)).expect("a prepared game");
        app.carry_out(&d.stage.ctx.clone(), couch::Do::SetUp(game));
        app.guide = None;
        let user = swrc_profiles::user_config_dir().unwrap();
        assert!(swrc_profiles::portable_dir().is_none());
        let label = "Keep Homeport's settings in its own folder";
        d.click(&mut app, label, None);
        let here = swrc_profiles::portable_dir().expect("settings beside Homeport");
        assert!(here.join("homeport.json").is_file() && here.join("input.toml").is_file());
        assert_eq!(settings_path().unwrap(), here.join("homeport.json"));
        if std::env::var_os("HOMEPORT_PICTURES").is_some() {
            d.shot(&mut app, "portable_on");
        }
        d.click(&mut app, label, None);
        assert!(swrc_profiles::portable_dir().is_none() && !here.exists());
        assert_eq!(settings_path().unwrap(), user.join("homeport.json"));
        assert!(app.game_note.is_empty(), "{}", app.game_note);
    }

    /// Run by hand, like prepare_queue_for_real (after it): Cancel all stops
    /// the game being prepared (swrc and its compilers) and empties the queue.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn cancel_all_for_real() {
        let mut d = Drive::new((1080, 880));
        let ctx = d.stage.ctx.clone();
        let mut app = SwrcApp::default();
        app.load_settings();
        let real = test_game(&app, "Links Awakening");
        let golf = test_game(&app, "Mario Golf broken copy");
        app.carry_out(&ctx, couch::Do::SetUp(real.clone()));
        app.guide = None;
        app.carry_out(&ctx, couch::Do::Queue(real.clone()));
        app.carry_out(&ctx, couch::Do::Queue(golf.clone()));
        assert!(d.wait(&mut app, 30, |a| a.running && a.job_folder == real), "{}", app.log);
        // Into its recompiling, with swrc running.
        assert!(d.wait(&mut app, 600, |a| a.step.2 == "Recompile" || !a.running), "{}", app.log);
        let pid = app.job_child.lock().unwrap().expect("swrc running");
        d.click(&mut app, "Cancel all", None);
        assert!(d.wait(&mut app, 60, |a| !a.running), "{}", app.log);
        d.frames(&mut app, 30);
        assert!(!app.queue.busy());
        assert_eq!(app.queue.counts(), "0 ready, 1 stopped");
        assert!(app.error_notice.is_none(), "Cancel all isn't an error");
        assert!(app.log.contains("you pressed Cancel"), "{}", app.log);
        let alive = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
        assert!(!String::from_utf8_lossy(&alive.stdout).contains(&pid.to_string()), "swrc still running");
        d.scroll(&mut app, egui::pos2(700.0, 400.0), -5000.0);
        d.shot(&mut app, "q8_cancelled");
    }

    /// Run by hand, with APPDATA on a test folder (with a setup.py
    /// there) and swrc beside the test program: several games prepared one
    /// after another, for real. A broken copy fails, a game whose file went
    /// missing is skipped, a game Homeport doesn't support is refused, one
    /// game really prepares, one is taken off the queue.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn prepare_queue_for_real() {
        let mut d = Drive::new((1080, 880));
        let ctx = d.stage.ctx.clone();
        let mut app = SwrcApp::default();
        app.load_settings();
        let real = test_game(&app, "Links Awakening");
        let missing = test_game(&app, "Kirby test copy");
        let (shield, golf) = (test_game(&app, "Shield broken copy"), test_game(&app, "Mario Golf broken copy"));
        app.carry_out(&ctx, couch::Do::SetUp(real.clone()));
        app.guide = None;
        assert!(d.wait(&mut app, 10, |a| a.prepare_blockers().is_empty()));
        d.click(&mut app, "Prepare several…", None);
        // All ticked; these two are added later, while the others prepare.
        d.click(&mut app, "Shield broken copy", None);
        d.click(&mut app, "Mario Golf broken copy", None);
        d.shot(&mut app, "q1_choose_several");
        d.click(&mut app, "Prepare 4 games", None);
        // A game Homeport doesn't support is refused at once, with why (the
        // test folder needs one: it had Groove Coaster, supported since).
        assert!(app.several_note.contains("isn't supported"), "{}", app.several_note);
        d.shot(&mut app, "q2_refused_unsupported");
        app.several = None;
        // The file of a game waiting its turn goes missing.
        let gone = games::GameFile::read(&missing).unwrap().nsp;
        std::fs::remove_file(&gone).unwrap();
        // The broken copy fails in its extraction; the error shows as ever.
        assert!(d.wait(&mut app, 600, |a| a.error_notice.is_some()), "{}", app.log);
        d.shot(&mut app, "q3_failed_error");
        app.error_notice = None;
        app.problem = None;
        assert!(d.wait(&mut app, 60, |a| a.running && a.job_folder == real), "{}", app.log);
        assert!(matches!(&app.queue.done[..], [(_, queue::Outcome::Failed(_)), (_, queue::Outcome::Skipped(_))]), "{:?}", app.queue.done);
        // While it prepares: Add to queue on another game's page, and Prepare
        // after this one from a game's menu.
        app.carry_out(&ctx, couch::Do::SetUp(shield.clone()));
        app.guide = None;
        d.reveal(&mut app, "Add to queue", None);
        d.shot(&mut app, "q4_add_to_queue_offer");
        d.click(&mut app, "Add to queue", None);
        app.carry_out(&ctx, couch::Do::Queue(golf.clone()));
        assert_eq!(app.queue.waiting.len(), 2);
        app.carry_out(&ctx, couch::Do::SetUp(real.clone()));
        app.guide = None;
        d.scroll(&mut app, egui::pos2(700.0, 400.0), -5000.0);
        d.shot(&mut app, "q5_running_and_waiting");
        d.click(&mut app, "Remove", Some("Mario Golf broken copy"));
        assert_eq!(app.queue.waiting.iter().map(|i| &i.folder).collect::<Vec<_>>(), [&shield]);
        d.shot(&mut app, "q6_after_remove");
        // Several hours at most; one after another.
        let done = d.wait(&mut app, 4 * 3600, |a| !a.queue.busy());
        assert!(done, "{}", app.log);
        app.error_notice = None;
        app.problem = None;
        d.shot(&mut app, "q7_all_done");
        println!("summary: {}", app.queue.summary());
        assert!(games::is_prepared(&real), "{}", app.log);
        assert!(matches!(app.queue.done.last(), Some((_, queue::Outcome::Failed(_)))));
        d.stage.set_size((1280, 800));
        d.shot(&mut app, "q7_all_done_1280x800");
        d.click(&mut app, "OK", None);
        assert!(app.queue.is_empty());
    }

    /// Right-clicking a pair's block offers both games to play, and each
    /// game's own menu.
    #[test]
    fn pair_block_menu() {
        fn texts(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect().center())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let root = std::env::temp_dir().join(format!("hp_menu_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut app = SwrcApp::default();
        for (name, tid) in [("Scarlet game", "0100a3d008c5c000"), ("Violet game", "01008f6008c5e000")] {
            let dir = root.join(name);
            std::fs::create_dir_all(dir.join("recomp")).unwrap();
            std::fs::write(dir.join("meta.json"), format!(r#"{{"title_id": "{tid}"}}"#)).unwrap();
            for m in ["game.dll", "game.so"] {
                std::fs::write(dir.join("recomp").join(m), b"x").unwrap();
            }
            app.games.push(dir.display().to_string());
        }
        assert!(games::is_prepared(&root.join("Violet game")));
        let ctx = egui::Context::default();
        look::install(&ctx);
        let mut time = 0.0;
        let mut frame = |app: &mut SwrcApp, events: Vec<egui::Event>| {
            time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 1200.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::SidePanel::left("games").default_width(220.0).show(ctx, |ui| app.library(ui));
            });
            let mut all = Vec::new();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
            all
        };
        let press = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
        frame(&mut app, vec![]);
        let shown = frame(&mut app, vec![]);
        let find = |shown: &[(String, egui::Pos2)], t: &str| shown.iter().find(|(s, _)| s == t).map(|(_, p)| *p);
        let at = find(&shown, "Scarlet / Violet").expect("one block for both");
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Secondary, true)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Secondary, false)]);
        frame(&mut app, vec![]);
        let menu = frame(&mut app, vec![]);
        for t in ["Play Pokémon Scarlet (version 1.0)", "Play Pokémon Violet (version 1.0)", "Pokémon Scarlet", "Pokémon Violet"] {
            assert!(find(&menu, t).is_some(), "{t} not in {menu:?}");
        }
        // One game's own menu.
        let at = find(&menu, "Pokémon Violet").unwrap();
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Primary, true)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Primary, false)]);
        frame(&mut app, vec![]);
        let sub = frame(&mut app, vec![]);
        let at = find(&sub, "Properties").expect("the game's own menu");
        frame(&mut app, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Primary, true)]);
        frame(&mut app, vec![press(at, egui::PointerButton::Primary, false)]);
        assert_eq!(app.properties, Some(root.join("Violet game")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Run by hand, with APPDATA on a test folder that has a game and a
    /// linked computer: the sync and hosting parts (HOMEPORT_PICTURES=folder).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn pictures_of_sync_and_hosting() {
        let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let mut stage = pictures::Stage::new((1280, 800), 1.0);
        look::install(&stage.ctx);
        let mut app = SwrcApp::default();
        app.load_settings();
        let game = PathBuf::from(app.games.first().expect("a game"));
        app.shown = Some(game.clone());
        let mut shot = |app: &mut SwrcApp, name: &str, clicks: &[egui::Pos2]| {
            for _ in 0..60 {
                stage.frame(vec![], false, &mut |ctx| app.frame(ctx));
            }
            for pos in clicks {
                let press = |pressed| egui::Event::PointerButton { pos: *pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                for e in [egui::Event::PointerMoved(*pos), press(true), press(false)] {
                    stage.frame(vec![e], false, &mut |ctx| app.frame(ctx));
                }
                for _ in 0..60 {
                    stage.frame(vec![], false, &mut |ctx| app.frame(ctx));
                }
            }
            let p = stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
            p.save(out.join(format!("{name}.png"))).unwrap();
        };
        // Where to click, to open a part: HOMEPORT_CLICK=x,y.
        let click = std::env::var("HOMEPORT_CLICK").ok().and_then(|c| {
            let (x, y) = c.split_once(',')?;
            Some(egui::pos2(x.parse().ok()?, y.parse().ok()?))
        });
        shot(&mut app, "sync_panel", &[]);
        app.manage_saves(game);
        shot(&mut app, "sync_saves", click.as_slice());
        app.picker = None;
        app.online_open = true;
        for (name, address, vpn) in [("host_wifi", "", None), ("host_vpn_offer", "", Some([100, 101, 1, 10])), ("host_public", "203.0.113.5", None)] {
            app.online_mode = online::Mode::Host { address: address.into() };
            app.online_vpn = vpn.map(Into::into);
            shot(&mut app, name, if name == "host_wifi" { &[] } else { click.as_slice() });
        }
        app.online_open = false;
        app.link_open = true;
        shot(&mut app, "link", &[]);
        app.link_code = Some("12345678".into());
        shot(&mut app, "link_code", &[]);
        (app.link_open, app.link_code) = (false, None);
        let ctx = stage.ctx.clone();
        app.full_screen(&ctx, true);
        for key in [egui::Key::ArrowLeft, egui::Key::F1] {
            let e = |pressed| egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
            stage.frame(vec![e(true), e(false)], false, &mut |ctx| app.frame(ctx));
        }
        for _ in 0..200 {
            let keys = std::mem::take(&mut app.couch.keys);
            stage.frame(keys, false, &mut |ctx| app.frame(ctx));
        }
        stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap().save(out.join("full_menu.png")).unwrap();
    }

    /// Run by hand, with APPDATA on a test folder whose first game is really
    /// prepared, and swrc (and runtimes/) beside the test program: Play from
    /// the window, and what it makes of how the game ended.
    #[test]
    #[ignore]
    fn plays_the_first_game() {
        let mut app = SwrcApp::default();
        app.load_settings();
        let game = PathBuf::from(app.games.first().expect("a game"));
        app.play(game.clone());
        assert!(app.running, "{}", app.log);
        let ctx = egui::Context::default();
        while app.running {
            app.poll(&ctx);
            thread::sleep(Duration::from_millis(100));
        }
        let said = app.said.as_ref().map(|s| &s.0);
        let seen = format!("with {}; said {said:?}; offer {:?}; stays on {:?}", app.playing_with, app.offer, runtimes::stays_on(&game));
        println!("{seen}");
        let _ = std::fs::write(game.join("window_run.txt"), format!("{seen}\n{}", app.log));
    }

    /// Run by hand, with APPDATA on a test folder whose first game is
    /// prepared (and versions in runtimes/ beside the test program): the
    /// choice of a version, and the offer after a crash
    /// (HOMEPORT_PICTURES=folder).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn pictures_of_versions() {
        use couch::Do;
        let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let mut stage = pictures::Stage::new((1280, 800), 1.0);
        look::install(&stage.ctx);
        let mut app = SwrcApp::default();
        app.load_settings();
        let game = PathBuf::from(app.games.first().expect("a game"));
        let older = runtimes::choices(&game).pop().expect("a kept version").version;
        let note = game.join("homeport_runtime.json");
        let stopped = serde_json::json!({ "worked": older, "offer": older }).to_string();
        std::fs::write(&note, &stopped).unwrap();
        let ctx = stage.ctx.clone();
        let mut shot = |app: &mut SwrcApp, name: &str| {
            for _ in 0..200 {
                stage.frame(std::mem::take(&mut app.couch.keys), false, &mut |ctx| app.frame(ctx));
            }
            let p = stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
            p.save(out.join(format!("{name}.png"))).unwrap();
        };
        app.shown = Some(game.clone());
        shot(&mut app, "window_offer");
        assert!(app.offer.is_some());
        app.carry_out(&ctx, Do::UseVersion(game.clone(), older.clone()));
        assert!(app.offer.is_none() && runtimes::stays_on(&game) == older);
        shot(&mut app, "window_stays");
        app.said = None;
        app.carry_out(&ctx, Do::Versions(game.clone()));
        shot(&mut app, "window_versions");
        app.versions = None;
        app.full_screen(&ctx, true);
        std::fs::write(&note, &stopped).unwrap();
        shot(&mut app, "full_offer");
        app.couch.menus.clear();
        app.carry_out(&ctx, Do::UseVersion(game.clone(), older.clone()));
        shot(&mut app, "full_stays");
        app.carry_out(&ctx, Do::Versions(game.clone()));
        shot(&mut app, "full_versions");
        app.couch.menus.clear();
        app.carry_out(&ctx, Do::UseVersion(game.clone(), None));
        shot(&mut app, "full_newest");
        assert_eq!(runtimes::stays_on(&game), None);
    }

    /// Run by hand (HOMEPORT_PICTURES=folder): full screen while the shader
    /// step runs before a play, at a counted part and at one without a count.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn pictures_of_the_shader_step_in_full_screen() {
        let mut d = Drive::new((1280, 800));
        let mut app = SwrcApp::default();
        app.couch.on = true;
        app.running = true;
        app.action = Some(Action::Play);
        app.play_target = d.out.join("Mario Tennis Aces");
        app.step = (0, 2, REFRESHING_SHADERS.to_owned());
        // The step's one bar, with the parts before the one at hand done.
        let bar = |p: &PhaseState| {
            let mut b = StepBar::new();
            for part in ["shader archives", "shaders", "shader variants", "shader pack", "graphics driver", "pipelines", "pipeline cache"] {
                if part == p.phase {
                    break;
                }
                b.tick(Some(&PhaseState::new(part.into(), 1, 1)));
            }
            b.tick(Some(p));
            b
        };
        let mut p = PhaseState::new("pipelines".into(), 0, 1000);
        p.report(440, 1000);
        app.shader_bar = Some(bar(&p));
        app.phase = Some(p);
        d.shot(&mut app, "couch_shader_step_counted");
        let mut c = PhaseState::new("pipeline cache".into(), 0, 0);
        c.started -= Duration::from_secs(12);
        app.shader_bar = Some(bar(&c));
        app.phase = Some(c);
        d.shot(&mut app, "couch_shader_step_saving");
    }

    /// Run by hand: Prepare's Shaders step as its progress panel shows it
    /// (HOMEPORT_PICTURES=folder), one bar for all of the step's parts.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn picture_of_prepares_shader_step() {
        let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let mut app = SwrcApp::default();
        app.running = true;
        app.action = Some(Action::Prepare);
        app.step = (4, 6, "Shaders".to_owned());
        app.job_started -= Duration::from_secs(95);
        let mut b = StepBar::new();
        for part in ["shader archives", "shaders"] {
            b.tick(Some(&PhaseState::new(part.into(), 1, 1)));
        }
        let mut v = PhaseState::new("shader variants".into(), 0, 1000);
        v.report(600, 1000);
        b.tick(Some(&v));
        app.shader_bar = Some(b);
        app.phase = Some(v);
        let mut stage = crate::pictures::Stage::new((720, 140), 1.0);
        look::install(&stage.ctx);
        let mut draw = |ctx: &egui::Context| {
            egui::CentralPanel::default().show(ctx, |ui| app.progress_bar(ui));
        };
        for _ in 0..5 {
            stage.frame(vec![], false, &mut draw);
        }
        stage.frame(vec![], true, &mut draw).1.unwrap().save(out.join("prepare_shader_step.png")).unwrap();
    }

    /// Run by hand, with APPDATA on a test folder: the 0.4.9 diagnostics
    /// screens (HOMEPORT_PICTURES=folder): the error window with its
    /// support code, the log to send and the sent line, and the Prepare
    /// card after the same failure twice.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn pictures_of_diagnostics() {
        let mut d = Drive::new((1280, 800));
        let ctx = d.stage.ctx.clone();
        let game = d.out.join("game");
        let _ = std::fs::remove_dir_all(&game);
        std::fs::create_dir_all(&game).unwrap();
        let dump = game.join("Animal Crossing.nsp");
        std::fs::write(&dump, b"dump").unwrap();
        let mut app = SwrcApp::default();
        // A Build Tools install that failed (A13), as prepare.log has it.
        app.log = "── C compiler ──\nInstalling Microsoft's C++ Build Tools (once, 10 to 20 minutes, needs the internet). Windows will ask you to allow it.\nBuild Tools installer exit code: 1602 (0x00000642)\nThe installer's log dd_setup_20261226101010_errors.log, its last 2 lines:\n  | [1a2c:0001][2026-12-26T10:10:10] Error 0x80070642: User cancelled installation.\n  | [1a2c:0001][2026-12-26T10:10:10] Exit code: 0x642\nerror: Homeport couldn't install Microsoft's C++ Build Tools: the installer stopped (exit code 1602).\n".into();
        app.output = game.display().to_string();
        app.nsp = dump.display().to_string();
        app.show_error("C compiler", Some(1), "");
        app.error_notice.as_mut().unwrap().support = "K7Q2MX".into();
        d.shot(&mut app, "error_window_support_code");
        let block = swrc_profiles::sysinfo::block(&swrc_profiles::sysinfo::here(updater::VERSION, Some(&game)));
        let n = app.error_notice.as_mut().unwrap();
        n.log_preview = Some(gamestats::log_to_send(&n.full_log, &n.support, Some(&block)));
        d.shot(&mut app, "error_window_send_log_preview");
        let n = app.error_notice.as_mut().unwrap();
        n.log_preview = None;
        n.log_sent = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(Ok(())))));
        d.shot(&mut app, "error_window_log_sent");
        // The same failure twice with the same files (A15).
        app.action = Some(Action::Prepare);
        app.job_folder = game.clone();
        app.failed_again();
        app.failed_again();
        let steps = app.error_notice.as_ref().unwrap().advice.steps.clone();
        assert!(!steps.iter().any(|s| s.starts_with("Press Prepare game again") || s.starts_with("Then press Prepare game again")), "{steps:?}");
        d.shot(&mut app, "error_window_second_time");
        let n = app.error_notice.take().unwrap();
        app.action = None;
        app.carry_out(&ctx, couch::Do::AddGame);
        app.nsp = dump.display().to_string();
        d.frames(&mut app, 10);
        // The game's folder comes from the library and the dump's name.
        let folder = PathBuf::from(app.output.trim());
        std::fs::create_dir_all(&folder).unwrap();
        let files = app.prepare_files();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        for _ in 0..2 {
            repeat::failed(&folder, &repeat::key(&n.reason, &files), &n.advice);
        }
        app.again = None;
        d.reveal(&mut app, "I've done these steps", None);
        d.shot(&mut app, "prepare_card_steps_only");
        d.click(&mut app, "I've done these steps", None);
        assert!(!folder.join(repeat::FILE).exists());
        d.shot(&mut app, "prepare_card_back");
    }

    /// Discord is always in full screen's menu: its page links Homeport to
    /// a Discord account, and opens the build's invite or the permanent one.
    #[test]
    fn discord_is_in_the_menu_and_has_an_invite() {
        let mut app = SwrcApp::default();
        app.press_in_dialog(&egui::Context::default(), pad::Nav::Menu, false);
        assert!(app.couch.menus.last().unwrap().items.iter().any(|i| i.label == "Discord"));
        assert!(discord::invite().starts_with("https://discord.gg/"));
        assert_eq!(discord::invite(), discord::address().unwrap_or(discord::INVITE));
    }

    /// Run by hand, with APPDATA on a test folder: pictures of every screen
    /// (HOMEPORT_PICTURES=folder), and how often each wants drawing at rest.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn pictures_of_every_screen() {
        use couch::{Do, Screen};
        use pad::{Kind, Nav};
        let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let only = std::env::var("HOMEPORT_ONLY").unwrap_or_default();
        for (w, h) in [(1280u32, 800u32), (1920, 1080)] {
            let mut stage = pictures::Stage::new((w, h), 1.0);
            look::install(&stage.ctx);
            let mut app = SwrcApp::default();
            app.load_settings();
            let fresh = |app: &mut SwrcApp| {
                app.page = Page::Game;
                app.couch.menus.clear();
                app.couch.screen = Screen::Home;
                (app.picker, app.properties, app.guide) = (None, None, None);
                (app.link_open, app.online_open, app.profiles_open) = (false, false, false);
            };
            let shot = |stage: &mut pictures::Stage, app: &mut SwrcApp, name: &str| {
                for _ in 0..200 {
                    let keys = std::mem::take(&mut app.couch.keys);
                    stage.frame(keys, false, &mut |ctx| app.frame(ctx));
                }
                // At rest: only the list's own look at the disk, once a second.
                let mut soon = 0;
                let mut why = std::collections::BTreeSet::new();
                for _ in 0..60 {
                    if stage.frame(vec![], false, &mut |ctx| app.frame(ctx)).0.is_zero() {
                        soon += 1;
                        why.extend(stage.ctx.repaint_causes().iter().map(|c| c.to_string()));
                    }
                }
                println!("{name} {w}x{h}: {soon} of 60 frames at rest asked for another {why:?}");
                if name.contains(&only) {
                    let p = stage.frame(vec![], true, &mut |ctx| app.frame(ctx)).1.unwrap();
                    p.save(out.join(format!("{name}_{w}x{h}.png"))).unwrap();
                }
            };
            let ctx = stage.ctx.clone();
            let find = |app: &SwrcApp, n: &str| app.games.iter().map(PathBuf::from).find(|g| g.ends_with(n)).unwrap();
            app.shown = Some(find(&app, "Animal Crossing New Horizons 3.0.3"));
            shot(&mut stage, &mut app, "window_game");
            app.shown = Some(find(&app, "Pokemon Violet"));
            app.say("Added to Steam. Restart Steam to see it.");
            app.said.as_mut().unwrap().1 = Instant::now() + Duration::from_secs(20);
            shot(&mut stage, &mut app, "window_pair");
            app.said = None;
            app.carry_out(&ctx, Do::AddGame);
            shot(&mut stage, &mut app, "window_set_up");
            fresh(&mut app);
            app.manage_saves(find(&app, "Animal Crossing New Horizons 3.0.3"));
            shot(&mut stage, &mut app, "window_saves");
            fresh(&mut app);
            app.open_report(find(&app, "Animal Crossing New Horizons 3.0.3"));
            shot(&mut stage, &mut app, "window_report");
            app.reporting = None;
            app.full_screen(&ctx, true);
            app.couch.kind = Some(Kind::Xbox);
            app.shown = None;
            shot(&mut stage, &mut app, "full_home");
            let press = |stage: &mut pictures::Stage, app: &mut SwrcApp, keys: &[egui::Key]| {
                for key in keys {
                    let e = |pressed| egui::Event::Key { key: *key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
                    let mut events = std::mem::take(&mut app.couch.keys);
                    events.extend([e(true), e(false)]);
                    stage.frame(events, false, &mut |ctx| app.frame(ctx));
                }
                app.couch.kind = Some(Kind::PlayStation);
            };
            use egui::Key as K;
            press(&mut stage, &mut app, &[K::ArrowLeft; 20]);
            for i in 0..14 {
                if i == 2 || i == 5 {
                    press(&mut stage, &mut app, &[K::ArrowDown]);
                }
                shot(&mut stage, &mut app, &format!("full_home_{i:02}"));
                press(&mut stage, &mut app, &[K::ArrowUp, K::ArrowRight]);
            }
            shot(&mut stage, &mut app, "full_add");
            press(&mut stage, &mut app, &[K::ArrowLeft; 20]);
            app.couch.kind = Some(Kind::Nintendo);
            press(&mut stage, &mut app, &[K::Y, K::ArrowDown]);
            shot(&mut stage, &mut app, "full_more");
            press(&mut stage, &mut app, &[K::Escape, K::F1]);
            shot(&mut stage, &mut app, "full_menu");
            fresh(&mut app);
            app.carry_out(&ctx, Do::Saves(find(&app, "Animal Crossing New Horizons 3.0.3")));
            shot(&mut stage, &mut app, "full_saves");
            fresh(&mut app);
            app.carry_out(&ctx, Do::AddGame);
            for _ in 0..3 {
                app.press_in_dialog(&ctx, Nav::Next, false);
                let keys = std::mem::take(&mut app.couch.keys);
                stage.frame(keys, false, &mut |ctx| app.frame(ctx));
            }
            shot(&mut stage, &mut app, "full_set_up");
            fresh(&mut app);
            app.manage_saves(find(&app, "Animal Crossing New Horizons 3.0.3"));
            for _ in 0..3 {
                app.press_in_dialog(&ctx, Nav::Next, true);
                let keys = std::mem::take(&mut app.couch.keys);
                stage.frame(keys, false, &mut |ctx| app.frame(ctx));
            }
            shot(&mut stage, &mut app, "full_dialog");
            // An error, with its cause, steps and help line (Bayonetta 3's
            // update that didn't match the dump's hashes).
            fresh(&mut app);
            app.log = "── Extract ──\nerror: the updated game's files do not match the dump's hashes (first difference at 0x10000): the dump is damaged, or the update is for another version of the game\n".into();
            app.show_error("Extract", Some(1), "");
            shot(&mut stage, &mut app, "full_error");
            // Homeport closed during a Prepare last time (Animal Crossing on
            // 16 GB, its window out of memory).
            let job = lastrun::Job {
                game: "Animal Crossing: New Horizons".into(),
                folder: find(&app, "Animal Crossing New Horizons 3.0.3"),
                step: "Build".into(),
                at: "Compiling: 412 of 1050 files".into(),
                memory_total: Some(16 << 30),
                memory_lowest_free: Some(120 << 20),
                step_peak: Some(3 << 30),
                ..Default::default()
            };
            app.closed_notice(&job, &lastrun::Found { out_of_memory: true, ..Default::default() });
            shot(&mut stage, &mut app, "full_closed");
            app.error_notice = None;
            fresh(&mut app);
            app.profiles_open = true;
            shot(&mut stage, &mut app, "full_profiles");
            fresh(&mut app);
            app.open_online();
            shot(&mut stage, &mut app, "full_online");
            fresh(&mut app);
            app.open_report(find(&app, "Animal Crossing New Horizons 3.0.3"));
            shot(&mut stage, &mut app, "full_report");
            app.reporting = None;
            (app.running, app.action) = (true, Some(Action::Prepare));
            app.step = (1, 4, "Recompile".into());
            app.phase = Some(PhaseState::new("compile".into(), 43, 100));
            shot(&mut stage, &mut app, "full_preparing");
            app.action = Some(Action::Play);
            app.play_target = find(&app, "Mario Tennis Aces");
            shot(&mut stage, &mut app, "full_playing");
            (app.running, app.action) = (false, None);
        }
    }

    /// Run by hand: what Find automatically sees on this machine.
    #[test]
    #[ignore]
    fn find_automatically_here() {
        println!("keys: {}", detect_keys().is_some());
        println!("emulator game folders: {}", emulator_game_dirs().len());
        println!("games: {}", find_games().len());
    }

    #[test]
    fn importing_a_save_backs_up_the_current_one() {
        let root = std::env::temp_dir().join(format!("homeport_save_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("meta.json"), r#"{"title_id": "01008DB008C2C000"}"#).unwrap();
        let user: String = SAVE_USER.iter().map(|b| format!("{b:02x}")).collect();
        let current = out.join("save").join("01008db008c2c000").join(format!("user_{user}"));
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(current.join("main"), b"old").unwrap();
        let export = root.join("jksv");
        std::fs::create_dir_all(&export).unwrap();
        std::fs::write(export.join("main"), b"new").unwrap();
        std::fs::write(export.join("backup"), b"new").unwrap();
        let msg = import_save(out.to_str().unwrap(), &export).unwrap();
        assert!(msg.starts_with("Imported 2"));
        assert_eq!(std::fs::read(current.join("main")).unwrap(), b"new");
        let backups = games::backups(&out);
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(backups[0].dir.join("01008db008c2c000").join(format!("user_{user}")).join("main")).unwrap(), b"old");
        // It counts as played, so sync doesn't replace it silently.
        let slot = games::Slots::load(&out).slots[0].clone();
        assert!(slot.last_played.abs_diff(games::now_secs()) < 5, "{slot:?}");
        // Back as a save of its own, beside the imported one.
        let name = games::Slots::restore(&out, &backups[0]).unwrap();
        let all = games::Slots::load(&out);
        let back = all.slots.iter().find(|s| s.name == name).unwrap();
        assert_eq!((all.slots.len(), back.id != all.current, back.synced), (2, true, 0));
        assert_eq!(std::fs::read(out.join(&back.dir).join("01008db008c2c000").join(format!("user_{user}")).join("main")).unwrap(), b"old");
        assert_eq!(std::fs::read(current.join("main")).unwrap(), b"new");
        // Not while the game plays.
        net::start_playing(&out).unwrap();
        assert!(import_save(out.to_str().unwrap(), &export).unwrap_err().contains("being played"));
        net::set_playing(&out, false);
        assert!(import_save(out.to_str().unwrap(), &root.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn device_save_games_import_into_device() {
        let root = std::env::temp_dir().join(format!("homeport_devsave_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("meta.json"), r#"{"title_id": "01006F8002326000"}"#).unwrap();
        let export = root.join("export");
        std::fs::create_dir_all(export.join("villager0")).unwrap();
        std::fs::write(export.join("main.dat"), b"island").unwrap();
        std::fs::write(export.join("villager0").join("personal.dat"), b"me").unwrap();
        import_save(out.to_str().unwrap(), &export).unwrap();
        let device = out.join("save").join("01006f8002326000").join("device");
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"island");
        assert_eq!(std::fs::read(device.join("villager0").join("personal.dat")).unwrap(), b"me");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Step 4: a choice imports at once (nothing more to press); during
    /// Prepare it waits and says so, then goes in when Prepare finishes;
    /// a folder of several saves lists them, and a click imports one.
    #[test]
    fn choosing_a_save_imports_it_at_once_or_after_prepare() {
        let root = std::env::temp_dir().join(format!("homeport_pick_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("game");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("meta.json"), r#"{"title_id": "01006F8002326000"}"#).unwrap();
        let island = |d: &Path, what: &[u8]| {
            std::fs::create_dir_all(d.join("Villager0")).unwrap();
            std::fs::write(d.join("main.dat"), what).unwrap();
            std::fs::write(d.join("mainHeader.dat"), b"h").unwrap();
            std::fs::write(d.join("landname.dat"), b"n").unwrap();
            std::fs::write(d.join("Villager0").join("personal.dat"), b"me").unwrap();
        };
        let src = root.join("Downloads").join("Compressed").join("01006F8002326000");
        island(&src, b"eden");
        let device = out.join("save").join("01006f8002326000").join("device");
        let mut app = SwrcApp::default();
        app.output = out.display().to_string();
        (app.running, app.action, app.job_folder) = (true, Some(Action::Prepare), out.clone());
        app.pick_save(&src);
        assert_eq!(app.save_note, "Will import when Prepare finishes.");
        assert!(!device.exists());
        (app.running, app.action) = (false, None);
        app.import_waiting_save(&out);
        assert!(app.save_note.starts_with("Imported 4 save file(s)") && app.save_note.ends_with("Press Play to continue."), "{}", app.save_note);
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"eden");
        assert!(app.save_waiting.is_none());
        // Chosen when Homeport is idle: in at once, the last one backed up.
        island(&src, b"again");
        app.pick_save(&src);
        assert!(app.save_note.contains("save_backups"), "{}", app.save_note);
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"again");
        // Two saves in a folder: listed, nothing imported until one is clicked.
        island(&root.join("JKSV").join("ACNH").join("Player - 1"), b"one");
        island(&root.join("JKSV").join("ACNH").join("Player - 2"), b"two");
        app.pick_save(&root.join("JKSV"));
        assert_eq!(app.found_saves.len(), 2, "{}", app.save_note);
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"again");
        let two = app.found_saves.iter().find(|(f, _)| f.dir.ends_with("Player - 2")).unwrap().0.clone();
        app.import_found_here(&two);
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"two");
        assert!(app.found_saves.is_empty());
        // Another game's save: not imported, said why.
        std::fs::create_dir_all(root.join("0100A3D008C5C000")).unwrap();
        std::fs::write(root.join("0100A3D008C5C000").join("main"), b"other").unwrap();
        app.pick_save(&root.join("0100A3D008C5C000"));
        assert!(app.save_note.contains("not this game") && app.found_saves.len() == 1, "{}", app.save_note);
        assert_eq!(std::fs::read(device.join("main.dat")).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sorts_dumps_by_name() {
        let k = |n: &str| dump_kind(Path::new(n));
        assert_eq!(k("Pokemon Shield [01008DB008C2C000][v0].nsp"), DumpKind::Game);
        assert_eq!(k("Pokemon Shield [01008DB008C2C800][v1376256].nsp"), DumpKind::Update);
        assert_eq!(k("Pokemon Shield Isle of Armor [01008DB008C2D001].nsp"), DumpKind::Dlc);
        assert_eq!(k("shield.nsp"), DumpKind::Game);
        assert_eq!(k("shield [UPD].nsp"), DumpKind::Update);
        assert_eq!(dlc_base(0x01008DB008C2D001), 0x01008DB008C2C000);
    }

    /// Prepare takes a game's code modules out between its extraction and
    /// its recompiling, for the games that have some, and for no other.
    /// Every step is done again unless a Prepare carries on from one that
    /// stopped.
    #[test]
    fn only_a_prepare_that_carries_on_keeps_earlier_results() {
        let no_resume = |env: Vec<(String, String)>| env.iter().any(|(k, v)| k == "SWRC_NO_RESUME" && v == "1");
        assert!(no_resume(resume_env(Vec::new(), true, false)));
        assert!(!no_resume(resume_env(Vec::new(), true, true)));
        assert!(no_resume(resume_env(Vec::new(), false, false)));
        let kept = resume_env(vec![("A".into(), "b".into())], true, false);
        assert_eq!(kept[0], ("A".to_string(), "b".to_string()));
    }

    /// The console's fonts come before the game's files are copied.
    #[test]
    fn fonts_are_taken_before_the_long_copy() {
        let root = std::env::temp_dir().join(format!("homeport_fonts_order_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let firmware = root.join("firmware");
        std::fs::create_dir_all(&firmware).unwrap();
        std::fs::write(root.join("prod.keys"), b"").unwrap();
        let nsp = root.join("game [01008DB008C2C000][v0].nsp");
        std::fs::write(&nsp, b"").unwrap();
        let app = SwrcApp {
            keys: root.join("prod.keys").display().to_string(),
            nsp: nsp.display().to_string(),
            output: root.join("game").display().to_string(),
            firmware: firmware.display().to_string(),
            // (Not whatever emulator this computer has: none in WSL or CI.)
            firmware_found: Some(firmware.clone()),
            ..Default::default()
        };
        let steps = app.commands(Action::Prepare).unwrap();
        let names: Vec<String> = steps.iter().map(|s| s[0].to_string_lossy().into_owned()).collect();
        let at = |n: &str| names.iter().position(|s| s == n).unwrap_or_else(|| panic!("{n} in {names:?}"));
        assert!(at("check-compiler") < at("fonts") && at("fonts") < at("extract"), "{names:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_extracts_the_code_modules() {
        let root = std::env::temp_dir().join(format!("homeport_nros_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("game");
        std::fs::create_dir_all(out.join("fonts").join("sysdata")).unwrap();
        std::fs::write(out.join("fonts").join("a.bfttf"), b"").unwrap();
        std::fs::write(root.join("prod.keys"), b"").unwrap();
        let steps = |id: &str| -> Vec<Vec<OsString>> {
            let nsp = root.join(format!("game [{id}][v0].nsp"));
            std::fs::write(&nsp, b"").unwrap();
            let app = SwrcApp {
                keys: root.join("prod.keys").display().to_string(),
                nsp: nsp.display().to_string(),
                output: out.display().to_string(),
                ..Default::default()
            };
            app.commands(Action::Prepare).unwrap()
        };
        let names = |s: &[Vec<OsString>]| s.iter().map(|c| c[0].to_string_lossy().into_owned()).collect::<Vec<_>>();
        let golf = steps("0100C9C00E25C000");
        assert_eq!(names(&golf), ["check-space", "check-compiler", "extract", "shaders", "nros", "recomp", "build", "remove-build-files"]);
        // The space check has the dump and the games folder, as extract does.
        assert_eq!(golf[0][1..], golf[2][1..]);
        // The later steps read the image (no browsable romfs folder).
        assert_eq!(Path::new(&golf[3][2]), out.join("romfs.bin"));
        assert_eq!(Path::new(&golf[4][2]), out.join("romfs.bin"));
        // Recompiling looks for them in `nro` beside the ExeFS.
        let to: &OsString = golf[4].last().unwrap();
        assert_eq!(Path::new(to), out.join("nro"));
        assert_eq!(names(&steps("01008DB008C2C000")), ["check-space", "check-compiler", "extract", "shaders", "recomp", "build", "remove-build-files"]);
        // Kingdom Hearts HD 1.5+2.5 ReMIX: the launcher, then five games,
        // each into programs/<index>/.
        let kh = steps("010090C022978000");
        assert_eq!(kh.len(), 6 + 5 * 4 + 1);
        assert_eq!(kh[0][kh[0].len() - 2..], ["--programs", "6"]);
        assert_eq!(names(&kh[6..10]), ["check-space", "extract", "recomp", "build"]);
        let one = out.join("programs").join("1");
        assert!(kh[7].windows(2).any(|w| w[0] == "--program" && w[1] == "1"));
        assert!(kh[7].windows(2).any(|w| w[0] == "--out" && Path::new(&w[1]) == one));
        assert_eq!(kh[6][1..], kh[7][1..]);
        assert_eq!(Path::new(&kh[8][2]), one.join("exefs"));
        assert_eq!(Path::new(&kh[9][2]), one.join("recomp"));
        assert!(kh[25].iter().any(|x| Path::new(x) == out.join("programs").join("5").join("recomp")));
        // Then, once for all of them, the build files go (unless kept).
        assert_eq!(kh[26], ["remove-build-files".into(), "--game".into(), out.clone().into_os_string()]);
        let steps_kept = {
            let nsp = root.join("game [01008DB008C2C000][v0].nsp");
            let app = SwrcApp {
                keys: root.join("prod.keys").display().to_string(),
                nsp: nsp.display().to_string(),
                output: out.display().to_string(),
                keep_build_files: true,
                ..Default::default()
            };
            app.commands(Action::Prepare).unwrap()
        };
        assert_eq!(names(&steps_kept).last().map(String::as_str), Some("build"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn peeks_title_id_from_pfs0_ticket() {
        let path = std::env::temp_dir().join(format!("homeport_ticket_test_{}.nsp", std::process::id()));
        let name = b"01008db008c2c8000000000000000000.tik\0";
        let mut pfs = Vec::new();
        pfs.extend_from_slice(b"PFS0");
        pfs.extend_from_slice(&1u32.to_le_bytes());
        pfs.extend_from_slice(&(name.len() as u32).to_le_bytes());
        pfs.extend_from_slice(&0u32.to_le_bytes());
        pfs.extend_from_slice(&0u64.to_le_bytes());
        pfs.extend_from_slice(&0u64.to_le_bytes());
        pfs.extend_from_slice(&0u32.to_le_bytes());
        pfs.extend_from_slice(&0u32.to_le_bytes());
        pfs.extend_from_slice(name);
        std::fs::write(&path, pfs).unwrap();
        assert_eq!(peek_title_id(&path), Some(0x01008db008c2c800));
        assert_eq!(dump_kind(&path), DumpKind::Update);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn peeks_title_id_from_cnmt_xml() {
        // A cartridge dump: no ticket, an NCA then the content list.
        let path = std::env::temp_dir().join(format!("homeport_cnmt_test_{}.nsp", std::process::id()));
        let names = b"a.nca\0b.cnmt.xml\0";
        let xml = b"<ContentMeta><Type>Application</Type><Id>0x01008db008c2c000</Id></ContentMeta>";
        let mut pfs = Vec::new();
        pfs.extend_from_slice(b"PFS0");
        pfs.extend_from_slice(&2u32.to_le_bytes());
        pfs.extend_from_slice(&(names.len() as u32).to_le_bytes());
        pfs.extend_from_slice(&0u32.to_le_bytes());
        for (off, size, name) in [(0u64, 4u64, 0u32), (4, xml.len() as u64, 6)] {
            pfs.extend_from_slice(&off.to_le_bytes());
            pfs.extend_from_slice(&size.to_le_bytes());
            pfs.extend_from_slice(&name.to_le_bytes());
            pfs.extend_from_slice(&0u32.to_le_bytes());
        }
        pfs.extend_from_slice(names);
        pfs.extend_from_slice(b"NCA3");
        pfs.extend_from_slice(xml);
        std::fs::write(&path, pfs).unwrap();
        assert_eq!(peek_title_id(&path), Some(0x01008db008c2c000));
        assert_eq!(dump_kind(&path), DumpKind::Game);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn peeking_retries_failures_and_replaced_files() {
        fn nsp(version: u32, padding: &str) -> Vec<u8> {
            let name = b"meta.cnmt.xml\0";
            let xml = format!("<ContentMeta><Version>{version}</Version></ContentMeta>{padding}");
            let mut pfs = Vec::new();
            pfs.extend_from_slice(b"PFS0");
            pfs.extend_from_slice(&1u32.to_le_bytes());
            pfs.extend_from_slice(&(name.len() as u32).to_le_bytes());
            pfs.extend_from_slice(&0u32.to_le_bytes());
            pfs.extend_from_slice(&0u64.to_le_bytes());
            pfs.extend_from_slice(&(xml.len() as u64).to_le_bytes());
            pfs.extend_from_slice(&0u32.to_le_bytes());
            pfs.extend_from_slice(&0u32.to_le_bytes());
            pfs.extend_from_slice(name);
            pfs.extend_from_slice(xml.as_bytes());
            pfs
        }

        let path = std::env::temp_dir().join(format!("homeport_cache_test_{}.nsp", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // A failed read must not hide a file that appears at the same path.
        assert_eq!(peek_version(&path), None);

        let first_time = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        std::fs::write(&path, nsp(327680, "")).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(first_time).unwrap();
        let first = std::fs::metadata(&path).unwrap();
        assert_eq!(peek_version(&path), Some(327680));

        // Modification time invalidates same-sized replacements.
        let second_time = first_time + Duration::from_secs(2);
        std::fs::write(&path, nsp(262144, "")).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(second_time).unwrap();
        let second = std::fs::metadata(&path).unwrap();
        assert_eq!(second.len(), first.len());
        assert_ne!(second.modified().unwrap(), first.modified().unwrap());
        assert_eq!(peek_version(&path), Some(262144));

        // Size also invalidates a replacement even with the same time.
        std::fs::write(&path, nsp(393216, " ")).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(second_time).unwrap();
        let third = std::fs::metadata(&path).unwrap();
        assert_ne!(third.len(), second.len());
        assert_eq!(third.modified().unwrap(), second.modified().unwrap());
        assert_eq!(peek_version(&path), Some(393216));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn matches_updates_and_dlc_by_their_ids() {
        let game = Some(0x01008DB008C2C000);
        assert!(extra_matches_game(game, Path::new("elsewhere/update [01008DB008C2C800].nsp")));
        assert!(extra_matches_game(game, Path::new("elsewhere/armor [01008DB008C2D001].nsp")));
        assert!(!extra_matches_game(game, Path::new("elsewhere/wrong [0100000000000800].nsp")));
        assert!(!extra_matches_game(game, Path::new("dumps/shield [UPD].nsp")));
        assert!(!extra_matches_game(None, Path::new("dumps/update [01008DB008C2C800].nsp")));
    }

    /// A cartridge dump whose name has no title id: nothing is taken from
    /// its folder until `swrc control` has read the id; then its own update
    /// is, and a collection gets all its programs.
    #[test]
    fn a_cartridge_dump_without_its_id_in_the_name() {
        let root = std::env::temp_dir().join(format!("homeport_idless_cart_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for n in ["Hearts.xci", "Hearts update [010090C022978800].nsp", "Shield update [01008DB008C2C800].nsp", "prod.keys"] {
            std::fs::write(root.join(n), b"").unwrap();
        }
        let mut app = SwrcApp { games_root: root.join("library").display().to_string(), ..Default::default() };
        app.nsp = root.join("Hearts.xci").display().to_string();
        app.notice_choice();
        assert!(app.extras.is_empty() && app.chosen_title().is_none());
        let folder = PathBuf::from(&app.output);
        app.note_control(Control { folder: folder.clone(), nsp: app.nsp.clone(), title: Some(0x010090C022978000) });
        assert_eq!(app.extras, [root.join("Hearts update [010090C022978800].nsp").display().to_string()]);
        app.notice_choice();
        assert_eq!(app.chosen_title(), Some(0x010090C022978000));
        assert_eq!(games::title_id(&folder).as_deref(), Some("010090c022978000"));
        // Chosen again later: its id is known from the start.
        let cart = std::mem::replace(&mut app.nsp, root.join("other.nsp").display().to_string());
        std::fs::write(&app.nsp, b"").unwrap();
        app.notice_choice();
        assert!(app.extras.is_empty() && Path::new(&app.output) != folder);
        app.nsp = cart;
        app.notice_choice();
        assert!(app.extras.len() == 1 && Path::new(&app.output) == folder);
        // Another dump there: the id isn't its.
        assert_eq!(recorded_title(&folder, "other.xci"), None);
        app.extras.clear();
        app.keys = root.join("prod.keys").display().to_string();
        std::fs::create_dir_all(folder.join("fonts").join("sysdata")).unwrap();
        std::fs::write(folder.join("fonts").join("a.bfttf"), b"").unwrap();
        let steps = app.commands(Action::Prepare).unwrap();
        assert!(steps.iter().any(|s| s[0] == "build" && Path::new(&s[2]).ends_with("programs/5/recomp")));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Two dumps with the same file name get a folder each; the same dump
    /// moved elsewhere keeps its own.
    #[test]
    fn dumps_with_the_same_name_dont_share_a_folder() {
        let root = std::env::temp_dir().join(format!("homeport_same_name_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dump = |p: &str, bytes: &[u8]| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let library = root.join("library");
        let mut app = SwrcApp { games_root: library.display().to_string(), ..Default::default() };
        let mut choose = |p: &Path| {
            app.nsp = p.display().to_string();
            app.notice_choice();
            PathBuf::from(&app.output)
        };
        let (mario, zelda) = (dump("Mario/base.nsp", b"mario"), dump("Zelda/base.nsp", b"the other game"));
        assert_eq!(choose(&mario), library.join("base"));
        assert_eq!(choose(&zelda), library.join("base (2)"));
        assert_eq!(choose(&mario), library.join("base"));
        // By their ids, when the names have them.
        let (a, b) = (dump("[01008DB008C2C000].nsp", b""), dump("[01004D300C5AE000].nsp", b""));
        assert_eq!(choose(&a), library.join("Homeport game"));
        assert_eq!(choose(&b), library.join("Homeport game (2)"));
        // Moved: the same folder.
        std::fs::remove_file(&mario).unwrap();
        assert_eq!(choose(&dump("moved/base.nsp", b"mario")), library.join("base"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Browse… to a game: its update is added, and the last game's go.
    #[test]
    fn a_game_chosen_by_hand_gets_its_own_updates() {
        let root = std::env::temp_dir().join(format!("homeport_browse_extras_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = |n: &str| {
            let p = root.join(n);
            std::fs::write(&p, b"").unwrap();
            p.display().to_string()
        };
        let (kirby, kirby_update) = (file("Kirby [01004D300C5AE000][v0].nsp"), file("Kirby [01004D300C5AE800][v65536].nsp"));
        let (shield, shield_update) = (file("Shield [01008DB008C2C000][v0].nsp"), file("Shield [01008DB008C2C800][v65536].nsp"));
        let mut app = SwrcApp { games_root: root.join("library").display().to_string(), ..Default::default() };
        app.nsp = kirby;
        app.notice_choice();
        assert_eq!(app.extras, [kirby_update]);
        app.nsp = shield;
        app.notice_choice();
        assert_eq!(app.extras, [shield_update.clone()]);
        // Removed by the player: it stays out.
        app.extras.clear();
        app.notice_choice();
        assert!(app.extras.is_empty());
        // Added first, then the game chosen: kept.
        app.nsp.clear();
        app.notice_choice();
        app.extras = vec![shield_update.clone()];
        app.notice_choice();
        app.nsp = root.join("Shield [01008DB008C2C000][v0].nsp").display().to_string();
        app.notice_choice();
        assert_eq!(app.extras, [shield_update]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder with a game's 49 DLC files and more games: all are found.
    #[test]
    fn finds_more_than_fifty_dumps() {
        let root = std::env::temp_dir().join(format!("homeport_find_many_{}", std::process::id()));
        std::fs::create_dir_all(root.join("dlc")).unwrap();
        for i in 0..70 {
            std::fs::write(root.join("dlc").join(format!("{i}.nsp")), b"").unwrap();
        }
        std::fs::write(root.join("z.xci"), b"").unwrap();
        std::fs::write(root.join("z.txt"), b"").unwrap();
        let mut found = Vec::new();
        find_dumps(&root, 1, &mut found);
        assert_eq!(found.len(), 71);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A game prepared on another system says so, not "no prepared game".
    #[test]
    fn a_game_prepared_on_another_system_is_named_as_that() {
        let root = std::env::temp_dir().join(format!("homeport_elsewhere_{}", std::process::id()));
        let recomp = root.join("Game").join("recomp");
        std::fs::create_dir_all(&recomp).unwrap();
        assert!(!prepared_elsewhere(&root));
        std::fs::write(recomp.join(module_file_name()), b"").unwrap();
        assert!(!prepared_elsewhere(&root));
        std::fs::write(recomp.join(if cfg!(windows) { "game.so" } else { "game.dll" }), b"").unwrap();
        assert!(prepared_elsewhere(&root) && prepared_elsewhere(&root.join("Game")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn default_output_has_out_leaf() {
        assert_eq!(default_output().file_name().and_then(|value| value.to_str()), Some("out"));
    }
}

/// What Advanced on a game's page has, in a few words ("60 fps, language,
/// mods"): shown under it while it's closed, and in the game's menu.
pub fn advanced_summary(game: &Path) -> String {
    let mut v = Vec::new();
    if sixty::offered(game) {
        v.push("60 fps");
    }
    if ocw::offered(game) {
        v.push("OpenCourse World");
    }
    if !start::choices(game).is_empty() {
        v.push("start with");
    }
    v.extend(["language", "mods"]);
    v.join(", ")
}
