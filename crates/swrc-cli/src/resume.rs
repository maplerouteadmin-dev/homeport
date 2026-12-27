//! A Prepare that is started again goes on where the last one stopped: a
//! step whose inputs are the same as last time, and whose results are all
//! still there, is not done again. Each such step leaves a small stamp file
//! beside its results when it finishes (and removes it when it starts, so a
//! step that was stopped half-way never passes for done):
//!
//! - `extract`: `<game>/extract.stamp`. The dump files (path, size, time of
//!   last change) and what was asked for; romfs.bin, the code and the DLC
//!   it wrote (name, size; romfs.bin's time too).
//! - `recomp`: `<game>/recomp/recomp.stamp`. A SHA-256 over the code, the
//!   settings, the patches and Homeport's version; every C file and header
//!   it wrote (name, size).
//!
//! Game stats (0.4.9): a Steam Deck's Build failed after 295 minutes, and
//! the Prepare after it copied the whole game and converted the code again
//! before it reached the compile it could carry on with.
//!
//! SWRC_NO_RESUME=1 turns it off (every step is done again).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Bumped whenever what `extract` writes changes, so an older Homeport's
/// extract is done again once.
const EXTRACT_REVISION: u32 = 1;

pub(crate) const EXTRACT_STAMP: &str = "extract.stamp";
pub(crate) const RECOMP_STAMP: &str = "recomp.stamp";

pub(crate) fn off() -> bool {
    swrc_runtime::envs::flag("SWRC_NO_RESUME")
}

/// A file as a stamp names it: size and time of last change (whole
/// nanoseconds since 1970), or None when it isn't there.
fn file_facts(p: &Path) -> Option<(u64, u128)> {
    let m = fs::metadata(p).ok()?;
    if !m.is_file() {
        return None;
    }
    let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some((m.len(), t))
}

/// The files directly in `dir` (name, size), by name; empty when it isn't
/// there.
fn listing(dir: &Path) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (e.file_name().to_string_lossy().into_owned(), m.len()))
        })
        .collect();
    v.sort();
    v
}

/// What an extract was asked to do: the first half of its stamp. None when
/// one of the files can't be looked at (it then never matches).
pub(crate) fn extract_inputs(base: &Path, updates: &[PathBuf], dlc: &[PathBuf], program: Option<u64>, browse: bool) -> Option<String> {
    let mut s = format!("homeport extract {EXTRACT_REVISION}\nprogram {}\nbrowse {}\n", program.unwrap_or(0), browse as u8);
    let mut add = |role: &str, p: &Path| -> Option<()> {
        let (size, time) = file_facts(p)?;
        s.push_str(&format!("{role}\t{size}\t{time}\t{}\n", p.display()));
        Some(())
    };
    add("game", base)?;
    for u in updates {
        add("update", u)?;
    }
    for d in dlc {
        add("dlc", d)?;
    }
    Some(s)
}

/// What an extract left in `out`: the second half of its stamp. None when
/// the game's files or code aren't there.
fn extract_outputs(out: &Path, browse: bool) -> Option<String> {
    let (size, time) = file_facts(&out.join("romfs.bin")).unwrap_or((0, 0));
    let exefs = listing(&out.join("exefs"));
    if exefs.is_empty() || !out.join("meta.json").is_file() {
        return None;
    }
    // A game without a RomFS has no romfs.bin: "0 0" both times.
    let mut s = format!("romfs.bin\t{size}\t{time}\n");
    for (name, size) in exefs {
        s.push_str(&format!("exefs/{name}\t{size}\n"));
    }
    for (name, size) in listing(&out.join("dlc")) {
        s.push_str(&format!("dlc/{name}\t{size}\n"));
    }
    if browse {
        // The browsable copy: only that it is there (it is the player's to
        // look through, and nothing Homeport does reads it).
        s.push_str(&format!("romfs/\t{}\n", out.join("romfs").is_dir() as u8));
    }
    Some(s)
}

const OUTPUTS: &str = "--- written\n";

/// Whether the extract in `out` is the one `inputs` asks for, whole.
pub(crate) fn extract_done(out: &Path, inputs: Option<&str>, browse: bool) -> bool {
    if off() {
        return false;
    }
    let (Some(inputs), Ok(stamp)) = (inputs, fs::read_to_string(out.join(EXTRACT_STAMP))) else { return false };
    let Some((was_in, was_out)) = stamp.split_once(OUTPUTS) else { return false };
    if browse && !out.join("romfs").is_dir() {
        return false;
    }
    was_in == inputs && extract_outputs(out, browse).is_some_and(|now| now == was_out)
}

/// An extract starts: what is in `out` is no longer a finished one.
pub(crate) fn extract_begins(out: &Path) {
    let _ = fs::remove_file(out.join(EXTRACT_STAMP));
}

/// An extract finished. A stamp that can't be written only costs the next
/// Prepare its shortcut.
pub(crate) fn extract_finished(out: &Path, inputs: Option<&str>, browse: bool) {
    if let (Some(inputs), Some(outputs)) = (inputs, extract_outputs(out, browse)) {
        let _ = fs::write(out.join(EXTRACT_STAMP), format!("{inputs}{OUTPUTS}{outputs}"));
    }
}

/// Whether the environment variable `name` may change what the recompile
/// writes: any SWRC_ one that isn't known to belong to another step (the
/// build, its helpers, the compiler setup) or to this shortcut.
fn recomp_switch(name: &str) -> bool {
    const OTHER_STEPS: [&str; 13] = [
        "SWRC_NO_RESUME",
        "SWRC_BUILD_",
        "SWRC_HELPER",
        "SWRC_CC",
        "SWRC_CFLAGS",
        "SWRC_COMPILE_",
        "SWRC_OBJ_CACHE",
        "SWRC_TOOLS_DIR",
        "SWRC_LLVM_URL",
        "SWRC_MSVC_MP",
        "SWRC_NO_BOX",
        "SWRC_NO_FAST_CC",
        "SWRC_NO_SPACE_CHECK",
    ];
    name.starts_with("SWRC_") && !OTHER_STEPS.iter().any(|o| name.starts_with(o))
}

/// The recompile's inputs as one word: a SHA-256 over everything that
/// decides the C it writes.
pub(crate) struct RecompInputs(sha2::Sha256);

impl RecompInputs {
    pub(crate) fn new() -> RecompInputs {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(format!("homeport recomp {}\n", env!("CARGO_PKG_VERSION")));
        // This swrc itself (size, time of last change): a build of the same
        // version with another recompiler converts again.
        let me = std::env::current_exe().ok().and_then(|p| file_facts(&p));
        h.update(format!("swrc {me:?}\n"));
        // What changes the C besides the files: the recompiler's switches
        // (SWRC_LATE_PADS, SWRC_RECOMP_LOCALS, SWRC_SEED, ...). Every
        // SWRC_ variable counts, but those of the other steps: one too
        // many converts again, one too few would keep the wrong C.
        let mut switches: Vec<(String, String)> = std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .filter(|(k, _)| recomp_switch(k))
            .collect();
        switches.sort();
        for (name, value) in switches {
            h.update(format!("{name}={value}\n"));
        }
        RecompInputs(h)
    }

    /// A named piece (a module, the settings, a patch).
    pub(crate) fn add(&mut self, name: &str, bytes: &[u8]) {
        use sha2::Digest;
        self.0.update(format!("{name}\t{}\n", bytes.len()));
        self.0.update(bytes);
    }

    pub(crate) fn finish(self) -> String {
        use sha2::Digest;
        hex::encode(self.0.finalize())
    }
}

/// The generated sources in `dir` (name, size): what a compile reads.
fn recomp_outputs(dir: &Path) -> String {
    listing(dir)
        .into_iter()
        .filter(|(n, _)| n.ends_with(".c") || n.ends_with(".h") || n == "recomp_report.json")
        .map(|(n, size)| format!("{n}\t{size}\n"))
        .collect()
}

/// Whether `dir` holds the whole result of a recompile of `inputs`: every
/// C file and header it wrote, at its size (a Prepare that finished has
/// removed them, and is converted again).
pub(crate) fn recomp_done(dir: &Path, inputs: &str) -> bool {
    if off() {
        return false;
    }
    let Ok(stamp) = fs::read_to_string(dir.join(RECOMP_STAMP)) else { return false };
    let Some((was_in, was_out)) = stamp.split_once(OUTPUTS) else { return false };
    was_in.trim() == inputs && !was_out.is_empty() && recomp_outputs(dir) == was_out
}

pub(crate) fn recomp_begins(dir: &Path) {
    let _ = fs::remove_file(dir.join(RECOMP_STAMP));
}

pub(crate) fn recomp_finished(dir: &Path, inputs: &str) {
    let outputs = recomp_outputs(dir);
    if outputs.contains(".c\t") {
        let _ = fs::write(dir.join(RECOMP_STAMP), format!("{inputs}\n{OUTPUTS}{outputs}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recompiler's own switches make another result; the build's and
    /// the compiler setup's don't.
    #[test]
    fn only_the_recompilers_switches_count() {
        for yes in ["SWRC_LATE_PADS", "SWRC_RECOMP_LOCALS", "SWRC_SEED", "SWRC_JTLOG", "SWRC_SOMETHING_NEW"] {
            assert!(recomp_switch(yes), "{yes}");
        }
        for no in ["SWRC_NO_RESUME", "SWRC_BUILD_JOBS", "SWRC_HELPER_SECRET", "SWRC_CC", "SWRC_CFLAGS", "SWRC_OBJ_CACHE_MB", "PATH", "CC"] {
            assert!(!recomp_switch(no), "{no}");
        }
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("swrc-resume-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn game(d: &Path) -> (PathBuf, PathBuf) {
        let dump = d.join("game.nsp");
        fs::write(&dump, b"dump").unwrap();
        let out = d.join("out");
        fs::create_dir_all(out.join("exefs")).unwrap();
        fs::write(out.join("exefs/main.nso"), b"NSO0....").unwrap();
        fs::write(out.join("romfs.bin"), vec![1u8; 4096]).unwrap();
        fs::write(out.join("meta.json"), b"{}").unwrap();
        (dump, out)
    }

    #[test]
    fn an_unchanged_extract_is_not_done_again() {
        let d = temp("same");
        let (dump, out) = game(&d);
        let inputs = extract_inputs(&dump, &[], &[], None, false);
        assert!(inputs.is_some());
        // Nothing says it finished yet.
        assert!(!extract_done(&out, inputs.as_deref(), false));
        extract_finished(&out, inputs.as_deref(), false);
        assert!(extract_done(&out, inputs.as_deref(), false));
        // The same files asked for again: still done.
        assert!(extract_done(&out, extract_inputs(&dump, &[], &[], None, false).as_deref(), false));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_changed_dump_or_another_update_is_extracted_again() {
        let d = temp("changed");
        let (dump, out) = game(&d);
        let inputs = extract_inputs(&dump, &[], &[], None, false);
        extract_finished(&out, inputs.as_deref(), false);
        // An update was added.
        let update = d.join("update.nsp");
        fs::write(&update, b"update").unwrap();
        assert!(!extract_done(&out, extract_inputs(&dump, &[update], &[], None, false).as_deref(), false));
        // Another program of the title, or the browsable copy asked for.
        assert!(!extract_done(&out, extract_inputs(&dump, &[], &[], Some(2), false).as_deref(), false));
        assert!(!extract_done(&out, extract_inputs(&dump, &[], &[], None, true).as_deref(), true));
        // The dump itself was replaced (another size).
        fs::write(&dump, b"another dump").unwrap();
        assert!(!extract_done(&out, extract_inputs(&dump, &[], &[], None, false).as_deref(), false));
        // A dump that is gone never matches.
        fs::remove_file(&dump).unwrap();
        assert_eq!(extract_inputs(&dump, &[], &[], None, false), None);
        assert!(!extract_done(&out, None, false));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_missing_or_cut_short_result_is_extracted_again() {
        let d = temp("results");
        let (dump, out) = game(&d);
        let inputs = extract_inputs(&dump, &[], &[], None, false);
        extract_finished(&out, inputs.as_deref(), false);
        assert!(extract_done(&out, inputs.as_deref(), false));
        // romfs.bin cut short (a full disk, a copy that was stopped).
        fs::write(out.join("romfs.bin"), vec![1u8; 100]).unwrap();
        assert!(!extract_done(&out, inputs.as_deref(), false));
        // Put back whole, but a module of the code is gone.
        fs::write(out.join("romfs.bin"), vec![1u8; 4096]).unwrap();
        extract_finished(&out, inputs.as_deref(), false);
        assert!(extract_done(&out, inputs.as_deref(), false));
        fs::remove_file(out.join("exefs/main.nso")).unwrap();
        assert!(!extract_done(&out, inputs.as_deref(), false));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_extract_that_was_stopped_is_not_done() {
        let d = temp("stopped");
        let (dump, out) = game(&d);
        let inputs = extract_inputs(&dump, &[], &[], None, false);
        extract_finished(&out, inputs.as_deref(), false);
        // The next one starts (and is then stopped half-way).
        extract_begins(&out);
        assert!(!extract_done(&out, inputs.as_deref(), false));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_recompile_is_kept_while_its_c_files_are_there() {
        let d = temp("recomp");
        let word = |code: &[u8], settings: &str| {
            let mut i = RecompInputs::new();
            i.add("main", code);
            i.add("settings", settings.as_bytes());
            i.finish()
        };
        let a = word(b"code", "x = 1");
        assert_eq!(a, word(b"code", "x = 1"));
        assert_ne!(a, word(b"code", "x = 2"));
        assert_ne!(a, word(b"other code", "x = 1"));
        // Nothing written: nothing to keep.
        recomp_finished(&d, &a);
        assert!(!recomp_done(&d, &a));
        fs::write(d.join("swrc_funcs_0.c"), b"int a;").unwrap();
        fs::write(d.join("swrc_runtime.h"), b"// h").unwrap();
        recomp_finished(&d, &a);
        assert!(recomp_done(&d, &a));
        assert!(!recomp_done(&d, &word(b"code", "x = 2")));
        // An object beside them changes nothing.
        fs::write(d.join("swrc_funcs_0.obj"), b"obj").unwrap();
        assert!(recomp_done(&d, &a));
        // A C file cut short, or removed by the tidy-up after a finished
        // Prepare: converted again.
        fs::write(d.join("swrc_funcs_0.c"), b"int").unwrap();
        assert!(!recomp_done(&d, &a));
        fs::remove_file(d.join("swrc_funcs_0.c")).unwrap();
        assert!(!recomp_done(&d, &a));
        // A recompile that starts takes the stamp away.
        fs::write(d.join("swrc_funcs_0.c"), b"int a;").unwrap();
        assert!(recomp_done(&d, &a));
        recomp_begins(&d);
        assert!(!recomp_done(&d, &a));
        fs::remove_dir_all(d).unwrap();
    }
}
