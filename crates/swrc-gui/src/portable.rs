//! A portable copy of a prepared game: one folder that plays it on any
//! computer of the same kind (Windows, or Linux / Steam Deck) without
//! Homeport installed.
//!
//! ```text
//! <Game> (portable)/
//!   Play.bat          (play.sh on Linux): starts the game
//!   README.txt
//!   game/             the prepared game: its code, data, shaders, saves
//!   homeport/         the program that plays it (swrc), the shader
//!     settings/       translator, and its own settings folder: profiles
//!                     and controller settings stay inside the copy
//! ```
//!
//! The copy plays as Homeport starts the game (the same `swrc run` line,
//! from the game's folder), with every path relative, so the folder can be
//! moved or put on another drive. Its saves are the copy's own: they start
//! as the ones Homeport has now, and playing the copy changes only them
//! (no save sync). What playing doesn't read stays behind: the ExeFS and
//! code modules (`swrc recomp` input), the build files, logs; and what is
//! the player's own: problem reports, marked moments, save backups and
//! where the dump is. The original is only read.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{games, library};

/// What a portable copy is made of: (file in the game folder, where it
/// goes in the copy's game/), and how many bytes.
pub struct Plan {
    pub files: Vec<(PathBuf, PathBuf)>,
    pub bytes: u64,
}

/// Whether `rel` (a path inside the game folder) stays out of a portable
/// copy. `game`: the game folder (to see whether romfs.bin is there).
fn left_out(game: &Path, rel: &Path, is_dir: bool) -> bool {
    let parts: Vec<String> = rel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let name = parts.last().map(String::as_str).unwrap_or("");
    // Where a program's files are: the game folder, or programs/<n>/.
    let base_depth = if parts.first().map(String::as_str) == Some("programs") { 2 } else { 0 };
    let at_base = parts.len() == base_depth + 1;
    if at_base && is_dir {
        let base = game.join(parts[..base_depth].iter().collect::<PathBuf>());
        match name {
            // Prepare's input: playing doesn't read it.
            "exefs" | "nro" | "crash_reports" => return true,
            // The player's own, not the game's: reports, moments marked in
            // the game, older saves (the ones it has now are copied).
            "reports" | "problem_reports" | "save_backups" => return true,
            // The browsable copy earlier versions left (the game plays
            // from romfs.bin).
            "romfs" if base.join("romfs.bin").is_file() => return true,
            _ => {}
        }
    }
    if !is_dir {
        // (homeport_game.json: where the dump is on this computer.)
        if at_base && matches!(name, games::GameFile::NAME | "prepare.log" | "last_run.log" | crate::net::PLAYING | crate::net::RUNNING | crate::net::COPYING | games::PREPARING) {
            return true;
        }
        if parts.len() >= 2 && parts[parts.len() - 2] == "recomp" && swrc_recomp::tidy::is_build_file(name) {
            return true;
        }
    }
    name.ends_with(".moved-away")
}

/// The files of the game in `game` that go into a portable copy.
pub fn plan(game: &Path) -> Result<Plan, String> {
    fn walk(game: &Path, rel: &Path, out: &mut Plan) -> Result<(), String> {
        let dir = game.join(rel);
        let rd = std::fs::read_dir(&dir).map_err(|e| format!("could not read {}: {e}", dir.display()))?;
        for e in rd {
            let e = e.map_err(|e| e.to_string())?;
            let r = rel.join(e.file_name());
            let t = e.file_type().map_err(|e| e.to_string())?;
            if left_out(game, &r, t.is_dir()) {
                continue;
            }
            if t.is_dir() {
                walk(game, &r, out)?;
            } else {
                out.bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                out.files.push((e.path(), r));
            }
        }
        Ok(())
    }
    let mut p = Plan { files: Vec::new(), bytes: 0 };
    walk(game, Path::new(""), &mut p)?;
    p.files.sort();
    Ok(p)
}

/// `args` with paths inside `game` made relative to it (the copy starts
/// the game from its own folder, wherever that is).
pub fn relative_args(args: &[OsString], game: &Path) -> Vec<OsString> {
    args.iter()
        .map(|a| match Path::new(a).strip_prefix(game) {
            Ok(rest) if rest.as_os_str().is_empty() => ".".into(),
            Ok(rest) => rest.as_os_str().to_owned(),
            Err(_) => a.clone(),
        })
        .collect()
}

/// Play.bat: starts the game from its folder; says where the log is if it
/// stopped with an error (a crash's code is negative, so not "errorlevel 1"). `exe`: the runner, relative to game/.
pub fn script_windows(title: &str, exe: &str, args: &[OsString]) -> String {
    // In a batch file % starts a variable; quotes can't be escaped inside
    // an argument (none of Homeport's have one).
    let quote = |s: &str| format!("\"{}\"", s.replace('"', "").replace('%', "%%"));
    let line: Vec<String> = std::iter::once(quote(exe)).chain(args.iter().map(|a| quote(&a.to_string_lossy()))).collect();
    format!(
        "@echo off\r\n\
         rem {title}: plays without Homeport. Double-click this file.\r\n\
         chcp 65001 >nul\r\n\
         if /i \"%~1\"==\"--add-to-steam\" (\r\n\
         \x20 \"%~dp0homeport\\swrc-gui.exe\" --add-portable-to-steam \"%~dp0.\"\r\n\
         \x20 type \"%~dp0homeport\\steam.txt\"\r\n\
         \x20 pause\r\n\
         \x20 exit /b\r\n\
         )\r\n\
         cd /d \"%~dp0game\"\r\n\
         {}\r\n\
         if not \"%errorlevel%\"==\"0\" (\r\n\
         \x20 echo.\r\n\
         \x20 echo The game stopped with an error. What it said is in game\\last_run.log.\r\n\
         \x20 pause\r\n\
         )\r\n",
        line.join(" "),
        // A comment line: nothing in it may act (& | < > ^ %).
        title = title.replace(['%', '&', '|', '<', '>', '^', '\r', '\n'], ""),
    )
}

/// play.sh: the same for Linux and the Steam Deck.
pub fn script_unix(title: &str, exe: &str, args: &[OsString]) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let line: Vec<String> = std::iter::once(quote(exe)).chain(args.iter().map(|a| quote(&a.to_string_lossy()))).collect();
    format!(
        "#!/bin/sh\n\
         # {title}: plays without Homeport. Run this file; `play.sh --add-to-steam` adds it to Steam.\n\
         here=\"$(cd \"$(dirname \"$0\")\" && pwd)\"\n\
         if [ \"$1\" = \"--add-to-steam\" ]; then\n\
         \x20 exec \"$here/homeport/swrc-gui\" --add-portable-to-steam \"$here\"\n\
         fi\n\
         cd \"$here/game\" || exit 1\n\
         exec {}\n",
        line.join(" "),
        title = title.replace(['\r', '\n'], " "),
    )
}

fn readme(title: &str, script: &str) -> String {
    let nl = if cfg!(windows) { "\r\n" } else { "\n" };
    [
        format!("{title}, portable copy"),
        String::new(),
        format!("To play: {}.", if cfg!(windows) { format!("double-click {script}") } else { format!("run {script}") }),
        format!(
            "To add it to Steam: {}. Restart Steam afterwards to see it{}.",
            if cfg!(windows) { format!("run \"{script} --add-to-steam\" in a command prompt in this folder") } else { format!("run \"./{script} --add-to-steam\"") },
            if cfg!(windows) { "" } else { " (on a Steam Deck in Game Mode: Steam button > Power > Restart Steam)" }
        ),
        "Its pictures in Steam come from SteamGridDB if you put your own API key in homeport/settings/homeport.json".into(),
        "as {\"steamgriddb_key\": \"...\"} (a free key: steamgriddb.com > Preferences > API); otherwise they're made from the game's icon.".into(),
        "Homeport doesn't need to be installed. The folder can be moved, or copied to a USB drive or another computer of the same kind".into(),
        format!("({}).", if cfg!(windows) { "Windows" } else { "Linux or a Steam Deck" }),
        String::new(),
        "Saves: in game/save (and game/saves/<n> for more saves). They started as a copy of the saves Homeport had".into(),
        "when this copy was made; playing here changes only these. To take one back to Homeport, choose its folder".into(),
        "under \"Import this save\" on the game's set-up page.".into(),
        String::new(),
        "Profiles and controller settings: in homeport/settings.".into(),
        "If the game doesn't start, what it said is in game/last_run.log.".into(),
        String::new(),
    ]
    .join(nl)
}

/// The settings files the copy starts with (profiles, controllers), from
/// this computer's settings folder.
const SETTINGS: [&str; 2] = ["profiles.json", "input.toml"];

/// Where the copy of `game` goes in `parent`.
pub fn destination(game: &Path, parent: &Path) -> PathBuf {
    parent.join(format!("{} (portable)", games::file_name_for(&games::name(game))))
}

/// What the copy needs besides the game: the runner (and the arguments
/// for it), the shader translator, the settings files.
pub struct Runner {
    pub exe: PathBuf,
    /// Homeport itself (swrc-gui): the copy's `--add-to-steam` uses it.
    pub gui: Option<PathBuf>,
    pub args: Vec<OsString>,
    pub translator: Option<PathBuf>,
    pub settings: Option<PathBuf>,
}

/// Makes the portable copy of `game` in `parent` (see the module's notes).
/// Checks for room first; `progress(done, total)` in bytes. On any error
/// what was written goes again; the game itself is only read.
pub fn make(game: &Path, parent: &Path, runner: &Runner, progress: &mut dyn FnMut(u64, u64)) -> Result<PathBuf, String> {
    let to = destination(game, parent);
    if to.exists() {
        return Err(format!("{} is there already: choose another place, or remove it first.", to.display()));
    }
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| std::path::absolute(p).unwrap_or(p.to_path_buf()));
    if real(parent).starts_with(real(game)) {
        return Err("That folder is inside the game's own folder: choose a place outside it.".into());
    }
    // While it's copied nothing else may change the game: it can't be
    // played, prepared, moved or deleted, and save sync leaves it alone.
    // Marked first, then looked (net::start_playing does the same).
    let copying = crate::net::Copying::start(game)?;
    free_to_copy(game)?;
    // A save sync was just bringing in: done first.
    drop(games::lock_saves(game));
    let plan = plan(game)?;
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let extra = size(&runner.exe) + runner.gui.as_deref().map_or(0, size) + translator_files(runner).iter().map(|(f, _)| size(f)).sum::<u64>();
    let total = plan.bytes + extra;
    if let Some(free) = library::free_at(parent)
        && free < total + (512u64 << 20)
    {
        return Err(format!(
            "Not enough room: the copy needs {} and {} has {} free.",
            library::size_text(total),
            parent.display(),
            library::size_text(free)
        ));
    }
    std::fs::create_dir_all(&to).map_err(|e| format!("could not make {}: {e}", to.display()))?;
    let made = fill(game, &to, &plan, runner, total, progress);
    drop(copying);
    if let Err(e) = made {
        let _ = std::fs::remove_dir_all(&to);
        return Err(format!("The copy stopped: {e}. Nothing of the game was changed."));
    }
    Ok(to)
}

/// Err while the game is played (from Steam too), moved or being prepared.
fn free_to_copy(game: &Path) -> Result<(), String> {
    if crate::net::playing(game) {
        return Err("This game is being played or moved. Close it first, then make the copy. (Not open? Play it once and close it.)".into());
    }
    if game.join(games::PREPARING).exists() {
        return Err("This game is being prepared, or that was stopped part way. Prepare it first, then make the copy.".into());
    }
    Ok(())
}

fn fill(game: &Path, to: &Path, plan: &Plan, runner: &Runner, total: u64, progress: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    let mut done = 0u64;
    let mut copy = |from: &Path, dest: &Path, done: &mut u64| -> Result<(), String> {
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("could not make {}: {e}", d.display()))?;
        }
        let n = std::fs::copy(from, dest).map_err(|e| format!("could not copy {}: {e}", from.display()))?;
        let want = std::fs::metadata(from).map(|m| m.len()).unwrap_or(n);
        if n != want {
            return Err(format!("{} came out short", dest.display()));
        }
        *done += n;
        progress(*done, total);
        Ok(())
    };
    let g = to.join("game");
    std::fs::create_dir_all(&g).map_err(|e| e.to_string())?;
    for (from, rel) in &plan.files {
        copy(from, &g.join(rel), &mut done)?;
    }
    // Where the save picker's pictures go (Homeport makes it before play).
    std::fs::create_dir_all(g.join("save_thumbs")).map_err(|e| e.to_string())?;
    let bin = to.join("homeport");
    let exe_name = if cfg!(windows) { "swrc.exe" } else { "swrc" };
    copy(&runner.exe, &bin.join(exe_name), &mut done)?;
    let gui_name = if cfg!(windows) { "swrc-gui.exe" } else { "swrc-gui" };
    if let Some(gui) = &runner.gui {
        copy(gui, &bin.join(gui_name), &mut done)?;
    }
    for (from, rel) in translator_files(runner) {
        copy(&from, &bin.join(rel), &mut done)?;
    }
    // A settings folder beside swrc makes it keep its settings there
    // (swrc_profiles::portable_dir), not in this computer's user folder.
    let settings = bin.join("settings");
    std::fs::create_dir_all(&settings).map_err(|e| e.to_string())?;
    if let Some(s) = &runner.settings {
        for f in SETTINGS {
            if s.join(f).is_file() {
                std::fs::copy(s.join(f), settings.join(f)).map_err(|e| format!("could not copy {f}: {e}"))?;
            }
        }
    }
    let args = relative_args(&runner.args, game);
    let title = games::name(game);
    let (script, text) = if cfg!(windows) {
        ("Play.bat", script_windows(&title, &format!("..\\homeport\\{exe_name}"), &args))
    } else {
        ("play.sh", script_unix(&title, &format!("../homeport/{exe_name}"), &args))
    };
    std::fs::write(to.join(script), text).map_err(|e| format!("could not write {script}: {e}"))?;
    std::fs::write(to.join("README.txt"), readme(&title, script)).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut run = vec![to.join(script), bin.join(exe_name)];
        run.extend(runner.gui.as_ref().map(|_| bin.join(gui_name)));
        run.extend(translator_files(runner).into_iter().map(|(_, r)| bin.join(r)).filter(|p| p.file_name().is_some_and(|n| n == "swrc_xlate")));
        for p in run {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The arguments Homeport plays the game with now (its current save),
/// with the log beside it, as `swrc-gui --launch` adds.
fn play_args(game: &Path) -> Result<Vec<OsString>, String> {
    let slots = games::Slots::load(game);
    let slot = slots.get(&slots.current).cloned().ok_or("no save slot")?;
    let mut args = games::play_args(game, &slot)?;
    args.extend(["--log".into(), game.join("last_run.log").into()]);
    Ok(args)
}

/// The shader translator's files and where they go beside the runner:
/// the one file a release ships (self-contained), or a whole `xlate`
/// folder (a build that needs .NET, as from source), which the runtime
/// looks for there too.
fn translator_files(runner: &Runner) -> Vec<(PathBuf, PathBuf)> {
    let Some(t) = &runner.translator else { return Vec::new() };
    match t.parent().filter(|d| d.file_name().is_some_and(|n| n == "xlate")) {
        None => vec![(t.clone(), PathBuf::from(t.file_name().unwrap_or_default()))],
        Some(dir) => {
            fn walk(base: &Path, rel: &Path, out: &mut Vec<(PathBuf, PathBuf)>) {
                for e in std::fs::read_dir(base.join(rel)).into_iter().flatten().flatten() {
                    let r = rel.join(e.file_name());
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        walk(base, &r, out);
                    } else {
                        out.push((e.path(), Path::new("xlate").join(&r)));
                    }
                }
            }
            let mut out = Vec::new();
            walk(dir, Path::new(""), &mut out);
            out
        }
    }
}

/// The runner and arguments the game plays with now (the version it's set
/// to, its current save), for a portable copy.
pub fn runner_for(game: &Path) -> Result<Runner, String> {
    let picked = crate::runtimes::pick(game, &play_args(game)?)?;
    let translator = crate::cli_path().ok().and_then(|c| c.parent().and_then(crate::runtimes::translator));
    let gui = std::env::current_exe().ok().filter(|e| e.file_stem().is_some_and(|n| n == "swrc-gui"));
    Ok(Runner { exe: picked.exe, gui, args: picked.args, translator, settings: swrc_profiles::config_dir() })
}

/// `swrc-gui --add-portable-to-steam <copy>` (the copy's `Play.bat
/// --add-to-steam`): the copy's launch script as a Steam shortcut, with
/// art from SteamGridDB when the copy's settings have a key. Run from the
/// copy's homeport/ folder, whose settings/ is then the settings folder.
pub fn add_to_steam(copy: &Path) -> Result<String, String> {
    let copy = std::path::absolute(copy).map_err(|e| e.to_string())?;
    let game = copy.join("game");
    let script = copy.join(if cfg!(windows) { "Play.bat" } else { "play.sh" });
    if !script.is_file() || !games::is_prepared(&game) {
        return Err(format!("{} isn't a portable copy of a game", copy.display()));
    }
    let jpeg = crate::steam::icon_jpeg(&game);
    let icon = jpeg.as_ref().and_then(|j| {
        let path = game.join("control").join("icon.png");
        image::load_from_memory_with_format(j, image::ImageFormat::Jpeg).ok()?.save(&path).ok()?;
        Some(path)
    });
    let key = crate::settings_path()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("steamgriddb_key").and_then(|k| k.as_str()).map(str::to_owned));
    let name = games::supported_name(&game).or_else(|| crate::steam::nacp_name(&game)).unwrap_or_else(|| games::name(&game));
    let sc = crate::steam::Shortcut { name, exe: script, start_dir: copy.clone(), args: Vec::new(), icon };
    crate::steam::add(&sc, jpeg.as_deref(), key.as_deref())
}

impl crate::SwrcApp {
    /// Err while a portable copy of the game in `folder` is being made.
    pub fn not_copying(&self, folder: &Path) -> Result<(), String> {
        // This Homeport's own, from the moment it was asked for.
        if self.portable.as_ref().is_some_and(|m| m.from == folder) {
            return Err(crate::net::COPYING_WORDS.into());
        }
        crate::net::not_copying(folder)
    }

    /// Makes the portable copy of `game` in `parent` in the background.
    pub fn start_portable(&mut self, game: PathBuf, parent: PathBuf) {
        if let Err(e) = free_to_copy(&game) {
            self.portable_note = (game, e);
            return;
        }
        let runner = match runner_for(&game) {
            Ok(r) => r,
            Err(e) => {
                self.portable_note = (game, e);
                return;
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let from = game.clone();
        std::thread::spawn(move || {
            let mut last = std::time::Instant::now();
            let progress_tx = tx.clone();
            let result = make(&from, &parent, &runner, &mut |done, total| {
                if last.elapsed() > std::time::Duration::from_millis(200) {
                    last = std::time::Instant::now();
                    let _ = progress_tx.send(crate::MoveMsg::Progress(done, total));
                }
            });
            let _ = tx.send(crate::MoveMsg::Done(result));
        });
        self.portable_note = (game.clone(), "Copying… The copy gets its own saves (copies of the ones here), kept inside it.".into());
        self.portable = Some(crate::Moving { from: game, rx, done: 0, total: 0 });
    }

    pub fn poll_portable(&mut self, ctx: &eframe::egui::Context) {
        let Some(m) = &mut self.portable else { return };
        let mut finished = None;
        while let Ok(msg) = m.rx.try_recv() {
            match msg {
                crate::MoveMsg::Progress(d, t) => (m.done, m.total) = (d, t),
                crate::MoveMsg::Done(r) => finished = Some(r),
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        let Some(result) = finished else { return };
        let game = m.from.clone();
        self.portable = None;
        let words = match result {
            Err(e) => e,
            Ok(to) => format!(
                "Made {}. To play, {} in it: Homeport isn't needed. Its saves are inside the copy, apart from the ones here: playing one doesn't change the other.",
                to.display(),
                if cfg!(windows) { "double-click Play.bat" } else { "run play.sh" }
            ),
        };
        self.portable_note = (game, words);
    }

    /// Under Make a portable copy… in Properties: its progress, what it did.
    pub fn portable_ui(&mut self, ui: &mut eframe::egui::Ui, folder: &Path) {
        use eframe::egui;
        if let Some(m) = &self.portable
            && m.from == folder
        {
            ui.add_space(6.0);
            let f = if m.total > 0 { m.done as f32 / m.total as f32 } else { 0.0 };
            ui.add(egui::ProgressBar::new(f).text(format!("Copying: {} of {}", library::size_text(m.done), library::size_text(m.total))));
        }
        if self.portable_note.0 == folder && !self.portable_note.1.is_empty() {
            ui.add_space(6.0);
            ui.label(egui::RichText::new(&self.portable_note.1).color(crate::brand::MUTED));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hp_portable_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(p: &Path, n: usize) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![b'x'; n]).unwrap();
    }

    /// A prepared game folder as Homeport leaves one.
    fn game(root: &Path) -> PathBuf {
        let g = root.join("My Game");
        let m = crate::module_file_name();
        for (f, n) in [
            (format!("recomp/{m}"), 100),
            ("recomp/swrc_image.bin".into(), 50),
            ("recomp/swrc_modules.json".into(), 5),
            ("recomp/swrc_funcs_0.c".into(), 1000),
            ("recomp/swrc_funcs_0.obj".into(), 1000),
            ("romfs.bin".into(), 70),
            ("romfs/a.txt".into(), 70),
            ("exefs/main.nso".into(), 500),
            ("shader_cache/x.spv".into(), 9),
            ("save/0/data".into(), 3),
            ("fonts/a.bfttf".into(), 4),
            ("prepare.log".into(), 9),
            ("saves/2/0/data".into(), 3),
            ("saves.json".into(), 2),
            ("save_thumbs/1.png".into(), 2),
            ("reports/Homeport report - My Game - 1.zip".into(), 11),
            ("problem_reports/100/save/data".into(), 11),
            ("problem_reports/100/screenshot.bmp".into(), 11),
            ("save_backups/1/data".into(), 11),
            ("programs/2/save_backups/1/data".into(), 11),
            ("homeport_game.json".into(), 11),
            ("meta.json".into(), 2),
            ("programs/2/recomp/swrc_image.bin".into(), 6),
            ("programs/2/recomp/swrc_funcs_1.c".into(), 600),
            ("programs/2/exefs/main.nso".into(), 600),
            ("programs/2/romfs.bin".into(), 7),
        ] {
            write(&g.join(f), n);
        }
        g
    }

    #[test]
    fn leaves_out_what_playing_does_not_read() {
        let root = scratch("plan");
        let g = game(&root);
        let p = plan(&g).unwrap();
        let rels: Vec<String> = p.files.iter().map(|(_, r)| r.to_string_lossy().replace('\\', "/")).collect();
        let m = crate::module_file_name();
        let mut want = vec![
            "fonts/a.bfttf".to_string(),
            "meta.json".into(),
            "programs/2/recomp/swrc_image.bin".into(),
            "programs/2/romfs.bin".into(),
            format!("recomp/{m}"),
            "recomp/swrc_image.bin".into(),
            "recomp/swrc_modules.json".into(),
            "romfs.bin".into(),
            "save/0/data".into(),
            "save_thumbs/1.png".into(),
            "saves.json".into(),
            "saves/2/0/data".into(),
            "shader_cache/x.spv".into(),
        ];
        want.sort();
        let mut got = rels.clone();
        got.sort();
        assert_eq!(got, want);
        assert_eq!(p.bytes, 100 + 50 + 5 + 70 + 9 + 3 + 4 + 2 + 6 + 7 + 3 + 2 + 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn makes_paths_relative_to_the_game() {
        let g = Path::new("/games/My Game");
        let args: Vec<OsString> = ["run", "--module", "/games/My Game/recomp/game.so", "--title", "My Game", "--saves", "/games/My Game/save", "--mod", "/elsewhere/m"]
            .iter()
            .map(OsString::from)
            .collect();
        let r = relative_args(&args, g);
        let s: Vec<String> = r.iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(s, ["run", "--module", "recomp/game.so", "--title", "My Game", "--saves", "save", "--mod", "/elsewhere/m"]);
    }

    #[test]
    fn scripts_quote_their_arguments() {
        let args: Vec<OsString> = ["run", "--title", "Kirby's 100% Fun", "--saves", "save"].iter().map(OsString::from).collect();
        let bat = script_windows("Kirby's 100% Fun & <Co>", "..\\homeport\\swrc.exe", &args);
        assert!(bat.contains("cd /d \"%~dp0game\""), "{bat}");
        assert!(bat.contains("\"..\\homeport\\swrc.exe\" \"run\" \"--title\" \"Kirby's 100%% Fun\" \"--saves\" \"save\"\r\n"), "{bat}");
        assert!(bat.contains("\r\nif not \"%errorlevel%\"==\"0\" (\r\n"), "{bat}");
        assert!(bat.contains("rem Kirby's 100 Fun  Co: plays"), "{bat}");
        let sh = script_unix("Kirby's 100% Fun", "../homeport/swrc", &args);
        assert!(sh.starts_with("#!/bin/sh\n"));
        assert!(sh.contains("cd \"$here/game\" || exit 1\n"), "{sh}");
        assert!(sh.contains("exec \"$here/homeport/swrc-gui\" --add-portable-to-steam \"$here\"\n"), "{sh}");
        assert!(bat.contains("if /i \"%~1\"==\"--add-to-steam\" (\r\n  \"%~dp0homeport\\swrc-gui.exe\" --add-portable-to-steam \"%~dp0.\"\r\n"), "{bat}");
        assert!(sh.contains("exec '../homeport/swrc' 'run' '--title' 'Kirby'\\''s 100% Fun' '--saves' 'save'\n"), "{sh}");
    }

    /// By hand, on a real prepared game: HP_PORTABLE_GAME (its folder),
    /// HP_PORTABLE_TO (where the copy goes), HP_PORTABLE_RUNNER (swrc.exe;
    /// a swrc_xlate beside it is taken too). Settings files aren't copied.
    #[test]
    #[ignore]
    fn makes_a_real_copy() {
        let var = |k: &str| PathBuf::from(std::env::var_os(k).unwrap_or_else(|| panic!("set {k}")));
        let (game, to, exe) = (var("HP_PORTABLE_GAME"), var("HP_PORTABLE_TO"), var("HP_PORTABLE_RUNNER"));
        let translator = exe.parent().and_then(crate::runtimes::translator);
        let gui = std::env::var_os("HP_PORTABLE_GUI").map(PathBuf::from);
        let runner = Runner { exe, gui, args: play_args(&game).unwrap(), translator, settings: None };
        let made = make(&game, &to, &runner, &mut |d, t| {
            if d == t {
                println!("copied {}", library::size_text(t));
            }
        })
        .unwrap();
        println!("made {}", made.display());
    }

    fn bare(root: &Path) -> Runner {
        let exe = root.join("bin").join("swrc.exe");
        write(&exe, 40);
        Runner { exe, gui: None, args: vec!["run".into()], translator: None, settings: None }
    }

    #[test]
    fn refuses_a_game_in_use_and_keeps_its_marker() {
        use crate::net;
        let root = scratch("in_use");
        let g = game(&root);
        let r = bare(&root);
        let out = root.join("out");
        let copy = |to: &Path| make(&g, to, &r, &mut |_, _| {});
        // Played (from Steam, say): refused, and still marked after.
        net::set_playing(&g, true);
        assert!(copy(&out).unwrap_err().contains("being played"));
        assert!(net::playing(&g) && !g.join(net::COPYING).exists() && !out.exists());
        net::set_playing(&g, false);
        // Being prepared.
        std::fs::write(g.join(games::PREPARING), b"").unwrap();
        assert!(copy(&out).unwrap_err().contains("being prepared"));
        assert!(g.join(games::PREPARING).exists() && !g.join(net::COPYING).exists() && !out.exists());
        std::fs::remove_file(g.join(games::PREPARING)).unwrap();
        // Another copy of it.
        let other = net::Copying::start(&g).unwrap();
        assert!(copy(&out).unwrap_err().contains("being made already"));
        assert!(net::copying(&g), "the other copy's marker went");
        drop(other);
        assert!(!net::copying(&g));
        // A marker left by a copy that was cut off (nothing holds it).
        std::fs::write(g.join(net::COPYING), b"").unwrap();
        assert!(!net::copying(&g));
        let to = copy(&out).unwrap();
        assert!(!g.join(net::COPYING).exists() && !to.join("game").join(net::COPYING).exists());
        // Marked as played while it's copied, by something that doesn't
        // look (an older Homeport): the copy's end leaves that.
        make(&g, &root.join("out2"), &r, &mut |_, _| net::set_playing(&g, true)).unwrap();
        assert!(net::playing(&g));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nothing_else_happens_to_a_game_while_it_is_copied() {
        use crate::net;
        let root = scratch("blocked");
        let g = game(&root);
        std::fs::write(g.join("meta.json"), r#"{"title_id":"01006f8002326000"}"#).unwrap();
        let before = library::folder_size(&g);
        let mut seen = 0;
        let r = bare(&root);
        make(&g, &root.join("out"), &r, &mut |_, _| {
            seen += 1;
            if seen > 1 {
                return;
            }
            let no = |r: Result<(), String>| assert_eq!(r.unwrap_err(), net::COPYING_WORDS);
            assert!(net::copying(&g));
            no(net::start_playing(&g));
            assert!(!net::playing(&g));
            // From Steam or a desktop shortcut (`--launch`).
            no(games::launch(&g).map(drop));
            no(games::delete_build(&g).map(drop));
            no(library::move_game(&g, &root.join("lib"), "My Game", &mut |_, _| {}).map(drop));
            // In Homeport.
            let mut app = crate::SwrcApp::default();
            app.play(g.clone());
            assert_eq!(app.said.take().unwrap().0, net::COPYING_WORDS);
            let ctx = eframe::egui::Context::default();
            for what in [crate::couch::Do::Play(g.clone()), crate::couch::Do::PlaySave(g.clone(), "1".into()), crate::couch::Do::NewSave(g.clone())] {
                app.carry_out(&ctx, what);
                assert_eq!(app.said.take().unwrap().0, net::COPYING_WORDS);
            }
            app.output = g.display().to_string();
            for a in [crate::Action::Prepare, crate::Action::Extract, crate::Action::Recompile, crate::Action::Build] {
                no(app.commands(a).map(drop));
                app.start(a);
                assert!(!app.running && !g.join(games::PREPARING).exists());
            }
            app.start_move(g.clone(), root.join("lib"));
            assert!(app.moving.is_none() && app.move_note == net::COPYING_WORDS);
        })
        .unwrap();
        assert!(seen > 1);
        assert_eq!(library::folder_size(&g), before);
        assert!(g.join("recomp").join(crate::module_file_name()).is_file() && !root.join("lib").exists());
        // This Homeport's own copy counts from the moment it's asked for.
        let mut app = crate::SwrcApp::default();
        assert!(app.not_copying(&g).is_ok());
        app.portable = Some(crate::Moving { from: g.clone(), rx: std::sync::mpsc::channel().1, done: 0, total: 0 });
        assert!(app.not_copying(&g).is_err() && app.not_copying(&root).is_ok());
        // Done: it plays again.
        net::start_playing(&g).unwrap();
        assert!(net::playing(&g));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn makes_a_copy_and_leaves_the_game_alone() {
        let root = scratch("make");
        let g = game(&root);
        let bin = root.join("bin");
        write(&bin.join("swrc.exe"), 40);
        write(&bin.join("swrc_xlate.exe"), 30);
        let settings = root.join("settings");
        write(&settings.join("profiles.json"), 8);
        write(&settings.join("homeport.json"), 8);
        let before = library::folder_size(&g);
        let runner = Runner {
            exe: bin.join("swrc.exe"),
            gui: None,
            args: vec!["run".into(), "--module".into(), g.join("recomp").join(crate::module_file_name()).into()],
            translator: Some(bin.join("swrc_xlate.exe")),
            settings: Some(settings.clone()),
        };
        let out = root.join("out");
        let mut last = (0, 0);
        let to = make(&g, &out, &runner, &mut |d, t| last = (d, t)).unwrap();
        assert_eq!(to, out.join("My Game (portable)"));
        assert_eq!(last.0, last.1);
        assert_eq!(library::folder_size(&g), before, "the game changed");
        assert!(!g.join(crate::net::PLAYING).exists() && !g.join(crate::net::COPYING).exists());
        let exe = if cfg!(windows) { "swrc.exe" } else { "swrc" };
        assert!(to.join("homeport").join(exe).is_file());
        assert!(to.join("homeport/swrc_xlate.exe").is_file());
        assert!(to.join("homeport/settings/profiles.json").is_file());
        assert!(!to.join("homeport/settings/homeport.json").exists());
        assert!(to.join("game/save/0/data").is_file() && to.join("game/saves/2/0/data").is_file());
        for gone in ["reports", "problem_reports", "save_backups", "homeport_game.json"] {
            assert!(g.join(gone).exists() && !to.join("game").join(gone).exists(), "{gone}");
        }
        assert!(!to.join("game/recomp/swrc_funcs_0.c").exists() && !to.join("game/exefs").exists());
        let script = if cfg!(windows) { "Play.bat" } else { "play.sh" };
        let text = std::fs::read_to_string(to.join(script)).unwrap();
        assert!(text.contains(&format!("recomp{}{}", std::path::MAIN_SEPARATOR, crate::module_file_name())), "{text}");
        assert!(!text.contains(&*root.to_string_lossy()), "an absolute path: {text}");
        assert!(to.join("README.txt").is_file());
        // A translator that needs .NET: its whole folder, as xlate/.
        write(&bin.join("xlate/swrc_xlate.dll"), 5);
        write(&bin.join("xlate/de/x.resources.dll"), 5);
        let dotnet = Runner { translator: Some(bin.join("xlate/swrc_xlate.dll")), ..Runner { exe: runner.exe.clone(), gui: None, args: runner.args.clone(), translator: None, settings: None } };
        let to3 = make(&g, &root.join("out3"), &dotnet, &mut |_, _| {}).unwrap();
        assert!(to3.join("homeport/xlate/swrc_xlate.dll").is_file() && to3.join("homeport/xlate/de/x.resources.dll").is_file());
        assert!(!to3.join("homeport/settings/profiles.json").exists());
        // Again: refused, the first copy kept.
        assert!(make(&g, &out, &runner, &mut |_, _| {}).unwrap_err().contains("there already"));
        assert!(to.join("game/meta.json").is_file());
        // Inside the game's own folder: refused.
        assert!(make(&g, &g.join("save"), &runner, &mut |_, _| {}).unwrap_err().contains("inside the game"));
        // A runner that isn't there: nothing left behind.
        let gone = Runner { exe: bin.join("missing.exe"), ..runner };
        let e = make(&g, &root.join("out2"), &gone, &mut |_, _| {}).unwrap_err();
        assert!(e.contains("Nothing of the game was changed"), "{e}");
        assert!(!root.join("out2").join("My Game (portable)").exists());
        assert_eq!(library::folder_size(&g), before);
        let _ = std::fs::remove_dir_all(&root);
    }
}
