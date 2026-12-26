//! Files an older Homeport built with clang's instruction scheduler off.
//!
//! Before 0.4.4, when the compiler crashed on a file, `swrc build` tried it
//! once more with `-mllvm -enable-misched=false` and kept what came out. With
//! clang 18.1 (Ubuntu's 18.1.3, the Steam Deck's build box) that crash is the
//! compiler tripping over machine code its instruction selection already got
//! wrong, and with the scheduler off the wrong code is kept: Mystery Dungeon
//! DX's swrc_f_9bac050 wrote through a register never set and crashed at
//! boot on Linux; Smash and Mario Golf carried such files too. Since 0.4.4 a
//! crashed file is built at -O0 instead, which is always right.
//!
//! What the build left on disk says which files took that path: Prepare's
//! log (`prepare.log` in the game's folder, Homeport 0.3.1 and later) has a
//! line for each, `<file>: the compiler crashed: building it again with
//! -mllvm -enable-misched=false`. Nothing else records it (the object files
//! don't name their flags, and the list of lighter files (LIGHT_LIST) left
//! those out). So a file is suspect when the log says so and nothing since
//! has built it again:
//!
//! - a later line in the log built it again at -O0 (the scheduler-off try
//!   crashed too) or on its own after the others (out of memory: lighter
//!   flags, scheduler on): not suspect;
//! - LIGHT_LIST names it at O0 (that later -O0 try, or [`rebuild`] with
//!   `swrc build --at-o0`): not suspect;
//! - its object file is newer than the log (built again since, by hand):
//!   not suspect.
//!
//! What it can't see: a game whose log was written again since (a Build or
//! Prepare after the one that crashed; an incremental Build may have kept
//! the old object), a game built with `swrc build` by hand (no log), or a
//! log that was deleted. Those look clean.
//!
//! Fixing it needs the build files (the C code and every object file): then
//! only those files are compiled again, at -O0, and the module relinked.
//! A game whose build files were tidied away (Prepare removes them since
//! 0.4.1) can only be fixed by preparing it again.

use std::path::{Path, PathBuf};

/// The game folder's log of its last Prepare (or Build).
pub const LOG: &str = "prepare.log";

/// What the log said about one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Said {
    /// Built again with the scheduler off, and that was kept.
    SchedulerOff,
    /// Built again some other way after that (-O0, on its own).
    BuiltAgain,
}

/// The files of each Build step in `log` that kept scheduler-off code: one
/// list per "── Build ──" section, in order (a title of several programs
/// builds its first program, then programs/1, programs/2 ...). A log
/// without sections (or with lines before the first) counts as one.
pub fn parse_log(log: &str) -> Vec<Vec<String>> {
    let mut sections: Vec<Vec<(String, Said)>> = vec![Vec::new()];
    let mut seen_build = false;
    for line in log.lines() {
        let line = line.trim_end();
        if let Some(title) = line.strip_prefix("── ").and_then(|l| l.strip_suffix(" ──")) {
            if title == "Build" {
                // Lines before the first Build header (extract, recomp ...)
                // stay with it.
                if seen_build {
                    sections.push(Vec::new());
                }
                seen_build = true;
            }
            continue;
        }
        let Some((src, rest)) = line.split_once(": ") else { continue };
        if !src.ends_with(".c") || src.contains(' ') {
            continue;
        }
        let said = if let Some(flags) = rest.strip_prefix("the compiler crashed: building it again with ") {
            if flags.contains("enable-misched=false") {
                Said::SchedulerOff
            } else {
                Said::BuiltAgain
            }
        } else if rest.starts_with("ran out of memory: building it again on its own") {
            Said::BuiltAgain
        } else {
            continue;
        };
        let s = sections.last_mut().unwrap();
        s.retain(|(f, _)| f != src);
        s.push((src.to_string(), said));
    }
    sections
        .into_iter()
        .map(|s| {
            let mut files: Vec<String> = s.into_iter().filter(|(_, said)| *said == Said::SchedulerOff).map(|(f, _)| f).collect();
            files.sort();
            files
        })
        .collect()
}

/// One recomp folder of a game with files to build again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspect {
    /// The recomp folder (`recomp/`, or `programs/<n>/recomp/`).
    pub dir: PathBuf,
    /// The C files (swrc_funcs_N.c) whose objects kept scheduler-off code.
    pub files: Vec<String>,
    /// Whether the build files are still there, so that only these files
    /// can be compiled again ([`rebuild_args`]); otherwise the game has to
    /// be prepared again.
    pub rebuildable: bool,
}

fn object_ext() -> &'static str {
    if cfg!(windows) { "obj" } else { "o" }
}

/// The recomp folder of the `n`th Build step of a Prepare of `game`.
fn build_dir(game: &Path, n: usize) -> PathBuf {
    if n == 0 { game.join("recomp") } else { game.join("programs").join(n.to_string()).join("recomp") }
}

/// The recomp folders of the prepared game in `game` that hold code built
/// with the scheduler off (see the module's notes); empty when none do or
/// when nothing says so.
pub fn scan(game: &Path) -> Vec<Suspect> {
    let log_path = game.join(LOG);
    let Ok(bytes) = std::fs::read(&log_path) else { return Vec::new() };
    let log = String::from_utf8_lossy(&bytes);
    let log_time = std::fs::metadata(&log_path).and_then(|m| m.modified()).ok();
    let module = crate::compile::module_file_name("game");
    let mut out = Vec::new();
    for (n, files) in parse_log(&log).into_iter().enumerate() {
        if files.is_empty() {
            continue;
        }
        let dir = build_dir(game, n);
        // Not prepared (or not any more): nothing to fix.
        if !dir.join(&module).is_file() {
            continue;
        }
        let at_o0: std::collections::HashSet<String> = crate::compile::read_light_list(&dir)
            .into_iter()
            .filter(|f| f.level == crate::compile::LightLevel::None)
            .map(|f| f.src)
            .collect();
        let files: Vec<String> = files
            .into_iter()
            .filter(|f| !at_o0.contains(f))
            .filter(|f| {
                let obj = std::fs::metadata(dir.join(f).with_extension(object_ext())).and_then(|m| m.modified()).ok();
                !matches!((obj, log_time), (Some(o), Some(l)) if o > l)
            })
            .collect();
        if files.is_empty() {
            continue;
        }
        let rebuildable = has_build_files(&dir, &files);
        out.push(Suspect { dir, files, rebuildable });
    }
    out
}

/// Whether `dir` still has everything a build of only `files` needs: their
/// C code, and the C code and object file of every other file of the game's
/// modules (otherwise the build would compile those too, or can't).
fn has_build_files(dir: &Path, files: &[String]) -> bool {
    if !files.iter().all(|f| dir.join(f).is_file()) {
        return false;
    }
    let Ok(mut sources) = crate::compile::module_sources(dir) else { return false };
    sources.extend(crate::compile::late_sources(dir).unwrap_or_default());
    sources.iter().all(|s| files.contains(s) || dir.join(s).with_extension(object_ext()).is_file())
}

/// The `swrc` arguments that build `s`'s files again at -O0 and relink.
pub fn rebuild_args(s: &Suspect) -> Vec<std::ffi::OsString> {
    vec!["build".into(), "--recomp".into(), s.dir.clone().into(), "--at-o0".into(), s.files.join(",").into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG_TEXT: &str = "Homeport 0.4.2 (linux)\n\n── Recompile ──\nswrc_funcs_9.c: not a line about the compiler\n\
── Build ──\nCompiling 400 C files (2 GB) with the host C compiler, all CPU cores at once...\n\
swrc_funcs_27.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n\
swrc_funcs_66.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n\
swrc_funcs_61.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n\
swrc_funcs_61.c: ran out of memory: building it again on its own after the others\n\
swrc_funcs_80.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n\
swrc_funcs_80.c: the compiler crashed: building it again with -O0\n\
swrc_funcs_5.c: the compiler crashed: building it again with -O0\n\
Built game.so (900 MB) in 3000s.\n\
── Build ──\n\
swrc_funcs_3.c: the compiler crashed: building it again with /clang:-mllvm /clang:-enable-misched=false\n\
── Tidy up ──\n";

    #[test]
    fn reads_the_files_that_kept_scheduler_off_code() {
        let s = parse_log(LOG_TEXT);
        assert_eq!(s, vec![vec!["swrc_funcs_27.c".to_string(), "swrc_funcs_66.c".into()], vec!["swrc_funcs_3.c".to_string()]]);
        // Today's builds never say it; an old log of a clean build neither.
        assert_eq!(parse_log("Homeport 0.4.4 (linux)\n── Build ──\nswrc_funcs_1.c: the compiler crashed: building it again with -O0\n"), vec![Vec::<String>::new()]);
        assert_eq!(parse_log(""), vec![Vec::<String>::new()]);
        // swrc build's own output, without Homeport's headers.
        assert_eq!(parse_log("swrc_funcs_221.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n"), vec![vec!["swrc_funcs_221.c".to_string()]]);
    }

    /// A made-up prepared game: recomp/ with a module, C and object files
    /// for `n` sources, and the log.
    fn game(tag: &str, n: usize, log: &str) -> PathBuf {
        let g = std::env::temp_dir().join(format!("swrc_oldsched_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&g);
        let r = g.join("recomp");
        std::fs::create_dir_all(&r).unwrap();
        for i in 0..n {
            std::fs::write(r.join(format!("swrc_funcs_{i}.c")), b"/* c */").unwrap();
            std::fs::write(r.join(format!("swrc_funcs_{i}.{}", object_ext())), b"obj").unwrap();
        }
        for f in ["swrc_table", "swrc_glue"] {
            std::fs::write(r.join(format!("{f}.c")), b"/* c */").unwrap();
            std::fs::write(r.join(format!("{f}.{}", object_ext())), b"obj").unwrap();
        }
        std::fs::write(r.join(crate::compile::module_file_name("game")), b"module").unwrap();
        // The log after the objects (it's written as the build goes on).
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(g.join(LOG), log).unwrap();
        g
    }

    fn crashed(files: &[usize]) -> String {
        let mut s = "Homeport 0.4.0 (linux)\n\n── Build ──\n".to_string();
        for f in files {
            s += &format!("swrc_funcs_{f}.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n");
        }
        s
    }

    #[test]
    fn finds_them_in_a_prepared_game() {
        let g = game("found", 8, &crashed(&[2, 5]));
        let found = scan(&g);
        assert_eq!(found, vec![Suspect { dir: g.join("recomp"), files: vec!["swrc_funcs_2.c".into(), "swrc_funcs_5.c".into()], rebuildable: true }]);
        assert_eq!(
            rebuild_args(&found[0]).iter().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(),
            ["build", "--recomp", &g.join("recomp").display().to_string(), "--at-o0", "swrc_funcs_2.c,swrc_funcs_5.c"]
        );
        std::fs::remove_dir_all(&g).unwrap();
    }

    #[test]
    fn nothing_without_a_log_or_a_module() {
        let g = game("nolog", 4, &crashed(&[1]));
        std::fs::remove_file(g.join(LOG)).unwrap();
        assert!(scan(&g).is_empty());
        std::fs::write(g.join(LOG), crashed(&[1])).unwrap();
        assert_eq!(scan(&g).len(), 1);
        // Not prepared (the module is gone: Delete build, or a failed link).
        std::fs::remove_file(g.join("recomp").join(crate::compile::module_file_name("game"))).unwrap();
        assert!(scan(&g).is_empty());
        std::fs::remove_dir_all(&g).unwrap();
        assert!(scan(&g).is_empty(), "a folder that isn't there");
    }

    #[test]
    fn built_again_since_is_not_suspect() {
        let g = game("again", 6, &crashed(&[1, 3, 4]));
        // 1: rebuilt at -O0 (swrc build --at-o0 or a later crash) ...
        std::fs::write(g.join("recomp").join(crate::compile::LIGHT_LIST), "swrc_funcs_1.c\tO0\nswrc_funcs_3.c\tO1\n").unwrap();
        // ... 4: its object is newer than the log (built by hand since).
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(g.join("recomp").join(format!("swrc_funcs_4.{}", object_ext())), b"new").unwrap();
        // 3 at O1 only says how hard it was optimised, not that the
        // scheduler was on.
        assert_eq!(scan(&g)[0].files, vec!["swrc_funcs_3.c".to_string()]);
        std::fs::write(g.join("recomp").join(crate::compile::LIGHT_LIST), "swrc_funcs_1.c\tO0\nswrc_funcs_3.c\tO0\n").unwrap();
        assert!(scan(&g).is_empty());
        std::fs::remove_dir_all(&g).unwrap();
    }

    #[test]
    fn tidied_games_need_preparing_again() {
        let g = game("tidy", 5, &crashed(&[2]));
        let r = g.join("recomp");
        // Prepare's last step removed the C and object files.
        crate::tidy::remove_build_files(&g);
        assert!(!r.join("swrc_funcs_2.c").exists());
        assert_eq!(scan(&g), vec![Suspect { dir: r.clone(), files: vec!["swrc_funcs_2.c".into()], rebuildable: false }]);
        std::fs::remove_dir_all(&g).unwrap();
        // Only another file's object missing: not just these files either.
        let g = game("tidy2", 5, &crashed(&[2]));
        std::fs::remove_file(g.join("recomp").join(format!("swrc_funcs_0.{}", object_ext()))).unwrap();
        assert!(!scan(&g)[0].rebuildable);
        // The suspect's own object missing is fine (it's built anyway).
        std::fs::write(g.join("recomp").join(format!("swrc_funcs_0.{}", object_ext())), b"obj").unwrap();
        std::fs::remove_file(g.join("recomp").join(format!("swrc_funcs_2.{}", object_ext()))).unwrap();
        assert!(scan(&g)[0].rebuildable);
        std::fs::remove_dir_all(&g).unwrap();
    }

    #[test]
    fn programs_of_one_title_each_have_their_own() {
        let log = format!("{}── Build ──\nnothing here\n── Build ──\nswrc_funcs_0.c: the compiler crashed: building it again with -mllvm -enable-misched=false\n", crashed(&[1]));
        let g = game("programs", 3, &log);
        // programs/2/recomp, prepared; programs/1 had nothing.
        let p = g.join("programs/2/recomp");
        std::fs::create_dir_all(&p).unwrap();
        for f in ["swrc_funcs_0", "swrc_table", "swrc_glue"] {
            std::fs::write(p.join(format!("{f}.c")), b"/* c */").unwrap();
            std::fs::write(p.join(format!("{f}.{}", object_ext())), b"obj").unwrap();
        }
        std::fs::write(p.join(crate::compile::module_file_name("game")), b"module").unwrap();
        std::fs::write(g.join(LOG), &log).unwrap();
        let found = scan(&g);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].dir.clone(), found[0].files.clone()), (g.join("recomp"), vec!["swrc_funcs_1.c".to_string()]));
        assert_eq!((found[1].dir.clone(), found[1].files.clone()), (p, vec!["swrc_funcs_0.c".to_string()]));
        std::fs::remove_dir_all(&g).unwrap();
    }
}
