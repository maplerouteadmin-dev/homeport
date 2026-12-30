//! What a Rust panic in swrc leaves behind. Without this, a panic on a game
//! thread (inside a host function the game called) aborted the process with
//! no message, and a panic on any other thread (audio, movies, shader
//! workers, the window, save sync) ended that thread only, leaving a frozen
//! or silent game. Now every panic writes the thread's name, the place, the
//! message and a backtrace to the log (last_run.log for a game), and during
//! a game run:
//! - inside a host function (`catch`): the game is stopped through the
//!   kernel's fatal path, with the sentence `catch` returns;
//! - anywhere else: the game is ended at once (`vk::fault::stop`), after a
//!   save being written.
//!
//! Either way the last "error: " line says plainly what happened, for
//! Homeport's error window; out of graphics memory says so.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    /// How many `catch`es this thread is inside.
    static CAUGHT: Cell<u32> = const { Cell::new(0) };
    /// The part of Homeport this thread's last panic was in (`part_of`),
    /// for game stats.
    static PART: Cell<Option<swrc_profiles::gamestats::Part>> = const { Cell::new(None) };
}

/// A game is running: a panic nobody catches ends it.
static STOP_GAME: AtomicBool = AtomicBool::new(false);

/// How the sentence for a failure of our own begins.
pub const FAILED: &str = "Homeport's runtime failed";
/// How the sentence for running out of graphics memory begins.
pub const GPU_OUT: &str = "the graphics card ran out of memory";

/// The most backtrace lines written (a game module's frames are many and
/// nameless).
const MOST_LINES: usize = 120;

/// Installs the hook (once is enough; again replaces it). `game`: this
/// process runs a game, and a panic that nobody catches ends it.
pub fn install(game: bool) {
    STOP_GAME.store(game, Ordering::SeqCst);
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::panic::set_hook(Box::new(hook)));
}

fn hook(info: &std::panic::PanicHookInfo<'_>) {
    let thread = std::thread::current();
    let name = thread.name().map(str::to_owned).unwrap_or_else(|| format!("{:?}", thread.id()));
    let msg = message(info.payload());
    let place = info.location().map(|l| l.to_string()).unwrap_or_else(|| "an unknown place".into());
    PART.with(|p| p.set(Some(part_of(info.location().map(|l| l.file()).unwrap_or(""), &name))));
    // The same first line as Rust's own hook (Homeport looks for
    // "panicked at"), then where it came from.
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let mut text = format!("thread '{name}' panicked at {place}:\n{msg}\n[panic] backtrace of thread '{name}':\n");
    let lines: Vec<&str> = trace.lines().collect();
    for l in lines.iter().take(MOST_LINES) {
        text.push_str("[panic] ");
        text.push_str(l);
        text.push('\n');
    }
    if lines.len() > MOST_LINES {
        text.push_str(&format!("[panic] ({} more lines)\n", lines.len() - MOST_LINES));
    }
    {
        use std::io::Write;
        let mut e = std::io::stderr().lock();
        let _ = e.write_all(text.as_bytes());
        let _ = e.flush();
    }
    if CAUGHT.with(Cell::get) > 0 || !STOP_GAME.load(Ordering::SeqCst) {
        return;
    }
    let said = sentence(&format!("the {name} thread"), &msg);
    record(&said);
    crate::vk::fault::stop(&said)
}

/// The panic's message.
pub fn message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    }
}

/// The line the player reads (after "error: "): `place` is where it
/// happened ("the audio thread", "host function 0x…").
pub fn sentence(place: &str, msg: &str) -> String {
    let msg = msg.lines().next().unwrap_or("").trim();
    let msg: String = msg.chars().take(200).collect();
    if msg.contains("OUT_OF_DEVICE_MEMORY") {
        format!(
            "{GPU_OUT}, so the game can't go on ({msg}, in {place}). \
             Close other games and programs, set Resolution on the Graphics page of the in-game menu lower, \
             or restart the device, then start the game again"
        )
    } else {
        format!("{FAILED} in {place} and the game can't go on ({msg}). This is a bug in Homeport, not something you did")
    }
}

/// Runs `f`; a panic in it comes back as the sentence for the player
/// (the hook has logged it), for the caller to stop the game with.
pub fn catch<R>(place: impl FnOnce() -> String, f: impl FnOnce() -> R) -> Result<R, String> {
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            CAUGHT.with(|c| c.set(c.get() - 1));
        }
    }
    CAUGHT.with(|c| c.set(c.get() + 1));
    let out = Out;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    drop(out);
    r.map_err(|p| {
        let said = sentence(&place(), &message(&*p));
        record(&said);
        said
    })
}

/// A sentence of ours (`sentence`): the kind of crash for game stats, or
/// None for any other message.
pub fn kind_of(said: &str) -> Option<swrc_profiles::gamestats::CrashKind> {
    use swrc_profiles::gamestats::CrashKind;
    if said.starts_with(GPU_OUT) {
        Some(CrashKind::GraphicsMemory)
    } else if said.starts_with(FAILED) {
        Some(CrashKind::Homeport)
    } else {
        None
    }
}

fn record(said: &str) {
    if let Some(kind) = kind_of(said) {
        let part = PART.with(Cell::take);
        let part = if kind == swrc_profiles::gamestats::CrashKind::GraphicsMemory { Some(swrc_profiles::gamestats::Part::Graphics) } else { part };
        crate::session::crash_in(kind, swrc_profiles::gamestats::Place::Homeport, None, part);
    }
}

/// The part of Homeport a panic at source file `file` on thread `thread`
/// was in (coarse, for game stats): by the file, else by the thread's job.
/// Other: neither says (`session::crash_in` makes it "startup" before the
/// first picture).
pub fn part_of(file: &str, thread: &str) -> swrc_profiles::gamestats::Part {
    use swrc_profiles::gamestats::Part;
    let file = file.replace('\\', "/");
    let name = file.rsplit('/').next().unwrap_or("").trim_end_matches(".rs");
    let dir = |d: &str| file.contains(&format!("/{d}/"));
    let any = |list: &[&str]| list.iter().any(|n| name == *n || name.starts_with(&format!("{n}_")));
    if dir("vk") || dir("nvn") || any(&["vkhle", "vk32", "vk32_gen", "hagi", "present", "display", "gpu", "graphics", "shader", "shaderbar", "image", "raster", "sampler", "movie", "h264", "nvdrv", "vi", "vsync", "mme"]) {
        Part::Graphics
    } else if any(&["audio", "audout", "audren", "audren_effects", "audren_engine", "hwopus"]) {
        Part::Sound
    } else if any(&["fs", "saveinfo", "savepicker", "playlock", "fontpatch"]) {
        Part::Files
    } else if any(&["input", "hid", "devices", "gyro", "padslots", "amiibo", "swkbd", "inline_keyboard"]) {
        Part::Input
    } else if any(&["loader", "startup", "memory"]) {
        Part::Startup
    } else {
        let t = thread.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
        if has(&["audio", "sound"]) {
            Part::Sound
        } else if has(&["gpu", "graphics", "vulkan", "present", "window", "shader", "movie", "record"]) {
            Part::Graphics
        } else if has(&["save", "file"]) {
            Part::Files
        } else {
            Part::Other
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_of_graphics_memory_says_so() {
        let s = sentence("the graphics thread", "vkAllocateMemory: ERROR_OUT_OF_DEVICE_MEMORY");
        assert!(s.starts_with(GPU_OUT), "{s}");
        assert!(s.contains("Resolution") && !s.contains('\n'));
        assert_eq!(kind_of(&s), Some(swrc_profiles::gamestats::CrashKind::GraphicsMemory));
        let s = sentence("the audio thread", "index out of bounds: the len is 3 but the index is 7\nmore");
        assert!(s.starts_with(FAILED) && s.contains("the audio thread") && s.contains("index out of bounds") && !s.contains('\n'), "{s}");
        assert_eq!(kind_of(&s), Some(swrc_profiles::gamestats::CrashKind::Homeport));
        assert_eq!(kind_of("svcBreak 0x1"), None);
    }

    #[test]
    fn panics_name_the_part_of_homeport() {
        use swrc_profiles::gamestats::Part;
        assert_eq!(part_of("crates/swrc-runtime/src/vk/backend.rs", "main"), Part::Graphics);
        assert_eq!(part_of("crates\\swrc-runtime\\src\\nvn\\cmd.rs", "guest 3"), Part::Graphics);
        assert_eq!(part_of("crates/swrc-runtime/src/services/audren.rs", "guest 1"), Part::Sound);
        assert_eq!(part_of("crates/swrc-runtime/src/services/fs.rs", "guest 1"), Part::Files);
        assert_eq!(part_of("crates/swrc-runtime/src/gyro.rs", "x"), Part::Input);
        assert_eq!(part_of("/rustc/abc/library/core/src/slice/index.rs", "audio out"), Part::Sound);
        assert_eq!(part_of("/rustc/abc/library/core/src/option.rs", "guest 0"), Part::Other);
        // Not by a prefix of another name.
        assert_eq!(part_of("crates/swrc-runtime/src/fsr_thing.rs", "x"), Part::Other);
    }

    #[test]
    fn a_caught_panic_comes_back_as_a_sentence() {
        install(false);
        let r: Result<u32, String> = catch(|| "host function 0x1234".into(), || panic!("boom {}", 7));
        let s = r.unwrap_err();
        assert!(s.starts_with(FAILED) && s.contains("host function 0x1234") && s.contains("boom 7"), "{s}");
        assert_eq!(catch(|| String::new(), || 5), Ok(5));
        assert_eq!(CAUGHT.with(Cell::get), 0);
    }

    /// Runs this test again as a process of its own with `how` to do there.
    fn child(how: &str) -> (Option<i32>, String) {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["panics::tests::a_panic_on_any_thread_ends_the_game_with_a_message", "--exact", "--nocapture", "--test-threads=1"])
            .env("SWRC_TEST_PANIC", how)
            .env_remove("RUST_BACKTRACE")
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    /// A thread of the runtime that panics (not inside a host function):
    /// the game ends with one "error: " line, and the log has the thread's
    /// name, the place and a backtrace.
    #[test]
    fn a_panic_on_any_thread_ends_the_game_with_a_message() {
        if let Ok(how) = std::env::var("SWRC_TEST_PANIC") {
            install(true);
            let h = std::thread::Builder::new()
                .name("movie-decode".into())
                .spawn(move || match how.as_str() {
                    "gpu" => panic!("vkAllocateMemory: ERROR_OUT_OF_DEVICE_MEMORY"),
                    "caught" => {
                        let _ = catch(|| "host function 0x10".into(), || panic!("inside"));
                    }
                    _ => panic!("index out of bounds"),
                })
                .unwrap();
            let _ = h.join();
            std::thread::sleep(std::time::Duration::from_secs(if std::env::var("SWRC_TEST_PANIC").unwrap() == "caught" { 0 } else { 30 }));
            return;
        }
        for (how, says) in [("plain", FAILED), ("gpu", GPU_OUT)] {
            let (code, err) = child(how);
            assert_eq!(code, Some(101), "{how}: {err}");
            assert!(err.contains("thread 'movie-decode' panicked at") && err.contains("[panic] backtrace of thread 'movie-decode'"), "{how}: {err}");
            let said: Vec<&str> = err.lines().filter(|l| l.starts_with("error: ")).collect();
            assert!(said.len() == 1 && said[0]["error: ".len()..].starts_with(says) && said[0].contains("movie-decode"), "{how}: {err}");
        }
        // Caught (a host function's guard stops the game its own way): logged,
        // and the process goes on.
        let (code, err) = child("caught");
        assert_eq!(code, Some(0), "{err}");
        assert!(err.contains("panicked at") && !err.lines().any(|l| l.starts_with("error: ")), "{err}");
    }
}
