//! The checklist before Prepare: everything Homeport can know before it
//! starts (the keys, the console fonts, the game's files and version, the
//! game's folder, the room on its drive, the C compiler, the memory), each
//! a tick or a short fix. Prepare waits until nothing blocks; warnings
//! don't stop it.
//!
//! The checks that read files run in `swrc` on a thread of their own
//! (`check-setup`, `check-fonts`, `check-compiler --no-setup`), one at a
//! time, and are kept until what they read changes (the files' sizes and
//! times). Nothing slow runs on the window's thread. No check here sends a
//! game stats report: a setup that isn't ready is the player's to finish,
//! not a failed Prepare.

#[allow(unused_imports)]
use crate::i18n::{t, tr};
use eframe::egui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use swrc_profiles::readiness::{Answer, Files, Folder, Mark, gb};

/// What one game's files check reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Inputs {
    pub keys: PathBuf,
    pub title_keys: Option<PathBuf>,
    pub nsp: PathBuf,
    pub updates: Vec<PathBuf>,
    pub dlc: Vec<PathBuf>,
    /// The game's folder (where Prepare writes).
    pub out: PathBuf,
    pub programs: u64,
}

impl Inputs {
    fn files(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.keys).chain(&self.title_keys).chain(std::iter::once(&self.nsp)).chain(&self.updates).chain(&self.dlc)
    }

    fn args(&self, deep: bool) -> Vec<std::ffi::OsString> {
        let mut a: Vec<std::ffi::OsString> = vec!["check-setup".into(), "--keys".into(), self.keys.clone().into()];
        if let Some(t) = &self.title_keys {
            a.extend(["--title-keys".into(), t.clone().into()]);
        }
        a.extend(["--nsp".into(), self.nsp.clone().into()]);
        for u in &self.updates {
            a.extend(["--update".into(), u.clone().into()]);
        }
        for d in &self.dlc {
            a.extend(["--dlc".into(), d.clone().into()]);
        }
        a.extend(["--out".into(), self.out.clone().into()]);
        if self.programs > 1 {
            a.extend(["--programs".into(), self.programs.to_string().into()]);
        }
        if deep {
            a.push("--deep".into());
        }
        a
    }
}

type Stamp = Vec<Option<(u64, SystemTime)>>;

fn stamp_of(i: &Inputs) -> Stamp {
    i.files().map(|p| std::fs::metadata(p).ok().and_then(|m| Some((m.len(), m.modified().ok()?)))).collect()
}

/// What `check-compiler --no-setup` said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compiler {
    Ready,
    /// Microsoft's compiler works; Prepare first sets up the fast one.
    FastNext,
    /// Prepare installs Microsoft's Build Tools first.
    BuildTools,
    /// Prepare sets up SteamOS's compiler box first.
    Box,
    Missing(String),
}

impl Compiler {
    pub fn read(out: &str) -> Option<Compiler> {
        let l = out.lines().find_map(|l| l.trim().strip_prefix("compiler: "))?;
        Some(if l.starts_with("ready") {
            Compiler::Ready
        } else if l.starts_with("fast next") {
            Compiler::FastNext
        } else if l.starts_with("set up by prepare") {
            Compiler::BuildTools
        } else if l.starts_with("box") {
            Compiler::Box
        } else {
            Compiler::Missing(l.strip_prefix("missing").unwrap_or(l).trim().trim_start_matches('(').trim_end_matches(')').to_owned())
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Job {
    Files(Inputs, Stamp, bool),
    Fonts(PathBuf, PathBuf),
    Compiler,
}

#[derive(Default)]
struct State {
    files: HashMap<(Inputs, Stamp, bool), Answer>,
    fonts: HashMap<(PathBuf, PathBuf), Result<(), String>>,
    compiler: Option<Compiler>,
    queued: HashSet<Job>,
    queue: VecDeque<Job>,
    /// The deep check may take minutes: its own thread.
    deep_running: Option<Inputs>,
    worker: bool,
    /// Stamps read lately (a file's size and time, at most every 2 s: the
    /// list is drawn every frame, and dumps may be on a network drive).
    stamps: HashMap<Inputs, (Instant, Stamp)>,
    /// Whether a game's files are there, read lately (as the stamps).
    present: HashMap<PathBuf, (Instant, bool)>,
    ctx: Option<egui::Context>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Lets the checks redraw the window when they are done.
pub fn set_context(ctx: &egui::Context) {
    with(|s| {
        if s.ctx.is_none() {
            s.ctx = Some(ctx.clone());
        }
    });
}

/// Forgets every answer: "Check again".
pub fn forget() {
    with(|s| {
        s.files.clear();
        s.fonts.clear();
        s.compiler = None;
        s.stamps.clear();
        s.present.clear();
    });
}

/// Whether the file is there (read at most every 2 s, as the stamps).
fn present(p: &Path) -> bool {
    with(|s| {
        if let Some((at, there)) = s.present.get(p)
            && at.elapsed() < Duration::from_secs(2)
        {
            return *there;
        }
        let there = p.exists();
        s.present.insert(p.to_path_buf(), (Instant::now(), there));
        there
    })
}

/// The game's file or one of its extras isn't there any more (a drive or
/// card taken out, the file moved): said at once, without the files check,
/// which needs the keys and would only say the same.
pub fn missing(nsp: &str, extras: &[String]) -> Option<Answer> {
    let gone = std::iter::once(nsp).chain(extras.iter().map(String::as_str)).map(str::trim).filter(|p| !p.is_empty()).find(|p| !present(Path::new(p)))?;
    let file = Path::new(gone).file_name().map_or_else(|| gone.to_owned(), |n| n.to_string_lossy().into_owned());
    Some(Answer { files: Files::Missing { file }, space: None, folder: Vec::new(), base_release_differs: false, damaged: None })
}

fn stamp(s: &mut State, i: &Inputs) -> Stamp {
    if let Some((at, st)) = s.stamps.get(i)
        && at.elapsed() < Duration::from_secs(2)
    {
        return st.clone();
    }
    let st = stamp_of(i);
    s.stamps.insert(i.clone(), (Instant::now(), st.clone()));
    st
}

fn enqueue(s: &mut State, job: Job) {
    if s.queued.insert(job.clone()) {
        s.queue.push_back(job);
    }
    if !s.worker {
        s.worker = true;
        std::thread::spawn(work);
    }
}

/// The files check for a game: None while it runs (it starts here).
pub fn files(i: &Inputs) -> Option<Answer> {
    with(|s| {
        let st = stamp(s, i);
        let key = (i.clone(), st.clone(), false);
        // A deep check's answer says all the quick one does.
        if let Some(a) = s.files.get(&(i.clone(), st.clone(), true)).or_else(|| s.files.get(&key)) {
            return Some(a.clone());
        }
        enqueue(s, Job::Files(i.clone(), st, false));
        None
    })
}

/// The deep check's state: None (not run), Some(None) running, Some(answer).
pub fn deep(i: &Inputs) -> Option<Option<Answer>> {
    with(|s| {
        if s.deep_running.as_ref() == Some(i) {
            return Some(None);
        }
        let st = stamp(s, i);
        s.files.get(&(i.clone(), st, true)).map(|a| Some(a.clone()))
    })
}

/// Starts the deep check (reads every byte: minutes), unless one runs.
pub fn start_deep(i: &Inputs) {
    let st = with(|s| {
        if s.deep_running.is_some() {
            return None;
        }
        s.deep_running = Some(i.clone());
        Some(stamp(s, i))
    });
    let Some(st) = st else { return };
    let i = i.clone();
    std::thread::spawn(move || {
        let a = run(&i.args(true)).and_then(|o| Answer::read(&o));
        with(|s| {
            s.deep_running = None;
            if let Some(a) = a {
                s.files.insert((i, st, true), a);
            }
            if let Some(c) = &s.ctx {
                c.request_repaint();
            }
        });
    });
}

/// Whether the firmware's fonts open with the keys: None while it runs.
pub fn fonts(keys: &Path, firmware: &Path) -> Option<Result<(), String>> {
    with(|s| {
        let key = (keys.to_path_buf(), firmware.to_path_buf());
        if let Some(r) = s.fonts.get(&key) {
            return Some(r.clone());
        }
        enqueue(s, Job::Fonts(key.0, key.1));
        None
    })
}

/// Whether a C compiler works (once per Homeport, or after Check again).
pub fn compiler() -> Option<Compiler> {
    with(|s| {
        if s.compiler.is_none() {
            enqueue(s, Job::Compiler);
        }
        s.compiler.clone()
    })
}

fn run(args: &[std::ffi::OsString]) -> Option<String> {
    let cli = crate::cli_path().ok()?;
    let mut c = Command::new(cli);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let o = c.output().ok()?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    if !o.status.success() {
        text.push_str("\nerror: ");
        text.push_str(&String::from_utf8_lossy(&o.stderr));
    }
    Some(text)
}

/// The worker: one check at a time, until the queue is empty.
fn work() {
    loop {
        let Some(job) = with(|s| {
            let j = s.queue.pop_front();
            if j.is_none() {
                s.worker = false;
            }
            j
        }) else {
            return;
        };
        match &job {
            Job::Files(i, st, deep) => {
                let a = run(&i.args(*deep)).and_then(|o| Answer::read(&o));
                // An swrc that doesn't know the check (an older one) or
                // couldn't start: no answer, and Prepare's own steps check.
                let a = a.unwrap_or(Answer { files: Files::Ready { title: 0, version: 0, hint: None }, space: None, folder: Vec::new(), base_release_differs: false, damaged: None });
                // Which games players want: an unsupported game's title ID
                // and version, once per game while Homeport runs, for
                // players who said yes to game stats (as a refused
                // Prepare always was). Nothing else of the check is sent.
                if let Files::NotSupported { title, version } = a.files {
                    crate::gamestats::after_refusal(Some(title), Some(version));
                }
                with(|s| s.files.insert((i.clone(), st.clone(), *deep), a));
            }
            Job::Fonts(k, f) => {
                let args: Vec<std::ffi::OsString> = vec!["check-fonts".into(), "--keys".into(), k.into(), "--firmware".into(), f.into()];
                let r = match run(&args) {
                    Some(o) if o.contains("fonts: ready") => Ok(()),
                    Some(o) => Err(o.rsplit("error: ").next().unwrap_or("").lines().next().unwrap_or("").trim().to_owned()),
                    None => Ok(()),
                };
                with(|s| s.fonts.insert((k.clone(), f.clone()), r));
            }
            Job::Compiler => {
                let c = run(&["check-compiler".into(), "--no-setup".into()]).and_then(|o| Compiler::read(&o)).unwrap_or(Compiler::Ready);
                with(|s| s.compiler = Some(c));
            }
        }
        with(|s| {
            s.queued.remove(&job);
            if let Some(c) = &s.ctx {
                c.request_repaint();
            }
        });
    }
}

/// One line of the checklist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// None: still being checked.
    pub mark: Option<Mark>,
    /// What it is about ("Keys", "Game files"…).
    pub item: &'static str,
    pub text: String,
    pub steps: Vec<String>,
    pub fix: Option<Fix>,
}

/// A button beside a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    FindKeys,
    ChooseGamesFolder,
    OpenDiscord,
    BuildToolsPage,
    CheckAgain,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Fix::FindKeys => "Find my keys",
            Fix::ChooseGamesFolder => "Choose games folder…",
            Fix::OpenDiscord => "Open Discord",
            Fix::BuildToolsPage => "Get Build Tools",
            Fix::CheckAgain => "Check again",
        }
    }
}

/// Where the console fonts come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontsFact {
    /// In the game's folder, or the chosen fonts folder.
    There,
    /// From this firmware folder; its check (None: running).
    Firmware(Option<Result<(), String>>),
    NoFirmware,
}

/// What the checklist is made from.
#[derive(Clone, Debug)]
pub struct Facts {
    pub keys_file: bool,
    pub fonts: FontsFact,
    pub game_file: bool,
    /// The files check (None: running, or no game chosen yet).
    pub files: Option<Answer>,
    pub compiler: Option<Compiler>,
    pub memory_total: Option<u64>,
    pub windows: bool,
    /// The graphics driver's notice when it is clearly old (drvhint.rs).
    pub old_driver: Option<String>,
}

fn line(mark: Option<Mark>, item: &'static str, text: impl Into<String>, steps: Vec<String>, fix: Option<Fix>) -> Line {
    Line { mark, item, text: text.into(), steps, fix }
}

/// The checklist, in the order a player fixes things.
pub fn checklist(f: &Facts) -> Vec<Line> {
    let mut v = Vec::new();
    let keys_problem = f.files.as_ref().map(|a| &a.files).filter(|x| x.about_keys());
    v.push(match (f.keys_file, keys_problem) {
        (false, _) => line(
            Some(Mark::Block),
            "Keys",
            "Homeport needs your console's keys (prod.keys).",
            vec!["Press Find my keys, or choose prod.keys in step 1 (dumped from your Switch with Lockpick_RCM).".into()],
            Some(Fix::FindKeys),
        ),
        (true, Some(p)) => line(Some(Mark::Block), "Keys", p.headline(), p.steps(), None),
        (true, None) => line(Some(Mark::Ok), "Keys", "Your keys are there.", Vec::new(), None),
    });
    v.push(match &f.fonts {
        FontsFact::There => line(Some(Mark::Ok), "Console fonts", "The console fonts are there.", Vec::new(), None),
        FontsFact::Firmware(None) => line(None, "Console fonts", "Checking your console firmware…", Vec::new(), None),
        FontsFact::Firmware(Some(Ok(()))) => line(Some(Mark::Ok), "Console fonts", "Found in your console firmware; Prepare copies them.", Vec::new(), None),
        FontsFact::Firmware(Some(Err(e))) if e.contains("newer keys") || e.contains("perhaps newer than prod.keys") => line(
            Some(Mark::Block),
            "Console fonts",
            "Your keys are older than your console firmware, so its fonts can't be read.",
            vec![
                "Dump the keys again with Lockpick_RCM on the same Switch, after its last system update.".into(),
                "Choose the new prod.keys in step 1. Installing the firmware again won't help.".into(),
            ],
            None,
        ),
        FontsFact::Firmware(Some(Err(e))) => line(
            Some(Mark::Block),
            "Console fonts",
            format!("The console fonts can't be read from your firmware folder ({e})."),
            vec![
                "Install your console's firmware in Ryujinx or a yuzu-family emulator (Eden, Citron…), or choose the firmware folder in Troubleshooting tools.".into(),
            ],
            Some(Fix::CheckAgain),
        ),
        FontsFact::NoFirmware => line(
            Some(Mark::Block),
            "Console fonts",
            "Games need your console's fonts, and Homeport didn't find your console firmware.",
            vec!["Install your console's firmware in Ryujinx or a yuzu-family emulator (Eden, Citron…), or choose the firmware folder in Troubleshooting tools.".into()],
            Some(Fix::CheckAgain),
        ),
    });
    if !f.game_file {
        v.push(line(Some(Mark::Block), "Game files", "Choose your game in step 2.", Vec::new(), None));
    } else {
        match &f.files {
            // No keys: the check can't open the game yet (it never starts).
            None if !f.keys_file => v.push(line(Some(Mark::Warn), "Game files", "Checked once your keys are there.", Vec::new(), None)),
            None => v.push(line(None, "Game files", "Checking your game files…", Vec::new(), None)),
            Some(a) if a.files.about_keys() => {}
            Some(a) => {
                let fix = if a.files.asks_discord() {
                    Some(Fix::OpenDiscord)
                } else if matches!(a.files, Files::StillCopying { .. } | Files::Missing { .. }) {
                    Some(Fix::CheckAgain)
                } else {
                    None
                };
                let mark = if a.files.ready() { Mark::Ok } else { Mark::Block };
                // An swrc too old for the check gives no title: say nothing more.
                if !matches!(a.files, Files::Ready { title: 0, .. }) {
                    v.push(line(Some(mark), "Game files", a.files.headline(), a.files.steps(), fix));
                }
                if a.base_release_differs {
                    v.push(line(
                        Some(Mark::Warn),
                        "Game files",
                        "Your base game is another release than the one Homeport was tested with: the update may not fit it.",
                        vec!["If Prepare stops while extracting, dump the base game again from your own cartridge or console.".into()],
                        None,
                    ));
                }
                if let Some(bad) = &a.damaged {
                    v.push(if bad.is_empty() {
                        line(Some(Mark::Ok), "Game files", "Checked byte by byte: your files are whole.", Vec::new(), None)
                    } else {
                        line(
                            Some(Mark::Block),
                            "Game files",
                            format!("Damaged: {} (its contents don't match its own checksum).", bad.join(", ")),
                            vec!["Copy that file again from where you first saved it, or dump it from your Switch again.".into()],
                            None,
                        )
                    });
                }
                for p in &a.folder {
                    let fix = matches!(p, Folder::NotWritable { .. } | Folder::FileLimit { .. } | Folder::LongPath { .. }).then_some(Fix::ChooseGamesFolder);
                    v.push(line(Some(p.mark()), "Games folder", p.headline(), p.steps(), fix));
                }
                if let Some(s) = &a.space {
                    v.push(if s.fits() {
                        line(Some(Mark::Ok), "Room", format!("This game needs about {} on {}, which has {} free.", gb(s.need), s.drive, gb(s.free)), Vec::new(), None)
                    } else {
                        line(
                            Some(Mark::Block),
                            "Room",
                            format!("Not enough room: this game needs about {} on {}, which has {} free.", gb(s.need), s.drive, gb(s.free)),
                            vec![format!("Free up {} on {}, or choose a games folder on another drive (step 3).", gb(s.need - s.free), s.drive)],
                            Some(Fix::CheckAgain),
                        )
                    });
                }
            }
        }
    }
    v.push(match &f.compiler {
        None => line(None, "C compiler", "Checking the C compiler…", Vec::new(), None),
        Some(Compiler::Ready) => line(Some(Mark::Ok), "C compiler", "Ready.", Vec::new(), None),
        Some(Compiler::FastNext) => line(
            Some(Mark::Warn),
            "C compiler",
            "Prepare first sets up the fast compiler (once: a 280 MB download, usually under a minute, no prompt).",
            Vec::new(),
            None,
        ),
        Some(Compiler::BuildTools) => line(
            Some(Mark::Warn),
            "C compiler",
            "Prepare first installs Microsoft's free C++ Build Tools (Windows asks you to allow it; 10 to 20 minutes, needs the internet) and the fast compiler.",
            Vec::new(),
            None,
        ),
        Some(Compiler::Box) => line(Some(Mark::Warn), "C compiler", "Prepare first sets up Homeport's compiler (once: a few minutes, needs the internet).", Vec::new(), None),
        Some(Compiler::Missing(why)) => line(
            Some(Mark::Block),
            "C compiler",
            if why.is_empty() { "No C compiler works here.".to_owned() } else { format!("No C compiler works here ({why}).") },
            vec![if f.windows {
                "Install Visual Studio Build Tools with \"Desktop development with C++\" (keep the Windows SDK ticked).".into()
            } else {
                "Install gcc or clang with the C library headers (for example build-essential), or unset CC / SWRC_CC.".into()
            }],
            f.windows.then_some(Fix::BuildToolsPage),
        ),
    });
    if let Some(total) = f.memory_total.filter(|t| *t < 12 << 30) {
        v.push(line(
            Some(Mark::Warn),
            "Memory",
            format!("This computer has {} of memory: preparing a big game can take a long time.", gb(total)),
            vec!["Close other programs (browsers, games) before you press Prepare.".into()],
            None,
        ));
    }
    if let Some(n) = &f.old_driver {
        v.push(line(Some(Mark::Warn), "Graphics driver", n.clone(), Vec::new(), None));
    }
    v
}

/// Whether Prepare must wait: something blocks, or is still being checked.
pub fn blocks(lines: &[Line]) -> bool {
    lines.iter().any(|l| l.mark != Some(Mark::Ok) && l.mark != Some(Mark::Warn))
}

/// The first blocking line's words (the library's badge, the button's hover).
pub fn first_problem(lines: &[Line]) -> Option<&Line> {
    lines.iter().find(|l| l.mark == Some(Mark::Block))
}

/// The tile's words for a game that isn't prepared: the files check's
/// badge when it found something, else None.
pub fn badge(a: &Answer) -> Option<&'static str> {
    if !a.files.ready() {
        return Some(a.files.badge());
    }
    if a.space.as_ref().is_some_and(|s| !s.fits()) {
        return Some("Needs more room");
    }
    if a.folder.iter().any(|f| f.mark() == Mark::Block) {
        return Some("Folder can't be used");
    }
    None
}

/// Tests: an answer as if the check had given it.
#[cfg(test)]
pub fn put(i: &Inputs, a: Option<Answer>, c: Option<Compiler>) {
    with(|s| {
        let st = stamp(s, i);
        s.files.retain(|(k, _, _), _| k != i);
        if let Some(a) = a {
            s.files.insert((i.clone(), st.clone(), false), a);
        }
        // No check starts for a test's made-up files.
        s.worker = true;
        s.compiler = c;
    });
}

/// The window's side: the checklist for the game the steps show, and for
/// each game in the library.
impl crate::SwrcApp {
    /// What the files check reads for the game in `folder` (its file and
    /// extras), or for the chosen one (`None`).
    pub(crate) fn setup_inputs(&self, folder: Option<&Path>) -> Option<Inputs> {
        let keys = PathBuf::from(self.keys.trim());
        let (nsp, extras, out) = match folder {
            Some(f) => (crate::games::GameFile::read(f)?.nsp, crate::read_game_extras(f), f.to_path_buf()),
            None => (self.nsp.trim().to_owned(), self.extras.clone(), PathBuf::from(self.output.trim())),
        };
        if nsp.trim().is_empty() || !keys.is_file() || out.as_os_str().is_empty() {
            return None;
        }
        let nsp = PathBuf::from(nsp.trim());
        let (mut updates, mut dlc) = (Vec::new(), Vec::new());
        for e in &extras {
            let p = PathBuf::from(e.trim());
            match crate::dump_kind(&p) {
                crate::DumpKind::Dlc => dlc.push(p),
                // A game among the extras: the check says so.
                _ => updates.push(p),
            }
        }
        let title = crate::peek_title_id(&nsp);
        Some(Inputs {
            keys,
            title_keys: Some(PathBuf::from(self.title_keys.trim())).filter(|t| !t.as_os_str().is_empty() && t.is_file()),
            nsp,
            updates,
            dlc,
            out,
            programs: title.map_or(1, |t| u64::from(crate::games::programs(t))),
        })
    }

    /// Where the fonts come from for the game in `out`.
    fn fonts_fact(&self, out: &Path) -> FontsFact {
        let chosen = Path::new(self.shared_fonts.trim());
        if crate::games::has_fonts(&out.join("fonts")) || (!self.shared_fonts.trim().is_empty() && crate::games::has_fonts(chosen)) {
            return FontsFact::There;
        }
        match &self.firmware_found {
            Some(fw) if Path::new(self.keys.trim()).is_file() => FontsFact::Firmware(fonts(Path::new(self.keys.trim()), fw)),
            Some(_) => FontsFact::Firmware(Some(Ok(()))),
            None => FontsFact::NoFirmware,
        }
    }

    /// The checklist for the game in `folder`, or the chosen one.
    pub(crate) fn checklist(&self, folder: Option<&Path>) -> Vec<Line> {
        let inputs = self.setup_inputs(folder);
        let out = inputs.as_ref().map(|i| i.out.clone()).unwrap_or_else(|| PathBuf::from(self.output.trim()));
        let (nsp, extras) = self.game_files(folder);
        let facts = Facts {
            keys_file: Path::new(self.keys.trim()).is_file(),
            fonts: self.fonts_fact(&out),
            game_file: !nsp.trim().is_empty(),
            files: missing(&nsp, &extras).or_else(|| inputs.as_ref().and_then(|i| files(i))),
            compiler: compiler(),
            memory_total: swrc_recomp::compile::memory_status().map(|(t, _)| t),
            windows: cfg!(windows),
            old_driver: crate::drvhint::here(),
        };
        checklist(&facts)
    }

    /// The library tile's words for a game not prepared yet: what to fix,
    /// or that it's ready to prepare (None: not checked yet).
    pub(crate) fn setup_badge(&self, folder: &Path) -> Option<&'static str> {
        let (nsp, extras) = self.game_files(Some(folder));
        if let Some(a) = missing(&nsp, &extras) {
            return badge(&a);
        }
        if !nsp.trim().is_empty() && !Path::new(self.keys.trim()).is_file() {
            return Some("Needs your keys");
        }
        let i = self.setup_inputs(Some(folder))?;
        let a = files(&i)?;
        Some(badge(&a).unwrap_or("Ready to prepare"))
    }

    /// The game's file and its extras (updates, DLC), for the game in
    /// `folder` or the chosen one.
    fn game_files(&self, folder: Option<&Path>) -> (String, Vec<String>) {
        match folder {
            Some(f) => (crate::games::GameFile::read(f).map(|g| g.nsp).unwrap_or_default(), crate::read_game_extras(f)),
            None => (self.nsp.clone(), self.extras.clone()),
        }
    }

    /// The checklist as a card (`deep`: offer the byte-by-byte check).
    /// Returns the fix the player pressed.
    pub(crate) fn checklist_ui(&self, ui: &mut egui::Ui, folder: Option<&Path>) -> Option<Fix> {
        use crate::brand;
        let lines = self.checklist(folder);
        let mut pressed = None;
        for l in &lines {
            let (sign, colour) = match l.mark {
                Some(Mark::Ok) => ("✔", brand::TEAL),
                Some(Mark::Warn) => ("!", brand::SAND),
                Some(Mark::Block) => ("✖", brand::WARN),
                None => ("…", brand::MUTED),
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(tr(format!("{sign}  {}:", l.item))).strong().color(colour));
                ui.label(egui::RichText::new(tr(&l.text)).color(if l.mark == Some(Mark::Ok) { brand::MUTED } else { brand::TEXT }));
            });
            for (n, s) in l.steps.iter().enumerate() {
                let step = if l.steps.len() > 1 { format!("{}. {s}", n + 1) } else { s.clone() };
                ui.horizontal_wrapped(|ui| {
                    ui.add_space(22.0);
                    ui.label(egui::RichText::new(tr(crate::pick::words(&step))).size(13.0).color(brand::MUTED));
                });
            }
            if let Some(f) = l.fix {
                ui.horizontal(|ui| {
                    ui.add_space(22.0);
                    if ui.small_button(tr(f.label())).clicked() {
                        pressed = Some(f);
                    }
                });
            }
        }
        if lines.iter().any(|l| l.mark.is_none()) {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
        // The byte-by-byte check, for a setup that is otherwise ready.
        if let Some(i) = self.setup_inputs(folder).filter(|_| !blocks(&lines)) {
            ui.horizontal_wrapped(|ui| match deep(&i) {
                Some(None) => {
                    ui.spinner();
                    ui.label(egui::RichText::new(t("Checking every byte of your files (a few minutes)…")).size(13.0).color(brand::MUTED));
                }
                Some(Some(_)) => {}
                None => {
                    if ui
                        .small_button(t("Check files byte by byte"))
                        .on_hover_text(t("Reads all of your dump and compares it with its own checksums, so a damaged copy shows now and not during Prepare. Takes as long as copying the files once."))
                        .clicked()
                    {
                        start_deep(&i);
                    }
                }
            });
        }
        pressed
    }

    /// Carries out a checklist button.
    pub(crate) fn do_fix(&mut self, ctx: &egui::Context, f: Fix) {
        match f {
            Fix::FindKeys => {
                if let Some(k) = crate::detect_keys() {
                    self.keys = k.display().to_string();
                    if let Some(t) = crate::detect_title_keys() {
                        self.title_keys = t.display().to_string();
                    }
                } else {
                    self.keys_note = "No prod.keys in the usual places (emulator folders, ~/.switch). Use Browse to pick it.".to_owned();
                }
            }
            Fix::ChooseGamesFolder => {
                if let Some(d) = rfd::FileDialog::new().set_title("Games folder").pick_folder() {
                    self.games_root = d.display().to_string();
                }
            }
            Fix::OpenDiscord => self.open_discord(ctx),
            Fix::BuildToolsPage => ctx.open_url(egui::OpenUrl::new_tab("https://visualstudio.microsoft.com/visual-cpp-build-tools/")),
            Fix::CheckAgain => {
                self.firmware_checked = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or(self.firmware_checked);
                forget();
            }
        }
    }

    /// Why Prepare waits, for the queue and the button's hover (None: it
    /// can start). Developers (SWRC_ALLOW_UNSUPPORTED) are never held.
    pub(crate) fn setup_holds(&self, folder: Option<&Path>) -> Option<String> {
        if swrc_profiles::support::override_set() {
            return None;
        }
        let lines = self.checklist(folder);
        if !blocks(&lines) {
            return None;
        }
        Some(match first_problem(&lines) {
            Some(l) => format!("{}: {}", l.item, l.text),
            None => "Checking your setup…".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use swrc_profiles::readiness::Space;

    const ARCEUS: u64 = 0x01001f5010dfa000;

    fn ok_facts() -> Facts {
        Facts {
            keys_file: true,
            fonts: FontsFact::There,
            game_file: true,
            files: Some(Answer {
                files: Files::from_check(ARCEUS, 262144, None, None),
                space: Some(Space { need: 20 << 30, free: 100 << 30, drive: "drive D:".into() }),
                folder: Vec::new(),
                base_release_differs: false,
                damaged: None,
            }),
            compiler: Some(Compiler::Ready),
            memory_total: Some(32 << 30),
            windows: true,
            old_driver: None,
        }
    }

    fn marks(l: &[Line]) -> Vec<(&'static str, Option<Mark>)> {
        l.iter().map(|l| (l.item, l.mark)).collect()
    }

    #[test]
    fn a_ready_setup_has_only_ticks() {
        let l = checklist(&ok_facts());
        assert!(!blocks(&l), "{:?}", marks(&l));
        assert!(l.iter().all(|l| l.mark == Some(Mark::Ok)), "{:?}", marks(&l));
        assert_eq!(l.iter().map(|l| l.item).collect::<Vec<_>>(), ["Keys", "Console fonts", "Game files", "Room", "C compiler"]);
    }

    #[test]
    fn still_checking_waits() {
        let mut f = ok_facts();
        f.files = None;
        let l = checklist(&f);
        assert!(blocks(&l));
        assert!(first_problem(&l).is_none(), "checking isn't a problem");
        assert!(l.iter().any(|l| l.text == "Checking your game files…"));
    }

    /// No prod.keys: the files check can't start, and the line says why
    /// instead of "Checking…" for ever.
    #[test]
    fn without_keys_the_files_line_doesnt_wait() {
        let mut f = ok_facts();
        (f.keys_file, f.files) = (false, None);
        let l = checklist(&f);
        assert!(!l.iter().any(|l| l.mark.is_none()), "{l:?}");
        assert_eq!(first_problem(&l).unwrap().item, "Keys");
        assert!(l.iter().any(|l| l.item == "Game files" && l.text == "Checked once your keys are there."));
    }

    /// A game whose file isn't there any more (homeport_game.json pointing
    /// at a file on a card taken out): a ✖ with what to do, with or without
    /// keys, and the tile says so.
    #[test]
    fn a_missing_game_file_is_said_at_once() {
        let tmp = std::env::temp_dir().join(format!("hp-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let game = tmp.join("games").join("Tomodachi");
        std::fs::create_dir_all(&game).unwrap();
        let here = tmp.join("here.nsp");
        std::fs::write(&here, b"PFS0").unwrap();
        let gone = tmp.join("card").join("Tomodachi Life.nsp");
        assert!(missing(&here.display().to_string(), &[]).is_none());
        let a = missing(&gone.display().to_string(), &[]).unwrap();
        assert_eq!(a.files, Files::Missing { file: "Tomodachi Life.nsp".into() });
        // An update gone is said too.
        let u = missing(&here.display().to_string(), &[String::new(), gone.display().to_string()]).unwrap();
        assert_eq!(u.files.badge(), "File missing");

        for keys_file in [false, true] {
            let mut f = ok_facts();
            (f.keys_file, f.files) = (keys_file, Some(a.clone()));
            let l = checklist(&f);
            let line = l.iter().find(|l| l.item == "Game files").unwrap();
            assert_eq!((line.mark, line.fix), (Some(Mark::Block), Some(Fix::CheckAgain)), "{l:?}");
            assert!(line.text.contains("Tomodachi Life.nsp") && !line.steps.is_empty());
        }

        let json = |nsp: &Path| serde_json::json!({ "nsp": nsp.display().to_string() }).to_string();
        let mut app = crate::SwrcApp::default();
        app.keys = String::new();
        std::fs::write(game.join(crate::games::GameFile::NAME), json(&gone)).unwrap();
        assert_eq!(app.setup_badge(&game), Some("File missing"));
        std::fs::write(game.join(crate::games::GameFile::NAME), json(&here)).unwrap();
        assert_eq!(app.setup_badge(&game), Some("Needs your keys"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn each_problem_blocks_with_its_fix() {
        let mut f = ok_facts();
        f.keys_file = false;
        let l = checklist(&f);
        assert_eq!(first_problem(&l).unwrap().fix, Some(Fix::FindKeys));

        let mut f = ok_facts();
        f.fonts = FontsFact::Firmware(Some(Err("the firmware needs newer keys: 104 of its 238 files need keys".into())));
        let p = checklist(&f);
        assert!(first_problem(&p).unwrap().text.contains("older than your console firmware"));

        let mut f = ok_facts();
        f.fonts = FontsFact::NoFirmware;
        assert_eq!(first_problem(&checklist(&f)).unwrap().item, "Console fonts");

        let mut f = ok_facts();
        f.files.as_mut().unwrap().files = Files::from_check(ARCEUS, 0, None, None);
        let l = checklist(&f);
        let p = first_problem(&l).unwrap();
        assert_eq!(p.item, "Game files");
        assert!(p.text.contains("needs update 1.1.1") && p.steps[0].starts_with("Dump update 1.1.1"), "{p:?}");
        assert_eq!(badge(f.files.as_ref().unwrap()), Some("Needs its update"));

        let mut f = ok_facts();
        f.files.as_mut().unwrap().files = Files::from_check(0x0100_dead_beef_0000, 0, None, None);
        assert_eq!(first_problem(&checklist(&f)).unwrap().fix, Some(Fix::OpenDiscord));

        let mut f = ok_facts();
        f.files.as_mut().unwrap().files = Files::KeysTooOld { file: "g.nsp".into(), need: Some(0x13), have: Some(0x10) };
        let l = checklist(&f);
        assert_eq!(first_problem(&l).unwrap().item, "Keys");
        assert_eq!(l.iter().filter(|l| l.item == "Game files").count(), 0);

        let mut f = ok_facts();
        f.files.as_mut().unwrap().space = Some(Space { need: 40 << 30, free: 10 << 30, drive: "drive D:".into() });
        let l = checklist(&f);
        let p = first_problem(&l).unwrap();
        assert_eq!(p.item, "Room");
        assert!(p.steps[0].starts_with("Free up 30.0 GB on drive D:"), "{p:?}");

        let mut f = ok_facts();
        f.files.as_mut().unwrap().folder = vec![Folder::NotWritable { why: "not allowed".into() }];
        assert_eq!(first_problem(&checklist(&f)).unwrap().fix, Some(Fix::ChooseGamesFolder));

        let mut f = ok_facts();
        f.compiler = Some(Compiler::Missing("cl.exe not found".into()));
        assert_eq!(first_problem(&checklist(&f)).unwrap().fix, Some(Fix::BuildToolsPage));

        let mut f = ok_facts();
        f.files.as_mut().unwrap().damaged = Some(vec!["Game.nsp".into()]);
        assert!(first_problem(&checklist(&f)).unwrap().text.starts_with("Damaged: Game.nsp"));
    }

    #[test]
    fn warnings_dont_block() {
        let mut f = ok_facts();
        f.compiler = Some(Compiler::FastNext);
        assert!(!blocks(&checklist(&f)));
        f.compiler = Some(Compiler::BuildTools);
        f.memory_total = Some(8 << 30);
        f.files.as_mut().unwrap().folder = vec![Folder::Network];
        f.files.as_mut().unwrap().base_release_differs = true;
        f.old_driver = crate::drvhint::old("", "NVIDIA 560.94", crate::advice::Platform::Windows, (2026, 12)).map(|o| o.notice());
        let l = checklist(&f);
        assert!(!blocks(&l), "{:?}", marks(&l));
        assert_eq!(l.iter().filter(|l| l.mark == Some(Mark::Warn)).count(), 5);
        assert!(l.iter().any(|l| l.item == "Graphics driver" && l.text.contains("from 2024")), "{:?}", marks(&l));
    }

    #[test]
    fn the_compiler_line_reads_back() {
        assert_eq!(Compiler::read("compiler: ready (C:/x/clang-cl.exe)"), Some(Compiler::Ready));
        assert_eq!(Compiler::read("compiler: set up by prepare"), Some(Compiler::BuildTools));
        assert_eq!(Compiler::read("compiler: fast next (C:/VS/cl.exe)"), Some(Compiler::FastNext));
        assert_eq!(Compiler::read("compiler: box"), Some(Compiler::Box));
        assert_eq!(Compiler::read("compiler: missing (no C compiler found: x)"), Some(Compiler::Missing("no C compiler found: x".into())));
        assert_eq!(Compiler::read("nothing"), None);
    }

    /// Run by hand: a picture of the checklist in each state
    /// (HOMEPORT_PICTURES=folder).
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn pictures_of_the_checklist() {
        let out = PathBuf::from(std::env::var_os("HOMEPORT_PICTURES").expect("HOMEPORT_PICTURES=folder"));
        let tmp = std::env::temp_dir().join(format!("hp-checklist-{}", std::process::id()));
        let fonts = tmp.join("fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::write(fonts.join("a.bfttf"), b"x").unwrap();
        std::fs::write(tmp.join("prod.keys"), b"header_key = 00").unwrap();
        std::fs::write(tmp.join("Pokemon Legends Arceus.nsp"), b"PFS0").unwrap();
        let mut app = crate::SwrcApp::default();
        app.keys = tmp.join("prod.keys").display().to_string();
        app.nsp = tmp.join("Pokemon Legends Arceus.nsp").display().to_string();
        app.output = tmp.join("games").join("Arceus").display().to_string();
        app.shared_fonts = fonts.display().to_string();
        let i = app.setup_inputs(None).unwrap();
        let room = || Some(Space { need: 21 << 30, free: 180 << 30, drive: "drive D:".into() });
        let a = |files: Files| Answer { files, space: room(), folder: Vec::new(), base_release_differs: false, damaged: None };
        let cases: Vec<(&str, Option<Answer>, Option<Compiler>)> = vec![
            ("checking", None, None),
            ("ready", Some(a(Files::from_check(ARCEUS, 262144, None, Some("1.1.1")))), Some(Compiler::Ready)),
            ("needs_update", Some(a(Files::from_check(ARCEUS, 0, None, None))), Some(Compiler::Ready)),
            ("wrong_update", Some(a(Files::from_check(ARCEUS, 327680, None, Some("1.2.0")))), Some(Compiler::Ready)),
            ("not_base", Some(a(Files::GameIsUpdate { file: "Pokemon Legends Arceus [UPD][v262144].nsp".into() })), Some(Compiler::Ready)),
            (
                "other_games_update",
                Some(a(Files::UpdateForOtherGame { file: "Pokemon Shield [UPD].nsp".into(), game: ARCEUS, other: 0x01008db008c2c000 })),
                Some(Compiler::Ready),
            ),
            ("not_supported", Some(a(Files::from_check(0x0100_dead_beef_0000, 0, None, None))), Some(Compiler::Ready)),
            ("old_keys", Some(a(Files::KeysTooOld { file: "Pokemon Legends Arceus.nsp".into(), need: Some(0x13), have: Some(0x10) })), Some(Compiler::Ready)),
            (
                "no_room_build_tools",
                Some(Answer { space: Some(Space { need: 21 << 30, free: 6 << 30, drive: "drive D:".into() }), ..a(Files::from_check(ARCEUS, 262144, None, Some("1.1.1"))) }),
                Some(Compiler::BuildTools),
            ),
            (
                "fat32",
                Some(Answer { folder: vec![Folder::FileLimit { biggest: 13 << 30 }], ..a(Files::from_check(ARCEUS, 262144, None, Some("1.1.1"))) }),
                Some(Compiler::Ready),
            ),
        ];
        for (name, answer, c) in cases {
            put(&i, answer, c);
            let mut stage = crate::pictures::Stage::new((900, 640), 1.0);
            crate::look::install(&stage.ctx);
            let mut draw = |ctx: &egui::Context| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.label(egui::RichText::new("Before you prepare").strong().color(crate::brand::TEXT));
                    let _ = app.checklist_ui(ui, None);
                    ui.add_space(10.0);
                    let why = app.setup_holds(None);
                    ui.add_enabled(why.is_none(), egui::Button::new("Prepare game")).on_disabled_hover_text(why.unwrap_or_default());
                });
            };
            for _ in 0..3 {
                stage.frame(vec![], false, &mut draw);
            }
            let p = stage.frame(vec![], true, &mut draw).1.unwrap();
            p.save(out.join(format!("checklist_{name}.png"))).unwrap();
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn no_line_says_homeport_failed() {
        let mut f = ok_facts();
        f.keys_file = false;
        f.fonts = FontsFact::NoFirmware;
        f.compiler = Some(Compiler::Missing(String::new()));
        for l in checklist(&f) {
            let t = format!("{} {}", l.text, l.steps.join(" ")).to_lowercase();
            assert!(!t.contains("failed") && !t.contains("homeport couldn't"), "{t}");
        }
    }
}
