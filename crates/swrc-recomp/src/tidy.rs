//! Build files a prepared game no longer needs.
//!
//! `swrc recomp` writes the game's code as C (swrc_funcs_*.c, a few hundred
//! MB) and `swrc build` compiles each file to an object file beside it
//! (.obj or .o) before linking them into the module (game.dll or game.so).
//! Once the module is linked, playing reads only:
//!
//! - the module (game.dll / game.so, game_late.* when there is one),
//! - swrc_image.bin (the game's data the code runs on),
//! - swrc_modules.json and swrc_hle.json (how the image is laid out, which
//!   SDK functions the runtime stands in for), main.npdm,
//! - swrc_symbols.txt and game.map (names in crash reports).
//!
//! Homeport reads recomp_report.json (code patches the build was given,
//! Report a problem), swrc_build_opt.txt and learned_functions.txt (code a
//! run found that the next Prepare adds). Those stay too.
//!
//! Since 0.4.5 the object files stay as well, with the manifest that says
//! what each was made from (crate::incremental) and the few earlier objects
//! of files a code patch changed: preparing again (after adding or removing
//! a code patch) then compiles only the files whose C changed, minutes
//! instead of hours. They take about as much room as the module itself.
//! Only the files named by [`is_build_file`] go, and object files the
//! manifest doesn't list (a build of an older Homeport, or one that
//! stopped). [`remove_build_files_all`] removes the kept objects too.

use std::path::{Path, PathBuf};

/// Whether a file of a recomp folder is a build file: the generated C and
/// headers, object files (and ones a stopped compile left half written),
/// precompiled headers, the linker's response file and import library, and
/// a module a stopped link left half written (game.so.linking).
pub fn is_build_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n.ends_with(".tmp") && n.starts_with("swrc_") {
        return true;
    }
    [".c", ".h", ".obj", ".o", ".pch", ".gch", ".rsp", ".lib", ".exp", ".ilk", ".a", ".linking"].iter().any(|x| n.ends_with(x))
}

/// A game's recomp folders: `recomp/`, and `programs/<n>/recomp/` for a
/// title of several programs (Kingdom Hearts HD 1.5+2.5 ReMIX).
pub fn recomp_dirs(game: &Path) -> Vec<PathBuf> {
    let mut out = vec![game.join("recomp")];
    if let Ok(rd) = std::fs::read_dir(game.join("programs")) {
        let mut more: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("recomp")).collect();
        more.sort();
        out.extend(more);
    }
    out.retain(|d| d.is_dir());
    out
}

fn is_object(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".obj") || n.ends_with(".o")
}

/// The build files of a game folder (with their sizes) that can go: only
/// from recomp folders whose module was linked (a build that failed keeps
/// its files, to look into or carry on from). The objects the next Prepare
/// can use again stay.
pub fn build_files(game: &Path) -> Vec<(PathBuf, u64)> {
    files(game, false)
}

/// [`build_files`] with the kept objects (and the cache of earlier ones).
pub fn build_files_all(game: &Path) -> Vec<(PathBuf, u64)> {
    files(game, true)
}

fn files(game: &Path, all: bool) -> Vec<(PathBuf, u64)> {
    let module = crate::compile::module_file_name("game");
    let mut out = Vec::new();
    for dir in recomp_dirs(game) {
        if !dir.join(&module).is_file() {
            continue;
        }
        let kept = if all { Default::default() } else { crate::incremental::listed_objects(&dir) };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_file() && is_build_file(&name) && !(is_object(&name) && kept.contains(&name)) {
                out.push((e.path(), meta.len()));
            }
            if all && meta.is_file() && name == crate::incremental::MANIFEST {
                out.push((e.path(), meta.len()));
            }
            if all && meta.is_dir() && name == crate::incremental::CACHE_DIR {
                for c in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
                    if let Ok(m) = c.metadata()
                        && m.is_file()
                    {
                        out.push((c.path(), m.len()));
                    }
                }
            }
        }
    }
    out.sort();
    out
}

/// The bytes of objects a game keeps for its next Prepare (see
/// [`build_files`]): kept objects and the cache of earlier ones.
pub fn kept_size(game: &Path) -> u64 {
    let all: u64 = build_files_all(game).iter().map(|(_, n)| n).sum();
    all.saturating_sub(build_files_size(game))
}

/// Total bytes of [`build_files`].
pub fn build_files_size(game: &Path) -> u64 {
    build_files(game).iter().map(|(_, n)| n).sum()
}

/// What [`remove_build_files`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Removed {
    pub files: usize,
    pub bytes: u64,
    /// Files that could not be removed (in use, read-only), with why.
    pub failed: Vec<(PathBuf, String)>,
}

/// Removes a game folder's build files (see [`build_files`]).
pub fn remove_build_files(game: &Path) -> Removed {
    remove(build_files(game))
}

/// Removes them all, the objects kept for the next Prepare too: that one
/// then compiles everything.
pub fn remove_build_files_all(game: &Path) -> Removed {
    let r = remove(build_files_all(game));
    for dir in recomp_dirs(game) {
        let _ = std::fs::remove_dir(dir.join(crate::incremental::CACHE_DIR));
    }
    r
}

fn remove(files: Vec<(PathBuf, u64)>) -> Removed {
    let mut r = Removed::default();
    for (p, n) in files {
        match std::fs::remove_file(&p) {
            Ok(()) => {
                r.files += 1;
                r.bytes += n;
            }
            Err(e) => r.failed.push((p, e.to_string())),
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc_tidy_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn knows_build_files() {
        for f in [
            "swrc_funcs_0.c",
            "swrc_funcs_12_late.c",
            "swrc_funcs_0.obj",
            "swrc_funcs_0.o",
            "swrc_funcs_42-74bbfe51.obj.tmp",
            "swrc_table.c",
            "swrc_glue.obj",
            "swrc_funcs.h",
            "swrc_image.h",
            "swrc_runtime.h",
            "swrc_link.rsp",
            "game.lib",
            "game.exp",
        ] {
            assert!(is_build_file(f), "{f}");
        }
        for f in [
            "game.dll",
            "game_late.dll",
            "game.so",
            "game.dylib",
            "game.pdb",
            "game.map",
            "swrc_image.bin",
            "swrc_modules.json",
            "swrc_hle.json",
            "swrc_symbols.txt",
            "main.npdm",
            "recomp_report.json",
            "swrc_build_opt.txt",
            "swrc_late_sources.txt",
            "learned_functions.txt",
        ] {
            assert!(!is_build_file(f), "{f}");
        }
    }

    #[test]
    fn removes_only_what_playing_does_not_need() {
        let g = scratch("game");
        let module = crate::compile::module_file_name("game");
        let r = g.join("recomp");
        std::fs::create_dir_all(&r).unwrap();
        for f in ["swrc_funcs_0.c", "swrc_funcs_0.obj", "swrc_funcs.h", "swrc_link.rsp"] {
            std::fs::write(r.join(f), vec![1u8; 100]).unwrap();
        }
        let keep = [module.as_str(), "swrc_image.bin", "swrc_modules.json", "swrc_hle.json", "swrc_symbols.txt", "game.map", "recomp_report.json", "main.npdm"];
        for f in keep {
            std::fs::write(r.join(f), b"x").unwrap();
        }
        // A program whose build failed (no module): its files stay.
        let p = g.join("programs").join("2").join("recomp");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("swrc_funcs_0.c"), b"int x;").unwrap();
        assert_eq!(recomp_dirs(&g), vec![r.clone(), p.clone()]);
        assert_eq!(build_files_size(&g), 400);
        let done = remove_build_files(&g);
        assert_eq!((done.files, done.bytes, done.failed.len()), (4, 400, 0));
        for f in keep {
            assert!(r.join(f).is_file(), "{f} went");
        }
        assert!(!r.join("swrc_funcs_0.c").exists() && !r.join("swrc_funcs_0.obj").exists());
        assert!(p.join("swrc_funcs_0.c").is_file());
        // Again: nothing left to do.
        assert_eq!(remove_build_files(&g), Removed::default());
        let _ = std::fs::remove_dir_all(&g);
    }

    /// The objects the manifest lists stay for the next Prepare; others
    /// (an older build's, a stopped one's) go, and so does all the C.
    #[test]
    fn keeps_the_objects_the_next_prepare_uses() {
        let g = scratch("keep");
        let r = g.join("recomp");
        std::fs::create_dir_all(r.join(crate::incremental::CACHE_DIR)).unwrap();
        let module = crate::compile::module_file_name("game");
        std::fs::write(r.join(&module), b"x").unwrap();
        for f in ["swrc_funcs_0.c", "swrc_funcs_0.obj", "swrc_funcs_1.c", "swrc_funcs_1.obj", "swrc_runtime.h"] {
            std::fs::write(r.join(f), vec![1u8; 100]).unwrap();
        }
        std::fs::write(r.join(crate::incremental::CACHE_DIR).join(format!("{}.{}.obj", "1".repeat(32), "2".repeat(32))), vec![1u8; 50]).unwrap();
        let m = crate::incremental::Manifest::load(&r);
        m.record(&r, "swrc_funcs_0.obj", &"a".repeat(32));
        m.compact(&r).unwrap();
        let names = |v: Vec<(PathBuf, u64)>| v.into_iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names(build_files(&g)), ["swrc_funcs_0.c", "swrc_funcs_1.c", "swrc_funcs_1.obj", "swrc_runtime.h"]);
        assert_eq!(build_files_all(&g).len(), 7);
        let done = remove_build_files(&g);
        assert_eq!(done.files, 4);
        assert!(r.join("swrc_funcs_0.obj").is_file() && crate::incremental::can_reuse(&r));
        assert!(kept_size(&g) >= 150);
        let done = remove_build_files_all(&g);
        assert_eq!(done.files, 3);
        assert!(!r.join(crate::incremental::CACHE_DIR).exists() && !crate::incremental::can_reuse(&r));
        assert!(r.join(&module).is_file());
        let _ = std::fs::remove_dir_all(&g);
    }
}
