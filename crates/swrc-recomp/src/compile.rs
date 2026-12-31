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
    let mut cmd: Command = tool_cmd(&tool);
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
                let mut c = tool_cmd(&tool);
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
        let (res, memory) = link(&mut cmd, || true)?;
        progress("link", 1, 1);
        if !res.status.success() {
            return Err(compiler_output_error(format!(
                "{memory}{}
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
        let (res, memory) = link(&mut cmd, || linking.is_file())?;
        progress("link", 1, 1);
        if !res.status.success() || !linking.is_file() {
            let _ = std::fs::remove_file(&linking);
            return Err(compiler_output_error(format!(
                "{memory}{}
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

/// Runs the link (`made`: whether its output is there). One that fails
/// while memory is short, or is killed from outside, is run once more
/// when memory is back: the objects are all built by then, and nothing
/// else of the build runs. Returns the last run's output and, when that
/// failed for memory too, the line that says so (else empty).
fn link(cmd: &mut Command, made: impl Fn() -> bool) -> std::io::Result<(std::process::Output, String)> {
    let gate = mem_gate();
    let pressure = Pressure::new(gate.margin);
    let short = |res: &std::process::Output, began: std::time::Instant| {
        (!res.status.success() || !made()) && (pressure.short_since(began) || was_killed(&res.status) || killed_words(&String::from_utf8_lossy(&res.stderr)))
    };
    let began = std::time::Instant::now();
    let res = pressure.watching(gate, || cmd.output())?;
    if !short(&res, began) {
        return Ok((res, String::new()));
    }
    eprintln!("The linker stopped while memory was short ({}): linking once more when memory is free", pressure.lowest_words());
    wait_for_memory(gate, gate.margin, std::time::Duration::from_secs(120), &pressure);
    let began = std::time::Instant::now();
    let res = pressure.watching(gate, || cmd.output())?;
    let memory = if short(&res, began) { format!("{}\n", ran_out_of_memory_words("linking", pressure.lowest(), gate.total)) } else { String::new() };
    Ok((res, memory))
}

/// Whether a failed compile's output has nothing a compiler says about
/// code: no diagnostic ("x.c:3:1: error: ...", "x.c(3): error C2065",
/// "fatal error"), no crash report, not out of memory. Then something
/// between Homeport and the compiler failed (a container's tools, a
/// launcher), and trying again is right. The generated C doesn't have
/// errors a second try would hide: one that does fails again.
fn not_the_code(out: &str) -> bool {
    let s = out.to_ascii_lowercase();
    !(s.contains(": error:") || s.contains("): error c") || s.contains("fatal error")
        || s.contains("please submit a bug report") || s.contains("internal compiler error") || s.contains("out of memory") || s.contains("out of heap")
        || out == STOPPED_FOR_MEMORY)
}

/// A linked PC's compiler refused the code itself (an error about the
/// file, not a crash or running out of memory there, which the usual
/// retries handle): the file is compiled on this machine instead.
fn pc_code_error(out: &str) -> bool {
    let s = out.to_ascii_lowercase();
    s.contains(": error:")
        && !(s.contains("please submit a bug report") || s.contains("internal compiler error") || s.contains("out of memory") || s.contains("out of heap") || out == STOPPED_FOR_MEMORY)
}

/// What a compiler driver says when the linker (or its own second
/// process) was killed from outside.
fn killed_words(said: &str) -> bool {
    let s = said.to_ascii_lowercase();
    s.contains("unable to execute command: killed") || s.contains("terminated with signal 9") || s.contains("killed signal terminated program")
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
    /// The compiler box (distrobox), and when that can't be had, the
    /// portable compiler.
    UseBox,
    /// No distrobox here: the portable compiler (crate::portcc).
    Portable,
    NoBox,
}

/// Pure policy for the Linux fallback. A compiler chosen by the user is
/// never silently replaced, even when it does not work. `portable`: the
/// portable compiler runs on this kind of machine.
///
/// Without distrobox a Steam Deck's Prepare used to end here in seconds
/// with "no working C compiler" (game stats, 0.4.10, twice in a row):
/// SteamOS has distrobox, but not inside the container Steam starts
/// Homeport in when a compatibility tool is forced on its shortcut.
fn compiler_box_choice(linux: bool, compiler_works: bool, user_chose: bool, disabled: bool, distrobox: bool, portable: bool) -> CompilerBoxChoice {
    if compiler_works {
        CompilerBoxChoice::KeepCompiler
    } else if linux && !user_chose && !disabled && distrobox {
        CompilerBoxChoice::UseBox
    } else if linux && !user_chose && !disabled && portable {
        CompilerBoxChoice::Portable
    } else {
        CompilerBoxChoice::NoBox
    }
}

/// Whether distrobox is here (SWRC_TEST_NO_DISTROBOX=1: act as if not, to
/// test the portable compiler on a machine that has it).
#[cfg(target_os = "linux")]
fn distrobox_here() -> bool {
    !std::env::var("SWRC_TEST_NO_DISTROBOX").is_ok_and(|v| v == "1") && command_on_path("distrobox").is_some()
}

/// Whether the portable compiler (crate::portcc) runs on this machine.
const PORTABLE_HERE: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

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
        // (Not cc's "cargo:warning=Compiler family detection failed" in a
        // player's build log, right before the compiler that was found: it
        // read as a crash.)
        .cargo_warnings(false)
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
        let run = || -> std::result::Result<(), String> {
            let mut cmd = tool_cmd(tool);
            cmd.current_dir(&folder).args(&flags).arg(&source);
            let output = cmd.output().map_err(|e| format!("could not start {}: {e}", tool.path().display()))?;
            if output.status.success() {
                Ok(())
            } else {
                let details = format!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
                Err(details.trim().to_string())
            }
        };
        let plain = run();
        // SWRC_TEST_CLANG_BLIND=1: act as if clang-cl found no headers by
        // itself, to test the borrowed folders on a PC where it does.
        #[cfg(windows)]
        let plain = if is_clang(tool) && msvc_env::lent(tool.path()).is_empty() && std::env::var("SWRC_TEST_CLANG_BLIND").is_ok_and(|v| v == "1") {
            Err("SWRC_TEST_CLANG_BLIND=1".to_string())
        } else {
            plain
        };
        // clang-cl looks for Microsoft's headers and libraries by itself,
        // and can miss what Microsoft's own compiler finds (right after
        // Homeport installed the Build Tools: "fatal error: 'string.h' file
        // not found", and that PC built Luigi's Mansion 3 with Microsoft's
        // compiler for 93 minutes, then failed). Once more with the
        // folders Microsoft's compiler uses (INCLUDE, LIB, PATH); when
        // that works, every command of this clang-cl gets them.
        #[cfg(windows)]
        if plain.is_err()
            && is_clang(tool)
            && msvc_env::lend(tool.path())
        {
            let with = run();
            if with.is_ok() {
                eprintln!("Note: clang-cl didn't find Microsoft's headers by itself; it is given the folders Microsoft's compiler uses.");
                return with;
            }
            msvc_env::take_back(tool.path());
        }
        plain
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
    let distrobox = distrobox_here();
    #[cfg(not(target_os = "linux"))]
    let distrobox = false;
    match compiler_box_choice(cfg!(target_os = "linux"), false, user_chose, disabled, distrobox, PORTABLE_HERE) {
        // The portable compiler, set up by an earlier Prepare.
        #[cfg(target_os = "linux")]
        CompilerBoxChoice::Portable if portable_ready(Kind::SharedLibrary, 2, &[]).is_some() => CompilerState::Ready(crate::portcc::installed().unwrap_or_default()),
        CompilerBoxChoice::UseBox | CompilerBoxChoice::Portable => CompilerState::SetUpByPrepare { box_: true },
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
    let distrobox = distrobox_here();
    #[cfg(not(target_os = "linux"))]
    let distrobox = false;
    match compiler_box_choice(cfg!(target_os = "linux"), compiler_works, user_chose, disabled, distrobox, PORTABLE_HERE) {
        CompilerBoxChoice::KeepCompiler => Ok(selected.unwrap()),
        #[cfg(target_os = "linux")]
        CompilerBoxChoice::UseBox => own_compiler(true, kind, opt_level, gcc_flags, progress, &failure),
        #[cfg(target_os = "linux")]
        CompilerBoxChoice::Portable => own_compiler(false, kind, opt_level, gcc_flags, progress, &failure),
        #[cfg(not(target_os = "linux"))]
        CompilerBoxChoice::UseBox | CompilerBoxChoice::Portable => unreachable!(),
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
                " Homeport has no compiler of its own for this kind of computer, and Distrobox was not found."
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
///
/// One try that doesn't end with a working compiler isn't the end
/// (`next_step`; game stats 0.4.6 to 0.4.9: five Prepares stopped here in
/// under a minute, each on the first thing that went wrong): another
/// installer being busy and a failed download are waited out and tried
/// again, a winget that failed or installed nothing is followed by
/// Microsoft's own installer, and Build Tools that are there without the
/// Windows SDK (or the compiler) get exactly those parts added.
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
    let program_files = PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into()));
    let installer = program_files.join("Microsoft Visual Studio").join("Installer");
    // Build Tools already there without the C++ part: add it to that copy.
    // (Visual Studio itself names it differently; Build Tools go beside it.)
    let found = || -> Vec<VsInstance> {
        // (An old vswhere knows neither -utf8 nor -prerelease.)
        [&["-prerelease", "-utf8"][..], &[]]
            .iter()
            .map(|more| {
                quiet(Command::new(installer.join("vswhere.exe")))
                    .args(["-products", "Microsoft.VisualStudio.Product.BuildTools", "-format", "json"])
                    .args(*more)
                    .output()
                    .ok()
                    .map(|o| vs_instances(&String::from_utf8_lossy(&o.stdout)))
                    .unwrap_or_default()
            })
            .find(|v| !v.is_empty())
            .unwrap_or_default()
    };
    let existing = found();
    // The drive must hold them: said now, with the numbers, not by the
    // installer's code after its download.
    let need = if existing.is_empty() { BUILD_TOOLS_BYTES } else { BUILD_TOOLS_BYTES / 4 };
    if let Some(free) = free_bytes(&program_files).filter(|f| *f < need) {
        let drive = program_files.display().to_string().chars().take(2).collect::<String>();
        return Err(fail(SetupFail::Disk, short_of_room(&drive, need, free)));
    }
    eprintln!(
        "Installing Microsoft's C++ Build Tools (once, 10 to 20 minutes, needs the internet). Windows will ask you to allow it."
    );
    let options = ["--add", WORKLOAD, "--includeRecommended", "--passive", "--wait", "--norestart"];
    let modify = |path: &Path, extra: &[String]| -> Vec<String> {
        ["modify".to_string(), "--installPath".into(), path.display().to_string()].into_iter().chain(extra.iter().cloned()).collect()
    };
    // The installer's own logs from here on say why it failed (A13).
    let started = std::time::SystemTime::now();
    // Not on every Windows (LTSC, a stripped or older Windows 10).
    let winget = quiet(Command::new("winget")).arg("--version").output().is_ok_and(|o| o.status.success());
    let mut method = if !existing.is_empty() {
        Method::Modify
    } else if winget {
        Method::Winget
    } else {
        eprintln!("This Windows has no winget: using Microsoft's own Build Tools installer instead.");
        Method::Bootstrapper
    };
    let mut tries = Tries::default();
    loop {
        let instances = found();
        let code = match method {
            Method::Modify => {
                let Some(i) = instances.first() else {
                    method = Method::Bootstrapper;
                    continue;
                };
                let args = modify(&i.path, &options.map(String::from));
                run_elevated(&installer.join("setup.exe"), &args).map_err(|e| fail(SetupFail::NoStart, format!("Visual Studio Installer didn't start ({e})")))?
            }
            Method::AddParts => {
                // Chosen only with an instance and parts to add (below).
                let parts = tries.parts.clone();
                let Some(i) = instances.first() else {
                    return Err(fail(SetupFail::NoEffect, "the Build Tools were removed while Homeport was setting them up. Press Prepare game again".into()));
                };
                eprintln!("The Build Tools are installed, but the compiler doesn't work with them yet: adding the parts it needs ({}). Windows will ask again.", parts.join(", "));
                let extra: Vec<String> = parts.iter().flat_map(|p| ["--add".to_string(), p.clone()]).chain(["--passive", "--wait", "--norestart"].map(String::from)).collect();
                run_elevated(&installer.join("setup.exe"), &modify(&i.path, &extra)).map_err(|e| fail(SetupFail::NoStart, format!("Visual Studio Installer didn't start ({e})")))?
            }
            Method::Winget => {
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
                run_elevated(Path::new("winget"), &args).map_err(|e| fail(SetupFail::NoStart, format!("winget didn't start ({e})")))?
            }
            Method::Bootstrapper => {
                tries.bootstrapper = true;
                let setup = vs_bootstrapper().map_err(|(why, what)| fail(why, what))?;
                let args: Vec<String> = options.iter().map(|o| o.to_string()).collect();
                let c = run_elevated(&setup, &args).map_err(|e| fail(SetupFail::NoStart, format!("Microsoft's installer didn't start ({e})")));
                let _ = std::fs::remove_file(&setup);
                c?
            }
        };
        let problem = install_problem(code);
        if !matches!(problem, None | Some(InstallProblem::Restart)) {
            eprint!("{}", installer_said(code, &installer_log_candidates(), started));
        }
        let outcome = match problem {
            Some(p) if p != InstallProblem::Restart => Outcome::Stopped(p),
            _ => {
                if let Some(tool) = works() {
                    progress("compiler.setup", 1, 1);
                    return Ok(tool);
                }
                let now = found();
                // The parts the compiler needs that these Build Tools can
                // add: looked for once, for `next_step`.
                if tries.parts.is_empty() && !tries.parts_added {
                    tries.parts = now.first().and_then(|i| std::fs::read_to_string(i.catalog()).ok()).map(|c| parts_to_add(&c)).unwrap_or_default();
                }
                Outcome::Done { restart: problem == Some(InstallProblem::Restart) || now.iter().any(|i| i.reboot_required), build_tools_there: !now.is_empty() }
            }
        };
        match next_step(method, &outcome, &tries) {
            Next::Again { wait_secs } => {
                match outcome {
                    Outcome::Stopped(InstallProblem::Busy) => {
                        tries.busy += 1;
                        eprintln!("Another installer is running (Windows Update, or another program's setup): waiting a minute, then trying again (try {} of {BUSY_TRIES}). Windows will ask again.", tries.busy + 1);
                    }
                    _ => {
                        tries.network += 1;
                        eprintln!("The installer couldn't download its files: trying again in half a minute. Windows will ask again.");
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(wait_secs));
            }
            Next::Use(m) => {
                match (method, m) {
                    (Method::Winget, Method::Bootstrapper) => eprintln!("winget couldn't install the Build Tools (exit code {code}): trying Microsoft's own installer instead. Windows will ask again."),
                    (_, Method::Bootstrapper) => eprintln!("Visual Studio Installer stopped (exit code {code}): trying Microsoft's own Build Tools installer instead. Windows will ask again."),
                    _ => {}
                }
                if m == Method::AddParts {
                    tries.parts_added = true;
                }
                method = m;
            }
            Next::GiveUp => {
                return Err(match outcome {
                    Outcome::Stopped(p) => fail(SetupFail::of(p), install_problem_words(p, code)),
                    Outcome::Done { restart: true, .. } => fail(SetupFail::Restart, "the install needs Windows to restart before the compiler works: restart Windows to finish the Build Tools install, then press Prepare game again".into()),
                    Outcome::Done { .. } => {
                        // The installer said it was done (often at once: the
                        // C++ part was there already) and the compiler still
                        // fails the check: installing again won't change
                        // that, so say what the check found.
                        let check = compiler_tool(opt_level, None)
                            .map_err(|e| format!("no C compiler found: {e}"))
                            .and_then(|t| check_compiler(&t, kind, opt_level, gcc_flags, true))
                            .err()
                            .unwrap_or_default();
                        let why = after_install(&check);
                        let tried = if tries.parts_added { " Homeport also added the compiler and Windows SDK parts itself, and that didn't help." } else { "" };
                        let what = match why {
                            SetupFail::NoSdk => format!(
                                "the Build Tools are installed, but the compiler can't find the C library and Windows SDK files ({}).{tried} Open Visual Studio Installer, press Modify on Build Tools, and under Individual components tick \"MSVC ... x64/x86 build tools\" and the newest \"Windows 11 SDK\"; press Modify, then press Prepare game again",
                                cap_error_text(&check, 1)
                            ),
                            _ => format!(
                                "the installer finished, but the compiler still doesn't work ({}).{tried} Restart Windows; if it still fails, open Visual Studio Installer and choose Repair on Build Tools, then press Prepare game again",
                                cap_error_text(&check, 1)
                            ),
                        };
                        fail(why, what)
                    }
                });
            }
        }
    }
}

/// What the Build Tools take on the system drive, with room to unpack.
#[cfg_attr(not(windows), allow(dead_code))]
pub const BUILD_TOOLS_BYTES: u64 = 8 << 30;

#[cfg_attr(not(windows), allow(dead_code))]
fn short_of_room(drive: &str, need: u64, free: u64) -> String {
    let gb = |b: u64| format!("{:.1} GB", b as f64 / (1u64 << 30) as f64);
    format!(
        "drive {drive} is too full for them: they need about {} there and it has {} free. Free up {} on {drive}, then press Prepare game again",
        gb(need),
        gb(free),
        gb(need - free)
    )
}

/// Free bytes on the drive that holds `path`.
#[cfg(windows)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let mut p = path.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path and three out-pointers to locals.
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } != 0).then_some(avail)
}

/// How the Build Tools are being installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Method {
    /// Visual Studio Installer adds the C++ workload to Build Tools found.
    Modify,
    /// It adds the single parts the compiler needs (`parts_to_add`).
    AddParts,
    Winget,
    /// Microsoft's own installer, downloaded.
    Bootstrapper,
}

/// What one run of an installer came to, when no compiler works after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Outcome {
    /// It stopped with a problem (never Restart).
    Stopped(InstallProblem),
    /// It said it was done (`restart`: and that Windows must restart).
    Done { restart: bool, build_tools_there: bool },
}

/// What was tried so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Tries {
    busy: u32,
    network: u32,
    bootstrapper: bool,
    /// Parts the found Build Tools can add (`parts_to_add`), and whether
    /// they were.
    parts: Vec<String>,
    parts_added: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Next {
    /// The same installer once more, after a wait.
    Again { wait_secs: u64 },
    Use(Method),
    GiveUp,
}

/// Tries after another installer was busy (a minute apart).
const BUSY_TRIES: u32 = 5;

/// What the setup does after a run that left no working compiler. A No to
/// Windows' prompt, a full drive and a restart that is due are the
/// player's to settle: nothing more is tried, and nothing asks twice.
#[cfg_attr(not(windows), allow(dead_code))]
fn next_step(method: Method, outcome: &Outcome, tries: &Tries) -> Next {
    use InstallProblem as P;
    match *outcome {
        Outcome::Stopped(P::Declined | P::Disk | P::Restart) => Next::GiveUp,
        Outcome::Stopped(P::Busy) if tries.busy + 1 < BUSY_TRIES => Next::Again { wait_secs: 60 },
        Outcome::Stopped(P::Network) if tries.network < 1 => Next::Again { wait_secs: 30 },
        Outcome::Stopped(P::Busy | P::Network) => Next::GiveUp,
        // A code that says nothing: winget's own trouble (its sources, a
        // package it can't find), or an old Visual Studio Installer that
        // can't change its Build Tools. Microsoft's installer brings its
        // own, new one.
        Outcome::Stopped(P::Other) if matches!(method, Method::Winget | Method::Modify) && !tries.bootstrapper => Next::Use(Method::Bootstrapper),
        Outcome::Stopped(P::Other) => Next::GiveUp,
        Outcome::Done { restart: true, .. } => Next::GiveUp,
        // Done, and the compiler still doesn't work with the Build Tools
        // that are there: the workload was "there already" without the
        // Windows SDK or the compiler itself (a trimmed install, parts
        // removed since). Those parts by name, once.
        Outcome::Done { build_tools_there: true, .. } if !tries.parts_added && !tries.parts.is_empty() => Next::Use(Method::AddParts),
        // winget said done and installed nothing.
        Outcome::Done { build_tools_there: false, .. } if method == Method::Winget && !tries.bootstrapper => Next::Use(Method::Bootstrapper),
        Outcome::Done { .. } => Next::GiveUp,
    }
}

/// A Visual Studio product vswhere found.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct VsInstance {
    id: String,
    path: PathBuf,
    reboot_required: bool,
}

impl VsInstance {
    /// Its list of everything it can install (Visual Studio Installer's).
    #[cfg_attr(not(windows), allow(dead_code))]
    fn catalog(&self) -> PathBuf {
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into()))
            .join("Microsoft")
            .join("VisualStudio")
            .join("Packages")
            .join("_Instances")
            .join(&self.id)
            .join("catalog.json")
    }
}

/// The instances in `vswhere -format json`'s answer.
#[cfg_attr(not(windows), allow(dead_code))]
fn vs_instances(json: &str) -> Vec<VsInstance> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str::<serde_json::Value>(json.trim_start_matches('\u{feff}')) else { return Vec::new() };
    list.iter()
        .filter_map(|i| {
            Some(VsInstance {
                id: i.get("instanceId")?.as_str()?.to_owned(),
                path: PathBuf::from(i.get("installationPath")?.as_str()?),
                reboot_required: i.get("isRebootRequired").and_then(|v| v.as_bool()).unwrap_or(false),
            })
        })
        .filter(|i| !i.id.is_empty() && i.id.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect()
}

/// The parts a compile needs, by the names this Visual Studio's own
/// catalog has for them: the x64 compiler and the newest Windows SDK
/// (Windows 11's, else Windows 10's). Names differ by version, so only
/// ones the catalog lists are asked for.
#[cfg_attr(not(windows), allow(dead_code))]
fn parts_to_add(catalog: &str) -> Vec<String> {
    const PREFIX: &str = "Microsoft.VisualStudio.Component.";
    let mut ids = std::collections::BTreeSet::new();
    for (at, _) in catalog.match_indices(PREFIX) {
        let id: String = catalog[at..].chars().take(120).take_while(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
        ids.insert(id);
    }
    let mut parts = Vec::new();
    let tools = format!("{PREFIX}VC.Tools.x86.x64");
    if ids.contains(&tools) {
        parts.push(tools);
    }
    let newest = |family: &str| -> Option<String> {
        let p = format!("{PREFIX}{family}.");
        ids.iter().filter_map(|i| Some((i.strip_prefix(&p)?.parse::<u32>().ok()?, i.clone()))).max().map(|(_, i)| i)
    };
    if let Some(sdk) = newest("Windows11SDK").or_else(|| newest("Windows10SDK")) {
        parts.push(sdk);
    }
    parts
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
#[cfg_attr(not(windows), allow(dead_code))]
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

#[cfg_attr(not(windows), allow(dead_code))]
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

#[cfg_attr(not(windows), allow(dead_code))]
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

/// Runs `program` with administrator rights: Windows starts it with the
/// "runas" verb, which shows its prompt ("Do you want to allow…"), and
/// this waits for it. Returns its exit code (1223 when the prompt was
/// answered No).
///
/// Only a No to the prompt (Windows' error 1223) counts as declined: any
/// other reason it couldn't be started (the program missing, blocked by a
/// security program) is an error with Windows' own words. 0.4.9 (through
/// PowerShell's Start-Process, whose error hides Windows' code) took every
/// one of them for a No.
#[cfg(windows)]
fn run_elevated(program: &Path, args: &[String]) -> std::io::Result<i32> {
    run_shell(program, args, "runas")
}

/// `run_elevated` with another verb ("open" in tests: no prompt, hidden).
///
/// Windows' own ShellExecuteEx, not a PowerShell script (0.4.8 to 0.4.10):
/// PowerShell is switched off or limited on some PCs (a policy, a security
/// program, its "constrained language" mode, in which the script couldn't
/// make the object it started the installer with), and each of those was a
/// failed compiler setup.
#[cfg(windows)]
fn run_shell(program: &Path, args: &[String], verb: &str) -> std::io::Result<i32> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct ShellExecuteInfo {
        size: u32,
        mask: u32,
        window: *mut c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        instance: *mut c_void,
        id_list: *mut c_void,
        class: *const u16,
        class_key: *mut c_void,
        hot_key: u32,
        icon_or_monitor: *mut c_void,
        process: *mut c_void,
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, model: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WaitForSingleObject(handle: *mut c_void, ms: u32) -> u32;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const NOCLOSEPROCESS: u32 = 0x40;
    const NOASYNC: u32 = 0x100;
    const FLAG_NO_UI: u32 = 0x400;
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain([0]).collect() };
    let arg_list = args.iter().map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ");
    let (file, parameters, verb_w) = (wide(program.as_os_str()), wide(arg_list.as_ref()), wide(verb.as_ref()));
    let show = if verb == "runas" { 1 } else { 0 };
    // On a thread of its own: the shell wants a single-threaded COM
    // apartment, and this thread may have another kind.
    std::thread::spawn(move || -> std::io::Result<i32> {
        let mut info = ShellExecuteInfo {
            size: std::mem::size_of::<ShellExecuteInfo>() as u32,
            mask: NOCLOSEPROCESS | NOASYNC | FLAG_NO_UI,
            window: std::ptr::null_mut(),
            verb: verb_w.as_ptr(),
            file: file.as_ptr(),
            parameters: parameters.as_ptr(),
            directory: std::ptr::null(),
            show,
            instance: std::ptr::null_mut(),
            id_list: std::ptr::null_mut(),
            class: std::ptr::null(),
            class_key: std::ptr::null_mut(),
            hot_key: 0,
            icon_or_monitor: std::ptr::null_mut(),
            process: std::ptr::null_mut(),
        };
        // SAFETY: `info` is a whole SHELLEXECUTEINFOW whose strings are
        // NUL-terminated and outlive the call; the process handle it gives
        // back is waited on, read and closed once.
        unsafe {
            // 0x2 | 0x4: apartment-threaded, no OLE1 DDE.
            let com = CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4) >= 0;
            let ok = ShellExecuteExW(&mut info) != 0;
            let error = std::io::Error::last_os_error();
            let result = if !ok {
                // 1223: the player answered No to Windows' prompt.
                if error.raw_os_error() == Some(1223) { Ok(1223) } else { Err(error) }
            } else if info.process.is_null() {
                Err(std::io::Error::other("no process was started"))
            } else {
                let mut code = 1u32;
                WaitForSingleObject(info.process, u32::MAX);
                let got = GetExitCodeProcess(info.process, &mut code) != 0;
                CloseHandle(info.process);
                if got { Ok(code as i32) } else { Err(std::io::Error::last_os_error()) }
            };
            if com {
                CoUninitialize();
            }
            result
        }
    })
    .join()
    .unwrap_or_else(|_| Err(std::io::Error::other("the installer's starter stopped")))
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
        // curl doesn't use Windows' own proxy settings (a school's or
        // company's network, some VPNs and filters): Windows' downloader
        // does, so it is tried before giving up.
        eprintln!("curl couldn't download Microsoft's installer (exit {}): trying Windows' own downloader.", out.status.code().map_or("?".into(), |c| c.to_string()));
        if !download_with_windows("https://aka.ms/vs/17/release/vs_BuildTools.exe", &path) {
            let _ = std::fs::remove_file(&path);
            return Err((SetupFail::Download, download_words(out.status.code(), &said)));
        }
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

/// Downloads `url` to `to` with PowerShell's Invoke-WebRequest, which goes
/// through the proxy Windows is set up with. Whether a file came.
#[cfg(windows)]
fn download_with_windows(url: &str, to: &Path) -> bool {
    let quote = |a: &str| format!("'{}'", a.replace('\'', "''"));
    let script = format!(
        "$ProgressPreference = 'SilentlyContinue'; try {{ [Net.ServicePointManager]::SecurityProtocol = 3072 }} catch {{}}; try {{ Invoke-WebRequest -UseBasicParsing -Uri {} -OutFile {} -ErrorAction Stop; exit 0 }} catch {{ exit 1 }}",
        quote(url),
        quote(&to.display().to_string())
    );
    quiet(Command::new("powershell"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
        && std::fs::metadata(to).is_ok_and(|m| m.len() > 100_000)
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

/// Whether the file at `path` holds exactly `text`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn launcher_is_current(path: &Path, text: &str) -> bool {
    std::fs::read(path).is_ok_and(|b| b == text.as_bytes())
}

#[cfg(target_os = "linux")]
fn box_wrapper() -> Result<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or_else(|| box_failure("writing its compiler launcher", "no home or XDG data folder was found"))?;
    box_wrapper_in(&data.join("homeport"))
}

/// The compiler's launcher in `folder`, written when it isn't there yet.
#[cfg(target_os = "linux")]
fn box_wrapper_in(folder: &Path) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = folder.join("cc-box.sh");
    std::fs::create_dir_all(folder).map_err(|e| box_failure("writing its compiler launcher", e))?;
    // SWRC_CC_LIMIT (seconds, set by run_limited): clang is stopped inside
    // the box too; a signal sent from outside never reaches it there.
    const LAUNCHER: &str = "#!/bin/sh\nexec distrobox enter --name homeport-build -- timeout -k 5 \"${SWRC_CC_LIMIT:-0}\" clang \"$@\"\n";
    // Written only when it isn't there as it should be: a file written
    // again is a "new compiler" to the build (its time changes), and every
    // Prepare on a Steam Deck compiled every file again, also the one that
    // carried on after a Build that had stopped (0.4.6 to 0.4.10).
    if !launcher_is_current(&path, LAUNCHER) {
        std::fs::write(&path, LAUNCHER).map_err(|e| box_failure("writing its compiler launcher", e))?;
    }
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).map_err(|e| box_failure("making its compiler launcher executable", e))?;
    Ok(path)
}

/// Runs distrobox for a step of the box's setup. What it says is passed on
/// as it comes (the setup takes minutes), and the end of it goes into the
/// error when it fails: "exit status: 1" alone told nobody why (game stats
/// 0.4.6: a SteamOS handheld's setup failed in under a minute, reason
/// unknown).
#[cfg(target_os = "linux")]
fn run_box_setup(distrobox: &Path, args: &[&str], step: &str) -> Result<()> {
    use std::io::BufRead;
    let mut child = quiet(Command::new(distrobox))
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| box_failure(step, e))?;
    let mut last: std::collections::VecDeque<String> = Default::default();
    if let Some(err) = child.stderr.take() {
        for line in std::io::BufReader::new(err).split(b'\n').map_while(|l| l.ok()) {
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            eprintln!("{line}");
            if !line.trim().is_empty() {
                if last.len() == 3 {
                    last.pop_front();
                }
                last.push_back(line.trim().chars().take(200).collect());
            }
        }
    }
    let status = child.wait().map_err(|e| box_failure(step, e))?;
    if status.success() {
        return Ok(());
    }
    let said = last.into_iter().collect::<Vec<_>>().join(" / ");
    Err(box_failure(step, if said.is_empty() { status.to_string() } else { format!("{said} ({status})") }))
}

/// Where the box's Ubuntu comes from: Docker Hub, which turns unsigned-in
/// computers away after a number of downloads ("toomanyrequests"), then
/// the same image from Amazon's public copy of Docker's library.
#[cfg(target_os = "linux")]
const BOX_IMAGES: [&str; 2] = ["docker.io/library/ubuntu:24.04", "public.ecr.aws/docker/library/ubuntu:24.04"];

#[cfg(target_os = "linux")]
fn remove_box(distrobox: &Path) {
    let _ = quiet(Command::new(distrobox)).args(["rm", "--force", "homeport-build"]).stdin(std::process::Stdio::null()).output();
}

/// An error's own words (without "C build failed: " before them).
#[cfg(target_os = "linux")]
fn said(e: &Error) -> String {
    match e {
        Error::Compile(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Makes the box, from the first image that can be had. When neither
/// source gives it, both are asked once more after half a minute (`wait`):
/// a connection that isn't up yet (a Deck just woken, Wi-Fi still joining)
/// or a Podman still starting often is by then. Game stats, 0.4.10: a
/// Steam Deck's setup failed in under a minute, twice, and worked half an
/// hour later.
#[cfg(target_os = "linux")]
fn create_box(distrobox: &Path, wait: &dyn Fn(u64)) -> Result<()> {
    let mut failed = None;
    for round in 0..2 {
        if round > 0 {
            eprintln!("{}\nTrying to make the compiler box once more in 30 seconds.", failed.as_ref().map(said).unwrap_or_default());
            wait(30);
            remove_box(distrobox);
        }
        for (n, image) in BOX_IMAGES.iter().enumerate() {
            if n > 0 {
                eprintln!("The Ubuntu image couldn't be had from Docker Hub: trying another source for it.");
                // What the failed try left, if anything.
                remove_box(distrobox);
            }
            match run_box_setup(distrobox, &["create", "--yes", "--name", "homeport-build", "--image", image], "creating the Ubuntu 24.04 container") {
                Ok(()) => return Ok(()),
                Err(e) => failed = Some(e),
            }
        }
    }
    Err(failed.unwrap())
}

/// clang and the C system files, in the box. Each step is tried twice
/// (`wait`: sleeps that many seconds between): a package server that
/// doesn't answer, or a box still starting, often does the second time.
#[cfg(target_os = "linux")]
fn install_box_tools(distrobox: &Path, wait: &dyn Fn(u64)) -> Result<()> {
    let steps: [(&[&str], &str); 2] = [
        (&["enter", "homeport-build", "--", "sudo", "apt-get", "update"], "updating Ubuntu's package list"),
        (&["enter", "homeport-build", "--", "sudo", "apt-get", "install", "-y", "clang", "build-essential"], "installing clang and the C system files"),
    ];
    for (args, step) in steps {
        if let Err(first) = run_box_setup(distrobox, args, step) {
            eprintln!("{first}\nTrying that once more in 20 seconds.");
            wait(20);
            run_box_setup(distrobox, args, step)?;
        }
    }
    Ok(())
}

/// Makes the box when it isn't there, and installs the compiler in it. A
/// box that is there and can't be used (left half-made by a setup that was
/// stopped, or broken by a system update) is Homeport's own: it is removed
/// and made anew, once.
#[cfg(target_os = "linux")]
fn set_up_box(distrobox: &Path, mut exists: bool, wait: &dyn Fn(u64)) -> Result<()> {
    loop {
        if !exists {
            create_box(distrobox, wait)?;
        }
        match install_box_tools(distrobox, wait) {
            Ok(()) => return Ok(()),
            Err(e) if exists => {
                eprintln!("{e}\nThe compiler box that was there can't be used: removing it and making it anew.");
                remove_box(distrobox);
                exists = false;
            }
            Err(e) => return Err(e),
        }
    }
}

/// The compiler box, when it is there and its clang works now (nothing is
/// set up).
#[cfg(target_os = "linux")]
fn box_ready(kind: Kind, opt_level: u32, gcc_flags: &[&str]) -> Option<cc::Tool> {
    if !box_exists().ok()? {
        return None;
    }
    let tool = compiler_tool(opt_level, Some(&box_wrapper().ok()?)).ok()?;
    check_compiler(&tool, kind, opt_level, gcc_flags, false).ok()?;
    Some(tool)
}

/// The portable compiler, when an earlier Prepare set it up and it works
/// now (nothing is set up). One that is there and doesn't compile is taken
/// away: the next setup brings it anew.
#[cfg(target_os = "linux")]
fn portable_ready(kind: Kind, opt_level: u32, gcc_flags: &[&str]) -> Option<cc::Tool> {
    let launcher = crate::portcc::installed()?;
    let tool = compiler_tool(opt_level, Some(&launcher)).ok()?;
    match check_compiler(&tool, kind, opt_level, gcc_flags, false) {
        Ok(()) => Some(tool),
        Err(e) => {
            eprintln!("Note: Homeport's portable compiler didn't work ({}); setting it up again.", cap_error_text(&e, 1));
            crate::portcc::forget();
            None
        }
    }
}

/// What a failed setup of the portable compiler says, with the step for
/// that part.
#[cfg(target_os = "linux")]
fn portable_failure(e: &crate::portcc::Failed) -> String {
    use crate::portcc::Failed as F;
    let step = match e {
        F::Download(_) => "Check the internet connection, then press Prepare game again.",
        F::Checksum(_) => "Something between this computer and the internet changed the download (a sign-in page of a Wi-Fi network, a proxy or a filter): open a web page to sign in, or use another connection, then press Prepare game again.",
        F::Folder(_) => "Check that your home folder can be written to and has 600 MB free, then press Prepare game again.",
        F::Unpack(_) => "Check that your home folder has 600 MB free, then press Prepare game again.",
    };
    format!("{e}. {step}")
}

/// Sets up the portable compiler (crate::portcc: a 57 MB download, about
/// 420 MB in Homeport's own folder, no Podman, nothing installed on the
/// system) and checks that it compiles.
#[cfg(target_os = "linux")]
fn portable_compiler(kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress) -> std::result::Result<cc::Tool, String> {
    eprintln!(
        "Setting up Homeport's own compiler (once: a 57 MB download, about 420 MB on disk, needs the internet): Zig {}'s clang {}",
        crate::portcc::ZIG_VERSION,
        crate::portcc::CLANG_VERSION
    );
    let launcher = match crate::portcc::set_up(&mut *progress) {
        // A connection that isn't up yet (a Deck just woken, Wi-Fi still
        // joining) often is half a minute later: once more, then.
        Err(crate::portcc::Failed::Download(e)) => {
            eprintln!("{e}\nTrying the download once more in 30 seconds.");
            std::thread::sleep(std::time::Duration::from_secs(if std::env::var_os("SWRC_ZIG_URL").is_some() { 1 } else { 30 }));
            crate::portcc::set_up(progress)
        }
        other => other,
    }
    .map_err(|e| portable_failure(&e))?;
    let checked = compiler_tool(opt_level, Some(&launcher)).and_then(|tool| check_compiler(&tool, kind, opt_level, gcc_flags, true).map(|()| tool));
    match checked {
        Ok(tool) => {
            eprintln!("Homeport's own compiler is ready.");
            Ok(tool)
        }
        Err(e) => {
            crate::portcc::forget();
            Err(format!("it was set up, but didn't compile ({}). Press Prepare game again; if it stops here again, send us the log.", cap_error_text(&e, 2)))
        }
    }
}

/// Linux with no working C compiler (a Steam Deck: SteamOS has none):
/// Homeport's own. In this order: the compiler box when it is ready, the
/// portable compiler when it is ready, then setting up the box (when
/// distrobox is here), and when that can't be done, or there is no
/// distrobox, setting up the portable compiler. Only when neither can be
/// had does Prepare stop, saying what each said.
///
/// A box that can't be made is not the player's to fix (game stats,
/// 0.4.10: a Steam Deck's Prepare ended at this step in under a minute,
/// twice): Podman's storage, the image's download and Steam's own
/// container around Homeport are all outside what a player chose.
#[cfg(target_os = "linux")]
fn own_compiler(distrobox: bool, kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress, failure: &str) -> Result<cc::Tool> {
    if distrobox
        && let Some(tool) = box_ready(kind, opt_level, gcc_flags)
    {
        progress("compiler.setup", 1, 1);
        return Ok(tool);
    }
    if PORTABLE_HERE
        && let Some(tool) = portable_ready(kind, opt_level, gcc_flags)
    {
        progress("compiler.setup", 1, 1);
        return Ok(tool);
    }
    let boxed = if distrobox { Some(distrobox_compiler(kind, opt_level, gcc_flags, &mut *progress)) } else { None };
    own_compiler_after(boxed, PORTABLE_HERE, failure, &mut || portable_compiler(kind, opt_level, gcc_flags, progress))
}

/// The rest of `own_compiler`, with what the box's setup gave (`boxed`;
/// None: no distrobox here) and the portable compiler's setup as `portable`
/// (`can_port`: it runs on this machine).
#[cfg(target_os = "linux")]
fn own_compiler_after<T>(boxed: Option<Result<T>>, can_port: bool, failure: &str, portable: &mut dyn FnMut() -> std::result::Result<T, String>) -> Result<T> {
    let box_said = match boxed {
        Some(Ok(tool)) => return Ok(tool),
        Some(Err(e)) => Some(said(&e)),
        None => None,
    };
    if !can_port {
        return Err(Error::Compile(box_said.unwrap_or_else(|| format!("This Linux installation has no working C compiler.\n\nCompiler check: {failure}"))));
    }
    match &box_said {
        Some(said) => eprintln!("{said}\nThe compiler box can't be had here: Homeport sets up its own compiler instead."),
        None => eprintln!("This system has no C compiler, and no distrobox for a compiler box: Homeport sets up its own compiler."),
    }
    portable().map_err(|ported| {
        let boxed = match &box_said {
            Some(said) => format!("\n\nThe compiler box was tried first: {said}"),
            None => String::new(),
        };
        Error::Compile(format!("Homeport couldn't set up its compiler: {ported}{boxed}\n\nCompiler check before the setup: {}", cap_error_text(failure, 3)))
    })
}

#[cfg(target_os = "linux")]
fn distrobox_compiler(kind: Kind, opt_level: u32, gcc_flags: &[&str], progress: crate::Progress) -> Result<cc::Tool> {
    progress("compiler.setup", 0, 0);
    // Podman not answering at the first ask (still starting after a wake
    // or a system update) is asked once more.
    let exists = box_exists().or_else(|first| {
        eprintln!("{}\nAsking once more in 10 seconds.", said(&first));
        std::thread::sleep(std::time::Duration::from_secs(10));
        box_exists()
    })?;
    let wrapper = box_wrapper()?;
    if exists
        && let Ok(tool) = compiler_tool(opt_level, Some(&wrapper))
        && check_compiler(&tool, kind, opt_level, gcc_flags, false).is_ok()
    {
        progress("compiler.setup", 1, 1);
        return Ok(tool);
    }

    eprintln!("Setting up the compiler (once, about 5 minutes, needs the internet)");
    let distrobox = Path::new("distrobox");
    let sleep = |secs: u64| std::thread::sleep(std::time::Duration::from_secs(secs));
    set_up_box(distrobox, exists, &sleep)?;
    let checked = |force: bool| -> Result<cc::Tool> {
        let tool = compiler_tool(opt_level, Some(&wrapper)).map_err(|e| box_failure("starting clang after installing it", e))?;
        check_compiler(&tool, kind, opt_level, gcc_flags, force).map_err(|e| box_failure("checking clang after installing it", cap_error_text(&e, 1)))?;
        Ok(tool)
    };
    let tool = match checked(true) {
        Ok(tool) => tool,
        // Installed in a box that was there before, and clang still doesn't
        // run in it: that box anew, once.
        Err(e) if exists => {
            eprintln!("{e}\nThe compiler box that was there can't be used: removing it and making it anew.");
            remove_box(distrobox);
            set_up_box(distrobox, false, &sleep)?;
            checked(true)?
        }
        Err(e) => return Err(e),
    };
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
    // (file, the optimisation its tries start from: its own flags when the
    // compiler may have run out of memory only beside the others).
    let retry_alone: Mutex<Vec<(String, AloneFrom)>> = Mutex::new(Vec::new());
    // Files MSVC ran out of heap on beside others: back in the queue once,
    // with what they had reached (and half again) as their estimate.
    let raised: Mutex<HashMap<String, u64>> = Mutex::new(HashMap::new());
    // The files built with less optimisation than asked for (see LIGHT_LIST).
    let lighter_files: Mutex<Vec<LightFile>> = Mutex::new(Vec::new());
    // MSVC itself (not clang-cl): its own memory estimate.
    let msvc_cl = flags.contains(&"/c") && !tool.path().to_string_lossy().to_ascii_lowercase().contains("clang");
    let gate = mem_gate();
    // clang or clang-cl (not MSVC's cl, not gcc): the compilers the 1 GB
    // a compiler of memory_per_job was measured with.
    let clang_family = if flags.contains(&"/c") { !msvc_cl } else { tool.is_like_clang() };
    let mut threads = std::env::var("SWRC_BUILD_JOBS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| default_jobs(std::thread::available_parallelism().map_or(4, |n| n.get()), gate.total, memory_per_job(!clang_family, gate.check, gate.total)));
    // The last build of these files ran out of memory (see LOW_MEMORY_FILE):
    // fewer compilers at once from the start.
    if let Some(n) = read_low_memory_jobs(dir)
        && n < threads
    {
        threads = n.max(1);
        eprintln!(
            "The last build was short of memory: compiling {threads} file{} at once this time",
            if threads == 1 { "" } else { "s" }
        );
    }
    // (The note stays until a build ends well, without "failed": that is
    // this build's to say.)
    if let Some(n) = read_low_memory_jobs(dir) {
        write_low_memory_jobs(dir, n, false);
    }
    // Linux: the most memory one compiler may take (see compiler_cap), and
    // the files that were too big for this machine's memory at their
    // optimisation in an earlier build here (MEMORY_LIGHT_LIST): those
    // start lighter, rather than taking all of it again first.
    let cap = compiler_cap(tool, gate);
    if let Some(c) = cap {
        eprintln!("Each compiler may use up to {:.1} GB of memory here", c as f64 / GB as f64);
    }
    let memory_light = read_memory_light(dir, gate.total);
    let memory_light: HashMap<String, LightLevel> = memory_light
        .into_iter()
        .filter(|(src, (_, size))| jobs.iter().any(|(s, z)| s == src && z == size))
        .map(|(src, (level, _))| (src, level))
        .collect();
    if !memory_light.is_empty() {
        eprintln!(
            "{} file{} start{} with lighter optimisation: an earlier build here ran out of memory on {} at full optimisation",
            memory_light.len(),
            if memory_light.len() == 1 { "" } else { "s" },
            if memory_light.len() == 1 { "s" } else { "" },
            if memory_light.len() == 1 { "it" } else { "them" }
        );
    }
    // Free memory while this build runs, the compilers running here (one
    // is stopped when memory runs out) and how many may run at once.
    let pressure = Pressure::new(gate.margin);
    let running: Mutex<Vec<std::sync::Arc<RunningCompiler>>> = Mutex::new(Vec::new());
    // Files stopped to free memory (how often), and the files that failed
    // while memory was short (built again alone, once).
    let stopped: Mutex<HashMap<String, u32>> = Mutex::new(HashMap::new());
    let memory_retried: Mutex<std::collections::HashSet<String>> = Mutex::new(Default::default());
    // Files whose compiler didn't get to the code (see not_the_code): put
    // back once; and when the compiler was last checked to start at all.
    let put_back: Mutex<std::collections::HashSet<String>> = Mutex::new(Default::default());
    let revived: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    // Estimates grow by half with every compiler stopped for memory (in
    // hundredths; at most four times): this compiler takes more than the
    // measurements the estimates come from.
    let scale = AtomicU64::new(100);
    // MSVC's cl or clang-cl (Windows): split pieces start light (SPLIT_MARK).
    let msvc_style = flags.contains(&"/c");
    // Whether the compilers run under a memory limit of ours (compiler_job).
    #[cfg(windows)]
    let memory_limited = compiler_job::each().is_some();
    #[cfg(not(windows))]
    let memory_limited = false;
    // The compilers that may run here at once: when the PC refuses the files
    // or goes away, each of its connections goes on as a compiler here, and
    // there can be more of them than this machine has threads.
    let here = (Mutex::new(threads.max(1)), std::sync::Condvar::new());
    // How many that is now: one fewer for every compiler stopped because
    // memory ran out, never under one.
    let slots = AtomicUsize::new(threads.max(1));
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
    // With a linked PC: the size of C (bytes) from which a file is left to
    // the PC. Halved below a file that was too slow here.
    let local_max = std::sync::atomic::AtomicU64::new(u64::MAX);
    progress("compile", 0, total);
    progress("compile.files", 0, jobs.len() as u64);
    std::thread::scope(|sc| {
        let workers: Vec<Option<crate::remote::Conn>> = remotes.into_iter().map(Some).chain((0..threads.max(1)).map(|_| None)).collect();
        for mut remote in workers {
            let (queue, done, files_done, errors, retry_alone, light, tool_args, lighter_files, here, helper, raised) =
                (&queue, &done, &files_done, &errors, &retry_alone, &light, &tool_args, &lighter_files, &here, &helper, &raised);
            let (flow, at_pc, pc_waiting, local_max) = (&flow, &at_pc, &pc_waiting, &local_max);
            let (pressure, running, stopped, memory_retried, scale, slots) = (&pressure, &running, &stopped, &memory_retried, &scale, &slots);
            let (put_back, revived) = (&put_back, &revived);
            let memory_light = &memory_light;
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
                        // This machine, with the PC there, takes only
                        // files under what it found too slow before.
                        let mut too_big = false;
                        let j = {
                            let mut q = queue.lock().unwrap();
                            if remote.is_some() || remote_count == 0 || f.remotes == 0 {
                                if remote.is_some() || remote_count == 0 { q.pop_front() } else { q.pop_back() }
                            } else if q.back().is_some_and(|(_, size)| *size < local_max.load(Ordering::Relaxed)) {
                                q.pop_back()
                            } else {
                                too_big = !q.is_empty();
                                None
                            }
                        };
                        if j.is_some() {
                            break j;
                        }
                        // What is left is for the PC, as long as it is there.
                        if too_big {
                            f = flow.1.wait_timeout(f, std::time::Duration::from_secs(1)).unwrap().0;
                            continue;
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
                    let began = std::time::Instant::now();
                    let mut preprocessed: Option<(Vec<String>, Vec<u8>)> = None;
                    // Whether it was compiled here (not on the PC) last.
                    let ran_here = std::cell::Cell::new(false);
                    // The PC's compiler failed on this file once: its later
                    // tries (lighter optimisation, -O0) are made here too.
                    let pc_failed = std::cell::Cell::new(false);
                    // Whether another compiler ran here beside its last try
                    // (see RunningCompiler::beside).
                    let had_company = std::cell::Cell::new(true);
                    let mut run = |flags: &[&str], limit: Option<Limit>| {
                        // The PC's compiler failed on this file: it is
                        // compiled here, and the PC keeps the next files.
                        let mut here_once = false;
                        if let Some(c) = remote.as_mut().filter(|_| !pc_failed.get()) {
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
                                    // An error from the PC's compiler, which
                                    // is not this machine's: another clang
                                    // version can refuse what this one's
                                    // headers made (0.4.11, a Steam Deck's
                                    // clang 18 headers on a PC's clang 20+:
                                    // swrc_glue.c failed the whole build
                                    // after 15 hours). This machine's own
                                    // compiler has the last word on the code.
                                    Ok(Some((false, out))) if pc_code_error(&out) => {
                                        let said = out.lines().map(str::trim).find(|l| l.contains("error")).unwrap_or("no message").chars().take(160).collect::<String>();
                                        eprintln!("{src}: the PC's compiler failed on it ({said}): compiling it here instead");
                                        pc_failed.set(true);
                                        here_once = true;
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
                            if !here_once {
                                remote = None;
                            }
                        }
                        ran_here.set(true);
                        *here.1.wait_while(here.0.lock().unwrap(), |free| *free == 0).unwrap() -= 1;
                        // Not before there is memory for it (see MemGate).
                        let est = if msvc_cl { gate.learned(msvc_estimate(*size, gate.total), *size) } else { gate.estimate(*size) };
                        let est = est.saturating_mul(scale.load(Ordering::Relaxed)) / 100;
                        let est = gate.total.map_or(est, |t| est.min(t / 2));
                        let est = est.max(raised.lock().unwrap().get(src.as_str()).copied().unwrap_or(0));
                        let room = gate.acquire(src, est);
                        let mut c = tool_cmd(tool);
                        c.current_dir(dir).args(flags).arg(src);
                        let me = std::sync::Arc::new(RunningCompiler {
                            src: src.to_string(),
                            started: std::time::Instant::now(),
                            stop: Default::default(),
                            lightest: is_lightest(flags),
                            too_big: Default::default(),
                            beside: Default::default(),
                        });
                        {
                            let mut r = running.lock().unwrap();
                            if r.iter().any(|o| !o.stop.load(Ordering::SeqCst)) {
                                me.beside.store(true, Ordering::SeqCst);
                                r.iter().for_each(|o| o.beside.store(true, Ordering::SeqCst));
                            }
                            r.push(me.clone());
                        }
                        // With a linked PC, a compiler here that isn't
                        // using the processor is stopped and the PC takes
                        // the file; alone, it is left to finish.
                        IDLE_TO_PC.with(|p| p.set(flow.0.lock().unwrap().remotes > 0));
                        COMPILE_CAP.with(|k| k.set(cap));
                        let result = run_watched(c, limit, Some(&me.stop));
                        COMPILE_CAP.with(|k| k.set(None));
                        running.lock().unwrap().retain(|r| !std::sync::Arc::ptr_eq(r, &me));
                        had_company.set(me.beside.load(Ordering::SeqCst));
                        // Stopped by the valve while it was the only compiler
                        // here: too big for this machine's memory this way.
                        let result = if stopped_for_memory(&result) && me.too_big.load(Ordering::SeqCst) {
                            Ok(Some((false, TOO_BIG_ALONE.to_string())))
                        } else {
                            result
                        };
                        // What it took (or had when it ran out of heap: at
                        // least that much) teaches the next estimates.
                        if matches!(&result, Ok(Some((ok, out))) if *ok || heap_exhausted(out))
                            && let Some(peak) = LAST_PEAK.with(|p| p.get())
                        {
                            gate.learn(*size, peak);
                        }
                        drop(room);
                        // Stopped because memory ran out: its place goes
                        // too (the last one stays), so fewer run at once
                        // for the rest of this build.
                        let gone = stopped_for_memory(&result) && {
                            let mut now = slots.load(Ordering::SeqCst);
                            loop {
                                if now <= 1 {
                                    break false;
                                }
                                match slots.compare_exchange(now, now - 1, Ordering::SeqCst, Ordering::SeqCst) {
                                    Ok(_) => break true,
                                    Err(n) => now = n,
                                }
                            }
                        };
                        if !gone {
                            *here.0.lock().unwrap() += 1;
                            here.1.notify_one();
                        }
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
                    // The pieces of a giant granule start light with every
                    // compiler: clang 18 on Linux takes 9 to 10 minutes of
                    // compiler time at -O2 for each 12 MB piece of Animal
                    // Crossing 3.0.3 (66 of them) on a fast PC, so every one
                    // ran into the limit and was built again lighter; on a
                    // Steam Deck that was most of a five-hour build.
                    let split = starts_with_mark(&dir.join(src), SPLIT_MARK);
                    // Too big for this machine's memory at full optimisation
                    // (an earlier build here, or by its functions' size on a
                    // machine of 16 GB or less: see MEMORY_LIGHT_LIST,
                    // memory_hungry): lighter straight away, or none.
                    let remembered = memory_light.get(src.as_str()).copied();
                    let remembered_light = remembered == Some(LightLevel::Light) && light.is_some();
                    let marked: Option<Vec<&str>> = light
                        .as_ref()
                        .filter(|_| is_marked_light(&dir.join(src)) || split || remembered_light)
                        .map(|l| l.iter().map(String::as_str).collect());
                    // clang-cl on a file that starts light (a split piece,
                    // a marked giant): its register coalescer took two
                    // thirds of 300 s per 12 MB piece of Animal Crossing
                    // 3.0.3 at /O1; without it, 128 s. (Not gcc: no -mllvm.)
                    let clang = if msvc_style { !msvc_cl } else { tool.is_like_clang() };
                    let marked: Option<Vec<&str>> = marked.map(|mut m| {
                        if clang {
                            m.extend(["-mllvm", "-join-liveintervals=false"]);
                        }
                        m
                    });
                    // Asked for at -O0 (set_at_o0): straight away, no limit.
                    let forced: Option<Vec<&str>> = (at_o0(src) || remembered == Some(LightLevel::None))
                        .then(|| flags.iter().copied().chain([if flags.contains(&"/c") { "/Od" } else { "-O0" }]).collect());
                    let flags: &[&str] = forced.as_deref().or(marked.as_deref()).unwrap_or(flags);
                    // A piece that starts light on Linux gets the time the
                    // lighter try had there before (three times the limit):
                    // on a Steam Deck the compiler's own time can't be seen,
                    // the clock counts, and past it comes no optimisation.
                    let patient = ((split && !msvc_style) || remembered_light) && marked.is_some();
                    let limit = if forced.is_some() { None } else { light.as_ref().map(|_| Limit::cpu(if patient { slow * 3 } else { slow })) };
                    let mut result = run(flags, limit);
                    // Too slow on this machine (a Steam Deck) while the PC
                    // helps: the PC compiles it, with the optimisation asked
                    // for, rather than this machine with less.
                    if matches!(result, Ok(None)) && ran_here.get() {
                        let mut f = flow.0.lock().unwrap();
                        if f.remotes > 0 {
                            // Files this size and larger are the PC's from
                            // now on: no 5 minutes lost here on each (0.4.11,
                            // a Steam Deck: 524 of 529 files sent to the PC
                            // after 5 minutes here, a 15-hour Prepare).
                            let was = local_max.fetch_min(*size / 2, Ordering::Relaxed);
                            if *size / 2 < was {
                                eprintln!("{src}: past {} here: the PC compiles it instead, with full optimisation; this machine takes only files under {} KB from now on", minutes(slow), *size / 2 / 1024);
                            } else {
                                eprintln!("{src}: past {} here: the PC compiles it instead, with full optimisation", minutes(slow));
                            }
                            f.for_pc.push_back((src.clone(), *size));
                            continue;
                        }
                    }
                    let mut level = if forced.is_some() {
                        Some(LightLevel::None)
                    } else {
                        remembered_light.then_some(LightLevel::Light)
                    };
                    if matches!(result, Ok(None))
                        && let Some(light) = &light
                    {
                        eprintln!(
                            "{src} is taking a long time (past {} of compiler time, or {} on the clock), so it's being built with lighter optimisation. The game will still work; rebuilding later when the machine is idle can make it a little faster.",
                            minutes(if patient { slow * 3 } else { slow }),
                            minutes(if patient { slow * 3 } else { slow } * WALL_BACKSTOP)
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
                                "{src} is still taking a long time ({} more of compiler time), so it's being built without optimisation. The game will still work; only this part of it may run a little slower.",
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
                    // Too big for this machine's memory this way, whatever
                    // else runs: stopped while it was the only compiler here
                    // (see Valve), killed from outside with no other compiler
                    // beside it, or past the memory one compiler may take
                    // (compiler_cap). Its own flags again would only take it
                    // all once more (0.4.16, a ROG Ally of 16 GB with gcc 16:
                    // one Animal Crossing file at -O2 took the machine to
                    // 0.0 GB free with nothing else compiling, and the Prepare
                    // ended there). Lighter optimisation on its own after the
                    // others, then none; the next builds here start it
                    // lighter (MEMORY_LIGHT_LIST).
                    let next = match level {
                        Some(LightLevel::None) => None,
                        Some(LightLevel::Light) => Some(AloneFrom::Nothing),
                        None if marked.is_some() || light.is_none() => Some(AloneFrom::Nothing),
                        None => Some(AloneFrom::Lighter),
                    };
                    if let Ok(Some((false, out))) = &result
                        && let Some(next) = next.filter(|_| !is_lightest(flags))
                        && let Some(why) = too_big_for_memory(out, cap.is_some() && ran_here.get(), ran_here.get() && !had_company.get())
                    {
                        let lighter = if next == AloneFrom::Lighter { "lighter optimisation" } else { "no optimisation" };
                        eprintln!("{src}: too big for this machine's memory this way ({why}): building it again with {lighter} on its own after the others");
                        remember_memory_light(dir, src, *size, if next == AloneFrom::Lighter { LightLevel::Light } else { LightLevel::None }, gate.total);
                        retry_alone.lock().unwrap().push((src.clone(), next));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    // Stopped to free memory (see Valve): back in the queue,
                    // to start when there is room for twice what it was
                    // expected to take. After three stops, on its own after
                    // the others.
                    if stopped_for_memory(&result) {
                        let times = {
                            let mut s = stopped.lock().unwrap();
                            let n = s.entry(src.clone()).or_insert(0);
                            *n += 1;
                            *n
                        };
                        if times >= 3 {
                            eprintln!("{src}: stopped {times} times to free memory: building it on its own after the others");
                            retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Own));
                            done.fetch_add(*size, Ordering::Relaxed);
                            files_done.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        {
                            let mut r = raised.lock().unwrap();
                            let was = r.get(src.as_str()).copied().unwrap_or(0).max(gate.estimate(*size));
                            let more = was.saturating_mul(2).max(GB);
                            r.insert(src.clone(), gate.total.map_or(more, |t| more.min(t / 2)));
                        }
                        queue.lock().unwrap().push_front((src.clone(), *size));
                        continue;
                    }
                    // Failed while memory was short, or killed from outside
                    // (the system's out-of-memory guard; on a Steam Deck the
                    // container's tools may add a line of their own): what
                    // it printed can't be trusted to be the cause. Once more
                    // on its own after the others, with the same optimisation
                    // first, rather than failing the build or going straight
                    // to no optimisation.
                    if matches!(&result, Ok(Some((false, _)))) {
                        pressure.sample(gate.available());
                    }
                    if let Ok(Some((false, out))) = &result
                        && !heap_exhausted(out)
                        && (pressure.short_since(began) || out.contains("probably out of memory") || killed_words(out))
                        && memory_retried.lock().unwrap().insert(src.clone())
                    {
                        eprintln!(
                            "{src}: the compiler stopped while memory was short ({}): building it again on its own after the others",
                            pressure.lowest_words()
                        );
                        retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Own));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    // It failed, but not on the code: what came back isn't a
                    // compiler's message about the file (on a Steam Deck the
                    // build container had stopped, or its tools failed to
                    // start the compiler: every file after that "failed" at
                    // once, and the build with them). The compiler is started
                    // once by itself (which brings the container back; one
                    // worker at a time), and the file goes back in the queue.
                    // A second time: on its own after the others.
                    if let Ok(Some((false, out))) = &result
                        && not_the_code(out)
                    {
                        let said = out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("nothing").chars().take(160).collect::<String>();
                        if put_back.lock().unwrap().insert(src.clone()) {
                            eprintln!("{src}: the compiler didn't get to the code ({said}): trying it again");
                            {
                                let mut last = revived.lock().unwrap();
                                if !msvc_style && last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(20)) {
                                    let _ = quiet(Command::new(tool.path())).arg("--version").output();
                                    *last = Some(std::time::Instant::now());
                                }
                            }
                            queue.lock().unwrap().push_front((src.clone(), *size));
                            continue;
                        }
                        if memory_retried.lock().unwrap().insert(src.clone()) {
                            eprintln!("{src}: the compiler didn't get to the code again ({said}): building it on its own after the others");
                            retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Own));
                            done.fetch_add(*size, Ordering::Relaxed);
                            files_done.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    // MSVC out of its heap (C1060/C1002: too many compilers
                    // at once for the memory, see compiler_job): once more
                    // beside the others, waiting for room for what it
                    // reached; then on its own after the others, with the
                    // same optimisation first.
                    if matches!(&result, Ok(Some((false, out))) if heap_exhausted(out) || starved_crash(out, msvc_cl, memory_limited)) {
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
                            retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Lighter));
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
                        retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Own));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    if crashed(&result) {
                        let none = if msvc_style { "/Od" } else { "-O0" };
                        eprintln!("{src}: the compiler crashed: building it again with {none}");
                        if let Ok(Some((_, out))) = &result {
                            let end = LAST_END.with(|e| e.borrow().clone());
                            eprintln!("{src}: the compiler ended with {}", compiler_said(out, end.as_deref()));
                        }
                        let again: Vec<&str> = flags.iter().copied().chain([none]).collect();
                        result = run(&again, None);
                        level = Some(LightLevel::None);
                    }
                    // Out of memory again: once more on its own, when the
                    // other compilers have finished (the largest files go
                    // first, so this is near the end).
                    if matches!(&result, Ok(Some((false, out))) if out.contains("probably out of memory")) {
                        eprintln!("{src}: ran out of memory: building it again on its own after the others");
                        retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Lighter));
                        done.fetch_add(*size, Ordering::Relaxed);
                        files_done.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    // Failed, and not with an error in the code (which
                    // would fail the same way every time): no file fails
                    // the build while others compile beside it. Luigi's
                    // Mansion 3 with Microsoft's compiler, game stats of
                    // 0.4.10: eleven compilers at the memory limit, one
                    // crashed, its /Od try right then printed only the
                    // file's name and failed, and with it a 93-minute
                    // Prepare. On its own after the others.
                    if let Ok(Some((false, out))) = &result
                        && !code_error(out)
                    {
                        let said = out.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("nothing").chars().take(160).collect::<String>();
                        eprintln!("{src}: the compiler failed without an error in the code ({said}): building it again on its own after the others");
                        retry_alone.lock().unwrap().push((src.clone(), AloneFrom::Lighter));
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
        let mut valve = Valve::default();
        // What runs now, said every few seconds ("@progress compile.now
        // <files compiling> <seconds the longest has run>"), and since when
        // no file has finished: a Prepare whose count sits still for half
        // an hour (Arceus' first files on a Steam Deck) must not look stuck.
        let mut said_now: Option<(usize, std::time::Instant)> = None;
        let mut moved = (usize::MAX, std::time::Instant::now());
        let mut still_noted: Option<std::time::Instant> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            // Memory running out under the compilers already started (they
            // grew past their estimates, or another program took it): the
            // one started last is stopped and waits for room, before the
            // machine swaps to a crawl or the system kills something.
            {
                let free = gate.available();
                pressure.sample(free);
                let r = running.lock().unwrap();
                let live = r.iter().filter(|c| !c.stop.load(Ordering::SeqCst)).count();
                if live >= 2 {
                    r.iter().for_each(|c| c.beside.store(true, Ordering::SeqCst));
                }
                // The only compiler running may be stopped too (Linux, where
                // the system ends programs when memory runs out), unless it
                // is already at no optimisation: built again lighter.
                let lone = r.iter().find(|c| !c.stop.load(Ordering::SeqCst)).is_some_and(|c| !c.lightest) && LONE_STOP;
                let step = valve.step(std::time::Instant::now(), free, pressure.critical, live, lone);
                if step
                    && live == 1
                    && let Some(only) = r.iter().find(|c| !c.stop.load(Ordering::SeqCst))
                {
                    only.too_big.store(true, Ordering::SeqCst);
                    only.stop.store(true, Ordering::SeqCst);
                    eprintln!(
                        "Memory is full ({:.1} GB free) with only {} compiling: stopping it before the system has to; it is built again with lighter optimisation",
                        free.unwrap_or(0) as f64 / GB as f64,
                        only.src
                    );
                    write_low_memory_jobs(dir, 1, false);
                } else if step
                    && let Some(last) = r.iter().filter(|c| !c.stop.load(Ordering::SeqCst)).max_by_key(|c| c.started)
                {
                    last.stop.store(true, Ordering::SeqCst);
                    let now = scale.load(Ordering::Relaxed);
                    scale.store((now * 3 / 2).min(400), Ordering::Relaxed);
                    let left = slots.load(Ordering::SeqCst).saturating_sub(1).max(1);
                    eprintln!(
                        "Memory is full ({:.1} GB free): stopping {} to free some; it is built again when there is room, and {left} file{} compiled at once from here on",
                        free.unwrap_or(0) as f64 / GB as f64,
                        last.src,
                        if left == 1 { " is" } else { "s are" }
                    );
                    // Remembered, should this build not reach its end.
                    write_low_memory_jobs(dir, left, false);
                }
            }
            let d = done.load(Ordering::Relaxed);
            let f = files_done.load(Ordering::Relaxed);
            progress("compile", d, total);
            progress("compile.files", f as u64, jobs.len() as u64);
            let (now_files, longest) = {
                let r = running.lock().unwrap();
                let live = r.iter().filter(|c| !c.stop.load(Ordering::SeqCst));
                (live.clone().count(), live.map(|c| c.started.elapsed()).max().unwrap_or_default())
            };
            if said_now.is_none_or(|(n, t)| n != now_files || t.elapsed() >= std::time::Duration::from_secs(5)) {
                said_now = Some((now_files, std::time::Instant::now()));
                progress("compile.now", now_files as u64, longest.as_secs());
            }
            if moved.0 != f {
                moved = (f, std::time::Instant::now());
            }
            // In the log too (and on the command line), every 3 minutes
            // while nothing finishes.
            let quiet = moved.1.elapsed();
            if quiet >= STILL_WORKING_AFTER
                && still_noted.is_none_or(|t| t.elapsed() >= STILL_WORKING_AFTER)
                && let Some(now) = compiling_now_text(now_files as u64, longest, false)
            {
                still_noted = Some(std::time::Instant::now());
                eprintln!("{now}. {STILL_WORKING}");
            }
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
    let went_alone = !retry_alone.is_empty();
    #[cfg(windows)]
    if went_alone {
        compiler_job::alone();
    }
    for (src, from) in retry_alone {
        let mut result = Ok(None);
        let tries = alone_tries(flags, light.as_deref(), from, slow);
        let size = jobs.iter().find(|j| j.0 == src).map_or(0, |j| j.1);
        let mut level = None;
        // On its own, and not before memory is back (another program may
        // hold it for a while): up to two minutes.
        wait_for_memory(gate, gate.margin, std::time::Duration::from_secs(120), &pressure);
        // Whether memory was short (or the compiler killed) in the last try.
        let mut short = false;
        let last = tries.len() - 1;
        for (i, (f, l, limit)) in tries.into_iter().enumerate() {
            // The last try (no optimisation: little memory, a second or
            // two) runs without the compilers' memory limit, and not
            // before memory is back: nothing of ours may be why it fails.
            if i == last && i > 0 {
                #[cfg(windows)]
                compiler_job::unlimited();
                wait_for_memory(gate, gate.margin, std::time::Duration::from_secs(60), &pressure);
            }
            let mut c = tool_cmd(tool);
            c.current_dir(dir).args(&f).arg(&src);
            let began = std::time::Instant::now();
            // Under the memory one compiler may take (compiler_cap), and
            // stopped when memory runs out all the same (see Valve's
            // `lone`), unless it is the try without optimisation: then the
            // next, lighter try comes, rather than the system's guard.
            let fs: Vec<&str> = f.iter().map(String::as_str).collect();
            let lightest = is_lightest(&fs);
            let this_cap = cap.filter(|_| !lightest);
            let stop = std::sync::atomic::AtomicBool::new(false);
            let stoppable = LONE_STOP && !lightest;
            // Said while it runs ("@progress compile.alone <seconds>"): it
            // can take many minutes with nothing else moving.
            result = std::thread::scope(|s| {
                let job = s.spawn(|| {
                    pressure.watching_stop(gate, stoppable.then_some(&stop), || {
                        COMPILE_CAP.with(|k| k.set(this_cap));
                        let r = run_watched(c, limit, Some(&stop));
                        COMPILE_CAP.with(|k| k.set(None));
                        r
                    })
                });
                let mut noted = std::time::Instant::now();
                while !job.is_finished() {
                    progress("compile.alone", began.elapsed().as_secs(), 0);
                    if noted.elapsed() >= STILL_WORKING_AFTER {
                        noted = std::time::Instant::now();
                        eprintln!("Compiling {src} on its own ({}). {STILL_WORKING}", so_far(began.elapsed()));
                    }
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
                job.join().unwrap_or_else(|_| Err(std::io::Error::other("the compile's thread failed")))
            });
            progress("compile.alone", 0, 0);
            level = l;
            if matches!(result, Ok(Some((true, _)))) {
                break;
            }
            // Too big for this machine's memory this way, on its own too:
            // the next try is lighter, and so is the first one of the
            // next build here (MEMORY_LIGHT_LIST).
            if let Ok(Some((false, out))) = &result
                && i < last
            {
                let out = if stopped_for_memory(&result) { TOO_BIG_ALONE } else { out.as_str() };
                if let Some(why) = too_big_for_memory(out, this_cap.is_some(), true) {
                    let next = if i + 1 < last { LightLevel::Light } else { LightLevel::None };
                    eprintln!(
                        "{src}: too big for this machine's memory this way ({why}): building it with {} optimisation",
                        if next == LightLevel::Light { "lighter" } else { "no" }
                    );
                    remember_memory_light(dir, &src, size, next, gate.total);
                    result = Ok(Some((false, out.to_string())));
                }
            }
            // Past the time limit on its own too: the same as beside the
            // others, lighter optimisation and then none, so one file
            // can't hold a Prepare for long (Luigi's Mansion 3's
            // swrc_funcs_99.c ran over 40 min of compiler time at /O2 here).
            if let (Ok(None), Some(limit)) = (&result, limit) {
                eprintln!("{}", alone_slow_note(&src, limit, i + 1 < last));
            }
            short = matches!(&result, Ok(Some((false, out))) if pressure.short_since(began) || out.contains("probably out of memory") || heap_exhausted(out) || out == TOO_BIG_ALONE || out_of_cap_words(out));
        }
        // Failed for memory even alone: the build's error says so.
        if short && !matches!(result, Ok(Some((true, _)))) {
            pressure.note_failure();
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
    #[cfg(windows)]
    if went_alone {
        compiler_job::restore();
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
    if e.is_empty() {
        // Next time with the usual number of compilers again.
        let _ = std::fs::remove_file(dir.join(LOW_MEMORY_FILE));
        return Ok(());
    }
    // Memory ran out and building the files again alone didn't help: said
    // first, in fixed words (Homeport reads "ran out of memory" as the
    // cause and builds again with fewer compilers), and remembered for
    // the next build of these files.
    if pressure.failed() {
        write_low_memory_jobs(dir, (slots.load(Ordering::SeqCst) / 2).max(1), true);
        e = format!("{}\n{e}", ran_out_of_memory_words("compiling", pressure.lowest(), gate.total));
    }
    Err(compiler_output_error(e))
}

/// The first line of a build that failed for memory: Homeport's window
/// tells it from a compiler error by these words (errors.rs: "ran out of
/// memory"), so they stay as they are.
pub const RAN_OUT_OF_MEMORY: &str = "The computer ran out of memory while ";

fn ran_out_of_memory_words(doing: &str, lowest: Option<u64>, total: Option<u64>) -> String {
    let gb = |b: u64| b as f64 / GB as f64;
    let measured = match (lowest, total) {
        (Some(l), Some(t)) => format!(" (free memory fell to {:.1} GB of {:.1} GB)", gb(l), gb(t)),
        (Some(l), None) => format!(" (free memory fell to {:.1} GB)", gb(l)),
        _ => String::new(),
    };
    format!(
        "{RAN_OUT_OF_MEMORY}{doing}{measured}, and trying again with nothing else compiling didn't help. Close other programs and press Prepare game again: the files already built are kept, and fewer are compiled at once."
    )
}

/// Beside the C files while a build that ran out of memory hasn't ended
/// well: how many compilers the next build of them starts with (a
/// number), then LOW_MEMORY_FAILED when the last build failed for memory
/// (Homeport's window then runs the build again by itself). Gone after a
/// build that succeeded.
pub const LOW_MEMORY_FILE: &str = "swrc_low_memory.txt";
pub const LOW_MEMORY_FAILED: &str = "failed";

fn read_low_memory_jobs(dir: &Path) -> Option<usize> {
    std::fs::read_to_string(dir.join(LOW_MEMORY_FILE)).ok()?.split_whitespace().next()?.parse::<usize>().ok().filter(|n| *n >= 1)
}

fn write_low_memory_jobs(dir: &Path, jobs: usize, failed: bool) {
    let _ = std::fs::write(dir.join(LOW_MEMORY_FILE), format!("{}{}\n", jobs.max(1), if failed { format!(" {LOW_MEMORY_FAILED}") } else { String::new() }));
}

/// Beside the C files: the files that were too big for this machine's
/// memory at their optimisation (too_big_for_memory), and how light the
/// next builds here start them, `<file>\t<O1|O0>\t<bytes of C>\t<MB of
/// memory>` a line. Written at once, so a build that doesn't reach its end
/// (Homeport closed, the machine restarted) still keeps it. A line counts
/// for the same file (its size) on a machine with no more memory than then.
pub const MEMORY_LIGHT_LIST: &str = "swrc_memory_light.txt";

/// MEMORY_LIGHT_LIST's lines that count on a machine of `total` bytes:
/// file -> (level, bytes of C).
fn read_memory_light(dir: &Path, total: Option<u64>) -> HashMap<String, (LightLevel, u64)> {
    let text = std::fs::read_to_string(dir.join(MEMORY_LIGHT_LIST)).unwrap_or_default();
    parse_memory_light(&text, total)
}

fn parse_memory_light(text: &str, total: Option<u64>) -> HashMap<String, (LightLevel, u64)> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.trim_end().split('\t');
            let (src, level, size, mb) = (f.next()?, f.next()?, f.next()?.parse::<u64>().ok()?, f.next()?.parse::<u64>().ok()?);
            let level = match level {
                "O1" => LightLevel::Light,
                "O0" => LightLevel::None,
                _ => return None,
            };
            total.is_none_or(|t| t / MB <= mb).then(|| (src.to_string(), (level, size)))
        })
        .collect()
}

/// Notes in MEMORY_LIGHT_LIST that `src` (`size` bytes of C) starts at
/// `level` from now on here.
fn remember_memory_light(dir: &Path, src: &str, size: u64, level: LightLevel, total: Option<u64>) {
    static WRITING: Mutex<()> = Mutex::new(());
    let _w = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(MEMORY_LIGHT_LIST);
    let mut text: String = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.split('\t').next() != Some(src))
        .map(|l| format!("{l}\n"))
        .collect();
    text += &format!("{src}\t{}\t{size}\t{}\n", level.name(), total.map_or(u64::MAX, |t| t / MB));
    let _ = std::fs::write(&path, text);
}

/// A compiler running here, for the valve: `stop` set ends it (run_watched).
struct RunningCompiler {
    src: String,
    started: std::time::Instant,
    stop: std::sync::atomic::AtomicBool,
    /// At no optimisation (-O0, /Od): nothing lighter to try, so the valve
    /// never stops it when it runs alone.
    lightest: bool,
    /// Stopped by the valve while it was the only compiler running: too
    /// big for this machine's memory with these flags.
    too_big: std::sync::atomic::AtomicBool,
    /// Another compiler ran here at some moment beside it: memory it ran
    /// out of may have been theirs.
    beside: std::sync::atomic::AtomicBool,
}

/// What the worker makes of a compiler that RunningCompiler::too_big stopped.
const TOO_BIG_ALONE: &str = "stopped to free memory, the only compiler running";

/// Whether the only compiler running is stopped too when memory runs out
/// (see Valve): on Linux, where the system's out-of-memory guard (the
/// kernel's, or systemd-oomd's on Fedora, Bazzite and the like, which ends
/// Homeport with it) acts within seconds. Windows commits memory against
/// its page file and slows down instead; a compiler there has its job's
/// limit (compiler_job).
const LONE_STOP: bool = cfg!(target_os = "linux");

/// Whether these flags compile without optimisation (the last -O / /O flag
/// is -O0 or /Od).
fn is_lightest(flags: &[&str]) -> bool {
    flags
        .iter()
        .rev()
        .find(|f| (f.starts_with("-O") || f.starts_with("/O")) && f.len() == 3)
        .is_some_and(|f| *f == "-O0" || *f == "/Od")
}

/// What a compiler says that reached the memory one compiler may take here
/// (compiler_cap, an address-space limit): gcc's "out of memory allocating
/// N bytes after a total of M bytes" (or "virtual memory exhausted"),
/// clang's "LLVM ERROR: out of memory" or a std::bad_alloc.
fn out_of_cap_words(out: &str) -> bool {
    ["out of memory allocating", "virtual memory exhausted", "Cannot allocate memory", "LLVM ERROR: out of memory", "std::bad_alloc"]
        .iter()
        .any(|w| out.contains(w))
}

/// Why a compile that failed this way was too big for this machine's
/// memory with its flags, whatever else ran: None when it may not have
/// been (it failed beside other compilers, or for something else).
/// `capped`: it ran under compiler_cap; `alone`: no other compiler ran
/// here while it did.
fn too_big_for_memory(out: &str, capped: bool, alone: bool) -> Option<&'static str> {
    if out == TOO_BIG_ALONE {
        return Some("memory ran out with only this file compiling");
    }
    if capped && out_of_cap_words(out) {
        return Some("it reached the memory one compiler may take here");
    }
    if alone && (killed_words(out) || out.contains("probably out of memory")) {
        return Some("the system stopped it with no other compiler running");
    }
    None
}

/// Where the tries of a file built on its own after the others start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AloneFrom {
    /// Its own flags, then lighter optimisation, then none.
    Own,
    /// Lighter optimisation, then none.
    Lighter,
    /// No optimisation.
    Nothing,
}

fn stopped_for_memory(r: &std::io::Result<Option<(bool, String)>>) -> bool {
    matches!(r, Ok(Some((false, out))) if out == STOPPED_FOR_MEMORY)
}

/// How long free memory must stay under the critical mark before a
/// compiler is stopped, and the pause before the next one is.
const CRITICAL_FOR: std::time::Duration = std::time::Duration::from_secs(3);
const STOP_EVERY: std::time::Duration = std::time::Duration::from_secs(15);

/// Decides when a running compiler is stopped to free memory: free memory
/// under `critical` for CRITICAL_FOR without a break, more than one
/// compiler running (the one started last is stopped and waits for room),
/// and STOP_EVERY since the last stop (its memory takes a moment to come
/// back). The only compiler running is stopped only when `lone` says it
/// may be (see LONE_STOP), after LONE_CRITICAL_FOR: it is then built again
/// with lighter optimisation rather than waited for, so the build still
/// goes on.
#[derive(Default)]
struct Valve {
    critical_since: Option<std::time::Instant>,
    last_stop: Option<std::time::Instant>,
}

/// How long free memory must stay under the critical mark before the only
/// compiler running is stopped (systemd-oomd acts after 20 s of pressure).
const LONE_CRITICAL_FOR: std::time::Duration = std::time::Duration::from_secs(5);

impl Valve {
    fn step(&mut self, now: std::time::Instant, free: Option<u64>, critical: u64, running: usize, lone: bool) -> bool {
        if !free.is_some_and(|f| f < critical) {
            self.critical_since = None;
            return false;
        }
        let since = *self.critical_since.get_or_insert(now);
        let enough = match running {
            0 => false,
            1 => lone && now.duration_since(since) >= LONE_CRITICAL_FOR,
            _ => now.duration_since(since) >= CRITICAL_FOR,
        };
        if !enough || self.last_stop.is_some_and(|t| now.duration_since(t) < STOP_EVERY) {
            return false;
        }
        self.last_stop = Some(now);
        true
    }
}

/// Free memory as one build saw it: the least there was, when it was last
/// short, and whether a compiler was stopped or failed for it.
struct Pressure {
    /// Under this, memory is short: a compiler that fails then may have
    /// failed for that (half the margin, as the "almost full" note).
    short: u64,
    /// Under this, something is about to give: a compiler is stopped (a
    /// quarter of the margin: 0.5 GB on a 16 GB machine).
    critical: u64,
    born: std::time::Instant,
    lowest: std::sync::atomic::AtomicU64,
    /// Milliseconds after `born` when memory was last short, plus one (0: never).
    last_short: std::sync::atomic::AtomicU64,
    failed: std::sync::atomic::AtomicBool,
}

impl Pressure {
    fn new(margin: u64) -> Pressure {
        Pressure {
            short: margin / 2,
            critical: (margin / 4).max(256 * MB),
            born: std::time::Instant::now(),
            lowest: std::sync::atomic::AtomicU64::new(u64::MAX),
            last_short: Default::default(),
            failed: Default::default(),
        }
    }

    fn sample(&self, free: Option<u64>) {
        use std::sync::atomic::Ordering;
        let Some(free) = free else { return };
        self.lowest.fetch_min(free, Ordering::Relaxed);
        if free < self.short {
            self.last_short.store(self.born.elapsed().as_millis() as u64 + 1, Ordering::Relaxed);
        }
    }

    /// Whether memory was short at some moment since `t`.
    fn short_since(&self, t: std::time::Instant) -> bool {
        let last = self.last_short.load(std::sync::atomic::Ordering::Relaxed);
        last > 0 && last > t.saturating_duration_since(self.born).as_millis() as u64
    }

    fn note_failure(&self) {
        self.failed.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn lowest(&self) -> Option<u64> {
        Some(self.lowest.load(std::sync::atomic::Ordering::Relaxed)).filter(|l| *l != u64::MAX)
    }

    fn lowest_words(&self) -> String {
        self.lowest().map_or("free memory unknown".to_string(), |l| format!("{:.1} GB free at the least", l as f64 / GB as f64))
    }

    /// Runs `f` with free memory sampled twice a second meanwhile (where
    /// no progress loop does it: the files built alone, the link).
    fn watching<T>(&self, gate: &MemGate, f: impl FnOnce() -> T) -> T {
        self.watching_stop(gate, None, f)
    }

    /// watching, and `stop` set when free memory has stayed under the
    /// critical mark for LONE_CRITICAL_FOR (the compiler `f` runs, alone,
    /// is then stopped: see Valve).
    fn watching_stop<T>(&self, gate: &MemGate, stop: Option<&std::sync::atomic::AtomicBool>, f: impl FnOnce() -> T) -> T {
        let on = std::sync::atomic::AtomicBool::new(true);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut valve = Valve::default();
                while on.load(std::sync::atomic::Ordering::SeqCst) {
                    let free = gate.available();
                    self.sample(free);
                    if let Some(stop) = stop
                        && valve.step(std::time::Instant::now(), free, self.critical, 1, true)
                    {
                        eprintln!(
                            "Memory is full ({:.1} GB free) with only one file compiling: stopping it before the system has to",
                            free.unwrap_or(0) as f64 / GB as f64
                        );
                        stop.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            });
            let r = f();
            on.store(false, std::sync::atomic::Ordering::SeqCst);
            r
        })
    }
}

/// Waits, at most `max`, until `need` bytes of memory are free (at once
/// where free memory can't be read).
fn wait_for_memory(gate: &MemGate, need: u64, max: std::time::Duration, pressure: &Pressure) {
    let began = std::time::Instant::now();
    let mut said = false;
    while let Some(free) = gate.available().filter(|_| gate.check) {
        pressure.sample(Some(free));
        if free >= need || began.elapsed() >= max {
            break;
        }
        if !said {
            said = true;
            eprintln!(
                "waiting for memory: {:.1} GB free, {:.1} GB wanted before the next compile (closing other programs helps)",
                free as f64 / GB as f64,
                need as f64 / GB as f64
            );
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// Whether a failed compile's output names an error in the code itself
/// ("x.c:3:1: error: ...", "x.c(3): error C2065: ..."): that fails the
/// same way every time, so it is reported, not tried again. A compiler's
/// "fatal error" (out of heap, internal error, a file it couldn't open)
/// is not one.
fn code_error(out: &str) -> bool {
    out.lines().any(|l| {
        let s = l.to_ascii_lowercase().replace(") : ", "): ");
        // With its place in the file ("...:10:5: error:"): not the
        // driver's own "clang: error: unable to execute command".
        let placed = s.find(": error:").is_some_and(|at| s[..at].ends_with(|c: char| c.is_ascii_digit()));
        !s.contains("fatal error") && (placed || s.contains("): error c"))
    })
}

/// Microsoft's compiler "crashed" (C1001, internal compiler error) while
/// the compilers run under the memory limit: with the compilers together
/// at the limit, the one whose next request is refused may say C1060 or
/// C1002, or fall over with C1001. The same retries as out of heap (again
/// when there is room, then on its own), not /Od right then beside the
/// others: Luigi's Mansion 3 had 111 of its 245 files built without
/// optimisation that way.
fn starved_crash(out: &str, msvc_cl: bool, memory_limited: bool) -> bool {
    msvc_cl && memory_limited && out.contains("C1001")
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
        "{} file{} built with lighter optimisation (the game works; rebuilding later when the machine is idle can make it a little faster): {}",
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
/// Said while compiling when nothing has finished for a while: the count
/// of files done can sit still for half an hour (Arceus' first files on a
/// Steam Deck), and players cancelled such Prepares thinking them stuck.
pub const STILL_WORKING: &str = "Big files take a while, especially on a Steam Deck. Homeport is still working.";

/// How long no file may finish before STILL_WORKING is said (and said
/// again in the log).
pub const STILL_WORKING_AFTER: std::time::Duration = std::time::Duration::from_secs(180);

/// Whether STILL_WORKING belongs under the compile progress: `done` files
/// finished, the last of them (or the start) `quiet` ago. Before the
/// first file it comes sooner: that wait is the one that looks stuck.
pub fn still_working(done: u64, quiet: std::time::Duration) -> bool {
    quiet >= STILL_WORKING_AFTER || (done == 0 && quiet >= std::time::Duration::from_secs(60))
}

/// "12 min so far", "under a minute so far".
fn so_far(d: std::time::Duration) -> String {
    match d.as_secs() / 60 {
        0 => "under a minute so far".to_string(),
        m => format!("{m} min so far"),
    }
}

/// What is compiling right now, for the progress text: `files` compiling,
/// the longest of them for `longest`; `alone`: one file on its own after
/// the others. None when nothing compiles here.
pub fn compiling_now_text(files: u64, longest: std::time::Duration, alone: bool) -> Option<String> {
    match files {
        0 => None,
        _ if alone => Some(format!("Compiling a large file on its own ({})", so_far(longest))),
        1 => Some(format!("Compiling 1 file now ({})", so_far(longest))),
        n if longest.as_secs() < 60 => Some(format!("Compiling {n} files now")),
        n => Some(format!("Compiling {n} files now (the longest for {} min)", longest.as_secs() / 60)),
    }
}

/// The tries of a file built on its own after the others, with the time
/// limit of each: its own flags first when asked (`from` Own; the normal
/// limit), then lighter optimisation (three times it, as beside the
/// others; not with `from` Nothing), then none (no limit: it finishes in a
/// second or two). Without a lighter set (`light` None) nothing is
/// limited, as beside the others.
fn alone_tries(
    flags: &[&str],
    light: Option<&[String]>,
    from: AloneFrom,
    slow: std::time::Duration,
) -> Vec<(Vec<String>, Option<LightLevel>, Option<Limit>)> {
    let asked: Vec<String> = flags.iter().map(|f| f.to_string()).collect();
    let lighter: Vec<String> = light.map(<[String]>::to_vec).unwrap_or_else(|| asked.clone());
    let none: Vec<String> = flags
        .iter()
        .map(|f| f.to_string())
        .chain([if flags.contains(&"/c") { "/Od" } else { "-O0" }.to_string()])
        .collect();
    let limited = light.is_some();
    let mut tries = Vec::new();
    if from == AloneFrom::Own {
        tries.push((asked, None, limited.then(|| Limit::cpu(slow))));
    }
    if from != AloneFrom::Nothing {
        tries.push((
            lighter,
            Some(if limited { LightLevel::Light } else { LightLevel::None }),
            limited.then(|| Limit::cpu(slow * 3)),
        ));
    }
    tries.push((none, Some(LightLevel::None), None));
    tries
}

/// What a file built on its own says when it went past `limit`.
/// `lighter_next`: the next try is lighter optimisation, not none.
fn alone_slow_note(src: &str, limit: Limit, lighter_next: bool) -> String {
    if lighter_next {
        format!(
            "{src} is taking a long time on its own too (past {} of compiler time, or {} on the clock), so it's being built with lighter optimisation. The game will still work; rebuilding later when the machine is idle can make it a little faster.",
            minutes(limit.cpu),
            minutes(limit.wall)
        )
    } else {
        format!(
            "{src} is still taking a long time ({} more of compiler time), so it's being built without optimisation. The game will still work; only this part of it may run a little slower.",
            minutes(limit.cpu)
        )
    }
}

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
        let mut cmd = tool_cmd(tool);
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
    /// How the compiler last run by run_watched on this thread ended
    /// ("exit status: 1", "signal: 11 (SIGSEGV)"); None when it was stopped
    /// here or never started.
    static LAST_END: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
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
pub(crate) fn run_limited(cmd: Command, limit: Option<Limit>) -> std::io::Result<Option<(bool, String)>> {
    run_watched(cmd, limit, None)
}

thread_local! {
    /// Set by run_parallel while a linked PC helps: a compiler here that is
    /// past its limit by the clock with hardly any time seen is stopped as
    /// before, and the PC compiles the file. Otherwise it is left to finish.
    static IDLE_TO_PC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Set by run_parallel: the memory the compiler run_watched starts next
    /// on this thread may take (compiler_cap).
    static COMPILE_CAP: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Linux: the most memory one compiler of this build may take (its address
/// space, RLIMIT_AS): what is free as the build begins, less the margin
/// (as Windows' job limit, MemGate::job_limit), at least 2 GB. A file that
/// needs more fails at once with gcc's or clang's own out-of-memory message
/// and is built again lighter (too_big_for_memory), instead of taking the
/// machine's last memory until the system's guard ends a program: 0.4.16,
/// a ROG Ally (16 GB, Bazzite, gcc 16) went to 0.0 GB free on one Animal
/// Crossing file at -O2 and the Prepare ended there. SWRC_BUILD_JOB_LIMIT_MB
/// sets it (0: none). None with the memory check off, where free memory
/// can't be read, and through the Steam Deck's build box (cc-box.sh), whose
/// compiler podman starts with the container's own limits.
fn compiler_cap(tool: &cc::Tool, gate: &MemGate) -> Option<u64> {
    if !cfg!(target_os = "linux") || tool.path().file_name().is_some_and(|n| n == "cc-box.sh") {
        return None;
    }
    match std::env::var("SWRC_BUILD_JOB_LIMIT_MB").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(0) => None,
        Some(mb) => Some(mb * MB),
        None if gate.check => Some(cap_for(gate.available()?, gate.margin)),
        None => None,
    }
}

/// compiler_cap from what is free (`free`) and the margin.
fn cap_for(free: u64, margin: u64) -> u64 {
    free.saturating_sub(margin).max(2 * GB)
}

/// The compiler `cmd` starts may take at most `cap` bytes of address space
/// (its soft limit; never above the hard one).
#[cfg(target_os = "linux")]
fn limit_memory(cmd: &mut Command, cap: u64) {
    use std::os::unix::process::CommandExt;
    // SAFETY: getrlimit and setrlimit are async-signal-safe system calls.
    unsafe {
        cmd.pre_exec(move || {
            let mut r = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if libc::getrlimit(libc::RLIMIT_AS, &mut r) == 0 {
                let cap = cap as libc::rlim_t;
                r.rlim_cur = if r.rlim_max == libc::RLIM_INFINITY { cap } else { cap.min(r.rlim_max) };
                libc::setrlimit(libc::RLIMIT_AS, &r);
            }
            Ok(())
        });
    }
}

/// How long a compile's processes may all be stopped by the system before
/// the file fails (see run_watched).
#[cfg(all(target_os = "linux", not(test)))]
const STOPPED_FAILS: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(all(target_os = "linux", test))]
const STOPPED_FAILS: std::time::Duration = std::time::Duration::from_secs(3);

/// A process of this compile in the stopped state (T or t), as "<pid>
/// (<name>)", while none of them is running.
#[cfg(target_os = "linux")]
fn stopped_process(child: &std::process::Child, seen: &mut Seen) -> Option<String> {
    let group = child.id() as u64;
    let outside = seen.outside().to_vec();
    let mut stopped = None;
    for e in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<libc::pid_t>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let Some(close) = stat.rfind(')') else { continue };
        let f: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let ours = f.get(2).and_then(|g| g.parse::<u64>().ok()) == Some(group) || outside.contains(&pid);
        if !ours {
            continue;
        }
        match f.first().copied() {
            Some("T") | Some("t") => {
                let comm = stat.find('(').map_or("?", |o| &stat[o + 1..close]);
                stopped.get_or_insert(format!("{pid} ({comm})"));
            }
            // Gone but not yet waited for: not a sign either way.
            Some("Z") | Some("X") => {}
            _ => return None,
        }
    }
    stopped
}

/// The error for a compile whose processes the system stopped.
#[cfg(target_os = "linux")]
fn stopped_words(file: &str, what: &str) -> String {
    format!(
        "{file}: fatal error: the compiler was stopped by the system (process {what}, stopped for over a minute) and can't finish. Close Homeport, start it again from its menu entry or with `./swrc-gui < /dev/null` in Konsole, and press Prepare game: what is done is kept."
    )
}

/// The error for a compile that showed no sign of life for `still`.
fn idle_words(file: &str, wall: std::time::Duration, still: std::time::Duration) -> String {
    format!(
        "{file}: fatal error: the compiler did nothing for {} min ({:.0} s on the clock: no compiler time used, no output written), so Homeport stopped it. Press Prepare game again: what is done is kept.",
        still.as_secs() / 60,
        wall.as_secs_f64()
    )
}

/// What run_watched says of a compiler it stopped because `stop` was set
/// (memory ran out, see Valve): not a failure of the file.
const STOPPED_FOR_MEMORY: &str = "stopped to free memory";

/// Whether a compiler's end was a kill from outside: signal 9, or 137
/// from a launcher that passes it on (the Steam Deck's build container).
/// With nothing asked of it here, that is the system's out-of-memory guard.
fn was_killed(status: &std::process::ExitStatus) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(libc::SIGKILL) || status.code() == Some(137)
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        false
    }
}

/// run_limited, and stopped as soon as `stop` is set (the result is then
/// Some((false, STOPPED_FOR_MEMORY))).
pub(crate) fn run_watched(mut cmd: Command, limit: Option<Limit>, stop: Option<&std::sync::atomic::AtomicBool>) -> std::io::Result<Option<(bool, String)>> {
    LAST_PEAK.with(|p| p.set(None));
    LAST_END.with(|e| *e.borrow_mut() = None);
    use std::io::Read;
    // This one compile, for the processes it becomes wherever they run
    // (named by the file, the last argument).
    #[cfg(target_os = "linux")]
    let mut seen = cc_run::Seen::new(&cmd.get_args().last().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default());
    // Its mark on its command line too, which every process can read and
    // every launcher passes on: a build container that doesn't forward the
    // environment, or whose processes' environment can't be read here,
    // hid the compiler's time (0.4.11, a Steam Deck on SteamOS 3.10: "1 s
    // of compiler time, 300 s on the clock" for 524 of 529 files). Before
    // the file, which stays the last argument.
    #[cfg(target_os = "linux")]
    if cc_run::takes_mark(&cmd) {
        // (A new command: quiet's stop-with-us again.)
        cmd = quiet(cc_run::with_mark_arg(&cmd, &cc_run::mark_arg(&seen.mark)));
    }
    // The memory it may take (compiler_cap), set by run_parallel.
    #[cfg(target_os = "linux")]
    if let Some(cap) = COMPILE_CAP.with(|k| k.get()) {
        limit_memory(&mut cmd, cap);
    }
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // Nothing to read: a compiler needs no input, and the Steam Deck's
    // container launcher (podman exec --interactive) reads it all the same.
    // With Homeport started from a terminal (Konsole, as docs/steam-deck.md
    // says), that was the terminal: read from a process group of its own
    // (below), the system stopped the launcher ("stopped (tty input)")
    // after clang had written the object, so no compile on the Deck ever
    // ended (0.4.15, SteamOS 3.10: swrc_glue.c at "1 s of compiler time"
    // for 20 minutes, again lighter, then at -O0).
    cmd.stdin(std::process::Stdio::null());
    // Its own process group, so stopping it reaches everything it started
    // on this side (wrappers, gcc's cc1, the portable compiler's clang).
    // Killing only the first process left the compiler running for hours,
    // its output pipes open, and this waiting for them. The compiler in a
    // Steam Deck's build container is in no group of ours: see cc_run.
    #[cfg(unix)]
    if limit.is_some() || stop.is_some() {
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
    // For the log: the file (the last argument).
    let name = cmd.get_args().last().map(|a| a.to_string_lossy().into_owned()).unwrap_or_default();
    // The object it writes (-o, or the file's name with .o where it runs),
    // a sign of life when the compiler's time isn't seen.
    let object = {
        let args: Vec<_> = cmd.get_args().collect();
        let named = args.iter().position(|a| *a == "-o").and_then(|i| args.get(i + 1)).map(PathBuf::from);
        let named = named.or_else(|| Path::new(&name).file_name().map(|f| Path::new(f).with_extension("o")));
        named.map(|o| cmd.get_current_dir().map_or(o.clone(), |d| d.join(&o)))
    };
    #[cfg(target_os = "linux")]
    cmd.env(cc_run::RUN, &seen.mark);
    #[cfg(not(target_os = "linux"))]
    let mut seen = Seen::default();
    let mut child = cmd.spawn()?;
    #[cfg(windows)]
    compiler_job::admit(&child);
    // After the shared job: this one nests inside it.
    #[cfg(windows)]
    seen.hold(&child);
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
    let started = std::time::Instant::now();
    let mut cpu = None;
    let mut polls = 0u32;
    let mut said_busy = false;
    let mut said_idle = false;
    // Signs of life of a compiler whose time isn't seen: its time as
    // measured or its object file changed (when last).
    let (mut life_cpu, mut life_obj, mut lively) = (None, None, std::time::Duration::ZERO);
    // Since when every process of it has been stopped by the system.
    #[cfg(target_os = "linux")]
    let mut frozen: Option<std::time::Instant> = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            #[cfg(windows)]
            LAST_PEAK.with(|p| p.set(peak_commit(&child)));
            break Some(status);
        }
        if stop.is_some_and(|s| s.load(std::sync::atomic::Ordering::SeqCst)) {
            stop_tree(&mut child, &seen);
            return Ok(Some((false, STOPPED_FOR_MEMORY.to_string())));
        }
        // Stopped by the system (state T: a read of the terminal from a
        // process group of its own, or a stop signal): it can't go on by
        // itself, whatever limit, and no lighter try helps. A minute of it
        // (a moment's stop from outside passes) fails the file with the
        // reason.
        #[cfg(target_os = "linux")]
        if polls.is_multiple_of(25) {
            match stopped_process(&child, &mut seen) {
                Some(what) if frozen.is_some_and(|t| t.elapsed() >= STOPPED_FAILS) => {
                    stop_tree(&mut child, &seen);
                    return Ok(Some((false, stopped_words(&name, &what))));
                }
                Some(_) => {
                    frozen.get_or_insert_with(std::time::Instant::now);
                }
                None => frozen = None,
            }
        }
        polls += 1;
        if let Some(l) = limit {
            // The compiler's own time, about once a second.
            if polls.is_multiple_of(5) {
                cpu = cpu_time(&child, &mut seen);
                let obj = object.as_ref().and_then(|o| std::fs::metadata(o).ok()).map(|m| (m.len(), m.modified().ok()));
                if cpu != life_cpu || obj != life_obj {
                    (life_cpu, life_obj, lively) = (cpu, obj, started.elapsed());
                }
            }
            let wall = started.elapsed();
            // Over the limit by the clock, but hardly any compiler time
            // seen: not slow code, so a lighter try can't be quicker (0.4.15:
            // swrc_glue.c, a quick file, went lighter and then to -O0 with
            // "1 s of compiler time", stuck each time). It is left to finish
            // while it shows signs of life (or the linked PC takes it, see
            // IDLE_TO_PC); with none for the clock limit, it fails.
            if over_limit(l, wall, cpu) && !cpu.is_some_and(|c| c * 20 >= wall) && !IDLE_TO_PC.with(|p| p.get()) {
                if wall.saturating_sub(lively) >= l.wall {
                    stop_tree(&mut child, &seen);
                    return Ok(Some((false, idle_words(&name, wall, wall.saturating_sub(lively)))));
                }
                if !said_idle {
                    said_idle = true;
                    let used = cpu.map_or("no".to_string(), |c| format!("{:.0} s of", c.as_secs_f64()));
                    eprintln!(
                        "{name}: {:.0} s on the clock and {used} compiler time seen here: it is left to finish with its optimisation, not started again",
                        wall.as_secs_f64()
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                continue;
            }
            if over_limit(l, wall, cpu) {
                let used = cpu.map_or("unknown".to_string(), |c| format!("{:.0} s", c.as_secs_f64()));
                eprintln!("{name}: taking too long this way ({used} of compiler time, {:.0} s on the clock): trying it another way", wall.as_secs_f64());
                stop_tree(&mut child, &seen);
                break None;
            }
            // (Not for a compiler a second or two short of its limit: with
            // the Steam Deck's compiler time seen, every file that was
            // about to be stopped said it was kept first.)
            if !said_busy && wall >= l.cpu && l.wall > l.cpu && cpu.is_none_or(|c| c < l.cpu * 9 / 10) {
                said_busy = true;
                let used = cpu.map_or(0.0, |c| c.as_secs_f64());
                eprintln!(
                    "{name}: {:.0} s on the clock but {used:.0} s of compiler time: the machine is busy, so the file keeps its full optimisation",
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
    // Killed, whatever its launchers printed on the way out (the Deck's
    // container tools say a line of their own): the same.
    if let Some(s) = status
        && was_killed(&s)
        && !text.contains("probably out of memory")
    {
        text = format!("{}\nthe compiler was killed ({s}): probably out of memory", text.trim_end());
    }
    LAST_END.with(|e| *e.borrow_mut() = status.map(|s| s.to_string()));
    Ok(status.map(|s| (s.success(), text)))
}

/// For the log, when a compile is given up on at this optimisation: how
/// the compiler ended and the lines that tell why, so a crash of the
/// compiler can be told from a kill, a stop from outside or a launcher's
/// error ("the compiler crashed" alone said none of it: on a Steam Deck
/// twelve pieces of Animal Crossing 3.0.3 went to -O0 and nobody could
/// say why).
fn compiler_said(out: &str, end: Option<&str>) -> String {
    // A crash report ends in a stack dump (addresses, then where the
    // reproduction files went): the lines that name the error, the pass
    // and the function come first, so those are kept, then the end.
    let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let telling = |l: &&&str| {
        let s = l.to_ascii_lowercase();
        ["error", "assertion", "running pass", "stack dump", "killed", "signal", "out of memory"].iter().any(|w| s.contains(w))
    };
    let mut keep: Vec<&str> = lines.iter().filter(telling).take(4).copied().collect();
    for l in lines.iter().rev().take(3).rev() {
        if !keep.contains(l) {
            keep.push(l);
        }
    }
    let said = keep.iter().map(|l| l.chars().take(240).collect::<String>()).collect::<Vec<_>>().join(" | ");
    let said = if said.is_empty() { "nothing".to_string() } else { said };
    format!("{}; it said: {said}", end.unwrap_or("end unknown"))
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
fn cpu_time(child: &std::process::Child, _seen: &mut Seen) -> Option<std::time::Duration> {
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
/// run_limited: gcc runs cc1 as a child), with their finished children,
/// and the processes of this compile outside the group (see cc_run: on a
/// Steam Deck clang runs in the build container, and the group's wrappers
/// use a second of processor time in all, so every file was judged by the
/// clock there: "1 s of compiler time, 300 s on the clock").
#[cfg(target_os = "linux")]
fn cpu_time(child: &std::process::Child, seen: &mut Seen) -> Option<std::time::Duration> {
    let group = child.id() as u64;
    let outside = seen.outside();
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
            && (pgrp == group || name.to_str().and_then(|n| n.parse::<libc::pid_t>().ok()).is_some_and(|pid| outside.contains(&pid)))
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
fn cpu_time(_child: &std::process::Child, _seen: &mut Seen) -> Option<std::time::Duration> {
    None
}

/// Stops a compiler run by run_limited and everything it became: its
/// process group and, on Linux, the processes of this compile outside it
/// (see cc_run) are asked first (TERM), then killed. Back only when they
/// are gone, so the memory they held is free for whoever looks next (the
/// memory gate, the lighter try of the same file).
#[cfg(unix)]
fn stop_tree(child: &mut std::process::Child, seen: &Seen) {
    let pg = child.id() as libc::pid_t;
    #[cfg(target_os = "linux")]
    let others = || seen.pids();
    #[cfg(not(target_os = "linux"))]
    let others = || {
        let _ = seen;
        Vec::<libc::pid_t>::new()
    };
    let asked = std::time::Instant::now();
    let mut told: Vec<libc::pid_t> = Vec::new();
    let mut gone = false;
    unsafe { libc::kill(-pg, libc::SIGTERM) };
    // Five seconds to end by themselves, three more for the kill to land.
    while asked.elapsed() < std::time::Duration::from_secs(8) {
        let kill = asked.elapsed() >= std::time::Duration::from_secs(5);
        if kill {
            unsafe { libc::kill(-pg, libc::SIGKILL) };
        }
        let left = others();
        for pid in &left {
            // TERM once each, KILL as often as it takes.
            if kill || !told.contains(pid) {
                told.push(*pid);
                unsafe { libc::kill(*pid, if kill { libc::SIGKILL } else { libc::SIGTERM }) };
            }
        }
        gone = gone || matches!(child.try_wait(), Ok(Some(_)));
        if gone && left.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    unsafe { libc::kill(-pg, libc::SIGKILL) };
    let _ = child.kill();
    let _ = child.wait();
}

/// Windows: the compiler and every process it started (see cc_tree).
#[cfg(not(unix))]
fn stop_tree(child: &mut std::process::Child, seen: &Seen) {
    #[cfg(windows)]
    seen.end();
    #[cfg(not(windows))]
    let _ = seen;
    let _ = child.kill();
    let _ = child.wait();
}

/// One running compile's processes, to stop them all and (Linux) to add
/// up their time.
#[cfg(target_os = "linux")]
type Seen = cc_run::Seen;
#[cfg(windows)]
type Seen = cc_tree::Seen;
#[cfg(not(any(windows, target_os = "linux")))]
type Seen = ();

/// One compile's processes on Windows: a job of its own (inside the one
/// all compilers share, see compiler_job), so a compiler driver that runs
/// the real compiler as a second process is stopped with it. Killing only
/// the first process left the second one running, with its memory.
#[cfg(windows)]
mod cc_tree {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};

    /// The job's handle (0: none, only the first process is known).
    #[derive(Default)]
    pub struct Seen(isize);

    impl Seen {
        /// Puts a compiler just started into a new job; what it starts
        /// from now on is in it too.
        pub fn hold(&mut self, child: &std::process::Child) {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the handles are the child's (open while it lives)
            // and the job's own, closed here or in drop.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    return;
                }
                if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
                    CloseHandle(job);
                    return;
                }
                self.0 = job as isize;
            }
        }

        /// Ends every process in the job.
        pub fn end(&self) {
            if self.0 != 0 {
                // SAFETY: the job's handle is open until drop.
                unsafe { TerminateJobObject(self.0 as _, 1) };
            }
        }
    }

    impl Drop for Seen {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: opened in hold, closed once.
                unsafe { CloseHandle(self.0 as _) };
            }
        }
    }
}

/// One compile's processes on Linux, wherever they run. On a Steam Deck
/// the compiler runs in the build container: `distrobox enter` hands the
/// command to the container's own process tree, so clang is no child of
/// the launcher, in no process group of ours, and a signal to the launcher
/// (or its end) never reaches it. A compile "stopped" at its time limit or
/// to free memory went on in there for up to an hour holding 1-3 GB: the
/// memory gate counted on memory that never came back, the lighter try of
/// the file ran beside the first, and the first could write its object
/// file after the lighter one was recorded (so the next Prepare compiled
/// it again). The container shares the computer's process list and passes
/// the environment on: each compile carries a mark of its own there, and
/// its processes are found by it (as stop_on_term finds a whole build's).
///
/// The mark alone is not enough to stop a process for: when the container
/// was down and this compile's `distrobox enter` started it, the
/// container's own keeper (conmon) has the starter's whole environment,
/// mark included, and stopping it would end the container under every
/// other compile. A process of the compile also names the compiled file
/// on its command line (clang, `timeout ... clang`, the launchers): only
/// those are counted and stopped.
#[cfg(target_os = "linux")]
mod cc_run {
    /// The compile a process belongs to: "<build's process id>-<number>".
    pub const RUN: &str = "SWRC_CC_RUN";

    /// The compile's mark as an argument: a macro nothing uses.
    pub fn mark_arg(mark: &str) -> String {
        format!("-D__{RUN}={mark}")
    }

    /// Whether `cmd` compiles a C file (its last argument) to an object
    /// with a gcc-style compiler (not a link, a preprocessing, another
    /// machine's preprocessed file or a shell's -c), where one more -D
    /// changes nothing.
    pub fn takes_mark(cmd: &std::process::Command) -> bool {
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        args.last().is_some_and(|f| f.ends_with(".c")) && args.iter().any(|a| a == "-c") && !args.iter().any(|a| a == "-E" || a == "cpp-output" || a == "/c")
    }

    /// `cmd` again with `arg` before its last argument (the file).
    pub fn with_mark_arg(cmd: &std::process::Command, arg: &str) -> std::process::Command {
        let mut args: Vec<std::ffi::OsString> = cmd.get_args().map(|a| a.to_os_string()).collect();
        let at = args.len().saturating_sub(1);
        args.insert(at, arg.into());
        let mut c = std::process::Command::new(cmd.get_program());
        c.args(args);
        for (k, v) in cmd.get_envs() {
            match v {
                Some(v) => c.env(k, v),
                None => c.env_remove(k),
            };
        }
        if let Some(d) = cmd.get_current_dir() {
            c.current_dir(d);
        }
        c
    }

    pub struct Seen {
        pub mark: String,
        /// The file compiled (the command's last argument).
        file: String,
        /// The compile's processes as last found.
        known: Vec<libc::pid_t>,
        looks: u32,
    }

    impl Seen {
        pub fn new(file: &str) -> Seen {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Seen { mark: format!("{}-{n}", std::process::id()), file: file.to_string(), known: Vec::new(), looks: 0 }
        }

        #[cfg(test)]
        pub fn for_mark(file: &str, mark: &str) -> Seen {
            Seen { mark: mark.to_string(), file: file.to_string(), known: Vec::new(), looks: 0 }
        }

        /// The running processes of this compile, in its process group or not.
        pub fn pids(&self) -> Vec<libc::pid_t> {
            let named = |pid: &libc::pid_t| {
                let file = self.file.as_bytes();
                file.is_empty() || std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.windows(file.len()).any(|w| w == file))
            };
            let mut pids = super::marked(RUN, &self.mark);
            for pid in super::with_arg(&mark_arg(&self.mark)) {
                if !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
            pids.into_iter().filter(named).collect()
        }

        /// The marked processes, for the compiler's time (asked about once
        /// a second). Every process's environment is read only every
        /// fifth time; between, the known ones are taken as they are (one
        /// that ended is simply not there to count).
        pub fn outside(&mut self) -> &[libc::pid_t] {
            if self.looks.is_multiple_of(5) {
                self.known = self.pids();
            }
            self.looks += 1;
            &self.known
        }
    }
}

/// The running processes (not this one) with `var`=`value` in their
/// environment. Another user's can't be read and are never ours.
#[cfg(target_os = "linux")]
fn marked(var: &str, value: &str) -> Vec<libc::pid_t> {
    let mark = format!("{var}={value}");
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|e| e.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| *pid != std::process::id() as libc::pid_t)
        .filter(|pid| std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|env| env.split(|b| *b == 0).any(|v| v == mark.as_bytes())))
        .collect()
}

/// The running processes (not this one) with the argument `arg` on their
/// command line (readable for every process, whoever runs it).
#[cfg(target_os = "linux")]
fn with_arg(arg: &str) -> Vec<libc::pid_t> {
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|e| e.file_name().to_str()?.parse::<libc::pid_t>().ok())
        .filter(|pid| *pid != std::process::id() as libc::pid_t)
        .filter(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c.split(|b| *b == 0).any(|v| v == arg.as_bytes())))
        .collect()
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
    // No input for it either (see run_watched: the Deck's container launcher reads it).
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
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

/// The compiler's command, opening no window (see quiet), and on Windows
/// with Microsoft's folders for a clang-cl that didn't find them (msvc_env).
fn tool_cmd(tool: &cc::Tool) -> Command {
    #[allow(unused_mut)]
    let mut c = quiet(tool.to_command());
    #[cfg(windows)]
    for (k, v) in msvc_env::lent(tool.path()) {
        c.env(k, v);
    }
    c
}

/// Windows: the environment Microsoft's compiler is run with (INCLUDE,
/// LIB, PATH and the like, as cc finds them: the newest Build Tools and
/// Windows SDK), lent to a clang-cl whose own search for the headers
/// failed (see check_compiler).
#[cfg(windows)]
mod msvc_env {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    type Env = Vec<(OsString, OsString)>;
    static LENT: Mutex<Option<HashMap<PathBuf, Env>>> = Mutex::new(None);

    /// What Microsoft's cl would be run with; None when it isn't found or
    /// has nothing to add.
    fn of_cl() -> Option<Env> {
        #[cfg(test)]
        if let Some(e) = FOR_TEST.with(|t| t.borrow().clone()) {
            return e;
        }
        let cl = cc::windows_registry::find_tool(super::host_target(), "cl.exe")?;
        #[allow(deprecated)]
        let env: Env = cl.env().to_vec();
        env.iter().any(|(k, _)| k.eq_ignore_ascii_case("INCLUDE")).then_some(env)
    }

    #[cfg(test)]
    thread_local! {
        /// of_cl's answer for a test (Some(None): no Microsoft compiler).
        pub(super) static FOR_TEST: std::cell::RefCell<Option<Option<Env>>> = const { std::cell::RefCell::new(None) };
    }

    /// From now on `clang`'s commands get Microsoft's environment. False
    /// when there is none to lend or it already has it.
    pub(super) fn lend(clang: &Path) -> bool {
        let mut l = LENT.lock().unwrap_or_else(|e| e.into_inner());
        let map = l.get_or_insert_with(HashMap::new);
        if map.contains_key(clang) {
            return false;
        }
        match of_cl() {
            Some(env) => {
                map.insert(clang.to_path_buf(), env);
                true
            }
            None => false,
        }
    }

    pub(super) fn take_back(clang: &Path) {
        if let Some(map) = LENT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            map.remove(clang);
        }
    }

    pub(super) fn lent(tool: &Path) -> Env {
        LENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(tool).cloned()).unwrap_or_default()
    }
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
        super::marked(OWNER, owner)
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
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // A process that asks to leave may (Homeport started again after
        // an update, a game's after-play work): without it, they ended
        // with this one.
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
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

    /// No limit from now on (the last try of a file built on its own).
    pub(super) fn unlimited() {
        if let Some(j) = job() {
            unsafe {
                let info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                SetInformationJobObject(
                    j.0 as _,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
            }
        }
    }

    /// Side by side again, under the limit (after the files built on
    /// their own: a process that lives on builds more games).
    pub(super) fn restore() {
        if let Some(j) = job() {
            let l = j.1.load(std::sync::atomic::Ordering::Relaxed);
            set(j.0, l, side_by_side(l));
        }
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
/// per `per_job` bytes of memory (memory_per_job: with 2 GB a 8 GB machine
/// with 16 threads runs four).
fn default_jobs(threads: usize, total: Option<u64>, per_job: u64) -> usize {
    match total {
        Some(t) => threads.min((t / per_job.max(1)) as usize).max(1),
        None => threads.max(1),
    }
}

/// The memory counted per compiler for default_jobs. 2 GB for MSVC (its
/// files take 1 to 5 GB, see msvc_estimate), for gcc (`heavy` both) and
/// whenever the memory check is off: gcc takes far more than clang on the
/// same files and the estimates are clang's (0.4.16, a ROG Ally of 16 GB
/// with gcc 16 ran out of memory on Animal Crossing even with one file at
/// a time; 1 GB would have started 14 compilers there, not 7). clang and
/// clang-cl take far less for most files (1 MB of C 142 MB,
/// 8 MB 417 MB, see compile_estimate), and every start still passes the
/// memory check (MemGate) with the file's own estimate: 1 GB, on machines
/// of 12 GB or more (smaller ones keep 2 GB: little room beside the
/// desktop). With 2 GB a 16 GB PC with 12 threads ran 8 compilers, two
/// thirds of its CPU, with memory left over (a player's Animal Crossing
/// build at ~70% CPU).
fn memory_per_job(heavy: bool, memory_checked: bool, total: Option<u64>) -> u64 {
    if heavy || !memory_checked || total.is_none_or(|t| t < 12 * GB) { 2 * GB } else { GB }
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

#[cfg(test)]
thread_local! {
    /// Free memory as a test's build sees it on its own thread (where
    /// run_parallel watches it; the compilers' threads see the real one).
    static FREE_FOR_TEST: std::cell::Cell<Option<fn() -> u64>> = const { std::cell::Cell::new(None) };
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
        #[cfg(test)]
        if let Some(f) = FREE_FOR_TEST.with(|t| t.get()) {
            return Some(f());
        }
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
                "#!/bin/sh\ncase \" $* \" in *\" -E \"*) exec {c} \"$@\";; *\" -c \"*) echo x >> {here}; exec setsid -w sh -c 'sleep 60; exec \"$0\" \"$@\"' {c} \"$@\";; esac\nexec {c} \"$@\"\n",
                c = clang.display(),
                here = dir.join("here.txt").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = "x86_64-unknown-linux-gnu";
        let tool = cc::Build::new().compiler(&slow).target(target).host(target).opt_level(2).cargo_metadata(false).get_compiler();
        // As in a player's Sword log (0.4.7 Deck, Windows PC): 35 files,
        // swrc_glue.c among them, "0-1 s of compiler time, 300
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
        // Once a file was too slow here, files of its size are the PC's:
        // each of this machine's compilers tried one at most (0.4.11: 524
        // of 529 files sat 5 minutes here first).
        let here = std::fs::read_to_string(dir.join("here.txt")).unwrap_or_default().lines().count();
        let local = std::thread::available_parallelism().map_or(4, |n| n.get()).max(2) / 2;
        assert!(here <= local, "{here} files tried here, {local} compilers here");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The compile's mark is on its command line too (a build container
    /// that doesn't pass the environment on still shows the compiler's
    /// processes, so its time is seen), only for a compile to an object.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_compile_mark_is_on_the_command_line() {
        let mut c = Command::new("cc");
        c.args(["-O2", "-c", "swrc_funcs_1.c"]);
        assert!(cc_run::takes_mark(&c));
        let mut e = Command::new("cc");
        e.args(["-O2", "-E", "-o", "a.i", "swrc_funcs_1.c"]);
        assert!(!cc_run::takes_mark(&e));
        let mut pc = Command::new("clang");
        pc.args(["-O2", "-c", "-x", "cpp-output", "-o", "job.o", "job.i"]);
        assert!(!cc_run::takes_mark(&pc));
        let mut sh = Command::new("sh");
        sh.args(["-c", "exit 1"]);
        assert!(!cc_run::takes_mark(&sh), "a shell's -c");
        let m = cc_run::with_mark_arg(&c, "-D__SWRC_CC_RUN=1-2");
        assert_eq!(m.get_args().map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>(), ["-O2", "-c", "-D__SWRC_CC_RUN=1-2", "swrc_funcs_1.c"], "the file stays last");
        let mark = cc_run::Seen::new("swrc_kat_mark_probe.c").mark;
        let mut child = Command::new("sh")
            .args(["-c", "sleep 5", "sh", &cc_run::mark_arg(&mark), "swrc_kat_mark_probe.c"])
            .env_clear()
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let seen = cc_run::Seen::for_mark("swrc_kat_mark_probe.c", &mark);
        assert!(seen.pids().contains(&(child.id() as libc::pid_t)), "found by its command line, without its environment");
        let _ = child.kill();
        let _ = child.wait();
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
    fn a_compiler_is_stopped_when_memory_stays_full() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let critical = GB / 2;
        let mut v = Valve::default();
        // Plenty free, or unknown: nothing.
        assert!(!v.step(at(0), Some(8 * GB), critical, 7, false));
        assert!(!v.step(at(500), None, critical, 7, false));
        // Full, but only for a moment (a compiler ended and gave it back).
        assert!(!v.step(at(1000), Some(100 * MB), critical, 7, false));
        assert!(!v.step(at(2000), Some(100 * MB), critical, 7, false));
        assert!(!v.step(at(2500), Some(3 * GB), critical, 7, false));
        assert!(!v.step(at(5000), Some(100 * MB), critical, 7, false));
        // Full for three seconds: the one started last is stopped...
        assert!(!v.step(at(7500), Some(100 * MB), critical, 7, false));
        assert!(v.step(at(8000), Some(100 * MB), critical, 7, false));
        // ...and the next only 15 s later, should it still be full.
        assert!(!v.step(at(9000), Some(100 * MB), critical, 6, false));
        assert!(!v.step(at(22_000), Some(0), critical, 6, false));
        assert!(v.step(at(23_000), Some(0), critical, 6, false));
        // The last compiler is not stopped where `lone` doesn't let it (on
        // Windows, or at no optimisation): the build goes on.
        assert!(!v.step(at(60_000), Some(0), critical, 1, false));
        assert!(!v.step(at(90_000), Some(0), critical, 0, false));
        assert!(!v.step(at(95_000), Some(0), critical, 0, true));
        // Where it does (Linux): after five seconds of full memory, so it
        // is built again lighter before the system's guard acts.
        let mut v = Valve::default();
        assert!(!v.step(at(0), Some(100 * MB), critical, 1, true));
        assert!(!v.step(at(3000), Some(100 * MB), critical, 1, true));
        assert!(!v.step(at(4500), Some(100 * MB), critical, 1, true));
        assert!(v.step(at(5000), Some(100 * MB), critical, 1, true));
        // A moment of room starts the count again.
        let mut v = Valve::default();
        assert!(!v.step(at(0), Some(100 * MB), critical, 1, true));
        assert!(!v.step(at(4000), Some(GB), critical, 1, true));
        assert!(!v.step(at(8000), Some(100 * MB), critical, 1, true));
        assert!(v.step(at(13_000), Some(100 * MB), critical, 1, true));
    }

    /// A compile too big for this machine's memory whatever else runs is
    /// told from one that may only have lacked room beside the others.
    #[test]
    fn a_file_too_big_for_memory_is_told_from_one_short_of_room() {
        assert!(is_lightest(&["-std=c11", "-O2", "-c", "-O0"]));
        assert!(is_lightest(&["/nologo", "/O2", "/c", "/Od"]));
        assert!(!is_lightest(&["-std=c11", "-w", "-O2", "-c"]));
        assert!(!is_lightest(&["-std=c11", "-O1", "-DSWRC_NO_FORCE_INLINE"]));
        assert!(!is_lightest(&["/nologo", "/O1", "/c"]));
        let gcc = "cc1: out of memory allocating 65536 bytes after a total of 9212534784 bytes";
        // Stopped by the valve alone: whatever the rest.
        assert!(too_big_for_memory(TOO_BIG_ALONE, false, false).is_some());
        // Out of the memory one compiler may take: only when there is such a limit.
        assert!(too_big_for_memory(gcc, true, false).is_some());
        assert!(too_big_for_memory("LLVM ERROR: out of memory\nAllocation failed", true, false).is_some());
        assert!(too_big_for_memory("terminate called after throwing an instance of 'std::bad_alloc'", true, true).is_some());
        assert!(too_big_for_memory(gcc, false, false).is_none());
        // Killed from outside: only with no other compiler beside it.
        let killed = "the compiler stopped without a message (signal: 9 (SIGKILL)): probably out of memory";
        assert!(too_big_for_memory(killed, false, true).is_some());
        assert!(too_big_for_memory("gcc: fatal error: Killed signal terminated program cc1", false, true).is_some());
        assert!(too_big_for_memory(killed, true, false).is_none());
        // Errors in the code, the valve's ordinary stop: not this.
        assert!(too_big_for_memory("a.c:1:1: error: nope", true, true).is_none());
        assert!(too_big_for_memory(STOPPED_FOR_MEMORY, true, true).is_none());
        // The memory one compiler may take: what is free less the margin, at least 2 GB.
        assert_eq!(cap_for(11 * GB, 2 * GB), 9 * GB);
        assert_eq!(cap_for(3 * GB, 2 * GB), 2 * GB);
        assert_eq!(cap_for(0, 2 * GB), 2 * GB);
    }

    /// The files that were too big for memory here start lighter in the
    /// next builds of the same files on a machine no bigger.
    #[test]
    fn files_too_big_for_memory_are_remembered() {
        let dir = std::env::temp_dir().join(format!("swrc-memlight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let t16 = Some(15 * GB + 800 * MB);
        assert!(read_memory_light(&dir, t16).is_empty());
        remember_memory_light(&dir, "swrc_funcs_41.c", 17_000_000, LightLevel::Light, t16);
        remember_memory_light(&dir, "swrc_funcs_502.c", 80_000_000, LightLevel::Light, t16);
        // Lighter again: the line is replaced, not added.
        remember_memory_light(&dir, "swrc_funcs_502.c", 80_000_000, LightLevel::None, t16);
        let m = read_memory_light(&dir, t16);
        assert_eq!(m.len(), 2);
        assert_eq!(m["swrc_funcs_41.c"], (LightLevel::Light, 17_000_000));
        assert_eq!(m["swrc_funcs_502.c"], (LightLevel::None, 80_000_000));
        // A smaller machine too; a bigger one (more memory put in) starts over.
        assert_eq!(read_memory_light(&dir, Some(8 * GB)).len(), 2);
        assert!(read_memory_light(&dir, Some(32 * GB)).is_empty());
        // Unknown memory, or lines it can't read.
        assert_eq!(read_memory_light(&dir, None).len(), 2);
        assert!(parse_memory_light("a.c\tO3\t1\t2\nb.c\tO1\nc.c\tO1\tx\t5\n", None).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn memory_that_was_short_is_remembered() {
        use std::time::Duration;
        // A 16 GB machine keeps 2 GB: short under 1 GB, critical under 0.5 GB.
        let p = Pressure::new(memory_margin(Some(15 * GB)));
        assert_eq!((p.short, p.critical), (GB, GB / 2));
        // A 64 GB one keeps 6.4 GB.
        assert_eq!(Pressure::new(memory_margin(Some(64 * GB))).critical, 64 * GB / 40);
        let before = std::time::Instant::now();
        assert!(!p.short_since(before) && p.lowest().is_none() && !p.failed());
        p.sample(None);
        p.sample(Some(6 * GB));
        assert!(!p.short_since(before));
        assert_eq!(p.lowest(), Some(6 * GB));
        std::thread::sleep(Duration::from_millis(20));
        p.sample(Some(300 * MB));
        p.sample(Some(5 * GB));
        assert!(p.short_since(before));
        assert_eq!(p.lowest(), Some(300 * MB));
        assert_eq!(p.lowest_words(), "0.3 GB free at the least");
        // A compile started after memory came back wasn't touched by it.
        std::thread::sleep(Duration::from_millis(20));
        assert!(!p.short_since(std::time::Instant::now()));
        // The words Homeport's window reads as "out of memory".
        let said = ran_out_of_memory_words("compiling", p.lowest(), Some(15 * GB));
        assert!(said.starts_with("The computer ran out of memory while compiling (free memory fell to 0.3 GB of 15.0 GB)"), "{said}");
    }

    #[test]
    fn a_build_out_of_memory_starts_the_next_with_fewer() {
        let dir = std::env::temp_dir().join(format!("swrc-lowmem-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read_low_memory_jobs(&dir), None);
        write_low_memory_jobs(&dir, 3, false);
        assert_eq!(read_low_memory_jobs(&dir), Some(3));
        write_low_memory_jobs(&dir, 0, true);
        assert_eq!(read_low_memory_jobs(&dir), Some(1));
        assert_eq!(std::fs::read_to_string(dir.join(LOW_MEMORY_FILE)).unwrap(), "1 failed\n");
        std::fs::write(dir.join(LOW_MEMORY_FILE), "many\n").unwrap();
        assert_eq!(read_low_memory_jobs(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_kill_is_told_from_an_error() {
        let run = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            run_limited(c, None).unwrap().unwrap()
        };
        // Killed with a line of the launcher's own before it (a container's
        // tools), killed in silence, and 137 passed on by a launcher.
        for script in ["echo 'Error: something the container said' >&2; kill -9 $$", "kill -9 $$", "echo x; exit 137"] {
            let (ok, out) = run(script);
            assert!(!ok && out.contains("probably out of memory"), "{script}: {out}");
        }
        // An error in the code stays what it is.
        let (ok, out) = run("echo 'a.c:1:1: error: nope' >&2; exit 1");
        assert!(!ok && !out.contains("out of memory"), "{out}");
        // Stopped by the valve: said so, and its group with it.
        let stop = std::sync::atomic::AtomicBool::new(false);
        let t = std::time::Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(600));
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let mut c = Command::new("sh");
            c.args(["-c", "sleep 60 & wait"]);
            run_watched(c, None, Some(&stop))
        });
        assert!(stopped_for_memory(&r), "{r:?}");
        assert!(t.elapsed() < std::time::Duration::from_secs(20), "{:?}", t.elapsed());
    }

    /// The Steam Deck's build container, as far as stopping goes: the
    /// compiler runs in another session, no child of the launcher and in
    /// no process group of ours, and ignores being asked nicely once.
    /// Stopped for memory or at its time limit, nothing of the compile is
    /// left running, and the call is back only when it is gone. What only
    /// carries the compile's mark (the container's keeper, when this
    /// compile started the container) is left alone.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_stopped_compile_leaves_nothing_running_outside_its_group() {
        let id = format!("deckkill-{}", std::process::id());
        let left = |which: &str| marked("SWRC_TEST_COMPILE", &format!("{id}-{which}")).len();
        // sh <launcher> <file>: the launcher stays (as `distrobox enter`
        // does) while the "compiler" (`before`; tail ... <file>) and the
        // "keeper" (no file on its command line) run detached from it.
        let cmd = |which: &str, before: &str| {
            let mut c = Command::new("sh");
            let script = format!(
                "setsid sh -c '{before} exec tail -f /dev/null \"$1\"' cc \"$1\" > /dev/null 2>&1 < /dev/null &\nsetsid tail -f /dev/null > /dev/null 2>&1 < /dev/null &\nsleep 300"
            );
            c.args(["-c", &script, "launcher", &format!("{id}-{which}.c")]);
            c.env("SWRC_TEST_COMPILE", format!("{id}-{which}"));
            c
        };
        let end = |which: &str| {
            for pid in marked("SWRC_TEST_COMPILE", &format!("{id}-{which}")) {
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        };
        // Stopped to free memory.
        let stop = std::sync::atomic::AtomicBool::new(false);
        let t = std::time::Instant::now();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(800));
                assert!(left("mem") >= 3, "the test's compiler didn't start");
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            run_watched(cmd("mem", ""), None, Some(&stop))
        });
        assert!(stopped_for_memory(&r), "{r:?}");
        assert_eq!(left("mem"), 1, "only the keeper stays");
        assert!(t.elapsed() < std::time::Duration::from_secs(4), "{:?}", t.elapsed());
        end("mem");
        // Past its limit, and deaf to TERM: killed.
        let t = std::time::Instant::now();
        // (Doing nothing for its whole limit: it fails, not built again.)
        let r = run_limited(cmd("limit", "trap \"\" TERM;"), Some(Limit::wall(std::time::Duration::from_secs(1))));
        assert!(matches!(&r, Ok(Some((false, t))) if t.contains("did nothing")), "{r:?}");
        assert_eq!(left("limit"), 1);
        assert!(t.elapsed() < std::time::Duration::from_secs(12), "{:?}", t.elapsed());
        end("limit");
        // Another compile of the same build is left alone.
        let mut other = cmd("other", "").spawn().unwrap();
        let r = run_limited(cmd("limit2", ""), Some(Limit::wall(std::time::Duration::from_secs(1))));
        assert!(matches!(&r, Ok(Some((false, t))) if t.contains("did nothing")), "{r:?}");
        assert!(left("other") >= 3 && left("limit2") == 1);
        end("other");
        end("limit2");
        let _ = other.wait();
    }

    /// The time of a compiler that runs outside the launcher's process
    /// group (the Steam Deck's container) is seen: it read as "1 s" there
    /// and every file was judged by the clock.
    #[test]
    #[cfg(target_os = "linux")]
    fn compiler_time_outside_the_group_is_measured() {
        use std::os::unix::process::CommandExt;
        let file = format!("deckkill-time-{}.c", std::process::id());
        let mut seen = cc_run::Seen::new(&file);
        let mut c = Command::new("sh");
        c.args(["-c", "setsid sh -c 'while :; do :; done' cc \"$1\" > /dev/null 2>&1 < /dev/null & sleep 300", "launcher", &file]);
        c.env(cc_run::RUN, &seen.mark).process_group(0);
        let mut child = c.spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let enough = |t: Option<std::time::Duration>| t.is_some_and(|t| t >= std::time::Duration::from_millis(300));
        let mut t = cpu_time(&child, &mut seen);
        while !enough(t) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
            t = cpu_time(&child, &mut seen);
        }
        stop_tree(&mut child, &seen);
        assert!(enough(t), "{t:?}");
        assert!(seen.pids().is_empty());
    }

    /// Windows: a compiler driver's second process is stopped with it
    /// (only the first was; the second went on with its memory).
    #[test]
    #[cfg(windows)]
    fn a_stopped_compile_takes_its_second_process_with_it() {
        let mark = std::env::temp_dir().join(format!("swrc-deckkill-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&mark);
        // The "driver" (cmd) waits for the "compiler" (powershell), which
        // would write the file after six seconds.
        let mut c = Command::new("cmd");
        c.args(["/c", "powershell", "-NoProfile", "-Command"]).arg(format!("Start-Sleep 6; Set-Content -LiteralPath '{}' x", mark.display()));
        let r = run_limited(c, Some(Limit::wall(std::time::Duration::from_secs(2))));
        // (Stopped as too slow, or as doing nothing: cmd's own time is all
        // that is seen of it.)
        assert!(matches!(&r, Ok(None)) || matches!(&r, Ok(Some((false, t))) if t.contains("did nothing")), "{r:?}");
        std::thread::sleep(std::time::Duration::from_secs(8));
        assert!(!mark.exists(), "the second process went on after the stop");
    }

    #[test]
    fn a_crash_is_logged_with_what_the_compiler_said() {
        let out = "PLEASE submit a bug report to https://github.com/llvm/llvm-project/issues/ and include the crash backtrace.\nStack dump:\n0.\tProgram arguments: clang -O1 -c x.c\n1.\t<eof> parser at end of file\n2.\tCode generation\n3.\tRunning pass 'Function Pass Manager' on module 'x.c'.\n4.\tRunning pass 'Machine Instruction Scheduler' on function '@swrc_f_1'\n #0 0x00007f llvm::sys::PrintStackTrace\n #1 0x00007f abort\nclang: error: clang frontend command failed with exit code 139 (use -v to see invocation)\nclang: note: diagnostic msg: /tmp/x-1.c\nclang: note: diagnostic msg: /tmp/x-1.sh\n";
        let said = compiler_said(out, Some("exit status: 1"));
        assert!(said.starts_with("exit status: 1; it said: "), "{said}");
        assert!(said.contains("Machine Instruction Scheduler") && said.contains("exit code 139") && said.contains("x-1.sh"), "{said}");
        assert!(!said.contains("PrintStackTrace"), "{said}");
        // Killed, or nothing at all: said as it is.
        let said = compiler_said("the compiler stopped without a message (exit status: 137): probably out of memory", Some("exit status: 137"));
        assert!(said.starts_with("exit status: 137; it said: the compiler stopped without a message"), "{said}");
        assert_eq!(compiler_said("\n \n", None), "end unknown; it said: nothing");
        // A long line is cut, the log stays readable.
        assert!(compiler_said(&"x".repeat(5000), Some("signal: 11 (SIGSEGV)")).len() < 300);
    }

    /// A compiler for the memory tests: clang, but a file named in `plan`
    /// ("<file> <times> <how>" a line: kill, ice = an internal compiler
    /// error, mute = only the file's name, or fail = a launcher's error
    /// after two seconds) goes wrong its first <times> compiles, and every
    /// compile takes `sleep` seconds first. Each compile is a line in calls.log.
    #[cfg(unix)]
    fn memory_test_compiler(dir: &Path, clang: &Path, sleep: u32, plan: &str) -> cc::Tool {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(dir.join("plan.txt"), plan).unwrap();
        let cc = bin.join("clang");
        std::fs::write(
            &cc,
            format!(
                "#!/bin/sh\ncase \" $* \" in *\" -c \"*) ;; *) exec {c} \"$@\";; esac\nfor a; do f=$a; done\necho \"$f\" >> calls.log\necho \"$f $*\" >> args.log\nn=$(grep -c \"^$f\\$\" calls.log)\nwhile read name times how; do\n  if [ \"$name\" = \"$f\" ] && [ \"$n\" -le \"$times\" ]; then\n    if [ \"$how\" = oom ]; then echo 'cc1: out of memory allocating 65536 bytes after a total of 9212534784 bytes' >&2; exit 1; fi\n    if [ \"$how\" = slow ]; then sleep 30; exec {c} \"$@\"; fi\n    if [ \"$how\" = ice ]; then echo \"$f: internal compiler error: in something\" >&2; exit 1; fi\n    if [ \"$how\" = mute ]; then echo \"$f\"; exit 1; fi\n    if [ \"$how\" = kill ]; then echo 'Error: something the container said' >&2; kill -9 $$; fi\n    sleep 2; echo 'Error: crun: the container could not start it' >&2; exit 1\n  fi\ndone < plan.txt\nsleep {sleep}\nexec {c} \"$@\"\n",
                c = clang.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = "x86_64-unknown-linux-gnu";
        cc::Build::new().compiler(&cc).target(target).host(target).opt_level(2).cargo_metadata(false).get_compiler()
    }

    #[cfg(unix)]
    fn calls(dir: &Path, file: &str) -> usize {
        std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default().lines().filter(|l| *l == file).count()
    }

    /// Memory fills up under the compilers (a Steam Deck, Animal Crossing
    /// 3.0.3, game stats of 0.4.9: free memory at 0, the build failed
    /// after 295 minutes): one compiler is stopped, its file waits and is
    /// built when memory is back, and the build ends well.
    #[test]
    #[cfg(unix)]
    fn a_build_that_fills_memory_stops_a_compiler_and_goes_on() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        if memory_status().is_none_or(|m| m.1 < 6 * GB) || std::thread::available_parallelism().map_or(1, |n| n.get()) < 2 {
            eprintln!("too little memory free or one core: only one compiler at a time here: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("swrc-valve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = memory_test_compiler(&dir, &clang, 5, "");
        let sources: Vec<String> = (0..4).map(|i| format!("swrc_funcs_{i}.c")).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        // Full for the first seven seconds of this build, then free again.
        static T0: OnceLock<std::time::Instant> = OnceLock::new();
        T0.get_or_init(std::time::Instant::now);
        FREE_FOR_TEST.with(|f| f.set(Some(|| if T0.get().unwrap().elapsed() < std::time::Duration::from_secs(7) { 100 * MB } else { 12 * GB })));
        let r = run_parallel(&tool, &dir, &sources, &["-std=c11", "-w", "-O2", "-c", "-fPIC"], None, &|_| {}, &mut |_, _, _| {});
        FREE_FOR_TEST.with(|f| f.set(None));
        r.unwrap();
        for s in &sources {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        // One was stopped (after 3 s of full memory) and compiled again.
        let all: usize = sources.iter().map(|s| calls(&dir, s)).sum();
        assert_eq!(all, sources.len() + 1, "{}", std::fs::read_to_string(dir.join("calls.log")).unwrap());
        // Built at the optimisation asked for, and nothing left for the next build.
        assert!(!dir.join(LIGHT_LIST).exists() && !dir.join(LOW_MEMORY_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Compilers that the system kills, or that fail with some launcher's
    /// words while memory is short, don't fail the build: their files are
    /// built again alone at the end, with the optimisation asked for. An
    /// error in the code is still a compiler error, not "out of memory".
    #[test]
    #[cfg(unix)]
    fn compilers_lost_to_low_memory_are_run_again_alone() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-lowmem-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = memory_test_compiler(&dir, &clang, 0, "kill.c 1 kill\nbox.c 1 fail\n");
        let sources: Vec<String> = ["a.c", "kill.c", "box.c", "wrong.c", "b.c"].iter().map(|s| s.to_string()).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        std::fs::write(dir.join("wrong.c"), "int w(int a) { return b; }\n").unwrap();
        // Short of memory (not full: no compiler is stopped) for six seconds.
        static T0: OnceLock<std::time::Instant> = OnceLock::new();
        T0.get_or_init(std::time::Instant::now);
        FREE_FOR_TEST.with(|f| f.set(Some(|| if T0.get().unwrap().elapsed() < std::time::Duration::from_secs(6) { mem_gate().margin * 3 / 8 } else { 12 * GB })));
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        let e = run_parallel(&tool, &dir, &sources, &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap_err().to_string();
        assert!(e.contains("undeclared identifier 'b'") && !e.contains("out of memory") && !e.contains("crun"), "{e}");
        for s in ["a.c", "kill.c", "box.c", "b.c"] {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        // Each lost one compiled twice; the wrong one at most twice (when
        // memory was seen short at its first try).
        assert_eq!((calls(&dir, "kill.c"), calls(&dir, "box.c"), calls(&dir, "a.c")), (2, 2, 1));
        assert!((1..=2).contains(&calls(&dir, "wrong.c")));
        // Killed beside the others: built again with the optimisation asked
        // for. (Killed with no other compiler running, it would have been
        // too big for memory that way: lighter, and remembered.)
        let lighter = read_light_list(&dir);
        assert!(lighter.iter().all(|f| f.src == "kill.c" && f.level == LightLevel::Light), "{lighter:?}");
        assert!(!dir.join(LOW_MEMORY_FILE).exists());
        std::fs::write(dir.join("wrong.c"), "int w(int a) { return a; }\n").unwrap();
        run_parallel(&tool, &dir, &["wrong.c".to_string()], &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap();
        FREE_FOR_TEST.with(|f| f.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file too big for this machine's memory at full optimisation, with
    /// nothing else compiling (0.4.16: a ROG Ally of 16 GB, gcc 16, Animal
    /// Crossing; one file at -O2 took memory to 0.0 GB free and the Prepare
    /// ended), doesn't end the build: past the memory one compiler may take
    /// (gcc's own message under the limit), it is built lighter on its own
    /// after the others, and the next build here starts it lighter at once.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_file_past_the_memory_one_compiler_may_take_is_built_lighter() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = memory_test_compiler(&dir, &clang, 0, "big.c 1 oom\n");
        let sources: Vec<String> = ["a.c", "big.c", "b.c"].iter().map(|s| s.to_string()).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        assert!(compiler_cap(&tool, mem_gate()).is_some(), "no memory limit for the compilers here");
        run_parallel(&tool, &dir, &sources, &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap();
        for s in &sources {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        // Once as asked, once lighter; the others once as asked.
        assert_eq!((calls(&dir, "big.c"), calls(&dir, "a.c"), calls(&dir, "b.c")), (2, 1, 1));
        let args = std::fs::read_to_string(dir.join("args.log")).unwrap();
        let big: Vec<&str> = args.lines().filter(|l| l.starts_with("big.c ")).collect();
        assert!(big[1].contains(" -O1 ") && big[1].contains("-DSWRC_NO_FORCE_INLINE"), "{args}");
        assert_eq!(read_light_list(&dir), vec![LightFile { src: "big.c".into(), level: LightLevel::Light }]);
        assert_eq!(read_memory_light(&dir, mem_gate().total).get("big.c").map(|m| m.0), Some(LightLevel::Light));
        // The next build of it here: lighter from the start, nothing lost first.
        std::fs::remove_file(dir.join("big.o")).unwrap();
        run_parallel(&tool, &dir, &["big.c".to_string()], &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap();
        let args = std::fs::read_to_string(dir.join("args.log")).unwrap();
        let big: Vec<&str> = args.lines().filter(|l| l.starts_with("big.c ")).collect();
        assert_eq!(big.len(), 3, "{args}");
        assert!(big[2].contains(" -O1 "), "{args}");
        assert_eq!(read_light_list(&dir), vec![LightFile { src: "big.c".into(), level: LightLevel::Light }]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The only compiler running is stopped when memory stays full (where
    /// it would otherwise run until the system's guard ends something,
    /// maybe Homeport), and its file is built lighter after the others.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_only_compiler_is_stopped_when_memory_stays_full() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-lone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Its first try takes 30 s; memory is full for the first 9 s.
        let tool = memory_test_compiler(&dir, &clang, 0, "huge.c 1 slow\n");
        std::fs::write(dir.join("huge.c"), "int h(int a) { return a * 3; }\n").unwrap();
        static T0: OnceLock<std::time::Instant> = OnceLock::new();
        T0.get_or_init(std::time::Instant::now);
        FREE_FOR_TEST.with(|f| f.set(Some(|| if T0.get().unwrap().elapsed() < std::time::Duration::from_secs(9) { 100 * MB } else { 12 * GB })));
        let t = std::time::Instant::now();
        let r = run_parallel(&tool, &dir, &["huge.c".to_string()], &["-std=c11", "-w", "-O2", "-c", "-fPIC"], None, &|_| {}, &mut |_, _, _| {});
        FREE_FOR_TEST.with(|f| f.set(None));
        r.unwrap();
        assert!(t.elapsed() < std::time::Duration::from_secs(25), "{:?}", t.elapsed());
        assert_eq!(&std::fs::read(dir.join("huge.o")).unwrap()[..4], b"\x7fELF");
        assert_eq!(calls(&dir, "huge.c"), 2);
        assert_eq!(read_light_list(&dir), vec![LightFile { src: "huge.c".into(), level: LightLevel::Light }]);
        assert_eq!(read_memory_light(&dir, mem_gate().total).get("huge.c").map(|m| m.0), Some(LightLevel::Light));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An error a linked PC's compiler gives about the code sends the file
    /// back to this machine's compiler (0.4.11: a Steam Deck's clang 18
    /// headers, preprocessed there, were refused by the PC's newer clang);
    /// a crash or running out of memory there goes through the usual retries.
    #[test]
    fn a_pc_code_error_is_compiled_here() {
        assert!(pc_code_error("In file included from swrc_glue.c:204:\nmmintrin.h:531:12: error: invalid conversion between vector type '__m64' (vector of 1 'long long' value) and integer type 'int' of different size"));
        assert!(pc_code_error("swrc_funcs_3.c:10:5: error: use of undeclared identifier 'b'"));
        assert!(!pc_code_error("clang: error: unable to execute command: Killed\nLLVM ERROR: out of memory"));
        assert!(!pc_code_error("PLEASE submit a bug report to https://x\nswrc_funcs_3.c:1:1: error: x"));
        assert!(!pc_code_error(STOPPED_FOR_MEMORY));
        assert!(!pc_code_error("Container homeport-build is not running."));
    }

    /// What isn't about the code is tried again: once in the queue (the
    /// compiler started by itself first, which brings a stopped build
    /// container back), then alone; a third failure is the build's.
    #[test]
    #[cfg(unix)]
    fn a_launcher_that_fails_is_tried_again() {
        assert!(not_the_code("Error: unable to start container \"homeport-build\": container state improper"));
        assert!(not_the_code("Container homeport-build is not running.\nStarting container..."));
        assert!(not_the_code("An error creating the exec session; the container is stopped"));
        assert!(!not_the_code("swrc_funcs_3.c:10:5: error: use of undeclared identifier 'b'"));
        assert!(!not_the_code("swrc_funcs_3.c(10): error C2065: 'b': undeclared identifier"));
        assert!(!not_the_code("clang: error: unable to execute command: Killed"));
        assert!(!not_the_code("PLEASE submit a bug report to https://x and include the crash backtrace"));
        assert!(!not_the_code("LLVM ERROR: out of memory"));
        assert!(!not_the_code("the compiler stopped without a message (signal: 9): probably out of memory"));
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        for (times, calls_then) in [(1, 2), (2, 3), (5, 5)] {
            let dir = std::env::temp_dir().join(format!("swrc-launcher-{}-{times}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let tool = memory_test_compiler(&dir, &clang, 0, &format!("box.c {times} fail\n"));
            let sources: Vec<String> = ["a.c", "box.c", "b.c"].iter().map(|s| s.to_string()).collect();
            for (i, s) in sources.iter().enumerate() {
                std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
            }
            let r = run_parallel(&tool, &dir, &sources, &flags, None, &|_| {}, &mut |_, _, _| {});
            assert_eq!(calls(&dir, "box.c"), calls_then, "{times} failures");
            if times < 5 {
                r.unwrap();
                assert_eq!(&std::fs::read(dir.join("box.c").with_extension("o")).unwrap()[..4], b"\x7fELF");
                assert!(!dir.join(LIGHT_LIST).exists(), "built lighter after {times} launcher failures");
            } else {
                // The queue, the queue again, then alone: as asked, lighter, none.
                let e = r.unwrap_err().to_string();
                assert!(e.contains("crun") && !e.contains("out of memory"), "{e}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The pieces of a giant granule (Animal Crossing 3.0.3 has 66) start
    /// with lighter optimisation on Linux too, clang without its register
    /// coalescer; other files keep what was asked for.
    #[test]
    #[cfg(unix)]
    fn split_pieces_start_light_on_linux() {
        use std::os::unix::fs::PermissionsExt;
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cc = bin.join("clang");
        std::fs::write(&cc, format!("#!/bin/sh\ncase \" $* \" in *\" -c \"*) echo \"$*\" >> args.log;; esac\nexec {} \"$@\"\n", clang.display())).unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = "x86_64-unknown-linux-gnu";
        let tool = cc::Build::new().compiler(&cc).target(target).host(target).opt_level(2).cargo_metadata(false).get_compiler();
        std::fs::write(dir.join("swrc_funcs_1_p2.c"), format!("{SPLIT_MARK}\nint a(int x) {{ return x + 1; }}\n")).unwrap();
        std::fs::write(dir.join("swrc_funcs_2.c"), "int b(int x) { return x + 2; }\n").unwrap();
        let sources = ["swrc_funcs_1_p2.c".to_string(), "swrc_funcs_2.c".to_string()];
        run_parallel(&tool, &dir, &sources, &["-std=c11", "-w", "-O2", "-c", "-fPIC"], None, &|_| {}, &mut |_, _, _| {}).unwrap();
        let said = std::fs::read_to_string(dir.join("args.log")).unwrap();
        let line = |f: &str| said.lines().find(|l| l.ends_with(f)).unwrap_or_else(|| panic!("{f} not compiled: {said}")).to_string();
        let piece = line("swrc_funcs_1_p2.c");
        // (The last -O counts: cc's own comes first.)
        assert!(piece.rfind(" -O1 ") > piece.rfind(" -O2 ") && piece.contains("-mllvm -join-liveintervals=false") && piece.contains("-DSWRC_NO_FORCE_INLINE"), "{piece}");
        let plain = line("swrc_funcs_2.c");
        assert!(plain.contains(" -O2 ") && !plain.contains(" -O1 ") && !plain.contains("-mllvm"), "{plain}");
        for s in &sources {
            assert_eq!(&std::fs::read(dir.join(s).with_extension("o")).unwrap()[..4], b"\x7fELF", "{s}");
        }
        // Not in the list of files a busy machine left lighter: it is how they are built.
        assert!(!dir.join(LIGHT_LIST).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file whose compiler is killed every time, alone too: the build
    /// fails as out of memory (not "compiler failed"), the next build of
    /// it starts with fewer compilers, and one that ends well forgets that.
    #[test]
    #[cfg(unix)]
    fn out_of_memory_to_the_end_is_said_and_remembered() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-oom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The first try, then alone: as asked, lighter, without optimisation.
        let tool = memory_test_compiler(&dir, &clang, 0, "kill.c 4 kill\n");
        let sources: Vec<String> = ["a.c", "kill.c"].iter().map(|s| s.to_string()).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        let e = run_parallel(&tool, &dir, &sources, &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap_err().to_string();
        assert!(e.starts_with(&format!("C build failed: {RAN_OUT_OF_MEMORY}compiling")), "{e}");
        assert_eq!(calls(&dir, "kill.c"), 4);
        assert!(read_low_memory_jobs(&dir).is_some_and(|n| n >= 1));
        assert!(std::fs::read_to_string(dir.join(LOW_MEMORY_FILE)).unwrap().contains(LOW_MEMORY_FAILED));
        // Pressed Prepare again: only the lost file is compiled, and it works.
        run_parallel(&tool, &dir, &["kill.c".to_string()], &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap();
        assert_eq!(read_low_memory_jobs(&dir), None);
        assert_eq!(&std::fs::read(dir.join("kill.c").with_extension("o")).unwrap()[..4], b"\x7fELF");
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

    /// A compiler that uses no processor time isn't built again lighter: it
    /// is left to finish (0.4.15, a Steam Deck: swrc_glue.c went lighter,
    /// then to -O0, at "1 s of compiler time"); stopped by the system, it
    /// fails with the reason; it is given no input.
    #[test]
    #[cfg(target_os = "linux")]
    fn an_idle_compiler_is_left_to_finish_and_a_stopped_one_fails() {
        let dir = std::env::temp_dir().join(format!("swrc-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Waits 3 s (no compiler time), then writes its object: past the
        // 1 s limit, within the 4 s on the clock without a sign of life.
        let mut c = Command::new("sh");
        c.current_dir(&dir).args(["-c", "sleep 3; echo x > idle.o", "cc", "idle.c"]);
        let r = run_limited(c, Some(Limit::cpu(std::time::Duration::from_secs(1))));
        assert!(matches!(&r, Ok(Some((true, _)))), "{r:?}");
        // Stopped (as podman exec was by a read of the terminal): fails.
        let t = std::time::Instant::now();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let mut c = Command::new("sh");
        c.current_dir(&dir).args(["-c", "kill -STOP $$; echo x > stopped.o", "cc", "stopped.c"]);
        let r = run_watched(c, Some(Limit::cpu(std::time::Duration::from_secs(60))), Some(&stop));
        assert!(matches!(&r, Ok(Some((false, t))) if t.contains("stopped by the system")), "{r:?}");
        assert!(t.elapsed() < std::time::Duration::from_secs(30), "{:?}", t.elapsed());
        assert!(!dir.join("stopped.o").exists());
        // No input: what reads it reads nothing at once.
        let mut c = Command::new("sh");
        c.current_dir(&dir).args(["-c", "if read x; then echo had-input; else echo no-input; fi", "cc", "input.c"]);
        let r = run_limited(c, Some(Limit::cpu(std::time::Duration::from_secs(60))));
        assert!(matches!(&r, Ok(Some((true, t))) if t.contains("no-input")), "{r:?}");
        let _ = std::fs::remove_dir_all(&dir);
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
        #[cfg(target_os = "linux")]
        let mut seen = cc_run::Seen::new("");
        #[cfg(not(target_os = "linux"))]
        let mut seen = Seen::default();
        let mut t = cpu_time(&child, &mut seen);
        while !enough(t) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(100));
            t = cpu_time(&child, &mut seen);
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
        assert!(s.starts_with("2 files built with lighter optimisation (the game works; rebuilding later when the machine is idle can make it a little faster): "), "{s}");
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
        for portable in [false, true] {
            assert_eq!(compiler_box_choice(true, false, false, false, true, portable), CompilerBoxChoice::UseBox);
            assert_eq!(compiler_box_choice(true, true, false, false, true, portable), CompilerBoxChoice::KeepCompiler);
            assert_eq!(compiler_box_choice(true, false, true, false, true, portable), CompilerBoxChoice::NoBox);
            assert_eq!(compiler_box_choice(true, false, false, true, true, portable), CompilerBoxChoice::NoBox);
            assert_eq!(compiler_box_choice(false, false, false, false, true, portable), CompilerBoxChoice::NoBox);
        }
        // No distrobox (a Steam Deck's Homeport started inside Steam's
        // container; game stats, 0.4.10: "no compiler" in seconds): the
        // portable compiler, not "install a compiler".
        assert_eq!(compiler_box_choice(true, false, false, false, false, true), CompilerBoxChoice::Portable);
        assert_eq!(compiler_box_choice(true, false, false, false, false, false), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(true, true, false, false, false, true), CompilerBoxChoice::KeepCompiler);
        // A compiler the player chose, or the setup turned off: never.
        assert_eq!(compiler_box_choice(true, false, true, false, false, true), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(true, false, false, true, false, true), CompilerBoxChoice::NoBox);
        assert_eq!(compiler_box_choice(false, false, false, false, false, true), CompilerBoxChoice::NoBox);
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

    /// Luigi's Mansion 3 with Microsoft's compiler (game stats of 0.4.10):
    /// a compiler crashed beside ten others at the memory limit, its try
    /// without optimisation right then printed only the file's name and
    /// failed, and the build with it. Now that file is built on its own
    /// after the others, and the build ends well.
    #[test]
    #[cfg(unix)]
    fn a_crash_whose_second_try_says_nothing_is_built_alone() {
        let Some(clang) = crate::remote::helper_clang() else {
            eprintln!("no clang here: skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("swrc-mute-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Crashes, then (-O0, beside the others) says only its name; alone it compiles.
        let tool = memory_test_compiler(&dir, &clang, 0, "swrc_funcs_107.c 1 ice\nswrc_funcs_107.c 2 mute\n");
        let sources: Vec<String> = ["a.c", "swrc_funcs_107.c", "b.c"].iter().map(|s| s.to_string()).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(dir.join(s), format!("int f{i}(int a) {{ return a * {i}; }}\n")).unwrap();
        }
        let flags = ["-std=c11", "-w", "-O2", "-c", "-fPIC"];
        run_parallel(&tool, &dir, &sources, &flags, None, &|_| {}, &mut |_, _, _| {}).unwrap();
        assert_eq!(calls(&dir, "swrc_funcs_107.c"), 3);
        assert_eq!(&std::fs::read(dir.join("swrc_funcs_107.o")).unwrap()[..4], b"\x7fELF");
        // Built lighter, and listed as such.
        assert!(std::fs::read_to_string(dir.join(LIGHT_LIST)).unwrap().contains("swrc_funcs_107.c"));
        let _ = std::fs::remove_dir_all(&dir);
        // An error in the code is still the build's, at once: no more tries.
        let dir = std::env::temp_dir().join(format!("swrc-mute2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tool = memory_test_compiler(&dir, &clang, 0, "");
        std::fs::write(dir.join("bad.c"), "int f(int a) { return b; }\n").unwrap();
        let e = run_parallel(&tool, &dir, &["bad.c".to_string()], &["-std=c11", "-O2", "-c", "-fPIC"], None, &|_| {}, &mut |_, _, _| {}).unwrap_err().to_string();
        assert!(e.contains("undeclared identifier 'b'"), "{e}");
        assert_eq!(calls(&dir, "bad.c"), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_errors_in_the_code_fail_a_file_at_once() {
        assert!(code_error("swrc_funcs_3.c:10:5: error: use of undeclared identifier 'b'\n1 error generated."));
        assert!(code_error("swrc_funcs_3.c(10): error C2065: 'b': undeclared identifier"));
        assert!(code_error("A:\\x\\swrc_funcs_3.c(10) : error C2065: 'b': undeclared identifier"));
        // What the player's log had: the file's name and nothing else.
        assert!(!code_error("swrc_funcs_107.c\n"));
        assert!(!code_error("cl : Command line warning D9025 : overriding '/O2' with '/Od'\nswrc_funcs_107.c"));
        assert!(!code_error(""));
        // As Microsoft's compiler says them at the memory limit (measured: 5.6 GB, /O2).
        assert!(!code_error("swrc_funcs_107.c\nA:\\g\\swrc_funcs_107.c(932) : fatal error C1002: compiler is out of heap space in pass 2"));
        assert!(!code_error("swrc_funcs_3.c(1): fatal error C1060: compiler is out of heap space"));
        assert!(!code_error("swrc_funcs_3.c(77) : fatal error C1001: Internal compiler error."));
        assert!(!code_error("clang: error: unable to execute command: Killed"));
        assert!(!code_error("LLVM ERROR: out of memory"));
        assert!(!code_error("the compiler stopped without a message (exit status: 1): probably out of memory"));
        assert!(!code_error("Error: crun: the container could not start it"));
    }

    #[test]
    fn the_progress_says_what_is_compiling_while_the_count_sits_still() {
        let min = |m: u64| std::time::Duration::from_secs(m * 60);
        assert_eq!(compiling_now_text(0, min(5), false), None);
        assert_eq!(compiling_now_text(6, min(14), false).as_deref(), Some("Compiling 6 files now (the longest for 14 min)"));
        assert_eq!(compiling_now_text(6, std::time::Duration::from_secs(20), false).as_deref(), Some("Compiling 6 files now"));
        assert_eq!(compiling_now_text(1, min(3), false).as_deref(), Some("Compiling 1 file now (3 min so far)"));
        assert_eq!(compiling_now_text(1, min(12), true).as_deref(), Some("Compiling a large file on its own (12 min so far)"));
        assert_eq!(compiling_now_text(1, std::time::Duration::from_secs(30), true).as_deref(), Some("Compiling a large file on its own (under a minute so far)"));
        // Nothing finished yet: after a minute. Later: after 3 minutes.
        assert!(!still_working(0, std::time::Duration::from_secs(30)));
        assert!(still_working(0, min(1)));
        assert!(!still_working(40, min(2)));
        assert!(still_working(40, min(3)));
        assert!(STILL_WORKING.contains("still working"));
    }

    #[test]
    fn a_file_built_on_its_own_keeps_the_time_limit_until_the_last_try() {
        let slow = std::time::Duration::from_secs(300);
        let light: Vec<String> = ["/c", "/O1"].iter().map(|f| f.to_string()).collect();
        let tries = alone_tries(&["/c", "/O2"], Some(&light), AloneFrom::Own, slow);
        assert_eq!(tries.len(), 3);
        assert_eq!(tries[0].0, ["/c", "/O2"]);
        assert_eq!(tries[0].1, None);
        assert_eq!(tries[0].2, Some(Limit::cpu(slow)));
        assert_eq!(tries[1].0, light);
        assert_eq!(tries[1].1, Some(LightLevel::Light));
        assert_eq!(tries[1].2, Some(Limit::cpu(slow * 3)));
        assert_eq!(tries[2].0, ["/c", "/O2", "/Od"]);
        assert_eq!(tries[2].1, Some(LightLevel::None));
        // No optimisation finishes in seconds: never stopped.
        assert_eq!(tries[2].2, None);
        // Lighter first (out of memory twice): limited, then none.
        let tries = alone_tries(&["-c", "-O2"], Some(&light), AloneFrom::Lighter, slow);
        assert_eq!(tries.len(), 2);
        assert_eq!(tries[0].2, Some(Limit::cpu(slow * 3)));
        assert_eq!(tries[1].0, ["-c", "-O2", "-O0"]);
        assert_eq!(tries[1].2, None);
        // No lighter set (asked for -O0 and the like): nothing limited.
        let tries = alone_tries(&["-c", "-O0"], None, AloneFrom::Own, slow);
        assert!(tries.iter().all(|t| t.2.is_none()));
        // Too big for memory at the lighter flags too: none straight away.
        let tries = alone_tries(&["-c", "-O2"], Some(&light), AloneFrom::Nothing, slow);
        assert_eq!(tries.len(), 1);
        assert_eq!((tries[0].0.clone(), tries[0].1, tries[0].2), (vec!["-c".to_string(), "-O2".into(), "-O0".into()], Some(LightLevel::None), None));
        // The notes say which way it goes next.
        assert!(alone_slow_note("swrc_funcs_99.c", Limit::cpu(slow), true).contains("past 5 min of compiler time, or 20 min on the clock"));
        assert!(alone_slow_note("swrc_funcs_99.c", Limit::cpu(slow * 3), false).contains("15 min more of compiler time"));
        assert!(alone_slow_note("swrc_funcs_99.c", Limit::cpu(slow * 3), false).contains("without optimisation"));
    }

    #[test]
    fn a_crash_of_microsofts_compiler_at_the_memory_limit_is_out_of_memory() {
        let ice = "swrc_funcs_60.c\nswrc_funcs_60.c(4411) : fatal error C1001: Internal compiler error.\n(compiler file 'msc1.cpp', line 1589)";
        assert!(starved_crash(ice, true, true));
        // No limit of ours (SWRC_BUILD_JOB_LIMIT_MB=0), or clang-cl: a crash is a crash.
        assert!(!starved_crash(ice, true, false));
        assert!(!starved_crash(ice, false, true));
        assert!(!starved_crash("swrc_funcs_60.c(1): error C2065: 'x': undeclared identifier", true, true));
    }

    /// A clang-cl that can't find Microsoft's headers by itself (0.4.10,
    /// right after Homeport installed the Build Tools: "'string.h' file
    /// not found", and the game was built with Microsoft's compiler) is
    /// given the folders Microsoft's compiler uses, in the check and in
    /// every command after it.
    #[test]
    #[cfg(windows)]
    fn clang_cl_without_headers_borrows_microsofts_folders() {
        let dir = std::env::temp_dir().join(format!("swrc-lend-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fake = |name: &str| {
            let d = dir.join(name);
            std::fs::create_dir_all(&d).unwrap();
            let p = d.join("clang-cl.cmd");
            std::fs::write(&p, "@echo off\r\nif \"%SWRC_FAKE_INCLUDE%\"==\"\" (echo headers.c: fatal error: 'string.h' file not found& exit /b 1)\r\nexit /b 0\r\n").unwrap();
            let t = host_target();
            cc::Build::new().compiler(&p).target(t).host(t).opt_level(2).cargo_metadata(false).cargo_warnings(false).get_compiler()
        };
        let has = |c: &Command| c.get_envs().any(|(k, v)| k == "SWRC_FAKE_INCLUDE" && v.is_some_and(|v| v == "found"));
        // No Microsoft compiler to borrow from: the check's own failure.
        let tool = fake("none");
        msvc_env::FOR_TEST.with(|t| *t.borrow_mut() = Some(None));
        let e = check_compiler(&tool, Kind::SharedLibrary, 2, &[], true).unwrap_err();
        assert!(e.contains("'string.h' file not found"), "{e}");
        assert!(!has(&tool_cmd(&tool)));
        // With one: the check passes, and its commands carry the folders.
        let tool = fake("lent");
        msvc_env::FOR_TEST.with(|t| *t.borrow_mut() = Some(Some(vec![("SWRC_FAKE_INCLUDE".into(), "found".into())])));
        check_compiler(&tool, Kind::SharedLibrary, 2, &[], true).unwrap();
        assert!(has(&tool_cmd(&tool)));
        // Checked again (the Build step's own check): still fine, lent once.
        check_compiler(&tool, Kind::SharedLibrary, 2, &[], true).unwrap();
        assert!(has(&tool_cmd(&tool)));
        // Another compiler's commands are left as they are.
        assert!(!has(&tool_cmd(&fake("other"))));
        msvc_env::FOR_TEST.with(|t| *t.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&dir);
    }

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
        assert_eq!(default_jobs(16, Some(32 * GB), 2 * GB), 16);
        assert_eq!(default_jobs(16, Some(8 * GB), 2 * GB), 4);
        assert_eq!(default_jobs(8, Some(GB), 2 * GB), 1);
        assert_eq!(default_jobs(12, None, 2 * GB), 12);
        assert_eq!(default_jobs(12, None, 0), 12);
    }

    #[test]
    fn clang_uses_every_thread_of_a_16_gb_pc() {
        let t16 = Some(16 * GB);
        let clang = memory_per_job(false, true, t16);
        // A 16 GB PC with 12 threads (a player's Ryzen 5): 8 before, all 12 now.
        assert_eq!(default_jobs(12, t16, clang), 12);
        // MSVC and gcc keep 2 GB a compiler: 8 (a ROG Ally, 16 threads, 14.8 GB, gcc: 7, not 14).
        assert_eq!(default_jobs(12, t16, memory_per_job(true, true, t16)), 8);
        assert_eq!(default_jobs(16, Some(14 * GB + 800 * MB), memory_per_job(true, true, Some(14 * GB + 800 * MB))), 7);
        // A Steam Deck (16 GB, 8 threads) and a 32 GB PC: as before.
        assert_eq!(default_jobs(8, t16, clang), 8);
        assert_eq!(default_jobs(12, Some(32 * GB), memory_per_job(false, true, Some(32 * GB))), 12);
        // A 16 GB PC with 24 threads: 16 (was 8).
        assert_eq!(default_jobs(24, t16, clang), 16);
        // Under 12 GB, or with the memory check off (SWRC_BUILD_MEM_CHECK=0),
        // or the memory unknown: 2 GB as before.
        assert_eq!(default_jobs(16, Some(8 * GB), memory_per_job(false, true, Some(8 * GB))), 4);
        assert_eq!(default_jobs(12, t16, memory_per_job(false, false, t16)), 8);
        assert_eq!(memory_per_job(false, true, None), 2 * GB);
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

/// The compiler box's setup against a stand-in for distrobox: a script
/// that notes what it was asked and fails as its scenario says.
#[cfg(all(test, target_os = "linux"))]
mod box_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in that fails the calls matching `fail` (a line each: a
    /// word of the call, and how many times it fails) and writes every
    /// call into `calls`.
    fn stand_in(name: &str, fail: &[(&str, u32)]) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("swrc-box-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut script = String::from("#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/calls\"\n");
        for (i, (word, times)) in fail.iter().enumerate() {
            script += &format!(
                "case \"$*\" in *\"{word}\"*) n=$(cat \"$d/n{i}\" 2>/dev/null || echo 0); if [ \"$n\" -lt {times} ]; then echo $((n+1)) > \"$d/n{i}\"; echo 'Error: toomanyrequests: rate limit' >&2; exit 1; fi;; esac\n"
            );
        }
        script += "exit 0\n";
        let path = dir.join("distrobox");
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (path, dir)
    }

    fn calls(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// The launcher is written once: the build takes a compiler whose
    /// file changed for another compiler, and compiles everything again.
    #[test]
    fn the_launcher_is_not_written_again() {
        let dir = std::env::temp_dir().join(format!("swrc-box-launcher-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cc-box.sh");
        assert!(!launcher_is_current(&path, "#!/bin/sh\n"));
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        assert!(launcher_is_current(&path, "#!/bin/sh\n"));
        assert!(!launcher_is_current(&path, "#!/bin/sh\nexec clang\n"));
        // The real one: the same file, untouched, the second time, and so
        // the same compiler to the build.
        let first = box_wrapper_in(&dir.join("homeport")).unwrap();
        assert!(std::fs::read_to_string(&first).unwrap().contains("distrobox enter --name homeport-build"));
        let written = std::fs::metadata(&first).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let second = box_wrapper_in(&dir.join("homeport")).unwrap();
        assert_eq!(first, second);
        assert_eq!(std::fs::metadata(&second).unwrap().modified().unwrap(), written);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_new_box_is_made_and_filled() {
        let (bx, dir) = stand_in("plain", &[]);
        set_up_box(&bx, false, &|_| {}).unwrap();
        let c = calls(&dir);
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(c[0].starts_with("create --yes --name homeport-build --image docker.io/library/ubuntu:24.04"));
        assert!(c[1].ends_with("apt-get update") && c[2].ends_with("apt-get install -y clang build-essential"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn docker_hub_turning_us_away_is_not_the_end() {
        let (bx, dir) = stand_in("hub", &[("docker.io", 9)]);
        set_up_box(&bx, false, &|_| {}).unwrap();
        let c = calls(&dir);
        assert!(c.iter().any(|l| l.contains("--image public.ecr.aws/docker/library/ubuntu:24.04")), "{c:?}");
        assert!(c.iter().any(|l| l == "rm --force homeport-build"), "{c:?}");
        assert!(c.last().unwrap().ends_with("apt-get install -y clang build-essential"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Neither source giving the image at first (no connection yet) is
    /// waited out once.
    #[test]
    fn a_box_that_cant_be_made_at_first_is_tried_again_after_a_wait() {
        let (bx, dir) = stand_in("late", &[("create", 2)]);
        let waited = std::cell::Cell::new(0);
        set_up_box(&bx, false, &|s| waited.set(waited.get() + s)).unwrap();
        assert_eq!(waited.get(), 30);
        let c = calls(&dir);
        assert_eq!(c.iter().filter(|l| l.starts_with("create ")).count(), 3, "{c:?}");
        assert!(c.last().unwrap().ends_with("apt-get install -y clang build-essential"));
        let _ = std::fs::remove_dir_all(dir);
        // Still not: the end of the box (and the portable compiler's turn).
        let (bx, dir) = stand_in("never", &[("create", 99)]);
        let Error::Compile(text) = set_up_box(&bx, false, &|_| {}).unwrap_err() else { panic!() };
        assert!(text.contains("while creating the Ubuntu 24.04 container") && text.contains("toomanyrequests"), "{text}");
        assert_eq!(calls(&dir).iter().filter(|l| l.starts_with("create ")).count(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_package_server_that_fails_once_is_asked_again() {
        let (bx, dir) = stand_in("apt", &[("apt-get update", 1)]);
        let waited = std::cell::Cell::new(0);
        set_up_box(&bx, false, &|s| waited.set(waited.get() + s)).unwrap();
        assert_eq!(waited.get(), 20);
        assert_eq!(calls(&dir).iter().filter(|l| l.ends_with("apt-get update")).count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_box_that_cant_be_used_is_made_anew_once() {
        // The box is there; entering it fails twice (the first step and
        // its second try), then works in the new box.
        let (bx, dir) = stand_in("broken", &[("apt-get update", 2)]);
        set_up_box(&bx, true, &|_| {}).unwrap();
        let c = calls(&dir);
        let rm = c.iter().position(|l| l == "rm --force homeport-build").expect("removed");
        let create = c.iter().position(|l| l.starts_with("create ")).expect("made anew");
        assert!(rm < create, "{c:?}");
        assert!(c.last().unwrap().ends_with("apt-get install -y clang build-essential"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A box that can't be made isn't the end: the portable compiler is
    /// set up instead (game stats, 0.4.10: a Steam Deck's Prepare ended at
    /// the compiler step in under a minute, twice).
    #[test]
    fn a_box_that_cant_be_made_gives_way_to_the_portable_compiler() {
        let failed = || Some(Err::<&str, _>(box_failure("creating the Ubuntu 24.04 container", "Error: toomanyrequests (exit status: 125)")));
        let mut asked = 0;
        let got = own_compiler_after(failed(), true, "no cc", &mut || {
            asked += 1;
            Ok("portable")
        });
        assert_eq!((got.unwrap(), asked), ("portable", 1));
        // A box that was made is used, and nothing else is set up.
        let got = own_compiler_after(Some(Ok("box")), true, "no cc", &mut || panic!("not asked"));
        assert_eq!(got.unwrap(), "box");
        // No distrobox at all (Homeport inside Steam's container).
        let got = own_compiler_after(None, true, "no cc", &mut || Ok("portable"));
        assert_eq!(got.unwrap(), "portable");
    }

    /// Both failing says what each said, as a setup that failed (never
    /// "install a compiler"), with the compiler check's words last.
    #[test]
    fn neither_compiler_says_what_each_said() {
        let failed = || Some(Err::<&str, _>(box_failure("creating the Ubuntu 24.04 container", "Error: toomanyrequests (exit status: 125)")));
        let Error::Compile(text) = own_compiler_after(failed(), true, "no C compiler found: x", &mut || Err("the download stopped (exit status: 6). Check the internet connection, then press Prepare game again.".into())).unwrap_err() else { panic!() };
        assert!(text.starts_with("Homeport couldn't set up its compiler: the download stopped (exit status: 6). Check the internet connection"), "{text}");
        assert!(text.contains("\n\nThe compiler box was tried first: Homeport couldn't set up its compiler box while creating the Ubuntu 24.04 container: Error: toomanyrequests"), "{text}");
        assert!(text.ends_with("Compiler check before the setup: no C compiler found: x"), "{text}");
        assert!(!text.to_ascii_lowercase().contains("install gcc"), "{text}");
        let Error::Compile(text) = own_compiler_after(None::<Result<&str>>, true, "no C compiler found: x", &mut || Err("the download stopped.".into())).unwrap_err() else { panic!() };
        assert!(text.starts_with("Homeport couldn't set up its compiler: the download stopped.\n\nCompiler check"), "{text}");
        // A machine the portable compiler doesn't run on: the box's own words.
        let Error::Compile(text) = own_compiler_after(failed(), false, "x", &mut || panic!("not asked")).unwrap_err() else { panic!() };
        assert!(text.starts_with("Homeport couldn't set up its compiler box while creating"), "{text}");
    }

    /// Each part of a failed portable setup says its own step.
    #[test]
    fn a_failed_portable_setup_says_the_step_for_its_part() {
        use crate::portcc::Failed as F;
        assert!(portable_failure(&F::Download("the download stopped (exit status: 6)".into())).ends_with("(exit status: 6). Check the internet connection, then press Prepare game again."));
        assert!(portable_failure(&F::Checksum("the download didn't match".into())).contains("sign-in page"));
        assert!(portable_failure(&F::Folder("couldn't make /x".into())).contains("600 MB free"));
        assert!(portable_failure(&F::Unpack("couldn't unpack the compiler".into())).contains("600 MB free"));
    }

    #[test]
    fn a_setup_that_keeps_failing_says_what_distrobox_said() {
        let (bx, dir) = stand_in("down", &[("create", 99)]);
        let e = set_up_box(&bx, false, &|_| {}).unwrap_err().to_string();
        assert!(e.contains("while creating the Ubuntu 24.04 container") && e.contains("toomanyrequests: rate limit") && e.contains("exit status: 1"), "{e}");
        // Both sources were tried, twice (once more after a wait), and it
        // stopped there.
        assert_eq!(calls(&dir).iter().filter(|l| l.starts_with("create ")).count(), 4);
        // A new box that can't be filled is not made over and over.
        let (bx, dir2) = stand_in("apt-down", &[("apt-get install", 99)]);
        let e = set_up_box(&bx, false, &|_| {}).unwrap_err().to_string();
        assert!(e.contains("installing clang and the C system files"), "{e}");
        assert_eq!(calls(&dir2).iter().filter(|l| l.starts_with("create ")).count(), 1);
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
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

    /// run_elevated's starter, with the "open" verb (no prompt): a
    /// program's exit code comes back, arguments with spaces arrive whole,
    /// and a missing program is an error with Windows' words (0.4.9 said
    /// 1223, "declined", for both).
    #[cfg(windows)]
    #[test]
    fn the_elevated_runner_tells_a_missing_program_from_its_code() {
        let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32").join("cmd.exe");
        assert_eq!(run_shell(&cmd, &["/c".into(), "exit".into(), "7".into()], "open").unwrap(), 7);
        let note = std::env::temp_dir().join(format!("homeport runner test {}.txt", std::process::id()));
        let _ = std::fs::remove_file(&note);
        assert_eq!(run_shell(&cmd, &["/c".into(), "type".into(), "nul".into(), ">".into(), note.display().to_string()], "open").unwrap(), 0);
        assert!(note.is_file(), "an argument with spaces arrives as one");
        let _ = std::fs::remove_file(&note);
        let missing = std::env::temp_dir().join("homeport-no-such-installer-4242.exe");
        let e = run_shell(&missing, &[], "open").unwrap_err().to_string();
        assert!(!e.is_empty() && !e.contains("1223"), "{e}");
    }

    /// One thing going wrong is not the end of the setup: what it does
    /// next, for every way a run of an installer can end without a
    /// working compiler.
    #[test]
    fn the_setup_tries_the_next_thing() {
        use InstallProblem as P;
        let none = Tries::default();
        let done = |there| Outcome::Done { restart: false, build_tools_there: there };
        // The player's to settle: nothing more is tried.
        for p in [P::Declined, P::Disk] {
            for m in [Method::Modify, Method::Winget, Method::Bootstrapper, Method::AddParts] {
                assert_eq!(next_step(m, &Outcome::Stopped(p), &none), Next::GiveUp);
            }
        }
        assert_eq!(next_step(Method::Winget, &Outcome::Done { restart: true, build_tools_there: true }, &none), Next::GiveUp);
        // Another installer busy: waited out, a few times.
        assert_eq!(next_step(Method::Winget, &Outcome::Stopped(P::Busy), &none), Next::Again { wait_secs: 60 });
        assert_eq!(next_step(Method::Winget, &Outcome::Stopped(P::Busy), &Tries { busy: BUSY_TRIES - 2, ..none.clone() }), Next::Again { wait_secs: 60 });
        assert_eq!(next_step(Method::Winget, &Outcome::Stopped(P::Busy), &Tries { busy: BUSY_TRIES - 1, ..none.clone() }), Next::GiveUp);
        // A failed download: once more.
        assert_eq!(next_step(Method::Bootstrapper, &Outcome::Stopped(P::Network), &none), Next::Again { wait_secs: 30 });
        assert_eq!(next_step(Method::Bootstrapper, &Outcome::Stopped(P::Network), &Tries { network: 1, ..none.clone() }), Next::GiveUp);
        // winget's own trouble, or a Visual Studio Installer that can't
        // change its Build Tools: Microsoft's installer, once.
        assert_eq!(next_step(Method::Winget, &Outcome::Stopped(P::Other), &none), Next::Use(Method::Bootstrapper));
        assert_eq!(next_step(Method::Modify, &Outcome::Stopped(P::Other), &none), Next::Use(Method::Bootstrapper));
        assert_eq!(next_step(Method::Bootstrapper, &Outcome::Stopped(P::Other), &Tries { bootstrapper: true, ..none.clone() }), Next::GiveUp);
        assert_eq!(next_step(Method::Winget, &Outcome::Stopped(P::Other), &Tries { bootstrapper: true, ..none.clone() }), Next::GiveUp);
        // winget "done" with nothing installed.
        assert_eq!(next_step(Method::Winget, &done(false), &none), Next::Use(Method::Bootstrapper));
        assert_eq!(next_step(Method::Bootstrapper, &done(false), &Tries { bootstrapper: true, ..none.clone() }), Next::GiveUp);
        // Done at once and still no working compiler (the report of 0.4.9):
        // the missing parts by name, once; then what the check says.
        let parts = Tries { parts: vec!["Microsoft.VisualStudio.Component.Windows11SDK.26100".into()], ..none.clone() };
        assert_eq!(next_step(Method::Modify, &done(true), &parts), Next::Use(Method::AddParts));
        assert_eq!(next_step(Method::Winget, &done(true), &parts), Next::Use(Method::AddParts));
        assert_eq!(next_step(Method::AddParts, &done(true), &Tries { parts_added: true, ..parts.clone() }), Next::GiveUp);
        // A catalog that names no such parts: nothing to add.
        assert_eq!(next_step(Method::Modify, &done(true), &none), Next::GiveUp);
        // Whatever happens, it ends: no state goes round for ever.
        for start in [Method::Modify, Method::Winget, Method::Bootstrapper] {
            for outcome in [Outcome::Stopped(P::Busy), Outcome::Stopped(P::Network), Outcome::Stopped(P::Other), done(true), done(false)] {
                let (mut m, mut t, mut steps) = (start, parts.clone(), 0);
                loop {
                    t.bootstrapper |= m == Method::Bootstrapper;
                    match next_step(m, &outcome, &t) {
                        Next::GiveUp => break,
                        Next::Again { .. } => match outcome {
                            Outcome::Stopped(P::Busy) => t.busy += 1,
                            _ => t.network += 1,
                        },
                        Next::Use(n) => {
                            t.parts_added |= n == Method::AddParts;
                            m = n;
                        }
                    }
                    steps += 1;
                    assert!(steps < 12, "{start:?} {outcome:?} goes round");
                }
            }
        }
    }

    #[test]
    fn build_tools_found_and_the_parts_they_can_add() {
        let json = "\u{feff}[{\"instanceId\":\"1a2b3c4d\",\"installationPath\":\"C:\\\\Program Files (x86)\\\\Microsoft Visual Studio\\\\2022\\\\BuildTools\",\"isComplete\":true,\"isRebootRequired\":true},{\"instanceId\":\"..\\\\evil\",\"installationPath\":\"x\"},{\"installationPath\":\"no id\"}]";
        let found = vs_instances(json);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].id, "1a2b3c4d");
        assert!(found[0].reboot_required && found[0].path.to_string_lossy().ends_with("BuildTools"));
        assert!(found[0].catalog().ends_with("_Instances/1a2b3c4d/catalog.json") || found[0].catalog().ends_with("_Instances\\1a2b3c4d\\catalog.json"));
        assert!(vs_instances("").is_empty() && vs_instances("Error 0x57: unknown option").is_empty() && vs_instances("[]").is_empty());
        // Visual Studio 2022's names, as its catalog.json has them.
        let catalog = r#"{"packages":[{"id":"Microsoft.VisualStudio.Component.Windows10SDK","x":1},{"id":"Microsoft.VisualStudio.Component.Windows10SDK.19041"},{"id":"Microsoft.VisualStudio.Component.Windows10SDK.IpOverUsb"},{"id":"Microsoft.VisualStudio.Component.Windows11SDK.22621"},{"id":"Microsoft.VisualStudio.Component.Windows11SDK.26100"},{"id":"Microsoft.VisualStudio.Component.VC.Tools.x86.x64"},{"id":"Microsoft.VisualStudio.Component.VC.Tools.ARM64"}]}"#;
        assert_eq!(parts_to_add(catalog), ["Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "Microsoft.VisualStudio.Component.Windows11SDK.26100"]);
        // An older one: Windows 10's SDK, the newest of them.
        let older = r#"{"id":"Microsoft.VisualStudio.Component.Windows10SDK.17763"},{"id":"Microsoft.VisualStudio.Component.Windows10SDK.19041"},{"id":"Microsoft.VisualStudio.Component.VC.Tools.x86.x64"}"#;
        assert_eq!(parts_to_add(older), ["Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "Microsoft.VisualStudio.Component.Windows10SDK.19041"]);
        assert!(parts_to_add("{}").is_empty());
    }

    /// This PC's own Build Tools, when it has them: found, with a catalog
    /// that names the parts.
    #[cfg(windows)]
    #[test]
    fn this_pcs_build_tools_name_their_parts() {
        let vswhere = PathBuf::from(std::env::var_os("ProgramFiles(x86)").unwrap_or_else(|| "C:\\Program Files (x86)".into())).join("Microsoft Visual Studio").join("Installer").join("vswhere.exe");
        let Ok(out) = Command::new(vswhere).args(["-products", "Microsoft.VisualStudio.Product.BuildTools", "-format", "json", "-prerelease", "-utf8"]).output() else { return };
        let Some(first) = vs_instances(&String::from_utf8_lossy(&out.stdout)).into_iter().next() else { return };
        let Ok(catalog) = std::fs::read_to_string(first.catalog()) else { return };
        let parts = parts_to_add(&catalog);
        assert!(parts.iter().any(|p| p.ends_with("VC.Tools.x86.x64")) && parts.iter().any(|p| p.contains("SDK.")), "{parts:?}");
    }

    #[test]
    fn a_full_system_drive_is_said_with_its_numbers() {
        let w = short_of_room("C:", 8 << 30, 3 << 30);
        assert!(w.contains("need about 8.0 GB") && w.contains("has 3.0 GB free") && w.contains("Free up 5.0 GB on C:"), "{w}");
        #[cfg(windows)]
        assert!(free_bytes(&std::env::temp_dir().join("not/there")).is_some_and(|f| f > 0));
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
