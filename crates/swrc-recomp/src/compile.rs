//! Builds generated C sources with the host C compiler (MSVC, clang or gcc),
//! located through the `cc` crate so a developer prompt is not required.

use crate::{Error, Result, incremental};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A module loadable by `swrc-run` (.dll / .so / .dylib).
    SharedLibrary,
    /// A standalone executable (the sources must provide `main`).
    Executable,
}

pub fn host_target() -> &'static str {
    if cfg!(all(target_env = "msvc", target_arch = "aarch64")) {
        "aarch64-pc-windows-msvc"
    } else if cfg!(target_env = "msvc") {
        "x86_64-pc-windows-msvc"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "aarch64-apple-darwin"
    } else if cfg!(target_os = "macos") {
        "x86_64-apple-darwin"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

/// File name of a shared module for this host, e.g. `game.dll`.
pub fn module_file_name(stem: &str) -> String {
    if cfg!(windows) {
        format!("{stem}.dll")
    } else if cfg!(target_os = "macos") {
        format!("{stem}.dylib")
    } else {
        format!("{stem}.so")
    }
}

/// The generated sources in `dir` that make up a module.
pub fn module_sources(dir: &Path) -> Result<Vec<String>> {
    let late: std::collections::HashSet<String> = late_sources(dir).unwrap_or_default().into_iter().collect();
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        let generated = (name.starts_with("swrc_funcs_") && name.ends_with(".c")) || name == "swrc_table.c" || name == "swrc_glue.c";
        if generated && (!late.contains(&name) || name == "swrc_glue.c") {
            out.push(name);
        }
    }
    out.sort();
    if out.is_empty() {
        return Err(Error::Compile(format!("no generated sources in {} (run `swrc recomp` first)", dir.display())));
    }
    Ok(out)
}

/// The generated sources of the second module (game_late: the code of the
/// modules the program loads itself), when the recompile made one.
pub fn late_sources(dir: &Path) -> Option<Vec<String>> {
    let list = std::fs::read_to_string(dir.join(crate::emit::LATE_SOURCES)).ok()?;
    let mut out: Vec<String> = list.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect();
    out.push("swrc_table_late.c".into());
    out.push("swrc_glue.c".into());
    out.sort();
    Some(out)
}

/// Compiles `sources` (paths relative to `dir`) into `out`.
/// The file naming the flags a module's objects were built with: the main
/// module's keeps its old name; others (game_late) have their own, so
/// building one at another level leaves the other's objects alone.
fn stamp_name(out: &Path) -> String {
    match out.file_stem().map(|s| s.to_string_lossy().to_string()) {
        Some(s) if s != "game" => format!("swrc_build_opt_{s}.txt"),
        _ => "swrc_build_opt.txt".to_string(),
    }
}

pub fn build(dir: &Path, sources: &[String], out: &Path, kind: Kind, opt_level: u32) -> Result<Reuse> {
    build_with(dir, sources, out, kind, opt_level, &mut |_, _, _| {})
}

/// A compiler's kind and version, as "clang 19.1", "gcc 14.2",
/// "clang-cl 19.1" or "msvc 19.44" (the version left out when it can't be
/// read).
fn compiler_name(tool: &cc::Tool) -> String {
    let file = tool.path().file_stem().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let kind = if tool.is_like_msvc() {
        if file.contains("clang") { "clang-cl" } else { "msvc" }
    } else if tool.is_like_clang() {
        "clang"
    } else {
        "gcc"
    };
    // MSVC says its version when run alone ("... Version 19.44.35207 for
    // x64"); the others with --version.
    let mut c = quiet(Command::new(tool.path()));
    if kind != "msvc" {
        c.arg("--version");
    }
    for (k, v) in tool.env() {
        c.env(k, v);
    }
    let said = c.output().map(|o| format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))).unwrap_or_default();
    version_in(&said).map_or_else(|| kind.to_string(), |v| format!("{kind} {v}"))
}

/// The first "<n>.<n>" after the word "version" (any case), else in the
/// first line: "19.1" of "clang version 19.1.7", "14.2" of "gcc (GCC) 14.2.1".
fn version_in(said: &str) -> Option<String> {
    let two = |t: &str| {
        t.split(|c: char| !(c.is_ascii_digit() || c == '.')).find_map(|w| {
            let mut p = w.split('.').filter(|x| !x.is_empty());
            let (a, b) = (p.next()?, p.next()?);
            Some(format!("{a}.{b}"))
        })
    };
    let lower = said.to_ascii_lowercase();
    lower.find("version").and_then(|at| two(&said[at + 7..])).or_else(|| two(said.lines().next()?))
}

/// [`build`] reporting progress: "compile" (bytes of C whose object file is
/// written) and then "link". Object files are watched as the compiler writes
/// them (MSVC writes one per source beside it).
pub fn build_with(dir: &Path, sources: &[String], out: &Path, kind: Kind, opt_level: u32, progress: crate::Progress) -> Result<Reuse> {
    build_with_flags(dir, sources, out, kind, opt_level, &[], progress)
}

pub use crate::incremental::Reuse;

/// What is special about one file in this build (empty: nothing), part of
/// its fingerprint: a file forced to another optimisation level must not
/// reuse an object made at the usual one, nor the other way round.
fn file_variant(src: &str) -> String {
    if at_o0(src) { "O0".into() } else { String::new() }
}

/// Files the next builds compile at -O0 (/Od) whatever they are asked
/// (`swrc build --at-o0`: files an older Homeport built with the scheduler
/// off, see crate::oldsched). Recorded in LIGHT_LIST as O0. While it is
/// set a build is partial: only those files may be compiled (see plan).
static AT_O0: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn set_at_o0(files: &[String]) {
    *AT_O0.lock().unwrap() = files.to_vec();
}

fn at_o0(src: &str) -> bool {
    AT_O0.lock().unwrap().iter().any(|f| f == src)
}

fn partial() -> bool {
    !AT_O0.lock().unwrap().is_empty()
}

/// In a partial build (set_at_o0), an object of an older Homeport, which
/// has no manifest line: used as it is when the flags file says it was
/// made with this compiler and these flags and it is newer than its C and
/// the runtime header (what those versions went by).
fn legacy_object(dir: &Path, src: &str, ext: &str, stamp_ok: bool) -> bool {
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(obj) = time(&dir.join(src).with_extension(ext)) else { return false };
    stamp_ok
        && time(&dir.join(src)).is_some_and(|c| c <= obj)
        && time(&dir.join("swrc_runtime.h")).is_none_or(|h| h <= obj)
}

/// Which of `sources` must be compiled: those whose object isn't the one
/// their fingerprint (see crate::incremental) asks for. The others are
/// used as they are, or get their earlier object back from the cache.
/// Returns them, every file's fingerprint and the manifest (which the
/// compiles add to as each finishes).
///
/// A partial build (set_at_o0) compiles only its files: an older build's
/// objects are taken as they are (legacy_object, `stamp_ok`: the flags file
/// names this compiler and flags), and any other file that would have to be
/// compiled refuses it, before anything is touched.
fn plan(dir: &Path, sources: &[String], ext: &str, recipe: &incremental::Recipe, stamp_ok: bool) -> Result<(Vec<String>, HashMap<String, String>, incremental::Manifest, Reuse)> {
    let manifest = incremental::Manifest::load(dir);
    let headers = incremental::Headers::new(dir);
    let obj = |s: &str| Path::new(s).with_extension(ext).to_string_lossy().into_owned();
    // (fingerprint, object current, object an earlier version's and whole)
    let looked = incremental::par_map(sources, |s| {
        let o = obj(s);
        let fp = incremental::fingerprint(dir, s, recipe, &headers, &file_variant(s));
        let current = fp.as_ref().is_some_and(|fp| manifest.is_current(dir, &o, fp));
        let earlier = !current && manifest.get(&o).is_some_and(|e| Some(&e.fp) != fp.as_ref() && manifest.is_current(dir, &o, &e.fp));
        (fp, current, earlier)
    });
    let changed = looked.iter().filter(|l| !l.1).count();
    // Most files changed (an update, another compiler): their old objects
    // won't be wanted again, and are not kept.
    let keep_old = changed * 2 <= sources.len();
    let cache = incremental::Cache::open(dir);
    let mut reuse = Reuse::default();
    let mut stale = Vec::new();
    let mut fps = HashMap::new();
    let partial = partial();
    let mut refused = 0;
    for (s, (fp, current, earlier)) in sources.iter().zip(looked) {
        let o = obj(s);
        let fp = fp.unwrap_or_default();
        fps.insert(s.clone(), fp.clone());
        if current {
            reuse.reused += 1;
            continue;
        }
        if partial && !at_o0(s) {
            if manifest.get(&o).is_none() && !fp.is_empty() && legacy_object(dir, s, ext, stamp_ok) {
                manifest.record(dir, &o, &fp);
                reuse.reused += 1;
            } else {
                refused += 1;
            }
            continue;
        }
        if earlier
            && keep_old
            && let Some(e) = manifest.get(&o)
        {
            cache.stash(dir, &o, &e);
        }
        if !fp.is_empty()
            && let Some(e) = cache.restore(dir, &o, &fp)
        {
            manifest.put(&o, e);
            reuse.restored += 1;
            continue;
        }
        manifest.invalidate(&o);
        stale.push(s.clone());
    }
    if refused > 0 {
        return Err(Error::Compile(format!(
            "{refused} other file{} of this game's code would have to be compiled again too (it was built with another compiler or other settings than now, or files are missing), so only some files can't be built again: prepare the game again",
            if refused == 1 { "" } else { "s" }
        )));
    }
    reuse.compiled = stale.len();
    Ok((stale, fps, manifest, reuse))
}

/// After the compiles: the manifest rewritten, the cache kept to its size.
fn finish_plan(dir: &Path, manifest: &incremental::Manifest) {
    if let Err(e) = manifest.compact(dir) {
        eprintln!("warning: could not write {}: {e}", dir.join(incremental::MANIFEST).display());
    }
    incremental::Cache::open(dir).prune(incremental::cache_limit());
}

/// [`build_with`] with more flags for gcc and clang (`gcc_flags`; MSVC
/// takes none of them).
pub fn build_with_flags(
    dir: &Path,
    sources: &[String],
    out: &Path,
    kind: Kind,
    opt_level: u32,
    gcc_flags: &[&str],
    progress: crate::Progress,
) -> Result<Reuse> {
    #[cfg(target_os = "linux")]
    stop_on_term::watch();
    // Do this before touching any object files. In particular, a SteamOS
    // compiler can exist but be unusable because the OS image omits /usr/include.
    let tool = working_compiler(kind, opt_level, gcc_flags, progress)?;
    // Which compiler, for Homeport's game stats and help ("Compiler: clang
    // 19.1"): its kind and version only, never where it is.
    eprintln!("Compiler: {}", compiler_name(&tool));
    let out: PathBuf = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()?.join(out)
    };
    let mut cmd: Command = quiet(tool.to_command());
    cmd.current_dir(dir);
    let compiler_id = incremental::compiler_identity(&tool);
    if tool.is_like_msvc() {
        let o = match opt_level {
            0 => "/Od",
            1 => "/O1",
            _ => "/O2",
        };
        // Incremental: only the sources whose object wasn't made from
        // exactly this C, headers, compiler and flags are compiled (see
        // crate::incremental); then everything is linked. The stamp file
        // names the flags, for a bug report.
        let stamp = dir.join(stamp_name(&out));
        // clang-cl (CC=clang-cl) takes the MSVC flags but not /MP: files are
        // compiled by parallel processes instead.
        let clang = tool
            .path()
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("clang"));
        // Extra compiler flags (SWRC_CFLAGS, space separated), in the stamp too.
        let extra: Vec<String> = std::env::var("SWRC_CFLAGS")
            .map(|v| v.split_whitespace().map(String::from).collect())
            .unwrap_or_default();
        let mut stamp_text = if clang { format!("{o} clang") } else { o.to_string() };
        for f in &extra {
            stamp_text += " ";
            stamp_text += f;
        }
        // Only clang-cl may build some files at -O0 (set_at_o0).
        if partial() && !clang {
            return Err(Error::Compile("only some files can be built again with clang or gcc, not with MSVC".into()));
        }
        let mut flags: Vec<&str> = if clang { vec!["/nologo", "/std:c11", "/W0", o, "/c"] } else { vec!["/nologo", "/std:c11", "/MP", "/W3", o, "/c"] };
        flags.extend(extra.iter().map(String::as_str));
        let recipe = incremental::Recipe::new(&compiler_id, &flags, host_target());
        let stamp_ok = std::fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == stamp_text.trim());
        let (stale, fps, manifest, reuse) = plan(dir, sources, "obj", &recipe, stamp_ok)?;
        let record = |s: &str| {
            let o = Path::new(s).with_extension("obj").to_string_lossy().into_owned();
            manifest.record(dir, &o, fps.get(s).map_or("", String::as_str));
        };
        if !stale.is_empty() {
            // MSVC too: one cl.exe per file, through the memory check, the
            // slow-file and out-of-memory retries and the file count. A
            // single `cl /MP` started one compiler per core with no look at
            // memory: Animal Crossing on a 16 GB PC went to 99% memory and
            // swapped for over an hour. /MP stays in the recipe (it doesn't
            // change the code), so objects built before are still used.
            // SWRC_MSVC_MP=1: the old single /MP run.
            if clang || std::env::var("SWRC_MSVC_MP").map_or(true, |v| v != "1") {
                let per_file: Vec<&str> = flags.iter().copied().filter(|f| *f != "/MP").collect();
                run_parallel(&tool, dir, &stale, &per_file, None, &record, progress)?;
            } else {
                let mut c = quiet(tool.to_command());
                c.current_dir(dir).args(&flags).args(&stale);
                run_compiler(c, dir, &stale, "obj", progress)?;
                for s in &stale {
                    record(s);
                }
            }
        }
        std::fs::write(&stamp, &stamp_text)?;
        finish_plan(dir, &manifest);
        progress("compile", 1, 1);
        cmd.args(["/nologo"]);
        // The objects go in a response file: a game with its NROs has ~1,800,
        // past Windows' 32K command line.
        cmd.arg(response_file(dir, sources, "obj")?);
        if kind == Kind::SharedLibrary {
            cmd.arg("/LD");
        }
        cmd.arg(format!("/Fe:{}", out.display()));
        // A linker map beside the module lets the runtime name the function
        // a host crash happened in.
        cmd.arg("/link").arg(format!("/MAP:{}", out.with_extension("map").display()));
        progress("link", 0, 0);
        let res = cmd.output()?;
        progress("link", 1, 1);
        if !res.status.success() {
            return Err(compiler_output_error(format!(
                "{}
{}",
                String::from_utf8_lossy(&res.stdout),
                String::from_utf8_lossy(&res.stderr)
            )));
        }
        Ok(reuse)
    } else {
        // gcc/clang: each file compiled by its own process, all cores at
        // once (one driver run compiles its files one after another), then
        // linked. Incremental as above.
        if let Err(e) = quiet(Command::new(tool.path())).arg("--version").output() {
            return Err(Error::Compile(format!("no C compiler found: {}: {e}", tool.path().display())));
        }
        let o = format!("-O{}", opt_level.min(3));
        let pic = kind == Kind::SharedLibrary;
        let extra: Vec<String> = gcc_flags
            .iter()
            .map(|f| f.to_string())
            .chain(std::env::var("SWRC_CFLAGS").map(|v| v.split_whitespace().map(String::from).collect::<Vec<_>>()).unwrap_or_default())
            .collect();
        let stamp = dir.join(stamp_name(&out));
        let stamp_text = format!("{o} {} {}{}", tool.path().display(), if pic { "pic " } else { "" }, extra.join(" "));
        let mut flags = vec!["-std=c11", "-w", o.as_str(), "-c"];
        if pic {
            flags.push("-fPIC");
        }
        flags.extend(extra.iter().map(String::as_str));
        let recipe = incremental::Recipe::new(&compiler_id, &flags, host_target());
        let stamp_ok = std::fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == stamp_text.trim());
        let (stale, fps, manifest, reuse) = plan(dir, sources, "o", &recipe, stamp_ok)?;
        let record = |s: &str| {
            let o = Path::new(s).with_extension("o").to_string_lossy().into_owned();
            manifest.record(dir, &o, fps.get(s).map_or("", String::as_str));
        };
        if !stale.is_empty() {
            run_parallel(&tool, dir, &stale, &flags, crate::remote::Helper::from_env(), &record, progress)?;
        }
        std::fs::write(&stamp, &stamp_text)?;
        finish_plan(dir, &manifest);
        progress("compile", 1, 1);
        if pic {
            cmd.arg("-shared");
        }
        // Linked under another name and put in place when it's done: a
        // link that fails (a full disk, a broken object) leaves the module
        // that was there, and a game playing it keeps its copy.
        let linking = linking_name(&out);
        let _ = std::fs::remove_file(&linking);
        cmd.arg("-o").arg(&linking).arg(response_file(dir, sources, "o")?).arg("-lm");
        progress("link", 0, 0);
        let res = cmd.output()?;
        progress("link", 1, 1);
        if !res.status.success() || !linking.is_file() {
            let _ = std::fs::remove_file(&linking);
            return Err(compiler_output_error(format!(
                "{}
{}",
                String::from_utf8_lossy(&res.stdout),
                String::from_utf8_lossy(&res.stderr)
            )));
        }
        if let Err(e) = std::fs::rename(&linking, &out) {
            let _ = std::fs::remove_file(&linking);
            return Err(e.into());
        }
        Ok(reuse)
    }
}

/// Where a module is linked before it replaces `out` (beside it, so the
/// rename stays on one drive): game.so -> game.so.linking.
fn linking_name(out: &Path) -> PathBuf {
    let mut name = out.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".linking");
    out.with_file_name(name)
}

/// Writes the object file names of `sources` to `swrc_link.rsp` in `dir`
/// and returns the "@file" argument naming it.
fn response_file(dir: &Path, sources: &[String], ext: &str) -> Result<String> {
    let mut text = String::new();
    for s in sources {
        let obj = Path::new(s).with_extension(ext);
        text += &format!("\"{}\"\n", obj.display().to_string().replace('\\', "/"));
    }
    std::fs::write(dir.join("swrc_link.rsp"), text)?;
    Ok("@swrc_link.rsp".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompilerBoxChoice {
    KeepCompiler,
    UseBox,
    NoBox,
}

/// Pure policy for the Linux fallback. A compiler chosen by the user is
/// never silently replaced, even when it does not work.
fn compiler_box_choice(linux: bool, compiler_works: bool, user_chose: bool, disabled: bool, distrobox: bool) -> CompilerBoxChoice {
    if compiler_works {
        CompilerBoxChoice::KeepCompiler
    } else if linux && !user_chose && !disabled && distrobox {
        CompilerBoxChoice::UseBox
    } else {
        CompilerBoxChoice::NoBox
    }
}

fn compiler_tool(opt_level: u32, compiler: Option<&Path>) -> std::result::Result<cc::Tool, String> {
    let target = host_target();
    let mut build = cc::Build::new();
    if let Some(compiler) = compiler {
        build.compiler(compiler);
    } else if let Some(clang) = preferred_clang_cl() {
        build.compiler(clang);
    }
    build
        .target(target)
        .host(target)
        .opt_level(opt_level)
        .cargo_metadata(false)
        .try_get_compiler()
        .map_err(|e| e.to_string())
}

/// Flags which are common to the real compile, with compile-to-object
/// replaced by a syntax-only check.
fn compiler_check_flags(tool: &cc::Tool, kind: Kind, opt_level: u32, gcc_flags: &[&str]) -> Vec<String> {
    let o = if tool.is_like_msvc() {
        match opt_level {
            0 => "/Od".to_string(),
            1 => "/O1".to_string(),
            _ => "/O2".to_string(),
        }
    } else {
        format!("-O{}", opt_level.min(3))
    };
    let extra: Vec<String> = std::env::var("SWRC_CFLAGS")
        .map(|v| v.split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    if tool.is_like_msvc() {
        let clang = tool
            .path()
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("clang"));
        ["/nologo", "/std:c11", if clang { "/W0" } else { "/W3" }]
            .into_iter()
            .map(String::from)
            .chain([o, "/Zs".to_string()])
            .chain(extra)
            .collect()
    } else {
        ["-std=c11", "-w"]
            .into_iter()
            .map(String::from)
            .chain([o])
            .chain((kind == Kind::SharedLibrary).then(|| "-fPIC".to_string()))
            .chain(gcc_flags.iter().map(|f| f.to_string()))
            .chain(extra)
            .chain(["-fsyntax-only".to_string()])
            .collect()
    }
}

static COMPILER_CHECKS: OnceLock<Mutex<HashMap<String, std::result::Result<(), String>>>> = OnceLock::new();

/// Makes sure the selected compiler can see the platform's C headers. The
/// result is cached because a prepare can build both game and game_late.
fn check_compiler(tool: &cc::Tool, kind: Kind, opt_level: u32, gcc_flags: &[&str], force: bool) -> std::result::Result<(), String> {
    let flags = compiler_check_flags(tool, kind, opt_level, gcc_flags);
    let key = tool.path().to_string_lossy().into_owned();
    let checks = COMPILER_CHECKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut checks = checks.lock().unwrap();
    if !force
        && let Some(result) = checks.get(&key)
    {
        return result.clone();
    }

    let folder = std::env::temp_dir().join(format!("homeport-compiler-check-{}", std::process::id()));
    let source = folder.join("headers.c");
    let mut text = "#include <string.h>\n#include <stdint.h>\n#include <setjmp.h>\n#include <math.h>\n".to_string();
    if cfg!(target_os = "linux") {
        text.push_str("#include <pthread.h>\n");
    }
    text.push_str("int main(void) { return 0; }\n");
    let result = (|| -> std::result::Result<(), String> {
        std::fs::create_dir_all(&folder).map_err(|e| format!("could not make the compiler check folder: {e}"))?;
        std::fs::write(&source, text).map_err(|e| format!("could not write the compiler check: {e}"))?;
        let mut cmd = quiet(tool.to_command());
        cmd.current_dir(&folder).args(&flags).arg(&source);
        let output = cmd.output().map_err(|e| format!("could not start {}: {e}", tool.path().display()))?;
        if output.status.success() {
            Ok(())
        } else {
            let details = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            Err(details.trim().to_string())
        }
    })();
    let _ = std::fs::remove_file(&source);
    let _ = std::fs::remove_dir(&folder);
    checks.insert(key, result.clone());
    result
}

/// Whether a C compiler works here now, without setting anything up
/// (Homeport's checklist before Prepare): Ready, or what Prepare would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompilerState {
    /// Works (its path).
    Ready(PathBuf),
    /// Microsoft's cl works, and Prepare first sets up Homeport's own
    /// clang-cl, the fast compiler (Windows, 0.4.8 on).
    FastNext(PathBuf),
    /// None works, and Prepare sets one up by itself: Windows' Build Tools
    /// (`box_ = false`) or SteamOS's compiler box (`box_ = true`).
    SetUpByPrepare { box_: bool },
    /// None works and Prepare can't set one up: the player installs one.
    Missing(String),
}

pub fn compiler_state() -> CompilerState {
    let pretend = std::env::var("SWRC_TEST_NO_COMPILER").is_ok_and(|v| v == "1");
    let failure = match compiler_tool(2, None) {
        _ if pretend => "SWRC_TEST_NO_COMPILER=1".to_string(),
        Ok(tool) => match check_compiler(&tool, Kind::SharedLibrary, 2, &[], false) {
            Ok(()) => {
                let path = tool.path().to_path_buf();
                let clang = path.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("clang"));
                let chosen = std::env::var_os("CC").is_some() || std::env::var_os("SWRC_CC").is_some();
                let off = std::env::var("SWRC_NO_FAST_CC").is_ok_and(|v| v == "1");
                if cfg!(all(windows, target_env = "msvc")) && !clang && !chosen && !off {
                    return CompilerState::FastNext(path);
                }
                return CompilerState::Ready(path);
            }
            Err(e) => e,
        },
        Err(e) => format!("no C compiler found: {e}"),
    };
    let user_chose = std::env::var_os("CC").is_some() || std::env::var_os("SWRC_CC").is_some();
    let disabled = std::env::var("SWRC_NO_BOX").is_ok_and(|v| v == "1");
    #[cfg(target_os = "linux")]
    let distrobox = command_on_path("distrobox").is_some();
    #[cfg(not(target_os = "linux"))]
    let distrobox = false;
    match compiler_box_choice(cfg!(target_os = "linux"), false, user_chose, disabled, distrobox) {
        CompilerBoxChoice::UseBox => CompilerState::SetUpByPrepare { box_: true },
        CompilerBoxChoice::NoBox if cfg!(windows) && !user_chose && !disabled => CompilerState::SetUpByPrepare { box_: false },
        _ => CompilerState::Missing(failure),
    }
}

/// The C compiler a build would use now, with its version ("clang-cl
/// 22.1"), without setting anything up: for the logs' system block. When
/// none works yet, what Prepare does about it.
pub fn compiler_summary() -> String {
    let named = |p: &Path| compiler_tool(2, Some(p)).map(|t| compiler_name(&t)).unwrap_or_else(|_| "unknown".into());
    match compiler_state() {
        CompilerState::Ready(p) => named(&p),
        CompilerState::FastNext(p) => format!("{} (Prepare sets up clang-cl first)", named(&p)),
        CompilerState::SetUpByPrepare { box_: false } => "none yet (Prepare installs Microsoft's Build Tools first)".into(),
        CompilerState::SetUpByPrepare { box_: true } => "none yet (Prepare sets up the compiler box first)".into(),
        CompilerState::Missing(why) => format!("none ({})", why.lines().next().unwrap_or("").chars().take(160).collect::<String>()),
    }
}

/// Makes sure a working C compiler is there before any long work starts
/// (on SteamOS, sets up the compiler box): the same check a build makes.
/// Returns the compiler's path.
pub fn ensure_compiler(progress: crate::Progress) -> Result<PathBuf> {
    let tool = working_compiler(Kind::SharedLibrary, 2, &[], progress)?;
    #[cfg(windows)]
    if let Some(fast) = fast_compiler(&tool, progress) {
        return Ok(fast);
    }
    Ok(tool.path().to_path_buf())
}

/// Whether `tool` is a clang (clang-cl), not Microsoft's cl.
#[cfg(windows)]
fn is_clang(tool: &cc::Tool) -> bool {
    tool.path().file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains("clang"))
}

/// Windows building with Microsoft's cl: sets up Homeport's own clang-cl
/// (crate::fastcc), which builds games several times faster, and returns
/// it once it compiles. Not when a compiler was chosen (CC, SWRC_CC) or
/// with SWRC_NO_FAST_CC=1. When it fails, cl goes on building, with a
/// note; the next Prepare tries again.
#[cfg(windows)]
fn fast_compiler(tool: &cc::Tool, progress: crate::Progress) -> Option<PathBuf> {
    let chosen = std::env::var_os("CC").is_some() || std::env::var_os("SWRC_CC").is_some();
    if !cfg!(target_env = "msvc") || is_clang(tool) || chosen || std::env::var("SWRC_NO_FAST_CC").is_ok_and(|v| v == "1") {
        return None;
    }
    eprintln!("Setting up the fast compiler (LLVM clang {}, once: a 280 MB download, about 200 MB on disk)", crate::fastcc::LLVM_VERSION);
    let result = crate::fastcc::set_up(progress).and_then(|clang| {
        let t = compiler_tool(2, Some(&clang))?;
        check_compiler(&t, Kind::SharedLibrary, 2, &[], true).map_err(|e| {
            crate::fastcc::forget();
            format!("it didn't compile ({})", cap_error_text(&e, 1))
        })?;
        Ok(clang)
    });
    match result {
        Ok(clang) => {
            eprintln!("Fast compiler ready: clang-cl {}", crate::fastcc::LLVM_VERSION);
            Some(clang)
        }
        Err(e) => {
            eprintln!(
                "Note: Homeport couldn't set up its fast compiler: {e}. This game is built with Microsoft's compiler instead, which is slower; the next Prepare tries again."
            );
            None
        }
    }
}

fn working_compiler(kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress) -> Result<cc::Tool> {
    let selected = compiler_tool(opt_level, None);
    // SWRC_TEST_NO_COMPILER=1: act as if no compiler works, to test the
    // automatic set-up on a machine that has one.
    let pretend = std::env::var("SWRC_TEST_NO_COMPILER").is_ok_and(|v| v == "1");
    let (compiler_works, failure) = match selected.as_ref() {
        _ if pretend => (false, "SWRC_TEST_NO_COMPILER=1".to_string()),
        Ok(tool) => match check_compiler(tool, kind, opt_level, gcc_flags, false) {
            Ok(()) => (true, String::new()),
            Err(e) => (false, e),
        },
        Err(e) => (false, format!("no C compiler found: {e}")),
    };
    // Homeport's own clang-cl stopped working (its files damaged, the
    // Build Tools it uses gone): forgotten, and Microsoft's cl tried.
    #[cfg(windows)]
    if !compiler_works
        && !pretend
        && let Ok(tool) = selected.as_ref()
        && crate::fastcc::installed_clang_cl().is_some_and(|c| c == tool.path())
    {
        eprintln!("Note: Homeport's fast compiler didn't work ({}); using Microsoft's compiler.", cap_error_text(&failure, 1));
        crate::fastcc::forget();
        return working_compiler(kind, opt_level, gcc_flags, progress);
    }
    let user_chose = std::env::var_os("CC").is_some() || std::env::var_os("SWRC_CC").is_some();
    let disabled = std::env::var("SWRC_NO_BOX").is_ok_and(|v| v == "1");
    #[cfg(target_os = "linux")]
    let distrobox = command_on_path("distrobox").is_some();
    #[cfg(not(target_os = "linux"))]
    let distrobox = false;
    match compiler_box_choice(cfg!(target_os = "linux"), compiler_works, user_chose, disabled, distrobox) {
        CompilerBoxChoice::KeepCompiler => Ok(selected.unwrap()),
        #[cfg(target_os = "linux")]
        CompilerBoxChoice::UseBox => distrobox_compiler(kind, opt_level, gcc_flags, progress),
        #[cfg(not(target_os = "linux"))]
        CompilerBoxChoice::UseBox => unreachable!(),
        #[cfg(windows)]
        CompilerBoxChoice::NoBox if !user_chose && !disabled => install_build_tools(kind, opt_level, gcc_flags, progress, &failure),
        CompilerBoxChoice::NoBox if cfg!(windows) => Err(Error::Compile(
            "Homeport's C compiler can't find its system files. Install Visual Studio Build Tools with \"Desktop development with C++\" (keep the Windows SDK ticked), then press Prepare game again."
                .to_string(),
        )),
        CompilerBoxChoice::NoBox if cfg!(target_os = "linux") => {
            let chosen = if user_chose {
                " The compiler selected by CC or SWRC_CC did not work, and Homeport will not replace a compiler you chose."
            } else if disabled {
                " The automatic compiler box is off because SWRC_NO_BOX=1."
            } else {
                " Distrobox was not found."
            };
            Err(Error::Compile(format!(
                "SteamOS or this Linux installation has no working C compiler.{chosen} Install gcc/clang with the C library headers (for example, build-essential), then press Prepare game again.\n\nCompiler check: {failure}"
            )))
        }
        CompilerBoxChoice::NoBox => Err(Error::Compile(format!(
            "Homeport's C compiler can't find its system files. Install a working C compiler and its system headers, then try again.\n\nCompiler check: {failure}"
        ))),
    }
}

/// Windows with no working C compiler: installs Microsoft's free C++ Build
/// Tools (the compiler, linker and Windows SDK) with Windows' own package
/// manager, else (no winget, or winget failed) with Microsoft's own
/// installer, or adds the C++ part to Build Tools that lack it. Windows
/// asks the player to allow it. SWRC_NO_BOX=1 turns this off.
#[cfg(windows)]
fn install_build_tools(kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress, failure: &str) -> Result<cc::Tool> {
    const WORKLOAD: &str = "Microsoft.VisualStudio.Workload.VCTools";
    // Each failure says which part failed (`SETUP_REASON`, for the advice
    // and game stats) and what to do about that part.
    let fail = |why: SetupFail, what: String| setup_error(why, &what, failure);
    let works = || -> Option<cc::Tool> {
        let tool = compiler_tool(opt_level, None).ok()?;
        check_compiler(&tool, kind, opt_level, gcc_flags, true).is_ok().then_some(tool)
    };
    // Microsoft's installer already running (an earlier Prepare's, which
    // goes on when that Prepare is stopped, or one the player opened): a
    // second one fails at once. Wait for it, then look again.
    if vs_installer_running() {
        progress("compiler.wait", 0, 0);
        eprintln!("Microsoft's Visual Studio Installer is already running (perhaps started by an earlier Prepare): waiting for it to finish. If its window shows it's done, close it.");
        let start = std::time::Instant::now();
        while vs_installer_running() {
            if start.elapsed() > std::time::Duration::from_secs(90 * 60) {
                return Err(fail(SetupFail::Waited, "Microsoft's Visual Studio Installer is still running after 90 minutes: let it finish or close its window, then press Prepare game again".into()));
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        if let Some(tool) = works() {
            return Ok(tool);
        }
    }
    progress("compiler.setup", 0, 0);
    eprintln!(
        "Installing Microsoft's C++ Build Tools (once, 10 to 20 minutes, needs the internet). Windows will ask you to allow it."
    );
    let installer = PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into()))
        .join("Microsoft Visual Studio")
        .join("Installer");
    // Build Tools already there without the C++ part: add it to that copy.
    // (Visual Studio itself names it differently; Build Tools go beside it.)
    let existing: Vec<PathBuf> = quiet(Command::new(installer.join("vswhere.exe")))
        .args(["-products", "Microsoft.VisualStudio.Product.BuildTools", "-property", "installationPath"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect())
        .unwrap_or_default();
    let options = ["--add", WORKLOAD, "--includeRecommended", "--passive", "--wait", "--norestart"];
    // The installer's own logs from here on say why it failed (A13).
    let started = std::time::SystemTime::now();
    let code = if let Some(path) = existing.first() {
        let args: Vec<String> = ["modify".to_string(), "--installPath".into(), path.display().to_string()]
            .into_iter()
            .chain(options.iter().map(|o| o.to_string()))
            .collect();
        run_elevated(&installer.join("setup.exe"), &args).map_err(|e| fail(SetupFail::NoStart, format!("Visual Studio Installer didn't start ({e})")))?
    } else {
        // Not on every Windows (LTSC, a stripped or older Windows 10).
        let winget = quiet(Command::new("winget")).arg("--version").output().is_ok_and(|o| o.status.success());
        let by_winget = if winget {
            let args: Vec<String> = [
                "install",
                "--id",
                "Microsoft.VisualStudio.2022.BuildTools",
                "--exact",
                "--source",
                "winget",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
                "--override",
            ]
            .map(String::from)
            .into_iter()
            .chain([options.join(" ")])
            .collect();
            Some(run_elevated(Path::new("winget"), &args).map_err(|e| fail(SetupFail::NoStart, format!("winget didn't start ({e})")))?)
        } else {
            eprintln!("This Windows has no winget: using Microsoft's own Build Tools installer instead.");
            None
        };
        match by_winget {
            // Done, or a reason another installer won't help with.
            Some(c) if c == 0 || install_problem(c).is_some_and(|p| p != InstallProblem::Other) => c,
            _ => {
                if let Some(c) = by_winget {
                    eprintln!("winget couldn't install the Build Tools (exit code {c}): trying Microsoft's own installer instead.");
                }
                let setup = vs_bootstrapper().map_err(|(why, what)| fail(why, what))?;
                let args: Vec<String> = options.iter().map(|o| o.to_string()).collect();
                let c = run_elevated(&setup, &args).map_err(|e| fail(SetupFail::NoStart, format!("Microsoft's installer didn't start ({e})")));
                let _ = std::fs::remove_file(&setup);
                c?
            }
        }
    };
    let problem = install_problem(code);
    if !matches!(problem, None | Some(InstallProblem::Restart)) {
        eprint!("{}", installer_said(code, &installer_log_candidates(), started));
    }
    let restart = problem == Some(InstallProblem::Restart);
    match problem {
        None | Some(InstallProblem::Restart) => {}
        Some(p) => return Err(fail(SetupFail::of(p), install_problem_words(p, code))),
    }
    match works() {
        Some(tool) => {
            progress("compiler.setup", 1, 1);
            Ok(tool)
        }
        None if restart => Err(fail(SetupFail::Restart, "the install needs Windows to restart before the compiler works: restart Windows to finish the Build Tools install, then press Prepare game again".into())),
        None => {
            // The installer said it was done (often at once: the C++ part
            // was there already) and the compiler still fails the check:
            // installing again won't change that, so say what the check
            // found.
            let check = compiler_tool(opt_level, None)
                .map_err(|e| format!("no C compiler found: {e}"))
                .and_then(|t| check_compiler(&t, kind, opt_level, gcc_flags, true))
                .err()
                .unwrap_or_default();
            let why = after_install(&check);
            let what = match why {
                SetupFail::NoSdk => format!(
                    "the Build Tools are installed, but the compiler can't find the C library and Windows SDK files ({}). Open Visual Studio Installer, press Modify on Build Tools, and under Individual components tick \"MSVC ... x64/x86 build tools\" and the newest \"Windows 11 SDK\"; press Modify, then press Prepare game again",
                    cap_error_text(&check, 1)
                ),
                _ => format!(
                    "the installer finished, but the compiler still doesn't work ({}). Restart Windows; if it still fails, open Visual Studio Installer and choose Repair on Build Tools, then press Prepare game again",
                    cap_error_text(&check, 1)
                ),
            };
            Err(fail(why, what))
        }
    }
}

/// The line Homeport reads the Build Tools installer's exit code from (game
/// stats' `exit`, errors.rs).
pub const INSTALLER_EXIT: &str = "Build Tools installer exit code: ";

/// The installer's exit code from `log` (`INSTALLER_EXIT`), the last one said.
pub fn installer_exit(log: &str) -> Option<i32> {
    log.lines().rev().find_map(|l| l.trim().strip_prefix(INSTALLER_EXIT)?.split_whitespace().next()?.parse().ok())
}

/// Lines of an installer's log shown, from its end.
const INSTALLER_LINES: usize = 25;

/// Log files Visual Studio's installer (dd_*.log in the temporary folder)
/// and winget (its DiagOutputDir) may have written: path, last change, size.
#[cfg(windows)]
fn installer_log_candidates() -> Vec<(PathBuf, std::time::SystemTime, u64)> {
    let mut dirs = vec![std::env::temp_dir()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join(r"Packages\Microsoft.DesktopAppInstaller_8wekyb3d8bbwe\LocalState\DiagOutputDir"));
    }
    dirs.iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            if !m.is_file() {
                return None;
            }
            Some((e.path(), m.modified().ok()?, m.len()))
        })
        .collect()
}

/// What the player's prepare.log gets when the Build Tools install failed:
/// the exit code (`INSTALLER_EXIT`), then the end of the installer's own
/// logs written since `since` (its errors log first, then the newest), with
/// the home folder shown as ~.
#[cfg_attr(not(windows), allow(dead_code))]
fn installer_said(code: i32, candidates: &[(PathBuf, std::time::SystemTime, u64)], since: std::time::SystemTime) -> String {
    let mut out = format!("{INSTALLER_EXIT}{code} (0x{:08X})\n", code as u32);
    let since = since.checked_sub(std::time::Duration::from_secs(5)).unwrap_or(since);
    let mut logs: Vec<&(PathBuf, std::time::SystemTime, u64)> = candidates
        .iter()
        .filter(|(p, t, len)| {
            let n = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            *t >= since && *len > 0 && n.ends_with(".log") && (n.starts_with("dd_") || n.starts_with("winget-"))
        })
        .collect();
    // Errors logs first, then the newest.
    logs.sort_by_key(|(p, t, _)| (!p.to_string_lossy().to_ascii_lowercase().contains("error"), std::cmp::Reverse(*t)));
    if logs.is_empty() {
        out += "The installer left no log Homeport could find (it writes dd_*.log in the temporary folder of the account that allowed it).\n";
    }
    for (p, _, _) in logs.into_iter().take(2) {
        let text = std::fs::read(p).map(|b| decode_log(&b)).unwrap_or_default();
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        out += &format!("The installer's log {name}, its last {} lines:\n", lines.len().min(INSTALLER_LINES));
        for l in &lines[lines.len().saturating_sub(INSTALLER_LINES)..] {
            let l: String = l.chars().take(300).collect();
            out += &format!("  | {}\n", home_as_tilde(&l));
        }
    }
    out
}

/// An installer's log: UTF-8, or UTF-16 with its byte-order mark.
#[cfg_attr(not(windows), allow(dead_code))]
fn decode_log(b: &[u8]) -> String {
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let w: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&w);
    }
    String::from_utf8_lossy(b).trim_start_matches('\u{feff}').to_string()
}

/// The home folder in `text` as ~ (any case, either slash).
#[cfg_attr(not(windows), allow(dead_code))]
fn home_as_tilde(text: &str) -> String {
    let Some(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok().filter(|h| h.len() >= 3) else { return text.to_string() };
    let mut out = text.to_string();
    for h in [home.clone(), home.replace('\\', "/")] {
        let lower = out.to_ascii_lowercase();
        let hl = h.to_ascii_lowercase();
        let mut at = 0;
        let mut next = String::new();
        while let Some(i) = lower[at..].find(&hl) {
            next += &out[at..at + i];
            next.push('~');
            at += i + h.len();
        }
        next += &out[at..];
        out = next;
    }
    out
}

/// Why an installer (Visual Studio's, or winget's for it) stopped, from its
/// exit code; None: it worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstallProblem {
    /// Installed; Windows should restart.
    Restart,
    /// The prompt was answered No, or the installer's window was closed.
    Declined,
    /// Another installer (Visual Studio's, Windows Update's) is running.
    Busy,
    /// No internet, or the download failed.
    Network,
    /// The drive is full.
    Disk,
    Other,
}

fn install_problem(code: i32) -> Option<InstallProblem> {
    use InstallProblem::*;
    // Visual Studio Installer's exit codes, Windows' (1223, 1602, 1618) and
    // winget's (0x8A1501xx: the installer's result as winget reads it).
    Some(match code as u32 {
        0 => return None,
        3010 | 1641 | 0x8A15_0109 | 0x8A15_010B => Restart,
        1223 | 1602 | 5004 | 0xC000_013A | 0x8A15_010C => Declined,
        1001 | 1618 | 8006 | 0x8A15_0101 | 0x8A15_0102 | 0x8A15_0103 => Busy,
        0x8A15_010A => Restart,
        5003 | 0xC000_4E8F | 0x8A15_0107 => Network,
        0x8A15_0105 => Disk,
        _ => Other,
    })
}

fn install_problem_words(p: InstallProblem, code: i32) -> String {
    match p {
        InstallProblem::Declined => "the install was cancelled: Windows' prompt wasn't allowed, or the installer's window was closed. Press Prepare game again, choose Yes when Windows asks, and leave the installer open until it finishes".into(),
        InstallProblem::Busy => "another installer is running (Visual Studio Installer or Windows Update). Let it finish (or restart Windows), then press Prepare game again".into(),
        InstallProblem::Network => "the installer couldn't download its files. Check the internet connection, then press Prepare game again".into(),
        InstallProblem::Disk => "the drive is full: the Build Tools need about 7 GB on C:. Make room, then press Prepare game again".into(),
        InstallProblem::Restart => "Windows needs a restart: restart it to finish the Build Tools install, then press Prepare game again".into(),
        InstallProblem::Other => format!("the installer stopped (exit code {code})"),
    }
}

/// Runs `program` with administrator rights: PowerShell starts it with the
/// "runas" verb, which shows Windows' prompt ("Do you want to allow…"),
/// and waits. Returns its exit code (1223 when the prompt was answered No).
///
/// Only a No to the prompt (Windows' error 1223) counts as declined: any
/// other reason it couldn't be started (the program missing, blocked by a
/// security program) is an error with Windows' own words. 0.4.9 (with
/// Start-Process, whose error hides Windows' code) took every one of them
/// for a No.
#[cfg(windows)]
fn run_elevated(program: &Path, args: &[String]) -> std::io::Result<i32> {
    run_shell(program, args, "runas")
}

/// `run_elevated` with another verb ("open" in tests: no prompt, hidden).
#[cfg(windows)]
fn run_shell(program: &Path, args: &[String], verb: &str) -> std::io::Result<i32> {
    let quote = |a: &str| format!("'{}'", a.replace('\'', "''"));
    let arg_list = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ");
    let hidden = if verb == "runas" { "" } else { "$i.WindowStyle = 'Hidden'; " };
    let script = format!(
        "try {{ $i = New-Object System.Diagnostics.ProcessStartInfo; $i.FileName = {}; $i.Arguments = {}; $i.Verb = {}; {hidden}$i.UseShellExecute = $true; $p = [System.Diagnostics.Process]::Start($i); if (-not $p) {{ [Console]::Out.WriteLine('{START_FAILED}no process was started'); exit 1 }}; $p.WaitForExit(); exit $p.ExitCode }} catch {{ $e = $_.Exception; $w = $e; while ($w -and -not ($w -is [System.ComponentModel.Win32Exception])) {{ $w = $w.InnerException }}; if ($w -and $w.NativeErrorCode -eq 1223) {{ exit 1223 }}; if ($w) {{ $e = $w }}; [Console]::Out.WriteLine('{START_FAILED}' + $e.Message); exit 1 }}",
        quote(&program.display().to_string()),
        quote(&arg_list),
        quote(verb)
    );
    let out = quiet(Command::new("powershell")).args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]).stdin(std::process::Stdio::null()).output()?;
    let code = out.status.code().unwrap_or(1);
    if let Some(why) = start_failed(&String::from_utf8_lossy(&out.stdout)) {
        return Err(std::io::Error::other(why));
    }
    Ok(code)
}

/// What run_elevated's PowerShell says when it couldn't start the program.
const START_FAILED: &str = "homeport: could not start: "; // (no ' : it sits in a PowerShell '...' string)

/// PowerShell's reason, from run_elevated's output (one line, at most 200
/// characters).
#[cfg_attr(not(windows), allow(dead_code))]
fn start_failed(out: &str) -> Option<String> {
    let why = out.lines().find_map(|l| l.trim().strip_prefix(START_FAILED.trim_end()))?.trim();
    Some(if why.is_empty() { "no reason given".into() } else { why.chars().take(200).collect() })
}

/// The line swrc says which part of Windows' automatic compiler setup
/// failed on, before its error: one of `SetupFail`'s words (the same as
/// game stats' `Code` words, swrc-profiles).
pub const SETUP_REASON: &str = "Compiler setup reason: ";

/// Which part of Windows' automatic compiler setup (Microsoft's C++ Build
/// Tools) failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupFail {
    Waited,
    NoStart,
    Download,
    Unsigned,
    Declined,
    Busy,
    Network,
    Disk,
    Restart,
    Installer,
    NoSdk,
    NoEffect,
}

impl SetupFail {
    pub const ALL: &'static [SetupFail] = &[
        SetupFail::Waited,
        SetupFail::NoStart,
        SetupFail::Download,
        SetupFail::Unsigned,
        SetupFail::Declined,
        SetupFail::Busy,
        SetupFail::Network,
        SetupFail::Disk,
        SetupFail::Restart,
        SetupFail::Installer,
        SetupFail::NoSdk,
        SetupFail::NoEffect,
    ];

    /// Its word (game stats' `Code` text).
    pub fn word(self) -> &'static str {
        match self {
            SetupFail::Waited => "setup installer still running",
            SetupFail::NoStart => "setup installer didn't start",
            SetupFail::Download => "setup download failed",
            SetupFail::Unsigned => "setup installer not signed",
            SetupFail::Declined => "setup declined",
            SetupFail::Busy => "setup another installer",
            SetupFail::Network => "setup installer offline",
            SetupFail::Disk => "setup drive full",
            SetupFail::Restart => "setup restart needed",
            SetupFail::Installer => "setup installer failed",
            SetupFail::NoSdk => "setup no windows sdk",
            SetupFail::NoEffect => "setup still not working",
        }
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn of(p: InstallProblem) -> SetupFail {
        match p {
            InstallProblem::Restart => SetupFail::Restart,
            InstallProblem::Declined => SetupFail::Declined,
            InstallProblem::Busy => SetupFail::Busy,
            InstallProblem::Network => SetupFail::Network,
            InstallProblem::Disk => SetupFail::Disk,
            InstallProblem::Other => SetupFail::Installer,
        }
    }
}

/// The part that failed, from what swrc said (`SETUP_REASON`; the last one).
pub fn setup_reason(log: &str) -> Option<SetupFail> {
    log.lines().rev().find_map(|l| {
        let w = l.trim().strip_prefix(SETUP_REASON)?.trim();
        SetupFail::ALL.iter().copied().find(|f| f.word() == w)
    })
}

/// The error of a failed setup says the part (`SETUP_REASON`) in the log
/// first. The text never tells the player to install a compiler as if
/// nothing had been tried: it says what Homeport's own setup did.
#[cfg_attr(not(windows), allow(dead_code))]
fn setup_error(why: SetupFail, what: &str, failure: &str) -> Error {
    eprintln!("{SETUP_REASON}{}", why.word());
    let failure = cap_error_text(failure, 3);
    Error::Compile(format!("Homeport couldn't install Microsoft's C++ Build Tools: {what}.\n\nCompiler check before the install: {failure}"))
}

/// Words the compiler check says when the C library's or the Windows SDK's
/// headers aren't found (cl, clang-cl).
const NO_HEADERS: &[&str] = &["c1083", "c1034", "cannot open include file", "no include path set", "file not found"];

/// The installer finished and the compiler still fails `check` (what the
/// check said): missing headers, or something else.
#[cfg_attr(not(windows), allow(dead_code))]
fn after_install(check: &str) -> SetupFail {
    let c = check.to_ascii_lowercase();
    if NO_HEADERS.iter().any(|w| c.contains(w)) { SetupFail::NoSdk } else { SetupFail::NoEffect }
}

/// What a failed download of Microsoft's installer says: curl's own reason
/// (`said`, its first line: an address at most) by its exit code.
#[cfg_attr(not(windows), allow(dead_code))]
fn download_words(code: Option<i32>, said: &str) -> String {
    let what = match code {
        Some(5 | 6) => "the computer couldn't find Microsoft's download server (no internet, or a DNS or proxy problem)",
        Some(7) => "the computer couldn't connect to Microsoft's download server (no internet, or a firewall or proxy blocks it)",
        Some(28) => "the download timed out",
        Some(35 | 51 | 53 | 54 | 58 | 59 | 60 | 77 | 83 | 90 | 91) => "the secure connection to Microsoft failed (a proxy, filter or security program that checks HTTPS can cause this; so can a wrong clock)",
        Some(22) => "Microsoft's server refused the download",
        Some(23) => "the download couldn't be written to the temporary folder",
        _ => "the download stopped",
    };
    let said = if said.is_empty() { String::new() } else { format!(": {said}") };
    format!("couldn't download Microsoft's installer: {what} (curl exit {}{said}). Check the internet connection (and any proxy or security program), then press Prepare game again", code.map_or("?".into(), |c| c.to_string()))
}

/// Whether Microsoft's Visual Studio Installer (or its bootstrapper) runs.
#[cfg(windows)]
fn vs_installer_running() -> bool {
    const NAMES: [&str; 5] = ["vs_installer.exe", "vs_installershell.exe", "vs_setup_bootstrapper.exe", "vs_buildtools.exe", "vs_bootstrapper.exe"];
    let Ok(out) = quiet(Command::new("tasklist")).args(["/FO", "CSV", "/NH"]).output() else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split(',').next())
        .map(|n| n.trim_matches('"').to_ascii_lowercase())
        .any(|n| NAMES.contains(&n.as_str()) || n.starts_with("homeport-vs_buildtools"))
}

/// Microsoft's Build Tools installer (its small bootstrapper), downloaded
/// with Windows' curl into the temporary folder; used only when Windows
/// says it is signed by Microsoft.
#[cfg(windows)]
fn vs_bootstrapper() -> std::result::Result<PathBuf, (SetupFail, String)> {
    let path = std::env::temp_dir().join(format!("homeport-vs_BuildTools-{}.exe", std::process::id()));
    let out = quiet(Command::new("curl.exe"))
        .args(["-q", "-f", "-s", "-S", "-L", "--retry", "3", "--connect-timeout", "30", "-o"])
        .arg(&path)
        .arg("https://aka.ms/vs/17/release/vs_BuildTools.exe")
        .output()
        .map_err(|e| (SetupFail::NoStart, format!("couldn't start curl to download Microsoft's installer ({e})")))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&path);
        let said = String::from_utf8_lossy(&out.stderr).lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect::<String>();
        return Err((SetupFail::Download, download_words(out.status.code(), &said)));
    }
    let p = path.display().to_string().replace('\'', "''");
    let check = format!(
        "$s = Get-AuthenticodeSignature -LiteralPath '{p}'; if ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -like '*O=Microsoft Corporation*') {{ exit 0 }} else {{ exit 1 }}"
    );
    let signed = quiet(Command::new("powershell")).args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &check]).status().is_ok_and(|s| s.success());
    if !signed {
        let _ = std::fs::remove_file(&path);
        return Err((
            SetupFail::Unsigned,
            "the downloaded installer isn't signed by Microsoft, so Homeport didn't run it (a proxy, filter or security program may have changed the download). Press Prepare game again; if it keeps happening, install the Build Tools yourself from visualstudio.microsoft.com/visual-cpp-build-tools (tick \"Desktop development with C++\")".into(),
        ));
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn command_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file()))
}

#[cfg(target_os = "linux")]
fn box_failure(step: &str, detail: impl std::fmt::Display) -> Error {
    let detail = detail.to_string().lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join(" ");
    let detail = if detail.is_empty() { "unknown error" } else { &detail };
    Error::Compile(format!(
        "Homeport couldn't set up its compiler box while {step}: {detail}. Check the internet connection and that Podman works, then press Prepare game again."
    ))
}

#[cfg(target_os = "linux")]
fn box_exists() -> Result<bool> {
    let output = quiet(Command::new("distrobox"))
        .args(["list", "--no-color"])
        .output()
        .map_err(|e| box_failure("checking for homeport-build", e))?;
    if !output.status.success() {
        let detail = format!("{} {}", String::from_utf8_lossy(&output.stderr).trim(), output.status);
        return Err(box_failure("checking for homeport-build", detail.trim()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().any(|line| line.split('|').any(|part| part.trim() == "homeport-build")))
}

#[cfg(target_os = "linux")]
fn box_wrapper() -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| box_failure("writing its compiler launcher", "no home or XDG data folder was found"))?;
    let folder = data.join("homeport");
    let path = folder.join("cc-box.sh");
    std::fs::create_dir_all(&folder).map_err(|e| box_failure("writing its compiler launcher", e))?;
    // SWRC_CC_LIMIT (seconds, set by run_limited): clang is stopped inside
    // the box too; a signal sent from outside never reaches it there.
    std::fs::write(
        &path,
        "#!/bin/sh\nexec distrobox enter --name homeport-build -- timeout -k 5 \"${SWRC_CC_LIMIT:-0}\" clang \"$@\"\n",
    )
        .map_err(|e| box_failure("writing its compiler launcher", e))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).map_err(|e| box_failure("making its compiler launcher executable", e))?;
    Ok(path)
}

#[cfg(target_os = "linux")]
fn run_box_setup(args: &[&str], step: &str) -> Result<()> {
    let status = quiet(Command::new("distrobox")).args(args).status().map_err(|e| box_failure(step, e))?;
    if status.success() { Ok(()) } else { Err(box_failure(step, status)) }
}

#[cfg(target_os = "linux")]
fn install_box_tools() -> Result<()> {
    run_box_setup(
        &["enter", "homeport-build", "--", "sudo", "apt-get", "update"],
        "updating Ubuntu's package list",
    )?;
    run_box_setup(
        &["enter", "homeport-build", "--", "sudo", "apt-get", "install", "-y", "clang", "build-essential"],
        "installing clang and the C system files",
    )
}

#[cfg(target_os = "linux")]
fn distrobox_compiler(kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress) -> Result<cc::Tool> {
    progress("compiler.setup", 0, 0);
    let exists = box_exists()?;
    let wrapper = box_wrapper()?;
    if exists
        && let Ok(tool) = compiler_tool(opt_level, Some(&wrapper))
        && check_compiler(&tool, kind, opt_level, gcc_flags, false).is_ok()
    {
        progress("compiler.setup", 1, 1);
        return Ok(tool);
    }

    eprintln!("Setting up the compiler (once, about 5 minutes, needs the internet)");
    if !exists {
        run_box_setup(
            &["create", "--yes", "--name", "homeport-build", "--image", "docker.io/library/ubuntu:24.04"],
            "creating the Ubuntu 24.04 container",
        )?;
    }
    install_box_tools()?;
    let tool = compiler_tool(opt_level, Some(&wrapper)).map_err(|e| box_failure("starting clang after installing it", e))?;
    check_compiler(&tool, kind, opt_level, gcc_flags, true).map_err(|e| box_failure("checking clang after installing it", cap_error_text(&e, 1)))?;
    progress("compiler.setup", 1, 1);
    Ok(tool)
}

/// clang-cl, when installed and no compiler is chosen (CC or SWRC_CC; set
/// SWRC_CC=cl for MSVC): on the generated code it built a module that walks
/// at 55 fps where MSVC's managed 40 (Postwick, unpaced), and in a third of
/// the time.
fn preferred_clang_cl() -> Option<PathBuf> {
    if !cfg!(target_env = "msvc") {
        return preferred_clang();
    }
    if let Some(cc) = std::env::var_os("SWRC_CC") {
        let p = PathBuf::from(cc);
        return p.to_string_lossy().to_ascii_lowercase().contains("clang").then_some(p);
    }
    if std::env::var_os("CC").is_some() {
        return None;
    }
    let exe = "clang-cl.exe";
    // SWRC_TEST_NO_LLVM=1: an LLVM installed on the system isn't used
    // (testing the fast compiler's setup on a PC that has one).
    if std::env::var("SWRC_TEST_NO_LLVM").is_ok_and(|v| v == "1") {
        return crate::fastcc::installed_clang_cl();
    }
    if let Some(p) = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())) && system_clang_ok(&p) {
        return Some(p);
    }
    // The LLVM installer records its folder in the registry.
    for key in [r"HKLM\SOFTWARE\LLVM\LLVM", r"HKLM\SOFTWARE\WOW6432Node\LLVM\LLVM"] {
        let Ok(out) = quiet(Command::new("reg")).args(["query", key, "/ve"]).output() else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(dir) = text.lines().find_map(|l| l.split_once("REG_SZ").map(|(_, v)| v.trim().to_string())) {
            let p = Path::new(&dir).join("bin").join(exe);
            if p.is_file() && system_clang_ok(&p) {
                return Some(p);
            }
        }
    }
    let p = PathBuf::from(r"C:\Program Files\LLVM\bin").join(exe);
    if p.is_file() && system_clang_ok(&p) {
        return Some(p);
    }
    // Homeport's own (crate::fastcc), set up by Prepare.
    crate::fastcc::installed_clang_cl()
}

/// An LLVM installed on the system is used when it is clang 22 or newer
/// (the versions Homeport is tested with: 22.1 and fastcc's 23.1); an
/// older one is passed over for Homeport's own (crate::fastcc).
fn system_clang_ok(p: &Path) -> bool {
    static SEEN: Mutex<Option<HashMap<PathBuf, bool>>> = Mutex::new(None);
    if let Some(ok) = SEEN.lock().unwrap().get_or_insert_with(HashMap::new).get(p) {
        return *ok;
    }
    let said = quiet(Command::new(p)).arg("--version").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let ok = clang_major(&said).is_some_and(|m| m >= 22);
    if !ok {
        eprintln!("note: the LLVM installed on this PC is older than Homeport needs ({}); Homeport uses its own", version_in(&said).unwrap_or_else(|| "version unknown".into()));
    }
    SEEN.lock().unwrap().get_or_insert_with(HashMap::new).insert(p.to_path_buf(), ok);
    ok
}

/// 22 of "clang version 22.1.8 (...)".
fn clang_major(said: &str) -> Option<u32> {
    version_in(said)?.split('.').next()?.parse().ok()
}

/// Linux and others: clang when installed and no compiler is chosen (CC
/// or SWRC_CC), for the same reason as clang-cl on Windows; else the
/// default (cc, usually gcc).
fn preferred_clang() -> Option<PathBuf> {
    if let Some(cc) = std::env::var_os("SWRC_CC") {
        return Some(PathBuf::from(cc));
    }
    if std::env::var_os("CC").is_some() {
        return None;
    }
    std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).map(|d| d.join("clang")).find(|p| p.is_file()))
}

/// Compiles `sources` one process per file, as many at once as the machine
/// has threads, biggest first; progress is the bytes of C compiled.
/// `helper`: a linked PC that compiles most of them (Homeport's "Prepare on
/// my PC"); the files it refuses are compiled here.
fn run_parallel(
    tool: &cc::Tool,
    dir: &Path,
    sources: &[String],
    flags: &[&str],
    helper: Option<crate::remote::Helper>,
    done_ok: &(dyn Fn(&str) + Sync),
    progress: crate::Progress,
) -> Result<()> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    let mut jobs: Vec<(String, u64)> = sources
        .iter()
        .map(|s| (s.clone(), std::fs::metadata(dir.join(s)).map(|m| m.len()).unwrap_or(0)))
        .collect();
    jobs.sort_by_key(|j| std::cmp::Reverse(j.1));
    let total: u64 = jobs.iter().map(|j| j.1).sum();
    // Biggest first from the front; with a linked PC helping, this
    // machine's own compilers take the smallest from the back, so the PC
    // gets the long files.
    let queue = Mutex::new(jobs.iter().cloned().collect::<std::collections::VecDeque<_>>());
    let done = AtomicU64::new(0);
    let files_done = AtomicUsize::new(0);
    let errors = Mutex::new(String::new());
    // (file, whether to try its own flags first: the compiler said it ran
    // out of memory itself, rather than being stopped from outside).
    let retry_alone: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    // Files MSVC ran out of heap on beside others: back in the queue once,
    // with what they had reached (and half again) as their estimate.
    let raised: Mutex<HashMap<String, u64>> = Mutex::new(HashMap::new());
    // The files built with less optimisation than asked for (see LIGHT_LIST).
    let lighter_files: Mutex<Vec<LightFile>> = Mutex::new(Vec::new());
    let mut threads = std::env::var("SWRC_BUILD_JOBS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| default_jobs(std::thread::available_parallelism().map_or(4, |n| n.get()), mem_gate().total));
    let gate = mem_gate();
    // MSVC itself (not clang-cl): its own memory estimate.
    let msvc_cl = flags.contains(&"/c") && !tool.path().to_string_lossy().to_ascii_lowercase().contains("clang");
    // MSVC's cl or clang-cl (Windows): split pieces start light (SPLIT_MARK).
    let msvc_style = flags.contains(&"/c");
    // The compilers that may run here at once: when the PC refuses the files
    // or goes away, each of its connections goes on as a compiler here, and
    // there can be more of them than this machine has threads.
    let here = (Mutex::new(threads.max(1)), std::sync::Condvar::new());
    // A linked PC that compiles for this machine (Homeport's "Prepare on my
    // PC"): one connection per file it compiles at once. Only for gcc-style
    // compilers (a Linux build); a helper that doesn't answer is skipped.
    let mut remotes: Vec<crate::remote::Conn> = Vec::new();
    let helper = helper.filter(|_| tool.is_like_clang());
    if let Some(h) = &helper {
        match h.connect() {
            Ok((c, slots)) => {
                remotes.push(c);
                while remotes.len() < slots.min(jobs.len()) {
                    match h.connect() {
                        Ok((c, _)) => remotes.push(c),
                        Err(_) => break,
                    }
                }
                eprintln!(
                    "Compiling on {} ({} files at once), this machine helping with the small files",
                    h.addr,
                    remotes.len()
                );
                // This machine also preprocesses and packs every file the
                // helper compiles: fewer compilers of its own.
                threads = std::env::var("SWRC_HELPER_LOCAL_JOBS")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or((threads / 2).max(1));
            }
            Err(e) => eprintln!("The PC at {} can't compile for this machine ({e}): compiling here", h.addr),
        }
    }
    let tool_args: Vec<String> = tool.args().iter().map(|a| a.to_string_lossy().into_owned()).collect();
    let remote_count = remotes.len();
    // MSVC does about three times clang-cl's work on this code, and its
    // back end runs four threads, so its compiler time runs about four
    // times the clock: twelve times the limit (an hour of compiler time,
    // about 15 minutes on the clock). At clang-cl's limit Animal Crossing
    // 3.0.3's 30 MB and 76 MB files went lighter after 73 and 97 s on the
    // clock, at three times it the 76 MB one after 233 s (alone at /O2 it
    // finishes in 509 s).
    let slow = slow_limit() * if msvc_cl { 12 } else { 1 };
    let light = light_flags(flags);
    // With a linked PC: the files this machine found too slow (past the
    // limit here), for the PC to compile at full optimisation; the jobs
    // being worked on anywhere (the PC's connections wait for them, as one
    // may yet come their way); and the connections still to the PC.
    struct Flow {
        for_pc: std::collections::VecDeque<(String, u64)>,
        in_flight: usize,
        remotes: usize,
    }
    let flow = (
        Mutex::new(Flow {
            for_pc: Default::default(),
            in_flight: 0,
            remotes: remote_count,
        }),
        std::sync::Condvar::new(),
    );
    struct InFlight<'a>(&'a (Mutex<Flow>, std::sync::Condvar));
    impl Drop for InFlight<'_> {
        fn drop(&mut self) {
            self.0.0.lock().unwrap_or_else(|e| e.into_inner()).in_flight -= 1;
            self.0.1.notify_all();
        }
    }
    // Files at the PC now, and how many of them wait there for their turn
    // (a helper of 0.4.10 or later says so; see remote::There).
    let at_pc = AtomicUsize::new(0);
    let pc_waiting = AtomicUsize::new(0);
    progress("compile", 0, total);
    progress("compile.files", 0, jobs.len() as u64);
    std::thread::scope(|sc| {
        let workers: Vec<Option<crate::remote::Conn>> = remotes.into_iter().map(Some).chain((0..threads.max(1)).map(|_| None)).collect();
        for mut remote in workers {
            let (queue, done, files_done, errors, retry_alone, light, tool_args, lighter_files, here, helper, raised) =
                (&queue, &done, &files_done, &errors, &retry_alone, &light, &tool_args, &lighter_files, &here, &helper, &raised);
            let (flow, at_pc, pc_waiting) = (&flow, &at_pc, &pc_waiting);
            let done_ok = &done_ok;
            sc.spawn(move || {
                // Whether this worker is counted in flow.remotes.
                let mut counted = remote.is_some();
                loop {
                    let mut f = flow.0.lock().unwrap();
                    if counted && remote.is_none() {
                        counted = false;
                        f.remotes -= 1;
                    }
                    let job = loop {
                        // The PC's connections take what was too slow here
                        // first (and anyone, once no connection is left).
                        if (remote.is_some() || f.remotes == 0)
                            && let Some(j) = f.for_pc.pop_front()
                        {
                            break Some(j);
                        }
                        let j = {
                            let mut q = queue.lock().unwrap();
                            if remote.is_some() || remote_count == 0 { q.pop_front() } else { q.pop_back() }
                        };
                        if j.is_some() {
                            break j;
                        }
                        // A file still compiling here may yet be too slow.
                        if remote.is_some() && f.in_flight > 0 {
                            f = flow.1.wait_timeout(f, std::time::Duration::from_secs(1)).unwrap().0;
                            continue;
                        }
                        break None;
                    };
                    let Some((src, size)) = job else {
                        if counted {
                            f.remotes -= 1;
                        }
                        drop(f);
                        flow.1.notify_all();
                        break;
                    };
                    f.in_flight += 1;
                    drop(f);
                    let _in_flight = InFlight(flow);
                    let (src, size) = (&src, &size);
                    let mut preprocessed: Option<(Vec<String>, Vec<u8>)> = None;
                    // Whether it was compiled here (not on the PC) last.
                    let ran_here = std::cell::Cell::new(false);
                    let mut run = |flags: &[&str], limit: Option<Limit>| {
                        if let Some(c) = remote.as_mut() {
                            let linked = || helper.as_ref().is_some_and(|h| h.still_linked());
                            let mut reconnects = 0u32;
                            loop {
                                // Counted while it is there (see the progress below).
                                let waiting = std::cell::Cell::new(false);
                                let there = |t: crate::remote::There| {
                                    let w = t == crate::remote::There::Waiting;
                                    if w != waiting.replace(w) {
                                        if w {
                                            pc_waiting.fetch_add(1, Ordering::Relaxed);
                                        } else {
                                            pc_waiting.fetch_sub(1, Ordering::Relaxed);
                                        }
                                    }
                                };
                                at_pc.fetch_add(1, Ordering::Relaxed);
                                let r = remote_compile(c, &linked, tool, dir, src, flags, tool_args, limit, &mut preprocessed, &there);
                                at_pc.fetch_sub(1, Ordering::Relaxed);
                                if waiting.get() {
                                    pc_waiting.fetch_sub(1, Ordering::Relaxed);
                                }
                                match r {
                                    Err(_) if !linked() => {
                                        eprintln!("{src}: the PC isn't linked any more: compiling here");
                                    }
                                    Ok(r) => {
                                        ran_here.set(false);
                                        return Ok(r);
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                                        eprintln!("{src}: the PC doesn't take this file ({e}): compiling here instead");
                                    }
                                    Err(e) => {
                                        // A moment of bad Wi-Fi, or the PC's
                                        // Homeport restarted: connected again,
                                        // the file goes once more. Tried after
                                        // 5, 10 and 15 s (30 s in all): a failed
                                        // try waits for the next one (on a
                                        // Steam Deck all six connections gave
                                        // up 5 s after a 6 s break when only
                                        // the first try was made).
                                        let mut again = None;
                                        if let Some(h) = helper.as_ref() {
                                            while again.is_none() && reconnects < RECONNECTS {
                                                reconnects += 1;
                                                std::thread::sleep(std::time::Duration::from_secs(5 * reconnects as u64));
                                                again = h.connect().ok().map(|(c, _)| c);
                                            }
                                        }
                                        if let Some(again) = again {
                                            eprintln!("{src}: the PC stopped answering ({e}): connected again, sending it once more");
                                            *c = again;
                                            continue;
                                        }
                                        eprintln!("{src}: the PC stopped answering ({e}): compiling here instead");
                                    }
                                }
                                break;
                            }
                            remote = None;
                        }
                        ran_here.set(true);
                        *here.1.wait_while(here.0.lock().unwrap(), |free| *free == 0).unwrap() -= 1;
                        // Not before there is memory for it (see MemGate).
                        let est = if msvc_cl { gate.learned(msvc_estimate(*size, gate.total), *size) } else { gate.estimate(*size) };
                        let est = est.max(raised.lock().unwrap().get(src.as_str()).copied().unwrap_or(0));
                        let room = gate.acquire(src, est);
                        let mut c = quiet(tool.to_command());
                        c.current_dir(dir).args(flags).arg(src);
                        let result = run_limited(c, limit);
                        // What it took (or had when it ran out of heap: at
                        // least that much) teaches the next estimates.
                        if matches!(&result, Ok(Some((ok, out))) if *ok || heap_exhausted(out))
                            && let Some(peak) = LAST_PEAK.with(|p| p.get())
                        {
                            gate.learn(*size, peak);
                        }
                        drop(room);
                        *here.0.lock().unwrap() += 1;
                        here.1.notify_one();
                        result
                    };
                    // A file still compiling after the limit is built again
                    // with lighter optimisation: a few of Animal Crossing's
                    // (dozens of 10,000-line functions) took over 25 minutes
                    // at /O2 and 80 seconds at /O1. The limit is the
                    // compiler's own CPU time (see over_limit): on a busy PC
                    // every file takes longer on the clock, and Kirby 1.1.0
                    // built so had a normal file go lighter and the game dip
                    // below 30 fps.
                    let split = msvc_style && starts_with_mark(&dir.join(src), SPLIT_MARK);
                    let marked: Option<Vec<&str>> = light
                        .as_ref()
                        .filter(|_| is_marked_light(&dir.join(src)) || split)
                        .map(|l| l.iter().map(String::as_str).collect());
                    // clang-cl on a file that starts light (a split piece,
                    // a marked giant): its register coalescer took two
                    // thirds of 300 s per 12 MB piece of Animal Crossing
                    // 3.0.3 at /O1; without it, 128 s. (Not gcc: no -mllvm.)
                    let marked: Option<Vec<&str>> = marked.map(|mut m| {
                        if msvc_style && !msvc_cl {
                            m.extend(["-mllvm", "-join-liveintervals=false"]);
                        }
                        m
                    });
                    // Asked for at -O0 (set_at_o0): straight away, no limit.
                    let forced: Option<Vec<&str>> =
                        at_o0(src).then(|| flags.iter().copied().chain([if flags.contains(&"/c") { "/Od" } else { "-O0" }]).collect());
                    let flags: &[&str] = forced.as_deref().or(marked.as_deref()).unwrap_or(flags);
                    let limit = if forced.is_some() { None } else { light.as_ref().map(|_| Limit::cpu(slow)) };
                    let mut result = run(flags, limit);
                    // Too slow on this machine (a Steam Deck) while the PC
                    // helps: the PC compiles it, with the optimisation asked
                    // for, rather than this machine with less.
                    if matches!(result, Ok(None)) && ran_here.get() {
                        let mut f = flow.0.lock().unwrap();
                        if f.remotes > 0 {
                            eprintln!("{src}: past {} here: the PC compiles it instead, with full optimisation", minutes(slow));
                            f.for_pc.push_back((src.clone(), *size));
                            continue;
                        }
                    }
                    let mut level = forced.is_some().then_some(LightLevel::None);
                    if matches!(result, Ok(None))
                        && let Some(light) = &light
                    {
                        eprintln!(
                            "{src}: past {} of compiler time (or {} on the clock): built with lighter optimisation: game may run slower; rebuild when the PC is quiet",
                            minutes(slow),
                            minutes(slow * WALL_BACKSTOP)
                        );
                        let lighter: Vec<&str> = light.iter().map(String::as_str).collect();
                        // Still going after three times as long (Animal
                        // Crossing 3.0.3's two largest files, 200-290 MB of C,
                        // ran for over an hour at /O1): no optimisation, which
                        // finishes in minutes. Only those functions run slower.
                        // A file that started light (marked) isn't run light
                        // again with the same flags: on to no optimisation.
                        result = if marked.is_some() { Ok(None) } else { run(&lighter, Some(Limit::cpu(slow * 3))) };
                        level = Some(LightLevel::Light);
                        if matches!(result, Ok(None)) {
                            eprintln!(
                                "{src}: still compiling after {} more of compiler time: built without optimisation: game may run slower there",
                                minutes(slow * 3)
                            );
                            let none = if flags.contains(&"/c") { "/Od" } else { "-O0" };
                            let flags: Vec<&str> = flags.iter().copied().chain([none]).collect();
                            result = run(&flags, None);
                            level = Some(LightLevel::None);
                        }
                    }
                    // The compiler itself crashed (clang 18's instruction
                    // scheduler on two of Animal Crossing 3.0.3's largest
                    // functions, on Linux): once more without optimisation,
                    // which every compiler survives. Only that file runs
                    // slower. Not without the scheduler: that crash is clang
                    // 18.1 tripping over machine code its instruction
                    // selection already got wrong (-verify-machineinstrs:
                    // "defs don't dominate all uses"), and with the pass off
                    // the bad code is kept: Mystery Dungeon DX's
                    // swrc_f_9bac050 wrote through a register never set and
                    // crashed at boot on Linux.
                    let crashed = |r: &std::io::Result<Option<(bool, String)>>| {
                        matches!(r, Ok(Some((false, out))) if out.contains("PLEASE submit a bug report") || out.contains("internal compiler error") || out.contains("fatal error C1001") || out.contains("probably out of memory"))
                    };
                    let msvc_style = flags.contains(&"/c");
                    // MSVC out of its heap (C1060/C1002: too many compilers
                    // at once for the memory, see compiler_job): once more
                    // beside the others, waiting for room for what it
                    // reached; then on its own after the others, with the
                    // same optimisation first.
                    if matches!(&result, Ok(Some((false, out))) if heap_exhausted(out)) {
                        let reached = LAST_PEAK.with(|p| p.get()).unwrap_or(0);
                        // It reached (nearly) all one compiler may have: the
                        // same again won't fit beside others, and alone
                        // would hold everything for long. Lighter
                        // optimisation, on its own after the others (Animal
                        // Crossing's swrc_funcs_37.c-41.c, 7 MB of C, pass
                        // 9 GB at /O2).
                        #[cfg(windows)]
                        if compiler_job::each().is_some_and(|l| reached >= l / 10 * 8) {
                            eprintln!("{src}: the compiler ran out of memory: building it again with lighter optimisation after the others");
                            retry_alone.lock().unwrap().push((src.clone(), false));
                            done.fetch_add(*size, Ordering::Relaxed);
                            files_done.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let first = {
                            let mut r = raised.lock().unwrap();
                            let first = !r.contains_key(src.as_str());
                            r.insert(src.clone(), reached.saturating_mul(3) / 2);
                            first
                        };
                        if first {
                            eprintln!("{src}: the compiler ran out of memory beside the others: building it again when there is room");
                            queue.lock().unwrap().push_front((src.clone(), *size));
                            continue;
                        }
                        eprintln!("{src}: the compiler ran out of memory: building it again on its own after the others");
                        retry_alone.lock().unwrap().push((src.clone(), true));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    if crashed(&result) {
                        let none = if msvc_style { "/Od" } else { "-O0" };
                        eprintln!("{src}: the compiler crashed: building it again with {none}");
                        let again: Vec<&str> = flags.iter().copied().chain([none]).collect();
                        result = run(&again, None);
                        level = Some(LightLevel::None);
                    }
                    // Out of memory again: once more on its own, when the
                    // other compilers have finished (the largest files go
                    // first, so this is near the end).
                    if matches!(&result, Ok(Some((false, out))) if out.contains("probably out of memory")) {
                        eprintln!("{src}: ran out of memory: building it again on its own after the others");
                        retry_alone.lock().unwrap().push((src.clone(), false));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    match result {
                        Ok(Some((true, _))) => {
                            // In the manifest now: a build stopped later
                            // keeps this file.
                            done_ok(src);
                            if let Some(level) = level {
                                lighter_files.lock().unwrap().push(LightFile { src: src.clone(), level });
                            }
                        }
                        Ok(Some((false, out))) => errors.lock().unwrap().push_str(&out),
                        Ok(None) => errors.lock().unwrap().push_str(&format!(
                            "{src}: timed out
"
                        )),
                        Err(err) => errors.lock().unwrap().push_str(&format!(
                            "{src}: {err}
"
                        )),
                    }
                    done.fetch_add(*size, Ordering::Relaxed);
                    files_done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        // Progress from this thread (the callback is not Send).
        // What the GUI was last told about memory (0 nothing, 1 fewer
        // compilers at once, 2 memory almost full now) and since when the
        // free memory has been under half the margin.
        let mut said_memory = 0u64;
        let mut low_since: Option<std::time::Instant> = None;
        let mut said_pc = (0usize, 0usize);
        let mut pc_logged: Option<std::time::Instant> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let d = done.load(Ordering::Relaxed);
            let f = files_done.load(Ordering::Relaxed);
            progress("compile", d, total);
            progress("compile.files", f as u64, jobs.len() as u64);
            // "@progress compile.remote <files at the PC> <of them waiting
            // there for their turn>": the bar can sit still for minutes
            // while the PC works through big files; say where they are.
            if remote_count > 0 {
                let now = (at_pc.load(Ordering::Relaxed), pc_waiting.load(Ordering::Relaxed));
                if now != said_pc {
                    said_pc = now;
                    progress("compile.remote", now.0 as u64, now.1 as u64);
                }
                if now.0 > 0 && pc_logged.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(60)) {
                    pc_logged = Some(std::time::Instant::now());
                    eprintln!("{}", pc_status(now.0, now.1));
                }
            }
            // "@progress compile.memory <level> <GB of memory>": 1 when
            // fewer compilers run at once than asked for, to fit in memory;
            // 2 while memory has been almost full for 20 s (the compilers
            // already running grew past their estimates, or another program
            // took it): the build goes on, slowly, and the player should
            // know why rather than watch a crawl.
            let free = gate.available();
            let low = free.is_some_and(|a| a < gate.margin / 2);
            low_since = if low { low_since.or_else(|| Some(std::time::Instant::now())) } else { None };
            let level = if low_since.is_some_and(|t| t.elapsed() >= std::time::Duration::from_secs(20)) {
                2
            } else if gate.held_back().is_some() || said_memory > 0 {
                1
            } else {
                0
            };
            if level != said_memory {
                if level == 2 {
                    eprintln!(
                        "Memory is almost full ({:.1} GB free): the build goes on, more slowly; closing other programs helps",
                        free.unwrap_or(0) as f64 / GB as f64
                    );
                }
                said_memory = level;
                progress("compile.memory", level, gate.total_gb());
            }
            if f >= jobs.len() {
                break;
            }
        }
    });
    let mut e = errors.into_inner().unwrap();
    let mut lighter_files = lighter_files.into_inner().unwrap();
    // The files that ran out of memory, one at a time with nothing else
    // compiling, lighter optimisation first and none if that fails too.
    let retry_alone = retry_alone.into_inner().unwrap();
    #[cfg(windows)]
    if !retry_alone.is_empty() {
        compiler_job::alone();
    }
    for (src, own_flags_first) in retry_alone {
        let mut result = Ok(None);
        let asked: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
        let lighter: Vec<String> = light.clone().unwrap_or_else(|| asked.clone());
        let none: Vec<String> = flags
            .iter()
            .map(|f| f.to_string())
            .chain([if flags.contains(&"/c") { "/Od" } else { "-O0" }.to_string()])
            .collect();
        let mut tries: Vec<(Vec<String>, Option<LightLevel>)> = Vec::new();
        if own_flags_first {
            tries.push((asked, None));
        }
        tries.push((lighter, Some(if light.is_some() { LightLevel::Light } else { LightLevel::None })));
        tries.push((none, Some(LightLevel::None)));
        let mut level = None;
        for (f, l) in tries {
            let mut c = quiet(tool.to_command());
            c.current_dir(dir).args(&f).arg(&src);
            result = run_limited(c, None);
            level = l;
            if matches!(result, Ok(Some((true, _)))) {
                break;
            }
        }
        match result {
            Ok(Some((true, _))) => {
                done_ok(&src);
                if let Some(level) = level {
                    lighter_files.push(LightFile { src: src.clone(), level });
                }
            }
            Ok(Some((false, out))) => e.push_str(&format!(
                "{src}: {out}
"
            )),
            Ok(None) => e.push_str(&format!(
                "{src}: timed out
"
            )),
            Err(err) => e.push_str(&format!(
                "{src}: {err}
"
            )),
        }
    }
    // Recorded beside the objects, so the list outlives this build: the
    // files compiled now replace their old lines.
    lighter_files.sort_by(|a, b| a.src.cmp(&b.src));
    let compiled: std::collections::HashSet<&str> = jobs.iter().map(|j| j.0.as_str()).collect();
    let kept: Vec<LightFile> = read_light_list(dir).into_iter().filter(|f| !compiled.contains(f.src.as_str())).collect();
    let all: Vec<&LightFile> = kept.iter().chain(&lighter_files).collect();
    let list = dir.join(LIGHT_LIST);
    if all.is_empty() {
        let _ = std::fs::remove_file(&list);
    } else {
        let _ = std::fs::write(&list, all.iter().map(|f| format!("{}\t{}\n", f.src, f.level.name())).collect::<String>());
    }
    // Each file said so above; the summary is the caller's (swrc build).
    if e.is_empty() { Ok(()) } else { Err(compiler_output_error(e)) }
}

/// MSVC's own out-of-memory errors: C1060 "compiler is out of heap space",
/// C1002 "compiler is out of heap space in pass 2".
fn heap_exhausted(out: &str) -> bool {
    // MSVC's C1060/C1002; clang-cl's allocator at the job's memory limit
    // ("LLVM ERROR: out of memory", Animal Crossing 3.0.3's split pieces
    // beside seven others): the same retries, not "crashed, so /Od".
    out.contains("C1060") || out.contains("C1002") || out.contains("out of heap space") || out.contains("LLVM ERROR: out of memory")
}

/// The list of the files built with less optimisation than asked for, in
/// the folder of the C files: `<file>\t<O1|O0>` a line. A busy or squeezed
/// PC (or a file too big to optimise) puts them there; rebuilding them
/// when the PC is quiet (delete their object files) brings them back.
pub const LIGHT_LIST: &str = "swrc_light_files.txt";

/// The first line of a generated file that is meant to be compiled with
/// lighter optimisation (Config::light_modules). Not in LIGHT_LIST: nothing
/// was given up, and a rebuild wouldn't change it.
pub const LIGHT_MARK: &str = "/* swrc: light */";

fn is_marked_light(path: &Path) -> bool {
    starts_with_mark(path, LIGHT_MARK)
}

fn starts_with_mark(path: &Path, mark: &str) -> bool {
    use std::io::Read;
    let mut b = vec![0u8; mark.len()];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).is_ok() && b == mark.as_bytes()
}

/// The first line of a piece of a code granule over emit's SPLIT_OVER (cut
/// between functions). MSVC builds those with lighter optimisation:
/// Animal Crossing 3.0.3's are 92 copies of one state machine, each 8 MB
/// piece of which took MSVC 4 GB and 5 minutes at /O2, and 1.3 GB and 27
/// seconds at /O1. clang-cl too: at -O2 its pieces passed the 5-minute
/// slow limit and were built again lighter anyway. gcc and clang (Linux,
/// the Deck) build them as usual.
pub const SPLIT_MARK: &str = "/* swrc: split */";

/// How much optimisation a file got in the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightLevel {
    /// /O1 (-O1), the runtime's helpers not forced inline.
    Light,
    /// None (/Od, -O0).
    None,
}

impl LightLevel {
    fn name(self) -> &'static str {
        match self {
            LightLevel::Light => "O1",
            LightLevel::None => "O0",
        }
    }
}

/// A file built with less optimisation than asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightFile {
    pub src: String,
    pub level: LightLevel,
}

/// The files of the last builds in `dir` that got less optimisation (see
/// LIGHT_LIST); empty when none did.
pub fn read_light_list(dir: &Path) -> Vec<LightFile> {
    std::fs::read_to_string(dir.join(LIGHT_LIST)).map(|t| parse_light_list(&t)).unwrap_or_default()
}

fn parse_light_list(text: &str) -> Vec<LightFile> {
    text.lines()
        .filter_map(|l| {
            let (src, level) = l.trim_end().split_once('\t')?;
            let level = match level {
                "O1" => LightLevel::Light,
                "O0" => LightLevel::None,
                _ => return None,
            };
            Some(LightFile { src: src.to_string(), level })
        })
        .collect()
}

/// One line for a build's summary: which files got less optimisation.
pub fn light_summary(files: &[LightFile]) -> String {
    let names: Vec<String> = files.iter().map(|f| format!("{} ({})", f.src, f.level.name())).collect();
    format!(
        "{} file{} built with lighter optimisation: game may run slower; rebuild when the PC is quiet: {}",
        files.len(),
        if files.len() == 1 { "" } else { "s" },
        names.join(", ")
    )
}

/// The log's line on the files at the linked PC: `at` there, `waiting` of
/// them for their turn.
pub fn pc_status(at: usize, waiting: usize) -> String {
    let files = |n: usize| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
    match (at - waiting.min(at), waiting) {
        (busy, 0) => format!("PC: compiling {} there", files(busy)),
        (busy, w) => format!("waiting for PC: {} queued there, {} compiling", files(w), busy),
    }
}

/// "5 min", "90 s".
fn minutes(d: std::time::Duration) -> String {
    if d.as_secs() >= 60 && d.as_secs().is_multiple_of(60) { format!("{} min", d.as_secs() / 60) } else { format!("{} s", d.as_secs()) }
}

/// Compiles `src` on the helper behind `c`: preprocessed here (kept in `pre`
/// with its flags; again for other flags, which the runtime header looks at:
/// see SWRC_INLINE), the object file written where the compiler here would
/// have put it. `linked`: asked before anything is sent, and again before
/// what came back is used (it will run here).
#[allow(clippy::too_many_arguments)]
fn remote_compile(
    c: &mut crate::remote::Conn,
    linked: &dyn Fn() -> bool,
    tool: &cc::Tool,
    dir: &Path,
    src: &str,
    flags: &[&str],
    tool_args: &[String],
    limit: Option<Limit>,
    pre: &mut Option<(Vec<String>, Vec<u8>)>,
    there: &dyn Fn(crate::remote::There),
) -> std::io::Result<Option<(bool, String)>> {
    if pre.as_ref().is_none_or(|(with, _)| with.iter().ne(flags.iter())) {
        // Named relative to `dir`, where the compiler runs.
        let name = Path::new(src).with_extension("swrc_pre.i");
        let tmp = dir.join(&name);
        let mut cmd = quiet(tool.to_command());
        cmd.current_dir(dir)
            .args(flags.iter().filter(|f| **f != "-c"))
            .arg("-E")
            .arg("-o")
            .arg(&name)
            .arg(src);
        match run_limited(cmd, None)? {
            Some((true, _)) => {}
            Some((false, out)) => return Ok(Some((false, out))),
            None => return Ok(None),
        }
        let data = std::fs::read(&tmp);
        let _ = std::fs::remove_file(&tmp);
        *pre = Some((flags.iter().map(|f| f.to_string()).collect(), data?));
    }
    // Macros are already applied: the helper takes no -D.
    let all: Vec<String> = tool_args
        .iter()
        .cloned()
        .chain(flags.iter().filter(|f| !f.starts_with("-D")).map(|f| f.to_string()))
        .collect();
    let source = pre.as_ref().map_or(&[][..], |(_, data)| data);
    let gone = || std::io::Error::other("not linked any more");
    if !linked() {
        return Err(gone());
    }
    let answer = crate::remote::compile(c, &all, source, limit, there)?;
    if !linked() {
        return Err(gone());
    }
    match answer {
        None => Ok(None),
        Some((ok, out, obj)) => {
            if ok {
                let path = dir.join(Path::new(src).with_extension("o").file_name().unwrap_or_default());
                let tmp = path.with_extension("o.part");
                std::fs::write(&tmp, &obj)?;
                std::fs::rename(&tmp, &path)?;
            }
            Ok(Some((ok, out)))
        }
    }
}

/// How long one file may compile before it is built again with lighter
/// optimisation (SWRC_COMPILE_SLOW_SECS, default 5 minutes).
fn slow_limit() -> std::time::Duration {
    #[cfg(test)]
    if let Some(d) = SLOW_FOR_TEST.with(|s| s.get()) {
        return d;
    }
    std::time::Duration::from_secs(std::env::var("SWRC_COMPILE_SLOW_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(300))
}

#[cfg(test)]
thread_local! {
    /// slow_limit for a test's build (run_parallel reads it on the caller's thread).
    static SLOW_FOR_TEST: std::cell::Cell<Option<std::time::Duration>> = const { std::cell::Cell::new(None) };
}

/// `flags` with the optimisation level lowered to 1, or None when they
/// don't optimise beyond that (nothing to fall back to).
fn light_flags(flags: &[&str]) -> Option<Vec<String>> {
    let mut changed = false;
    let out = flags
        .iter()
        .map(|f| match *f {
            "/O2" | "/Ox" => {
                changed = true;
                "/O1".to_string()
            }
            "-O2" | "-O3" => {
                changed = true;
                "-O1".to_string()
            }
            f => f.to_string(),
        })
        .collect::<Vec<String>>();
    // ... and the runtime's helpers no longer forced inline (see SWRC_INLINE).
    let msvc_style = flags.contains(&"/c");
    changed.then(|| {
        let mut out = out;
        out.push(if msvc_style { "/DSWRC_NO_FORCE_INLINE" } else { "-DSWRC_NO_FORCE_INLINE" }.to_string());
        out
    })
}

/// The error returned to a caller stays readable; the complete compiler
/// output is written first, so the GUI's log still has every diagnostic.
fn cap_error_text(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.trim().lines().collect();
    if lines.len() <= max_lines {
        return lines.join("\n");
    }
    format!("{}\n{} more lines in the log", lines[..max_lines].join("\n"), lines.len() - max_lines)
}

fn compiler_output_error(text: String) -> Error {
    let capped = cap_error_text(&text, 30);
    if capped != text.trim() {
        eprintln!("{text}");
    }
    Error::Compile(capped)
}

thread_local! {
    /// The most memory the last compiler run_limited ran on this thread
    /// committed (Windows; None elsewhere or when unknown).
    static LAST_PEAK: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The most memory a finished process committed.
#[cfg(windows)]
fn peak_commit(child: &std::process::Child) -> Option<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    (unsafe { K32GetProcessMemoryInfo(child.as_raw_handle() as _, &mut c, c.cb) } != 0).then_some(c.PeakPagefileUsage as u64)
}

/// Runs `cmd`, collecting its output; None when it was still running after
/// `limit` (it is stopped). Some((succeeded, stdout + stderr)) otherwise.
pub(crate) fn run_limited(mut cmd: Command, limit: Option<Limit>) -> std::io::Result<Option<(bool, String)>> {
    LAST_PEAK.with(|p| p.set(None));
    use std::io::Read;
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // Its own process group, so stopping it reaches everything it started:
    // on a Steam Deck the compiler runs in the build container behind
    // wrappers and `podman exec`, which passes the signal in. Killing only
    // the first process left the compiler running for hours, its output
    // pipes open, and this waiting for them.
    #[cfg(unix)]
    if limit.is_some() {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // For the Deck's container launcher: the same limit inside the box (a
    // few seconds later, so the stop here comes first).
    if let Some(l) = limit {
        cmd.env("SWRC_CC_LIMIT", (l.wall.as_secs() + 10).to_string());
    }
    #[cfg(target_os = "linux")]
    {
        if stop_on_term::asked() {
            return Err(std::io::Error::other("stopped"));
        }
        cmd.env(stop_on_term::OWNER, std::process::id().to_string());
    }
    let mut child = cmd.spawn()?;
    #[cfg(windows)]
    compiler_job::admit(&child);
    // Drain both pipes while it runs, so a chatty compiler can't block.
    let mut out = child.stdout.take();
    let mut err = child.stderr.take();
    let readers = [
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out.as_mut() {
                let _ = o.read_to_string(&mut s);
            }
            s
        }),
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = err.as_mut() {
                let _ = e.read_to_string(&mut s);
            }
            s
        }),
    ];
    // For the log: the file (the last argument).
    let name = cmd.get_args().last().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
    let started = std::time::Instant::now();
    let mut cpu = None;
    let mut polls = 0u32;
    let mut said_busy = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            #[cfg(windows)]
            LAST_PEAK.with(|p| p.set(peak_commit(&child)));
            break Some(status);
        }
        if let Some(l) = limit {
            // The compiler's own time, about once a second.
            if polls.is_multiple_of(5) {
                cpu = cpu_time(&child);
            }
            polls += 1;
            let wall = started.elapsed();
            if over_limit(l, wall, cpu) {
                let used = cpu.map_or("unknown".to_string(), |c| format!("{:.0} s", c.as_secs_f64()));
                eprintln!("{name}: stopped after {used} of compiler time, {:.0} s on the clock", wall.as_secs_f64());
                stop_tree(&mut child);
                break None;
            }
            if !said_busy && wall >= l.cpu && l.wall > l.cpu {
                said_busy = true;
                let used = cpu.map_or(0.0, |c| c.as_secs_f64());
                eprintln!(
                    "{name}: {:.0} s on the clock but {used:.0} s of compiler time: the PC is busy, it keeps its optimisation",
                    wall.as_secs_f64()
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    // A stopped compiler's output isn't needed, and something it started may
    // still hold the pipes open: don't wait for them.
    let mut text: String = if status.is_some() {
        readers.into_iter().map(|r| r.join().unwrap_or_default()).collect()
    } else {
        String::new()
    };
    // A compiler stopped from outside (out of memory on a Steam Deck)
    // prints nothing: say so, or the failure reads as success.
    if let Some(s) = status
        && !s.success()
        && text.trim().is_empty()
    {
        text = format!("the compiler stopped without a message ({s}): probably out of memory");
    }
    Ok(status.map(|s| (s.success(), text)))
}

/// How long a compile may run before it is stopped (see over_limit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    /// The compiler's own CPU time.
    pub cpu: std::time::Duration,
    /// Time on the clock, whatever the compiler got of the machine: only
    /// for a compile that is stuck.
    pub wall: std::time::Duration,
}

/// How many times the CPU limit a compile may take on the clock: a busy
/// PC (a game running, other builds, compilers waiting for memory) slows
/// every file down, and that alone must not make one lighter.
const WALL_BACKSTOP: u32 = 4;

/// How often a file's connection to a linked PC is made again after it
/// broke, 5 s more apart each time (5, 10, 15 s), before this machine
/// compiles the rest itself.
const RECONNECTS: u32 = 3;

impl Limit {
    /// `cpu` of the compiler's own time, four times that on the clock.
    pub fn cpu(cpu: std::time::Duration) -> Limit {
        Limit { cpu, wall: cpu * WALL_BACKSTOP }
    }

    /// The clock only (what a build from before CPU limits asks a helper for).
    pub fn wall(wall: std::time::Duration) -> Limit {
        Limit { cpu: wall, wall }
    }
}

/// Whether a compile that has run `wall` on the clock, `cpu` of it its own
/// time (None: not measurable here), is past `limit`. Busy-machine slowness
/// doesn't count: the CPU time decides, the clock only past the backstop.
/// A compiler whose time can't be seen (none measured, or hardly any: on a
/// Steam Deck it runs in the build container, no child of this process)
/// goes by the clock as before.
fn over_limit(limit: Limit, wall: std::time::Duration, cpu: Option<std::time::Duration>) -> bool {
    if wall >= limit.wall {
        return true;
    }
    match cpu {
        Some(c) if c >= limit.cpu => true,
        // Under 5% of one core all along: not the compiler's real time.
        Some(c) if c * 20 < wall => wall >= limit.cpu,
        Some(_) => false,
        None => wall >= limit.cpu,
    }
}

/// The CPU time (user and kernel) a running compiler has used so far.
#[cfg(windows)]
fn cpu_time(child: &std::process::Child) -> Option<std::time::Duration> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    // SAFETY: the handle is the child's, open while `child` lives.
    if unsafe { GetProcessTimes(child.as_raw_handle() as _, &mut c, &mut e, &mut k, &mut u) } == 0 {
        return None;
    }
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    Some(std::time::Duration::from_nanos((t(k) + t(u)) * 100))
}

/// Linux: every process of the compiler's process group (its own, see
/// run_limited: gcc runs cc1 as a child), with their finished children.
#[cfg(target_os = "linux")]
fn cpu_time(child: &std::process::Child) -> Option<std::time::Duration> {
    let group = child.id() as u64;
    // SAFETY: sysconf has no preconditions.
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let hz = if hz > 0 { hz as u64 } else { 100 };
    let mut ticks = 0u64;
    let mut seen = false;
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        if let Some((pgrp, t)) = parse_proc_stat(&stat)
            && pgrp == group
        {
            ticks += t;
            seen = true;
        }
    }
    seen.then(|| std::time::Duration::from_millis(ticks * 1000 / hz))
}

/// From /proc/<pid>/stat: the process group and the clock ticks of CPU
/// time (utime + stime + cutime + cstime).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_proc_stat(stat: &str) -> Option<(u64, u64)> {
    // The command name, in parentheses, may hold spaces: fields after it.
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // f[0] is field 3 (state): pgrp is field 5, utime..cstime 14..17.
    let pgrp = f.get(2)?.parse().ok()?;
    let t: u64 = f.get(11..15)?.iter().map(|v| v.parse::<i64>().unwrap_or(0).max(0) as u64).sum();
    Some((pgrp, t))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn cpu_time(_child: &std::process::Child) -> Option<std::time::Duration> {
    None
}

/// Stops a compiler run by run_limited and what it started: its process
/// group asked first (TERM, which `podman exec` passes into the container),
/// then killed.
fn stop_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pg = child.id() as libc::pid_t;
        unsafe { libc::kill(-pg, libc::SIGTERM) };
        let asked = std::time::Instant::now();
        while asked.elapsed() < std::time::Duration::from_secs(5) {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        unsafe { libc::kill(-pg, libc::SIGKILL) };
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs a compiler over `sources`, reporting "compile" progress by the bytes
/// of C whose object file (`ext`, beside the source) has been written, and
/// "link" once all are done while the process is still running.
fn run_compiler(mut cmd: Command, dir: &Path, sources: &[String], ext: &str, progress: crate::Progress) -> Result<()> {
    let watch: Vec<(PathBuf, u64)> = sources
        .iter()
        .map(|s| {
            let src = dir.join(s);
            let size = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            (src.with_extension(ext), size)
        })
        .collect();
    let total: u64 = watch.iter().map(|w| w.1).sum();
    let started = std::time::SystemTime::now();
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Error::Compile(if cfg!(windows) {
                "Homeport's C compiler can't find its system files. Install Visual Studio Build Tools with \"Desktop development with C++\" (keep the Windows SDK ticked), then press Prepare game again."
                    .to_string()
            } else if cfg!(target_os = "linux") {
                "SteamOS or this Linux installation has no working C compiler. Install gcc/clang with the C library headers (for example, build-essential), then press Prepare game again."
                    .to_string()
            } else {
                "Homeport's C compiler is no longer available. Install a working C compiler and its system headers, then try again."
                    .to_string()
            })
        } else {
            e.into()
        }
    })?;
    // Drain the compiler's output on threads so it never blocks on a full pipe.
    let drain = |r: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out_thread = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let err_thread = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    progress("compile", 0, total);
    let mut linking = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        let done: u64 = watch
            .iter()
            .filter(|(obj, _)| std::fs::metadata(obj).and_then(|m| m.modified()).is_ok_and(|t| t >= started))
            .map(|w| w.1)
            .sum();
        if done >= total && total > 0 {
            if !linking {
                progress("compile", total, total);
                linking = true;
            }
            // gcc/clang link in the same run; MSVC's compile-only run just exits.
            if ext != "obj" {
                progress("link", 0, 0);
            }
        } else {
            progress("compile", done, total);
        }
    };
    struct Res {
        status: std::process::ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }
    let res = Res {
        status,
        stdout: out_thread.join().unwrap_or_default(),
        stderr: err_thread.join().unwrap_or_default(),
    };
    if ext != "obj" {
        progress("link", 1, 1);
    }
    if !res.status.success() {
        return Err(compiler_output_error(format!(
            "{}\n{}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        )));
    }
    Ok(())
}

/// A command that opens no window: on Windows 11 with Windows Terminal as
/// the default console, every compiler process otherwise flashed a terminal
/// window while Homeport prepared a game.
#[cfg(windows)]
pub(crate) fn quiet(mut c: Command) -> Command {
    use std::os::windows::process::CommandExt;
    stop_children_with_us();
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

#[cfg(not(windows))]
pub(crate) fn quiet(mut c: Command) -> Command {
    // The compiler is stopped when this process ends (a cancelled Prepare
    // game): an orphan keeps the generated files open, and the next
    // prepare can't write them.
    use std::os::unix::process::CommandExt;
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
    c
}

/// Stopping a build on Linux (Homeport's Cancel, or closing it, sends TERM):
/// its compilers stop too. On a Steam Deck they run in the build container,
/// where neither this process's end nor a signal to the wrappers reaches
/// them, so they went on for up to 20 minutes. The container shares the
/// computer's process list: each is found by a mark in its environment.
#[cfg(target_os = "linux")]
mod stop_on_term {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// The build a compiler belongs to: its process id.
    pub const OWNER: &str = "SWRC_BUILD_OWNER";
    static ASKED: AtomicBool = AtomicBool::new(false);

    extern "C" fn on_signal(_: libc::c_int) {
        ASKED.store(true, Ordering::SeqCst);
    }

    pub fn asked() -> bool {
        ASKED.load(Ordering::SeqCst)
    }

    pub fn watch() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            // SAFETY: the handler only sets a flag.
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_signal as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
            }
            std::thread::spawn(|| {
                while !asked() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                stop_owned(&std::process::id().to_string());
                std::process::exit(143);
            });
        });
    }

    /// The running processes marked as `owner`'s.
    fn owned(owner: &str) -> Vec<libc::pid_t> {
        let mark = format!("{OWNER}={owner}");
        let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
        all.filter_map(|e| e.file_name().to_str()?.parse::<libc::pid_t>().ok())
            .filter(|pid| *pid != std::process::id() as libc::pid_t)
            .filter(|pid| std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == mark.as_bytes())))
            .collect()
    }

    /// Asks them to stop, for two seconds, then kills what is left.
    pub fn stop_owned(owner: &str) {
        for round in 0..30 {
            let left = owned(owner);
            if left.is_empty() {
                return;
            }
            for pid in left {
                unsafe { libc::kill(pid, if round < 20 { libc::SIGTERM } else { libc::SIGKILL }) };
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// One that left this process's tree and group, as a container's does,
    /// is stopped; another build's isn't.
    #[test]
    fn stops_only_its_own_compilers() {
        let start = |owner: &str| {
            let run = std::process::Command::new("sh").args(["-c", "setsid sleep 300 > /dev/null 2>&1 & wait"]).env(OWNER, owner).spawn();
            run.unwrap()
        };
        let (mine, other) = (format!("test-{}", std::process::id()), format!("other-{}", std::process::id()));
        let (mut a, mut b) = (start(&mine), start(&other));
        std::thread::sleep(Duration::from_millis(500));
        assert!(owned(&mine).len() >= 2);
        stop_owned(&mine);
        assert!(owned(&mine).is_empty() && owned(&other).len() >= 2);
        stop_owned(&other);
        let _ = (a.wait(), b.wait());
    }
}

/// Puts this process in a job whose processes all end when it does, so the
/// compilers it starts stop with it (a cancelled Prepare game, a killed
/// build): an orphan keeps the generated files open and the next prepare
/// can't write them ("a user-mapped section open"). Once per process.
#[cfg(windows)]
fn stop_children_with_us() {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        // The handle is left open on purpose: it closes when this process
        // ends, and that ends the job's processes.
        AssignProcessToJobObject(job, GetCurrentProcess());
    });
}

/// Windows: every compiler of this process runs in one job whose committed
/// memory together may not pass what was free at the start less the
/// margin. MSVC's memory doesn't follow the size of the C: on Animal
/// Crossing 3.0.3 a 6.8 MB file passed 16.9 GB at /O2 (and was still going)
/// while a 76 MB one took 3.1 GB, so no estimate made before it starts
/// can keep a 16 GB PC out of swapping. With the limit, the compiler that
/// asks for too much gets "out of heap space" (C1060) instead, and that
/// file is built again on its own, then with lighter optimisation (see
/// run_parallel): slower for that file, but the PC keeps working and the
/// build ends. SWRC_BUILD_JOB_LIMIT_MB sets the limit (0: none).
#[cfg(windows)]
mod compiler_job {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// The job and its total limit. While compilers run side by side each
    /// may have half of it, so one that runs away (Animal Crossing's 7 MB
    /// swrc_funcs_37.c-41.c pass 9 GB at /O2) fails early instead of
    /// holding all the memory for a quarter of an hour; built again alone
    /// it may have all of it.
    /// (The handle, the total limit, whether SWRC_BUILD_JOB_LIMIT_MB fixed it.)
    struct Job(isize, std::sync::atomic::AtomicU64, bool);

    fn set(h: isize, total: u64, each: u64) -> bool {
        unsafe {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
            info.JobMemoryLimit = total as usize;
            info.ProcessMemoryLimit = each as usize;
            SetInformationJobObject(
                h as _,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
        }
    }

    fn side_by_side(limit: u64) -> u64 {
        (limit / 2).max(2 * super::GB).min(limit)
    }

    fn job() -> Option<&'static Job> {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        JOB.get_or_init(|| {
            let asked = std::env::var("SWRC_BUILD_JOB_LIMIT_MB").ok().and_then(|v| v.parse::<u64>().ok());
            let limit = match asked {
                Some(0) => return None,
                Some(mb) => mb * super::MB,
                None => super::mem_gate().job_limit()?,
            };
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() || !set(h as isize, limit, side_by_side(limit)) {
                return None;
            }
            let gb = |b: u64| b as f64 / super::GB as f64;
            eprintln!("Compilers may use up to {:.1} GB of memory together, {:.1} GB each", gb(limit), gb(side_by_side(limit)));
            Some(Job(h as isize, limit.into(), asked.is_some()))
        })
        .as_ref()
    }

    /// What one compiler may commit beside others, when there is a limit.
    pub(super) fn each() -> Option<u64> {
        job().map(|j| side_by_side(j.1.load(std::sync::atomic::Ordering::Relaxed)))
    }

    /// From now on one compiler at a time: it may have the whole limit.
    pub(super) fn alone() {
        if let Some(j) = job() {
            let l = j.1.load(std::sync::atomic::Ordering::Relaxed);
            set(j.0, l, l);
        }
    }

    /// A process that lives on (Homeport on a PC that compiles for a
    /// linked Steam Deck) made its job with what was free at its first
    /// compile, maybe while a game ran: with more free now and nothing else
    /// compiling, the limit is raised to it (never lowered).
    pub(super) fn raise(to: u64) {
        use std::sync::atomic::Ordering;
        if let Some(j) = job()
            && !j.2
            && to > j.1.load(Ordering::Relaxed)
            && set(j.0, to, side_by_side(to))
        {
            j.1.store(to, Ordering::Relaxed);
        }
    }

    /// Puts a compiler just started into the job (its memory is still small).
    pub(super) fn admit(child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        if let Some(j) = job() {
            unsafe {
                AssignProcessToJobObject(j.0 as _, child.as_raw_handle() as _);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Memory-aware scheduling. A player's PC (32 GB) froze near the end of a
// Smash build: nine compilers on the largest files took all of its memory.
// Before each compiler starts, the free physical memory is checked; a new
// one starts only when what is free covers a safety margin, what the
// running compilers are still expected to take, and this file's estimate.
// One compiler always runs, so a build never stalls.

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// Physical memory of this machine: (total, available) in bytes; None
/// where it can't be read (then only SWRC_BUILD_MEM_BUDGET_MB applies).
pub fn memory_status() -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
            return Some((m.ullTotalPhys, m.ullAvailPhys));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// MemTotal and MemAvailable from /proc/meminfo's text, in bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .map(|kb| kb * 1024)
    };
    Some((field("MemTotal")?, field("MemAvailable")?))
}

/// For a file compiled for a linked machine, its memory ticket just taken:
/// when it is the only compiler here, the job limit follows what is free
/// now (Windows; see compiler_job::raise).
pub(crate) fn refresh_helper_job_limit() {
    #[cfg(windows)]
    {
        let g = mem_gate();
        if g.running() == 1
            && let Some(a) = g.available()
        {
            compiler_job::raise(a.saturating_sub(g.margin).max(2 * GB));
        }
    }
}

/// About how much memory the compiler takes for a C file of `size` bytes:
/// clang-cl 22 at /O2 since every file declares only what it uses
/// (fastbuild): 1 MB of C took 142 MB, 8 MB 417 MB, Smash's 152 MB late
/// function table 7.6 GB, its 60 MB function files around 3 GB. That is
/// about 50 bytes per byte of C over a base of 100 MB. Capped at half of
/// the machine's memory (`total`), so a giant file (Animal Crossing 3.0.3
/// has a 370 MB one) runs beside a few small ones rather than alone.
fn compile_estimate(size: u64, total: Option<u64>) -> u64 {
    let est = 100 * MB + size.saturating_mul(50);
    match total {
        Some(t) => est.min(t / 2),
        None => est,
    }
}

/// MSVC's cl.exe at /O2 takes more than clang-cl for most files, and
/// follows the size of the C less: Animal Crossing 3.0.3's 3 MB file took
/// 1.1 GB, a 36 MB one 5.4 GB, a 76 MB one 3.1 GB, and one of 6.8 MB more
/// than 16.9 GB. So a middling guess, at most a quarter of the machine
/// (the files go in parallel), and the job limit (compiler_job) catches
/// the ones that run away.
fn msvc_estimate(size: u64, total: Option<u64>) -> u64 {
    let est = 300 * MB + size.saturating_mul(80);
    match total {
        Some(t) => est.min(t / 4),
        None => est,
    }
}

/// Free memory kept for the rest of the machine: 10% of it, at least 2 GB
/// (SWRC_BUILD_MEM_MARGIN_MB to change it).
fn memory_margin(total: Option<u64>) -> u64 {
    if let Some(mb) = std::env::var("SWRC_BUILD_MEM_MARGIN_MB").ok().and_then(|v| v.parse::<u64>().ok()) {
        return mb * MB;
    }
    (2 * GB).max(total.unwrap_or(0) / 10)
}

/// How many compilers by default: one per thread, but no more than one
/// per 2 GB of memory (a 8 GB machine with 16 threads runs four).
fn default_jobs(threads: usize, total: Option<u64>) -> usize {
    match total {
        Some(t) => threads.min((t / (2 * GB)) as usize).max(1),
        None => threads.max(1),
    }
}

/// Whether a compiler expected to take `est` bytes may start now.
/// `running` compilers already run with `reserved` bytes of estimates
/// between them; `avail` is the free memory now and `baseline` what was
/// free when the first of them started, so `baseline - avail` is about
/// what they already take (and no longer counted twice). `budget` is a
/// fixed cap on the estimates (SWRC_BUILD_MEM_BUDGET_MB).
fn may_start(running: usize, reserved: u64, est: u64, avail: Option<u64>, baseline: Option<u64>, margin: u64, budget: Option<u64>) -> bool {
    if running == 0 {
        return true;
    }
    if let Some(b) = budget
        && reserved.saturating_add(est) > b
    {
        return false;
    }
    if let Some(a) = avail {
        let taken = baseline.map_or(0, |b| b.saturating_sub(a));
        let still_coming = reserved.saturating_sub(taken);
        return a >= margin.saturating_add(still_coming).saturating_add(est);
    }
    true
}

struct GateState {
    running: usize,
    reserved: u64,
    baseline: Option<u64>,
    /// Tickets of the compilers waiting, served in order (largest first,
    /// as the queue hands them out): a big file isn't passed forever by
    /// small ones that fit.
    waiting: std::collections::BTreeSet<u64>,
    next_ticket: u64,
    last_log: Option<std::time::Instant>,
    /// The first in line and since when: after HEAD_WAIT, others that fit
    /// may pass it (Animal Crossing 3.0.3 waited half an hour behind one
    /// file needing 4.8 GB while a 9 GB one compiled, with small files
    /// that fitted held back).
    head: Option<(u64, std::time::Instant)>,
}

const HEAD_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The memory check every compiler of this process passes before it starts
/// (the builds here and the files compiled for a linked machine).
pub(crate) struct MemGate {
    state: Mutex<GateState>,
    wake: std::sync::Condvar,
    total: Option<u64>,
    margin: u64,
    budget: Option<u64>,
    check: bool,
    /// A compiler had to wait for memory while others ran: fewer at once
    /// than asked for (the GUI says so).
    held_back: std::sync::atomic::AtomicBool,
    /// A smaller machine pretended, for tests (see sim_memory).
    sim: Option<SimMemory>,
    /// Free memory when the gate was made.
    start_avail: Option<u64>,
    /// Memory per byte of C the compilers of this build took (MSVC: see
    /// learned), in thousandths, one entry per file of 1 MB or more.
    ratios: Mutex<Vec<u64>>,
}

/// SWRC_TEST_MEM_TOTAL_MB / SWRC_TEST_MEM_AVAIL_MB: the gate acts as on a
/// machine with that much memory and that much free at the start; what is
/// taken from the real machine's free memory afterwards (the compilers,
/// anything else) is taken from the pretended one too. To check on a big
/// PC how a build behaves on a 16 GB one.
#[derive(Clone, Copy)]
struct SimMemory {
    total: u64,
    avail: u64,
    real_avail: u64,
}

fn sim_memory() -> Option<SimMemory> {
    let mb = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok()).map(|v| v * MB);
    let total = mb("SWRC_TEST_MEM_TOTAL_MB")?;
    let (_, real_avail) = memory_status()?;
    Some(SimMemory { total, avail: mb("SWRC_TEST_MEM_AVAIL_MB").unwrap_or(total * 2 / 3).min(total), real_avail })
}

impl SimMemory {
    fn avail(&self, real_now: u64) -> u64 {
        self.avail.saturating_sub(self.real_avail.saturating_sub(real_now))
    }
}

pub(crate) struct MemTicket<'a> {
    gate: &'a MemGate,
    est: u64,
}

impl Drop for MemTicket<'_> {
    fn drop(&mut self) {
        let mut s = self.gate.state.lock().unwrap_or_else(|e| e.into_inner());
        s.running -= 1;
        s.reserved = s.reserved.saturating_sub(self.est);
        drop(s);
        self.gate.wake.notify_all();
    }
}

pub(crate) fn mem_gate() -> &'static MemGate {
    static GATE: OnceLock<MemGate> = OnceLock::new();
    GATE.get_or_init(|| {
        // SWRC_BUILD_MEM_CHECK=0: no look at the free memory.
        let check = std::env::var("SWRC_BUILD_MEM_CHECK").map_or(true, |v| v != "0");
        let sim = sim_memory();
        let total = sim.map(|s| s.total).or_else(|| memory_status().map(|m| m.0));
        if let Some(s) = sim {
            eprintln!(
                "memory check: pretending {:.1} GB of memory, {:.1} GB free (SWRC_TEST_MEM_TOTAL_MB)",
                s.total as f64 / GB as f64,
                s.avail as f64 / GB as f64
            );
        }
        MemGate {
            state: Mutex::new(GateState {
                running: 0,
                reserved: 0,
                baseline: None,
                waiting: Default::default(),
                next_ticket: 0,
                last_log: None,
                head: None,
            }),
            wake: std::sync::Condvar::new(),
            total,
            margin: memory_margin(total),
            budget: std::env::var("SWRC_BUILD_MEM_BUDGET_MB").ok().and_then(|v| v.parse::<u64>().ok()).map(|mb| mb * MB),
            check,
            held_back: Default::default(),
            start_avail: sim.map(|s| s.avail).or_else(|| memory_status().map(|m| m.1)),
            ratios: Default::default(),
            sim,
        }
    })
}

impl MemGate {
    /// Whether a compiler has waited for memory, and the machine's memory
    /// in whole GB.
    pub(crate) fn held_back(&self) -> Option<u64> {
        self.held_back.load(std::sync::atomic::Ordering::Relaxed).then(|| self.total_gb())
    }

    /// Compilers running now (their tickets taken).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn running(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).running
    }

    /// The machine's memory in whole GB (0: unknown).
    pub(crate) fn total_gb(&self) -> u64 {
        self.total.map_or(0, |t| (t + GB / 2) / GB)
    }

    /// What the compilers may commit together (Windows, compiler_job):
    /// what was free at the start less the margin, at least 2 GB.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn job_limit(&self) -> Option<u64> {
        Some(self.start_avail?.saturating_sub(self.margin).max(2 * GB))
    }

    /// A compiler that took `peak` for `size` bytes of C.
    pub(crate) fn learn(&self, size: u64, peak: u64) {
        if size >= MB {
            self.ratios.lock().unwrap_or_else(|e| e.into_inner()).push(peak.saturating_mul(1000) / size);
        }
    }

    /// `est`, or more when this build's compiles so far took more per byte
    /// (their upper quartile, after five): MSVC's memory differs from game
    /// to game and file to file (Animal Crossing 3.0.3's state-machine
    /// pieces took about 150 bytes a byte, other files 40). At most a
    /// quarter of the machine, as msvc_estimate.
    pub(crate) fn learned(&self, est: u64, size: u64) -> u64 {
        let mut r = self.ratios.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if r.len() < 5 {
            return est;
        }
        r.sort_unstable();
        let q = r[r.len() * 3 / 4];
        let by_now = 300 * MB + size.saturating_mul(q) / 1000;
        let cap = self.total.map_or(u64::MAX, |t| t / 4);
        est.max(by_now.min(cap))
    }

    /// Free memory now (the pretended machine's with SWRC_TEST_MEM_*).
    fn available(&self) -> Option<u64> {
        let real = memory_status().map(|m| m.1)?;
        Some(self.sim.map_or(real, |s| s.avail(real)))
    }

    pub(crate) fn estimate(&self, size: u64) -> u64 {
        compile_estimate(size, self.total)
    }

    /// Waits until a compiler for `name` (expected to take `est` bytes) may
    /// start; it counts as running until the ticket is dropped.
    pub(crate) fn acquire(&self, name: &str, est: u64) -> MemTicket<'_> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        s.waiting.insert(ticket);
        loop {
            let avail = if self.check { self.available() } else { None };
            if s.running == 0 {
                s.baseline = avail;
            }
            let head = s.waiting.first().copied();
            if s.head.map(|h| h.0) != head {
                s.head = head.map(|t| (t, std::time::Instant::now()));
            }
            let passing = s.head.is_some_and(|(_, since)| since.elapsed() >= HEAD_WAIT);
            let first = head == Some(ticket);
            if (first || passing) && may_start(s.running, s.reserved, est, avail, s.baseline, self.margin, self.budget) {
                s.waiting.remove(&ticket);
                s.running += 1;
                s.reserved += est;
                drop(s);
                // The next in line may fit too.
                self.wake.notify_all();
                return MemTicket { gate: self, est };
            }
            if first && s.running > 0 {
                self.held_back.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if first && s.last_log.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(30)) {
                s.last_log = Some(std::time::Instant::now());
                let gb = |b: u64| b as f64 / GB as f64;
                let free = avail.map_or("unknown".to_string(), |a| format!("{:.1} GB", gb(a)));
                eprintln!(
                    "waiting for memory: {free} free, {} compilers running, {name} needs about {:.1} GB (keeping {:.1} GB free)",
                    s.running,
                    gb(est),
                    gb(self.margin)
                );
            }
            s = self.wake.wait_timeout(s, std::time::Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod slow_tests {
    use super::*;

    /// A game's second module with a linked PC: compiled there, or here when
    /// the PC (0.4.0) refuses its flag; an error in the code stops both.
    #[test]
    fn files_the_linked_pc_refuses_are_compiled_here() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let target = "x86_64-unknown-linux-gnu";
        let tool = cc::Build::new().compiler(&clang).target(target).host(target).opt_level(1).cargo_metadata(false).get_compiler();
        let dir = std::env::temp_dir().join(format!("swrc-refused-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sources: Vec<String> = (0..6).map(|i| format!("late{i}.c")).collect();
        let flags = ["-std=c11", "-w", "-O1", "-c", "-fPIC", "-fno-asynchronous-unwind-tables"];
        for old in [false, true] {
            for (i, s) in sources.iter().enumerate() {
                std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a + {i}; }}\n")).unwrap();
                let _ = std::fs::remove_file(dir.join(s).with_extension("o"));
            }
            let build = || run_parallel(&tool, &dir, &sources, &flags, Some(crate::remote::tests::test_helper(old)), &|_| {}, &mut |_, _, _| {});
            build().unwrap();
            for s in &sources {
                assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}, old PC: {old}");
            }
            std::fs::write(dir.join("late3.c"), "int f3(int a) { return b; }\n").unwrap();
            let e = build().unwrap_err().to_string();
            assert!(e.contains("undeclared identifier 'b'"), "old PC: {old}: {e}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A Steam Deck with a linked PC: a file past the limit here (its
    /// compiler's time unseen, as in the Deck's build container: the clock)
    /// goes to the PC at full optimisation instead of being built lighter
    /// here, and the build doesn't wait for this machine's slow compile.
    #[test]
    #[cfg(unix)]
    fn too_slow_here_goes_to_the_pc() {
        use std::os::unix::fs::PermissionsExt;
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-handoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // This machine's compiler: preprocesses at once, compiles after a
        // minute (in a session of its own, like the Deck's container).
        // (cc's own checks of the compiler run at once too.)
        let slow = bin.join("clang");
        std::fs::write(
            &slow,
            format!(
                "#!/bin/sh\ncase \" $* \" in *\" -E \"*) exec {c} \"$@\";; *\" -c \"*) exec setsid -w sh -c 'sleep 60; exec \"$0\" \"$@\"' {c} \"$@\";; esac\nexec {c} \"$@\"\n",
                c = clang.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = "x86_64-unknown-linux-gnu";
        let tool = cc::Build::new().compiler(&slow).target(target).host(target).opt_level(2).cargo_metadata(false).get_compiler();
        // As in a player's Sword log (0.4.7 Deck, Windows PC): 35 files,
        // swrc_glue.c among them, "stopped after 0-1 s of compiler time, 300
        // s on the clock", then again at 900 s, then built without
        // optimisation here, 297 minutes in all.
        let sources: Vec<String> = (0..39).map(|i| format!("swrc_funcs_{i}.c")).chain(["swrc_glue.c".to_string()]).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        SLOW_FOR_TEST.with(|s| s.set(Some(std::time::Duration::from_secs(2))));
        let t = std::time::Instant::now();
        let mut said = Vec::new();
        run_parallel(&tool, &dir, &sources, &flags, Some(crate::remote::tests::test_helper(false)), &|_| {}, &mut |k, a, b| {
            if k == "compile.remote" {
                said.push((a, b));
            }
        })
        .unwrap();
        SLOW_FOR_TEST.with(|s| s.set(None));
        assert!(t.elapsed() < std::time::Duration::from_secs(50), "waited for the slow compiler here: {:?}", t.elapsed());
        for s in &sources {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        // None built lighter.
        assert!(!dir.join(LIGHT_LIST).exists() || std::fs::read_to_string(dir.join(LIGHT_LIST)).unwrap().trim().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Steam Deck with a linked PC whose connections all break while the
    /// first file is on its way (Wi-Fi gone, or the PC's Homeport
    /// restarted) and come back 7 s later: every connection is made again
    /// (the first try, after 5 s, finds nobody; the second, 10 s later,
    /// does) and the PC compiles the rest. Nothing is compiled here, where
    /// every compile takes a minute and would end lighter.
    #[test]
    #[cfg(unix)]
    fn the_pc_comes_back_after_a_break() {
        use std::io::{Read, Write};
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-break-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let slow = bin.join("clang");
        std::fs::write(
            &slow,
            format!(
                "#!/bin/sh\ncase \" $* \" in *\" -E \"*) exec {c} \"$@\";; *\" -c \"*) exec setsid -w sh -c 'sleep 60; exec \"$0\" \"$@\"' {c} \"$@\";; esac\nexec {c} \"$@\"\n",
                c = clang.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Between this machine and the PC: passes frames on, and breaks
        // every connection at the first file (a connection's third frame,
        // after hello and proof), then answers nobody for 7 s.
        let mut helper = crate::remote::tests::test_helper(false);
        let pc = helper.addr.clone();
        let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let at = l.local_addr().unwrap();
        helper.addr = at.to_string();
        let open: Arc<Mutex<Vec<TcpStream>>> = Default::default();
        let broke = Arc::new(AtomicBool::new(false));
        let (open2, broke2) = (open.clone(), broke.clone());
        std::thread::spawn(move || {
            let mut l = l;
            l.set_nonblocking(true).unwrap();
            let mut was_down = false;
            loop {
                if broke2.load(Ordering::SeqCst) && !was_down {
                    // Nobody answers on the port for 7 s.
                    was_down = true;
                    open2.lock().unwrap().clear();
                    drop(l);
                    std::thread::sleep(std::time::Duration::from_secs(7));
                    l = TcpListener::bind(at).unwrap();
                    l.set_nonblocking(true).unwrap();
                }
                let s = match l.accept() {
                    Ok((s, _)) => s,
                    Err(_) => {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                };
                s.set_nonblocking(false).unwrap();
                let to = TcpStream::connect(&pc).unwrap();
                {
                    let mut o = open2.lock().unwrap();
                    o.push(s.try_clone().unwrap());
                    o.push(to.try_clone().unwrap());
                }
                let (mut from_pc, mut to_here) = (to.try_clone().unwrap(), s.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from_pc, &mut to_here);
                    let _ = to_here.shutdown(Shutdown::Both);
                });
                let (mut here, mut to_pc, broke, open) = (s, to, broke2.clone(), open2.clone());
                std::thread::spawn(move || {
                    let mut frames = 0;
                    loop {
                        let mut n = [0u8; 4];
                        if here.read_exact(&mut n).is_err() {
                            break;
                        }
                        let mut b = vec![0u8; u32::from_le_bytes(n) as usize];
                        if here.read_exact(&mut b).is_err() {
                            break;
                        }
                        frames += 1;
                        if frames == 3 {
                            let o = open.lock().unwrap();
                            if !broke.swap(true, Ordering::SeqCst) {
                                for s in o.iter() {
                                    let _ = s.shutdown(Shutdown::Both);
                                }
                                break;
                            }
                        }
                        if to_pc.write_all(&n).and_then(|_| to_pc.write_all(&b)).is_err() {
                            break;
                        }
                    }
                    let _ = to_pc.shutdown(Shutdown::Both);
                    let _ = here.shutdown(Shutdown::Both);
                });
            }
        });
        let target = "x86_64-unknown-linux-gnu";
        let tool = cc::Build::new().compiler(&slow).target(target).host(target).opt_level(2).cargo_metadata(false).get_compiler();
        let sources: Vec<String> = (0..12).map(|i| format!("swrc_funcs_{i}.c")).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        SLOW_FOR_TEST.with(|s| s.set(Some(std::time::Duration::from_secs(2))));
        let t = std::time::Instant::now();
        run_parallel(&tool, &dir, &sources, &flags, Some(helper), &|_| {}, &mut |_, _, _| {}).unwrap();
        SLOW_FOR_TEST.with(|s| s.set(None));
        assert!(broke.load(Ordering::SeqCst), "the connections never broke");
        assert!(t.elapsed() < std::time::Duration::from_secs(50), "compiled here after the break: {:?}", t.elapsed());
        for s in &sources {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        assert!(!dir.join(LIGHT_LIST).exists() || std::fs::read_to_string(dir.join(LIGHT_LIST)).unwrap().trim().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_pc_status_line() {
        assert_eq!(pc_status(3, 0), "PC: compiling 3 files there");
        assert_eq!(pc_status(14, 9), "waiting for PC: 9 files queued there, 5 compiling");
        assert_eq!(pc_status(1, 1), "waiting for PC: 1 file queued there, 0 compiling");
    }

    /// Incremental builds with the real compiler: unchanged files reuse
    /// their objects, a changed one is compiled, its old object comes back
    /// when the change is undone, and any doubt (a damaged object, no
    /// manifest, other flags) compiles again.
    #[test]
    fn builds_compile_only_what_changed() {
        let dir = std::env::temp_dir().join(format!("swrc-incr-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("swrc_runtime.h"), "#define TWO 2\n").unwrap();
        let sources: Vec<String> = (0..4).map(|i| format!("swrc_funcs_{i}.c")).collect();
        let write = |i: usize, extra: &str| {
            std::fs::write(dir.join(&sources[i]), format!("#include \"swrc_runtime.h\"\nint f{i}(int a) {{ return a * TWO + {i}{extra}; }}\n")).unwrap();
        };
        for i in 0..4 {
            write(i, "");
        }
        let out = dir.join(module_file_name("game"));
        let ext = if cfg!(target_env = "msvc") { "obj" } else { "o" };
        let build = |opt: u32| build(&dir, &sources, &out, Kind::SharedLibrary, opt);
        let first = match build(1) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("no working C compiler here ({e}): skipped");
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        let r = |compiled, reused, restored| Reuse { compiled, reused, restored };
        assert_eq!(first, r(4, 0, 0));
        // Prepared again: the C written anew (new file times), the same.
        for i in 0..4 {
            write(i, "");
        }
        assert_eq!(build(1).unwrap(), r(0, 4, 0));
        let original = std::fs::read(dir.join(format!("swrc_funcs_2.{ext}"))).unwrap();
        // A code patch changes one file.
        write(2, " + 1");
        assert_eq!(build(1).unwrap(), r(1, 3, 0));
        // ... and is removed again: its first object comes back.
        write(2, "");
        assert_eq!(build(1).unwrap(), r(0, 3, 1));
        assert_eq!(std::fs::read(dir.join(format!("swrc_funcs_2.{ext}"))).unwrap(), original);
        // A damaged object is compiled again.
        let mut bad = original.clone();
        let n = bad.len() / 2;
        bad[n] ^= 1;
        std::fs::write(dir.join(format!("swrc_funcs_2.{ext}")), &bad).unwrap();
        assert_eq!(build(1).unwrap(), r(1, 3, 0));
        // A header every file includes: all of them.
        std::fs::write(dir.join("swrc_runtime.h"), "#define TWO (1 + 1)\n").unwrap();
        assert_eq!(build(1).unwrap(), r(4, 0, 0));
        // Other flags: all of them (and not kept: most files changed).
        assert_eq!(build(2).unwrap(), r(4, 0, 0));
        // No manifest: all of them.
        std::fs::remove_file(dir.join(crate::incremental::MANIFEST)).unwrap();
        assert_eq!(build(2).unwrap(), r(4, 0, 0));
        // A build stopped while a file was compiling (it was marked so in
        // the journal): that one is compiled, the finished ones aren't.
        let m = crate::incremental::Manifest::load(&dir);
        m.invalidate(&format!("swrc_funcs_3.{ext}"));
        drop(m);
        assert_eq!(build(2).unwrap(), r(1, 3, 0));
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slow_files_go_by_compiler_time() {
        use std::time::Duration;
        let m = |n: u64| Duration::from_secs(n * 60);
        let l = Limit::cpu(m(5));
        assert_eq!(l.wall, m(20));
        // A busy PC: 12 minutes on the clock, 4 of them the compiler's own.
        assert!(!over_limit(l, m(12), Some(m(4))));
        // A file that really needs more than 5 minutes (Smash's largest).
        assert!(over_limit(l, m(6), Some(m(5))));
        assert!(over_limit(l, m(5), Some(m(5) + Duration::from_secs(1))));
        // Stuck, or squeezed to a trickle: the clock's backstop still ends it.
        assert!(over_limit(l, m(20), Some(m(3))));
        assert!(!over_limit(l, m(19), Some(m(3))));
        // Its time unseen (another OS; the Deck's build container): the clock.
        assert!(!over_limit(l, m(4), None));
        assert!(over_limit(l, m(5), None));
        assert!(over_limit(l, m(6), Some(Duration::from_secs(2))));
        assert!(!over_limit(l, m(4), Some(Duration::from_secs(2))));
        // An older build's request to a helper: the clock only, as before.
        let w = Limit::wall(m(5));
        assert!(over_limit(w, m(5), Some(m(1))));
        assert!(!over_limit(w, m(4), Some(m(1))));
    }

    #[test]
    fn proc_stat_is_read() {
        let stat = "4242 (clang (cc1) x) R 4200 4242 4200 0 -1 4194304 100 0 0 0 1500 250 40 10 20 0 1 0 1 1 1";
        assert_eq!(parse_proc_stat(stat), Some((4242, 1500 + 250 + 40 + 10)));
        assert_eq!(parse_proc_stat("garbage"), None);
    }

    /// A running compiler's own time is seen (Windows and Linux). It works
    /// until it is stopped, and is given a minute: on a busy PC a program may
    /// wait seconds for its turn.
    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn compiler_time_is_measured() {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", "$e=(Get-Date).AddSeconds(90); while((Get-Date) -lt $e){}"]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", "while :; do :; done"]);
            c
        };
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        let mut child = c.spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let enough = |t: Option<std::time::Duration>| t.is_some_and(|t| t >= std::time::Duration::from_millis(300));
        let mut t = cpu_time(&child);
        while !enough(t) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
            t = cpu_time(&child);
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(enough(t), "{t:?}");
    }

    #[test]
    fn lighter_files_are_listed() {
        let text = "swrc_funcs_42.c\tO1\nswrc_funcs_7.c\tO0\nbad line\nx.c\tO9\n";
        let files = parse_light_list(text);
        assert_eq!(
            files,
            [
                LightFile { src: "swrc_funcs_42.c".into(), level: LightLevel::Light },
                LightFile { src: "swrc_funcs_7.c".into(), level: LightLevel::None }
            ]
        );
        let s = light_summary(&files);
        assert!(s.starts_with("2 files built with lighter optimisation: game may run slower; rebuild when the PC is quiet"), "{s}");
        assert!(s.ends_with("swrc_funcs_42.c (O1), swrc_funcs_7.c (O0)"), "{s}");
        assert_eq!(minutes(std::time::Duration::from_secs(300)), "5 min");
        assert_eq!(minutes(std::time::Duration::from_secs(90)), "90 s");
    }

    #[test]
    fn lighter_optimisation_flags() {
        assert_eq!(light_flags(&["/nologo", "/O2", "/c"]).unwrap(), ["/nologo", "/O1", "/c", "/DSWRC_NO_FORCE_INLINE"]);
        assert_eq!(light_flags(&["-std=c11", "-O3", "-c"]).unwrap(), ["-std=c11", "-O1", "-c", "-DSWRC_NO_FORCE_INLINE"]);
        assert!(light_flags(&["/O1", "/c"]).is_none());
        assert!(light_flags(&["-O0"]).is_none());
    }

    #[test]
    fn compiler_box_respects_platform_environment_and_flags() {
        assert_eq!(compiler_box_choice(true, false, false, false, true), CompilerBoxChoice::UseBox);
        assert_eq!(compiler_box_choice(true, true, false, false, true), CompilerBoxChoice::KeepCompiler);
        assert_eq!(compiler_box_choice(true, false, true, false, true), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(true, false, false, true, true), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(true, false, false, false, false), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(false, false, false, false, true), CompilerBoxChoice::NoBox);
    }

    #[test]
    fn compiler_error_text_is_capped_by_lines() {
        assert_eq!(cap_error_text("one\ntwo\n", 30), "one\ntwo");
        let text = (1..=35).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let capped = cap_error_text(&text, 30);
        assert!(capped.starts_with("line 1\nline 2\n"));
        assert!(capped.contains("line 30\n5 more lines in the log"));
        assert!(!capped.contains("line 31"));
    }

    #[test]
    fn memory_estimates_follow_measured_compiles() {
        // 1 MB of C took 142 MB, 8 MB 417 MB, the 152 MB table 7.6 GB.
        let near = |got: u64, want: u64| got.abs_diff(want) * 4 < want;
        assert!(near(compile_estimate(MB, None), 142 * MB));
        assert!(near(compile_estimate(8 * MB, None), 417 * MB));
        assert!(near(compile_estimate(152 * MB, None), 7_600 * MB));
        // A giant file asks for half the machine at most.
        assert_eq!(compile_estimate(370 * MB, Some(32 * GB)), 16 * GB);
        // MSVC: 3 MB took 1.1 GB, 36 MB 5.4 GB.
        assert!(msvc_estimate(3 * MB, None) > 500 * MB && msvc_estimate(3 * MB, None) < 1_200 * MB);
        assert!(msvc_estimate(36 * MB, None) > 3_000 * MB);
        assert_eq!(msvc_estimate(370 * MB, Some(16 * GB)), 4 * GB);
    }

    #[test]
    fn compilers_start_only_with_memory_for_them() {
        let m = 3 * GB;
        // Nothing running: always one, however little is free.
        assert!(may_start(0, 0, 8 * GB, Some(GB), Some(GB), m, None));
        assert!(may_start(0, 0, 8 * GB, None, None, m, Some(MB)));
        // 12 GB free, 1 GB reserved by one just started: room for 0.5 GB, not for 9.
        assert!(may_start(1, GB, GB / 2, Some(12 * GB), Some(12 * GB), m, None));
        assert!(!may_start(1, GB, 9 * GB, Some(12 * GB), Some(12 * GB), m, None));
        // The table file (7.6 GB) already took 7 GB of what was free: only
        // its last 0.6 GB still counts against the next one.
        assert!(may_start(1, 7_600 * MB, 2 * GB, Some(6 * GB), Some(13 * GB), m, None));
        assert!(!may_start(1, 7_600 * MB, 3 * GB, Some(6 * GB), Some(13 * GB), m, None));
        // Less free than the margin: wait.
        assert!(!may_start(2, 0, MB, Some(2 * GB), Some(2 * GB), m, None));
        // A fixed budget, whatever is free.
        assert!(may_start(2, GB, GB, Some(100 * GB), Some(100 * GB), m, Some(2 * GB)));
        assert!(!may_start(2, GB, GB + 1, Some(100 * GB), Some(100 * GB), m, Some(2 * GB)));
        // Free memory unknown and no budget: no limit.
        assert!(may_start(9, 50 * GB, GB, None, None, m, None));
    }

    #[test]
    fn estimates_learn_from_this_builds_compiles() {
        let g = MemGate {
            state: Mutex::new(GateState { running: 0, reserved: 0, baseline: None, waiting: Default::default(), next_ticket: 0, last_log: None, head: None }),
            wake: std::sync::Condvar::new(),
            total: Some(16 * GB),
            margin: 2 * GB,
            budget: None,
            check: false,
            held_back: Default::default(),
            sim: None,
            start_avail: Some(11 * GB),
            ratios: Default::default(),
        };
        assert_eq!(g.job_limit(), Some(9 * GB));
        let est = msvc_estimate(10 * MB, g.total);
        // Fewer than five compiles: the estimate as it is.
        for _ in 0..4 {
            g.learn(10 * MB, 1_500 * MB);
        }
        assert_eq!(g.learned(est, 10 * MB), est);
        // Then this build's own: 150 bytes a byte, at most a quarter of the machine.
        g.learn(10 * MB, 1_500 * MB);
        assert!(g.learned(est, 10 * MB) > 1_700 * MB);
        assert_eq!(g.learned(est, 100 * MB), 4 * GB);
        // Small files teach nothing (their base dominates).
        g.learn(KB_FOR_TEST, 100 * MB);
        assert_eq!(g.ratios.lock().unwrap().len(), 5);
    }
    const KB_FOR_TEST: u64 = 1024;

    #[test]
    fn msvc_heap_errors_are_out_of_memory() {
        assert!(heap_exhausted("swrc_funcs_3.c(1): fatal error C1060: compiler is out of heap space"));
        assert!(heap_exhausted("fatal error C1002: compiler is out of heap space in pass 2"));
        assert!(!heap_exhausted("fatal error C1001: Internal compiler error."));
        assert!(!heap_exhausted("error C2065: 'x': undeclared identifier"));
        assert!(heap_exhausted("LLVM ERROR: out of memory\nAllocation failed\nPLEASE submit a bug report"));
    }

    #[test]
    fn fewer_default_compilers_on_small_machines() {
        assert_eq!(default_jobs(16, Some(32 * GB)), 16);
        assert_eq!(default_jobs(16, Some(8 * GB)), 4);
        assert_eq!(default_jobs(8, Some(GB)), 1);
        assert_eq!(default_jobs(12, None), 12);
    }

    #[test]
    fn meminfo_is_read() {
        let text = "MemTotal:       16123456 kB\nMemFree:          100000 kB\nMemAvailable:    8000000 kB\n";
        assert_eq!(parse_meminfo(text), Some((16123456 * 1024, 8000000 * 1024)));
        assert_eq!(parse_meminfo("MemTotal: 5 kB\n"), None);
    }

    #[test]
    fn this_machine_reports_its_memory() {
        if cfg!(any(windows, target_os = "linux")) {
            let (total, avail) = super::memory_status().unwrap();
            assert!(total > GB && avail <= total);
        }
    }
}

#[cfg(test)]
mod name_tests {
    use super::version_in;

    #[test]
    fn a_compilers_version_from_what_it_says() {
        assert_eq!(version_in("clang version 19.1.7\nTarget: x86_64-pc-windows-msvc").as_deref(), Some("19.1"));
        assert_eq!(version_in("gcc (GCC) 14.2.1 20250207\nCopyright").as_deref(), Some("14.2"));
        assert_eq!(version_in("Microsoft (R) C/C++ Optimizing Compiler Version 19.44.35207 for x64").as_deref(), Some("19.44"));
        assert_eq!(version_in("cc (Ubuntu 13.3.0-6ubuntu2~24.04) 13.3.0").as_deref(), Some("13.3"));
        assert_eq!(version_in("nothing"), None);
    }
}

#[cfg(test)]
mod installer_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// Which part of the Build Tools setup failed: said on its own line,
    /// read back by the last one; the words are game stats' (checked
    /// against swrc-profiles in swrc-gui's errors tests).
    #[test]
    fn the_setup_names_the_part_that_failed() {
        for f in SetupFail::ALL {
            let log = format!("── C compiler ──\n{SETUP_REASON}{}\nerror: Homeport couldn't install Microsoft's C++ Build Tools: x.", f.word());
            assert_eq!(setup_reason(&log), Some(*f));
            assert!(f.word().starts_with("setup ") && f.word().len() < 40);
        }
        assert_eq!(setup_reason(&format!("{SETUP_REASON}setup declined\n{SETUP_REASON}setup drive full\n")), Some(SetupFail::Disk));
        assert_eq!(setup_reason(&format!("{SETUP_REASON}something new")), None);
        assert_eq!(setup_reason("error: Homeport couldn't install Microsoft's C++ Build Tools: winget didn't start"), None);
        let Error::Compile(text) = setup_error(SetupFail::Download, "couldn't download it", "no C compiler found: x\ny\nz\nw") else { panic!() };
        assert!(text.starts_with("Homeport couldn't install Microsoft's C++ Build Tools: couldn't download it.\n\nCompiler check before the install: no C compiler found: x"), "{text}");
        assert!(!text.contains("install them yourself"), "{text}");
    }

    /// The installer said it was done and the compiler still fails: missing
    /// headers (the Windows SDK) told apart from anything else.
    #[test]
    fn a_finished_install_that_didnt_help_says_why() {
        assert_eq!(after_install("headers.c(1): fatal error C1083: Cannot open include file: 'string.h': No such file or directory"), SetupFail::NoSdk);
        assert_eq!(after_install("headers.c(1): fatal error C1034: string.h: no include path set"), SetupFail::NoSdk);
        assert_eq!(after_install("headers.c:1:10: fatal error: 'string.h' file not found"), SetupFail::NoSdk);
        assert_eq!(after_install("no C compiler found: failed to find tool \"cl.exe\""), SetupFail::NoEffect);
        assert_eq!(after_install("could not start cl.exe: program not found"), SetupFail::NoEffect);
    }

    #[test]
    fn a_failed_download_says_curls_reason() {
        let w = download_words(Some(6), "curl: (6) Could not resolve host: aka.ms");
        assert!(w.contains("couldn't find Microsoft's download server") && w.contains("curl exit 6: curl: (6) Could not resolve host: aka.ms"), "{w}");
        assert!(download_words(Some(60), "").contains("secure connection"));
        assert!(download_words(Some(7), "").contains("firewall or proxy"));
        assert!(download_words(None, "").contains("curl exit ?"));
    }

    #[test]
    fn a_program_that_couldnt_start_is_not_a_no() {
        assert_eq!(start_failed(&format!("{START_FAILED}The system cannot find the file specified\r\n")).as_deref(), Some("The system cannot find the file specified"));
        assert_eq!(start_failed("installing...\n"), None);
        assert_eq!(start_failed(START_FAILED).as_deref(), Some("no reason given"));
    }

    /// run_elevated's PowerShell, with the "open" verb (no prompt): a
    /// program's exit code comes back, a missing one is an error with
    /// Windows' words (0.4.9 said 1223, "declined", for both).
    #[cfg(windows)]
    #[test]
    fn the_elevated_runner_tells_a_missing_program_from_its_code() {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join("cmd.exe");
        assert_eq!(run_shell(&cmd, &["/c".into(), "exit".into(), "7".into()], "open").unwrap(), 7);
        let missing = std::env::temp_dir().join("homeport-no-such-installer-4242.exe");
        let e = run_shell(&missing, &[], "open").unwrap_err().to_string();
        assert!(!e.is_empty() && !e.contains("1223"), "{e}");
    }

    /// A failed Build Tools install: its exit code and the end of its own
    /// logs (errors log first) go into prepare.log, read back by Homeport.
    #[test]
    fn a_failed_install_says_its_code_and_log() {
        let dir = std::env::temp_dir().join(format!("swrc_installer_log_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lines: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let setup = dir.join("dd_setup_20261226101010.log");
        std::fs::write(&setup, &lines).unwrap();
        let errors = dir.join("dd_setup_20261226101010_errors.log");
        // UTF-16 with its mark, as the installer may write it.
        let mut wide = vec![0xFF, 0xFE];
        wide.extend("Error 0x80070005: Access is denied\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&errors, wide).unwrap();
        let now = SystemTime::now();
        let old = now - Duration::from_secs(3600);
        let cands = vec![
            (setup.clone(), now, 1),
            (errors.clone(), now - Duration::from_secs(1), 1),
            (dir.join("dd_old.log"), old, 1),
            (dir.join("other.log"), now, 1),
        ];
        let said = installer_said(1602, &cands, now - Duration::from_secs(60));
        assert!(said.starts_with("Build Tools installer exit code: 1602 (0x00000642)\n"), "{said}");
        let e = said.find("_errors.log").unwrap();
        let s = said.find("dd_setup_20261226101010.log, its last 25 lines").unwrap();
        assert!(e < s, "errors first:\n{said}");
        assert!(said.contains("  | Error 0x80070005: Access is denied\n"));
        assert!(said.contains("  | line 40\n") && said.contains("  | line 16\n") && !said.contains("  | line 15\n"));
        assert!(!said.contains("dd_old") && !said.contains("other.log"));
        assert_eq!(installer_exit(&format!("── C compiler ──\n{said}error: Homeport couldn't install")), Some(1602));
        assert_eq!(installer_exit(&installer_said(0x8A15_0101u32 as i32, &[], now)), Some(0x8A15_0101u32 as i32));
        assert!(installer_said(5, &[], now).contains("left no log"));
        assert_eq!(installer_exit("nothing"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_goes_out_of_installer_lines() {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
        if home.len() < 3 {
            return;
        }
        let t = home_as_tilde(&format!("Log at {}\\AppData\\Local\\Temp\\dd.log and {}", home.to_ascii_uppercase(), home.replace('\\', "/")));
        assert!(!t.to_ascii_lowercase().contains(&home.to_ascii_lowercase()), "{t}");
        assert!(t.starts_with("Log at ~"), "{t}");
    }
}
