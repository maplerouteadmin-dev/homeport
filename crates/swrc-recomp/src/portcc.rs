//! Homeport's own portable C compiler on Linux: for a Steam Deck (or any
//! Linux PC without a C compiler) where the compiler box can't be had.
//! The box needs distrobox and a working Podman; game stats, 0.4.10: a
//! Steam Deck's Prepare stopped at the compiler step in under a minute,
//! twice, and the player was told to install a compiler. Distrobox isn't
//! there when Steam starts Homeport inside one of its runtime containers
//! (a compatibility tool forced on the shortcut), and a box that can't be
//! made (Podman's storage, the image download) ended Prepare the same way.
//!
//! This one needs neither: Zig's official Linux archive (one pinned
//! version, checked against its SHA-256; a single static program with
//! clang, a linker and the C library's headers inside) is downloaded with
//! curl and unpacked with tar into Homeport's own folder
//! (~/.local/share/homeport/tools, about 420 MB). Nothing is installed on
//! the system and no administrator rights are needed. Files are compiled
//! by its clang directly (as any clang would), and linked by `zig cc`,
//! which brings the C library to link against.
//!
//! For tests: SWRC_TOOLS_DIR (the tools folder), SWRC_ZIG_URL (another
//! place to download the same archive from, e.g. file:///...; the checksum
//! is still checked).

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::io::Read;
use std::path::{Path, PathBuf};

/// The Zig release Homeport uses.
pub const ZIG_VERSION: &str = "0.17.1";
/// Its clang.
pub const CLANG_VERSION: &str = "22.1";
const ARCHIVE: &str = "zig-x86_64-linux-0.17.1.tar.xz";
const ARCHIVE_SIZE: u64 = 57_411_036;
const ARCHIVE_SHA256: &str = "3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a";
/// Where the archive is: Zig's own site, then two of its mirrors (the
/// same file; the checksum says so).
const SOURCES: [&str; 3] = ["https://ziglang.org/download/0.17.1", "https://pkg.hexops.org/zig", "https://ziglang.freetls.fastly.net"];
/// The room the setup needs (the download and the unpacked folder).
pub const SETUP_BYTES: u64 = 600 << 20;
/// Written last: a folder without it is not used.
const MARKER: &str = "homeport-zig.txt";
/// The launcher the build runs as its compiler.
const LAUNCHER: &str = "cc.sh";
/// The oldest C library the built game needs (SteamOS 3 has a far newer
/// one; so does every system Homeport itself runs on).
const GLIBC: &str = "2.31";

/// The folder Homeport keeps its tools in: SWRC_TOOLS_DIR, else
/// homeport/tools in the user's data folder.
pub fn tools_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SWRC_TOOLS_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(data.join("homeport").join("tools"))
}

/// This version's folder.
pub fn folder() -> Option<PathBuf> {
    Some(tools_dir()?.join(format!("zig-{ZIG_VERSION}")))
}

fn marker_text() -> String {
    format!("Zig {ZIG_VERSION} (clang {CLANG_VERSION})\n{ARCHIVE_SHA256}\n")
}

/// `text` inside single quotes for sh.
fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The launcher's text for the compiler in `dir`. A compile, a
/// preprocessing or a check goes to Zig's clang itself, with Zig's C
/// library headers and none of the system's (SteamOS has none; another
/// system's must not be mixed in): clang as it is anywhere, where
/// `zig cc` would add debug information and its own checks to every file.
/// Everything else is a link: `zig cc`, which has the C library to link
/// against (without any `--target=` the build adds: Zig names targets its
/// own way, and stopped at "x86_64-unknown-linux-gnu"). Zig's cache (that library, a few dozen MB) stays in `dir`.
pub fn launcher_text(dir: &Path) -> String {
    let z = sh_quote(&dir.to_string_lossy());
    format!(
        "#!/bin/sh\n\
         # Homeport's portable C compiler: Zig {ZIG_VERSION} (clang {CLANG_VERSION}). Written by Homeport.\n\
         Z={z}\n\
         export ZIG_GLOBAL_CACHE_DIR=\"$Z/cache\" ZIG_LOCAL_CACHE_DIR=\"$Z/cache\"\n\
         for a in \"$@\"; do\n\
         \x20 case \"$a\" in\n\
         \x20   -c|-E|-S|-fsyntax-only|--version)\n\
         \x20     exec \"$Z/zig\" clang --target=x86_64-linux-gnu -nostdinc -isystem \"$Z/lib/include\" -isystem \"$Z/lib/libc/include/x86-linux-gnu\" -isystem \"$Z/lib/libc/include/generic-glibc\" -isystem \"$Z/lib/libc/include/x86-linux-any\" -isystem \"$Z/lib/libc/include/any-linux-any\" -D__GLIBC_MINOR__={minor} \"$@\";;\n\
         \x20 esac\n\
         done\n\
         n=$#\n\
         for a in \"$@\"; do\n\
         \x20 case \"$a\" in\n\
         \x20   --target=*) ;;\n\
         \x20   *) set -- \"$@\" \"$a\";;\n\
         \x20 esac\n\
         done\n\
         shift \"$n\"\n\
         exec \"$Z/zig\" cc -target x86_64-linux-gnu.{GLIBC} -fno-sanitize=undefined \"$@\"\n",
        minor = GLIBC.rsplit('.').next().unwrap_or("31"),
    )
}

/// The set-up compiler's launcher, when the setup finished (its launcher
/// is written again only when it isn't as it should be: a file written
/// again is a new compiler to the build, which then compiles every file
/// again).
pub fn installed() -> Option<PathBuf> {
    installed_in(&folder()?)
}

fn installed_in(dir: &Path) -> Option<PathBuf> {
    let ok = std::fs::read_to_string(dir.join(MARKER)).is_ok_and(|t| t == marker_text());
    if !ok || !dir.join("zig").is_file() || !dir.join("lib/include/stdint.h").is_file() {
        return None;
    }
    let launcher = dir.join(LAUNCHER);
    let text = launcher_text(dir);
    if !std::fs::read(&launcher).is_ok_and(|b| b == text.as_bytes()) {
        std::fs::write(&launcher, text).ok()?;
    }
    make_runnable(&launcher).ok()?;
    Some(launcher)
}

#[cfg(unix)]
fn make_runnable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::metadata(path)?.permissions().mode() & 0o111 == 0o111 {
        return Ok(());
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_runnable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Takes the set-up copy away (it was set up but doesn't work), so builds
/// don't pick it and the next Prepare sets it up anew.
pub fn forget() {
    if let Some(dir) = folder() {
        let _ = std::fs::remove_file(dir.join(MARKER));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Why a setup failed: the part (for game stats and the advice) and the
/// words for the player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failed {
    /// No folder, or it can't be written.
    Folder(String),
    /// The archive couldn't be downloaded from any of its places.
    Download(String),
    /// What came isn't the archive (a proxy's or a portal's page).
    Checksum(String),
    /// tar couldn't unpack it.
    Unpack(String),
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failed::Folder(e) | Failed::Download(e) | Failed::Checksum(e) | Failed::Unpack(e) => f.write_str(e),
        }
    }
}

/// Sets up the portable compiler (when it isn't already) and returns its
/// launcher. Progress: "compiler.portable" (bytes downloaded), then
/// "compiler.portable.unpack".
pub fn set_up(progress: crate::Progress) -> Result<PathBuf, Failed> {
    let sources: Vec<String> = match std::env::var("SWRC_ZIG_URL") {
        Ok(url) if !url.trim().is_empty() => vec![url],
        _ => SOURCES.iter().map(|s| format!("{s}/{ARCHIVE}")).collect(),
    };
    set_up_from(&sources, progress)
}

fn set_up_from(sources: &[String], progress: crate::Progress) -> Result<PathBuf, Failed> {
    if let Some(p) = installed() {
        return Ok(p);
    }
    let tools = tools_dir().ok_or_else(|| Failed::Folder("no folder for Homeport's tools (neither HOME nor XDG_DATA_HOME is set)".into()))?;
    let dir = folder().ok_or_else(|| Failed::Folder("no folder for Homeport's tools".into()))?;
    std::fs::create_dir_all(&tools).map_err(|e| Failed::Folder(format!("couldn't make {}: {e}", tools.display())))?;
    clean_leftovers(&tools, std::time::SystemTime::now());
    // Per process: two Prepares at once each set up their own, and the
    // first to finish is kept.
    let pid = std::process::id();
    let archive = tools.join(format!("zig-{ZIG_VERSION}-{pid}.tar.xz"));
    let partial = tools.join(format!("zig-{ZIG_VERSION}.partial-{pid}"));
    let result = (|| {
        fetch(sources, &archive, progress)?;
        let _ = std::fs::remove_dir_all(&partial);
        progress("compiler.portable.unpack", 0, 0);
        unpack(&archive, &partial)?;
        progress("compiler.portable.unpack", 1, 1);
        finish(&partial, &dir)
    })();
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&partial);
    result?;
    installed().ok_or_else(|| Failed::Folder("the compiler wasn't there after setting it up".into()))
}

/// The archive from the first place that gives the right file. A place
/// that gives something else (a sign-in page, a cut-off file) is passed
/// over like one that doesn't answer.
fn fetch(sources: &[String], to: &Path, progress: crate::Progress) -> Result<(), Failed> {
    let mut failed = None;
    for (n, url) in sources.iter().enumerate() {
        if n > 0 {
            eprintln!("Trying another place for the compiler's download.");
        }
        match download(url, to, progress).map_err(Failed::Download).and_then(|()| verify(to).map_err(Failed::Checksum)) {
            Ok(()) => return Ok(()),
            Err(e) => {
                eprintln!("Compiler download: {e}");
                // The first place's reason is the one told: the others
                // are its copies.
                failed.get_or_insert(e);
            }
        }
    }
    Err(failed.unwrap_or_else(|| Failed::Download("no place to download it from".into())))
}

fn download(url: &str, to: &Path, progress: crate::Progress) -> Result<(), String> {
    let _ = std::fs::remove_file(to);
    progress("compiler.portable", 0, ARCHIVE_SIZE);
    // -q: none of this computer's curl settings. Stops when slower than
    // 20 KB/s for a minute.
    let mut c = crate::compile::quiet(std::process::Command::new("curl"));
    c.args(["-q", "-f", "-s", "-S", "-L", "--retry", "2", "--connect-timeout", "30", "--speed-limit", "20000", "--speed-time", "60", "-o"])
        .arg(to)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("couldn't start curl ({e})"))?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| format!("curl: {e}"))? {
            break s;
        }
        let got = std::fs::metadata(to).map_or(0, |m| m.len());
        progress("compiler.portable", got.min(ARCHIVE_SIZE), ARCHIVE_SIZE);
        std::thread::sleep(std::time::Duration::from_millis(500));
    };
    if !status.success() {
        let mut err = String::new();
        if let Some(mut e) = child.stderr.take() {
            let _ = e.read_to_string(&mut err);
        }
        // curl's words name the address at most.
        let said = err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
        return Err(format!("the download stopped ({}{}{})", status, if said.is_empty() { "" } else { ": " }, said));
    }
    progress("compiler.portable", ARCHIVE_SIZE, ARCHIVE_SIZE);
    Ok(())
}

fn verify(archive: &Path) -> Result<(), String> {
    use sha2::Digest;
    let mut f = std::fs::File::open(archive).map_err(|e| format!("couldn't open the download ({e})"))?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut len = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("couldn't read the download ({e})"))?;
        if n == 0 {
            break;
        }
        len += n as u64;
        h.update(&buf[..n]);
    }
    let sum = hex::encode(h.finalize());
    if len != ARCHIVE_SIZE || sum != ARCHIVE_SHA256 {
        return Err(format!("the download didn't match Zig {ZIG_VERSION}'s checksum ({len} bytes, SHA-256 {sum})"));
    }
    Ok(())
}

/// Unpacked by the system's tar (every Linux has one; it reads .xz
/// itself or with xz), without the archive's top folder.
fn unpack(archive: &Path, to: &Path) -> Result<(), Failed> {
    std::fs::create_dir_all(to).map_err(|e| Failed::Folder(format!("couldn't make {}: {e}", to.display())))?;
    let out = crate::compile::quiet(std::process::Command::new("tar"))
        .arg("-xJf")
        .arg(archive)
        .arg("-C")
        .arg(to)
        .arg("--strip-components=1")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| Failed::Unpack(format!("couldn't start tar to unpack the compiler ({e})")))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect::<String>();
        return Err(Failed::Unpack(format!("couldn't unpack the compiler ({}{}{})", out.status, if said.is_empty() { "" } else { ": " }, said)));
    }
    Ok(())
}

/// Checks the unpacked folder and puts it in place.
fn finish(partial: &Path, dir: &Path) -> Result<(), Failed> {
    for need in ["zig", "lib/include/stdint.h", "lib/libc/include/generic-glibc/string.h", "lib/libc/include/any-linux-any/linux/limits.h"] {
        if !partial.join(need).is_file() {
            return Err(Failed::Unpack(format!("Zig's archive had no {need}")));
        }
    }
    std::fs::write(partial.join(MARKER), marker_text()).map_err(|e| Failed::Folder(format!("couldn't finish the setup ({e})")))?;
    if installed_in(dir).is_some() {
        return Ok(()); // another Prepare finished first
    }
    let _ = std::fs::remove_dir_all(dir);
    match std::fs::rename(partial, dir) {
        Ok(()) => Ok(()),
        Err(_) if installed_in(dir).is_some() => Ok(()),
        Err(e) => Err(Failed::Folder(format!("couldn't put the compiler in place ({e})"))),
    }
}

/// How old another Prepare's download or unpacked folder must be to count
/// as left over (a setup takes a minute or two).
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(3 * 3600);

/// Takes away what a setup stopped part way left (Prepare cancelled or
/// Homeport closed during it). Only names of this module's own, older
/// than `LEFTOVER_AGE` at `now`.
fn clean_leftovers(tools: &Path, now: std::time::SystemTime) {
    let archive = format!("zig-{ZIG_VERSION}-");
    let partial = format!("zig-{ZIG_VERSION}.partial-");
    let Ok(entries) = std::fs::read_dir(tools) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name.strip_prefix(&archive).and_then(|r| r.strip_suffix(".tar.xz")).or_else(|| name.strip_prefix(&partial));
        if !ours.is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) && pid != std::process::id().to_string()) {
            continue;
        }
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > LEFTOVER_AGE);
        if old {
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("swrc-portcc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Compiles, checks and preprocessing go to clang itself with Zig's
    /// headers only; the rest (a link) to `zig cc`. A folder with a space
    /// or a quote in its name stays one word.
    #[test]
    fn the_launcher_sends_compiles_to_clang_and_links_to_zig_cc() {
        let t = launcher_text(Path::new("/home/deck/.local/share/homeport/tools/zig-0.17.1"));
        assert!(t.starts_with("#!/bin/sh\n"), "{t}");
        assert!(t.contains("Z='/home/deck/.local/share/homeport/tools/zig-0.17.1'\n"), "{t}");
        assert!(t.contains("-c|-E|-S|-fsyntax-only|--version)"), "{t}");
        let clang = t.lines().find(|l| l.contains("\"$Z/zig\" clang ")).expect("clang line");
        assert!(clang.contains("-nostdinc") && clang.contains("-isystem \"$Z/lib/libc/include/generic-glibc\"") && clang.contains("-D__GLIBC_MINOR__=31") && clang.trim_end().ends_with("\"$@\";;"), "{clang}");
        let link = t.lines().last().unwrap();
        assert_eq!(link, "exec \"$Z/zig\" cc -target x86_64-linux-gnu.2.31 -fno-sanitize=undefined \"$@\"");
        assert!(t.contains("ZIG_GLOBAL_CACHE_DIR=\"$Z/cache\" ZIG_LOCAL_CACHE_DIR=\"$Z/cache\""), "{t}");
        let odd = launcher_text(Path::new("/home/it's me/my tools"));
        assert!(odd.contains("Z='/home/it'\\''s me/my tools'\n"), "{odd}");
    }

    /// The launcher run for real, against a stand-in for zig that says
    /// how it was called.
    #[cfg(unix)]
    #[test]
    fn the_launcher_runs_clang_for_a_compile_and_zig_cc_for_a_link() {
        let dir = temp("it's run");
        std::fs::write(dir.join("zig"), "#!/bin/sh\necho \"$1|$ZIG_GLOBAL_CACHE_DIR|$*\"\n").unwrap();
        make_runnable(&dir.join("zig")).unwrap();
        let launcher = dir.join(LAUNCHER);
        std::fs::write(&launcher, launcher_text(&dir)).unwrap();
        make_runnable(&launcher).unwrap();
        let run = |args: &[&str]| String::from_utf8_lossy(&std::process::Command::new(&launcher).args(args).output().unwrap().stdout).into_owned();
        let cache = dir.join("cache").to_string_lossy().into_owned();
        for compile in [&["-std=c11", "-O2", "-c", "a b.c"][..], &["-E", "x.c"], &["-O2", "-fsyntax-only", "x.c"], &["--version"]] {
            let said = run(compile);
            assert!(said.starts_with(&format!("clang|{cache}|clang --target=x86_64-linux-gnu -nostdinc ")), "{said}");
            assert!(said.trim_end().ends_with(&compile.join(" ")), "{said}");
        }
        let said = run(&["-shared", "-o", "game.so.linking", "@swrc_link.rsp", "-lm"]);
        assert_eq!(said.trim_end(), format!("cc|{cache}|cc -target x86_64-linux-gnu.2.31 -fno-sanitize=undefined -shared -o game.so.linking @swrc_link.rsp -lm"));
        // The build's own --target is left out of a link (Zig can't read
        // it), and words with spaces stay whole.
        std::fs::write(dir.join("zig"), "#!/bin/sh\nfor a in \"$@\"; do echo \"[$a]\"; done\n").unwrap();
        let said = run(&["-O2", "--target=x86_64-unknown-linux-gnu", "-shared", "-o", "my game.so", "-lm"]);
        assert_eq!(said.lines().collect::<Vec<_>>(), ["[cc]", "[-target]", "[x86_64-linux-gnu.2.31]", "[-fno-sanitize=undefined]", "[-O2]", "[-shared]", "[-o]", "[my game.so]", "[-lm]"]);
        let said = run(&["--target=x86_64-unknown-linux-gnu", "-c", "a b.c"]);
        assert!(said.ends_with("[--target=x86_64-unknown-linux-gnu]\n[-c]\n[a b.c]\n"), "{said}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder counts only with its marker, zig and the headers; its
    /// launcher is written when missing and left alone when right.
    #[test]
    fn a_folder_is_used_only_when_complete() {
        let dir = temp("installed");
        assert_eq!(installed_in(&dir), None);
        std::fs::create_dir_all(dir.join("lib/include")).unwrap();
        std::fs::write(dir.join("zig"), "x").unwrap();
        std::fs::write(dir.join("lib/include/stdint.h"), "x").unwrap();
        assert_eq!(installed_in(&dir), None, "no marker");
        std::fs::write(dir.join(MARKER), "Zig 0.1.0\n").unwrap();
        assert_eq!(installed_in(&dir), None, "another version's marker");
        std::fs::write(dir.join(MARKER), marker_text()).unwrap();
        let launcher = installed_in(&dir).expect("complete");
        assert_eq!(std::fs::read_to_string(&launcher).unwrap(), launcher_text(&dir));
        let before = std::fs::metadata(&launcher).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert_eq!(installed_in(&dir), Some(launcher.clone()));
        assert_eq!(std::fs::metadata(&launcher).unwrap().modified().unwrap(), before, "written again");
        std::fs::remove_file(dir.join("zig")).unwrap();
        assert_eq!(installed_in(&dir), None, "no zig");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What isn't the archive is refused, whatever its size.
    #[test]
    fn a_download_that_is_not_the_archive_is_refused() {
        let dir = temp("verify");
        let f = dir.join("a.tar.xz");
        std::fs::write(&f, "<html>Sign in to the hotel's Wi-Fi</html>").unwrap();
        let e = verify(&f).unwrap_err();
        assert!(e.contains("didn't match Zig") && e.contains("41 bytes"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every place failing gives the first place's reason, as a download
    /// failure; a page in the archive's place is a checksum failure, and
    /// the next place is still tried.
    #[cfg(unix)]
    #[test]
    fn every_place_is_tried() {
        if std::process::Command::new("curl").arg("--version").output().is_err() {
            return;
        }
        let dir = temp("fetch");
        let page = dir.join("page.html");
        std::fs::write(&page, "<html></html>").unwrap();
        let to = dir.join("got.tar.xz");
        let missing = format!("file://{}/none.tar.xz", dir.display());
        let e = fetch(&[missing.clone(), missing.clone()], &to, &mut |_, _, _| {}).unwrap_err();
        assert!(matches!(e, Failed::Download(_)), "{e:?}");
        let e = fetch(&[format!("file://{}", page.display()), missing], &to, &mut |_, _, _| {}).unwrap_err();
        assert!(matches!(e, Failed::Checksum(_)), "{e:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only this module's own stopped setups are taken away, and only old ones.
    #[test]
    fn leftovers_of_a_stopped_setup_are_removed() {
        let dir = temp("leftovers");
        let old = format!("zig-{ZIG_VERSION}-1.tar.xz");
        let old_dir = format!("zig-{ZIG_VERSION}.partial-1");
        let keep = ["cc-box.sh", "zig-0.17.1", "zig-9.9.9-1.tar.xz", "llvm-23.1.6-1.tar.zst"];
        std::fs::write(dir.join(&old), "x").unwrap();
        std::fs::create_dir_all(dir.join(&old_dir)).unwrap();
        for k in keep {
            std::fs::write(dir.join(k), "x").unwrap();
        }
        clean_leftovers(&dir, std::time::SystemTime::now());
        assert!(dir.join(&old).exists() && dir.join(&old_dir).exists(), "young ones stay");
        clean_leftovers(&dir, std::time::SystemTime::now() + LEFTOVER_AGE * 2);
        assert!(!dir.join(&old).exists() && !dir.join(&old_dir).exists());
        for k in keep {
            assert!(dir.join(k).exists(), "{k}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
