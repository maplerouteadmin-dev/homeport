//! Homeport's own copy of LLVM's clang-cl on Windows (the "fast
//! compiler"): Microsoft's cl.exe builds a big game several times slower
//! and with far more memory. Prepare's compiler step sets it up once, with
//! no administrator rights and nothing installed on the system: LLVM's
//! official Windows archive (one pinned version, checked against its
//! SHA-256) is downloaded with Windows' own curl and only what clang-cl
//! needs is kept (clang-cl, its linker lld-link and its own headers, about
//! 200 MB), in
//! %LOCALAPPDATA%\Homeport\tools. Microsoft's Build Tools are still needed
//! (the C library and the Windows SDK); Homeport installs those as
//! before.
//!
//! When anything fails, Prepare goes on with Microsoft's compiler and tries
//! again next time. SWRC_NO_FAST_CC=1 turns the setup off; SWRC_CC=cl
//! builds with MSVC even when clang-cl is there.
//!
//! For tests: SWRC_TOOLS_DIR (the tools folder), SWRC_LLVM_URL (another
//! place to download the same archive from, e.g. file:///...; the checksum
//! is still checked), SWRC_TEST_NO_LLVM=1 (an LLVM installed on the system
//! is not used).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The LLVM release Homeport uses (tested with the games in its list).
pub const LLVM_VERSION: &str = "23.1.6";
/// clang's major version: the folder of its own headers (lib/clang/23).
const CLANG_MAJOR: &str = "23";
const ARCHIVE_URL: &str =
    "https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.6/clang%2Bllvm-23.1.6-x86_64-pc-windows-msvc.tar.zst";
const ARCHIVE_SIZE: u64 = 276_226_344;
const ARCHIVE_SHA256: &str = "7623f582089983c1cb51030cf1996514b19464e5669099571b399e8543770155";
/// The archive's top folder.
const TOP: &str = "clang+llvm-23.1.6-x86_64-pc-windows-msvc/";
/// The tar's bytes up to the last file kept (for the unpacking progress);
/// the rest of the archive is not read.
const UNPACK_BYTES: u64 = 3_656_000_000;
/// Written last: a folder without it is not used.
const MARKER: &str = "homeport-llvm.txt";

/// The folder Homeport keeps its tools in: SWRC_TOOLS_DIR, else
/// %LOCALAPPDATA%\Homeport\tools.
pub fn tools_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SWRC_TOOLS_DIR") {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Homeport").join("tools"))
}

/// This version's folder.
pub fn folder() -> Option<PathBuf> {
    Some(tools_dir()?.join(format!("llvm-{LLVM_VERSION}")))
}

fn marker_text() -> String {
    format!("LLVM {LLVM_VERSION} clang-cl lld-link\n{ARCHIVE_SHA256}\n")
}

/// The set-up clang-cl, when the setup finished.
pub fn installed_clang_cl() -> Option<PathBuf> {
    installed("clang-cl.exe")
}

/// The same program as clang.exe (compiling for a linked Steam Deck).
pub fn installed_clang() -> Option<PathBuf> {
    installed("clang.exe")
}

fn installed(exe: &str) -> Option<PathBuf> {
    let dir = folder()?;
    let ok = std::fs::read_to_string(dir.join(MARKER)).is_ok_and(|t| t == marker_text());
    let p = dir.join("bin").join(exe);
    (ok && p.is_file()).then_some(p)
}

/// Takes the set-up copy away (it was set up but doesn't work), so builds
/// don't pick it.
pub fn forget() {
    if let Some(dir) = folder() {
        let _ = std::fs::remove_file(dir.join(MARKER));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Which of the archive's files are kept, and where (relative to the
/// version's folder): clang-cl.exe, clang's own headers and its builtins
/// library. None for everything else (and for any odd path).
fn kept(name: &str) -> Option<String> {
    let rest = name.strip_prefix(TOP)?;
    if rest.split('/').any(|p| p == ".." || p == "." || p.contains(':') || p.contains('\\')) {
        return None;
    }
    let res = format!("lib/clang/{CLANG_MAJOR}/");
    // lld-link: clang-cl 23 links with it by default (and fast).
    let keep = rest == "bin/clang-cl.exe"
        || rest == "bin/lld-link.exe"
        || (rest.starts_with(&format!("{res}include/")) && !rest.ends_with('/'))
        || rest == format!("{res}lib/windows/clang_rt.builtins-x86_64.lib");
    keep.then(|| rest.to_string())
}

/// Sets up the fast compiler (when it isn't already) and returns clang-cl.
/// Progress: "compiler.fast" (bytes downloaded), then "compiler.unpack".
pub fn set_up(progress: crate::Progress) -> Result<PathBuf, String> {
    if let Some(p) = installed_clang_cl() {
        return Ok(p);
    }
    let tools = tools_dir().ok_or("no folder for Homeport's tools (LOCALAPPDATA isn't set)")?;
    let dir = folder().ok_or("no folder for Homeport's tools")?;
    std::fs::create_dir_all(&tools).map_err(|e| format!("couldn't make {}: {e}", tools.display()))?;
    clean_leftovers(&tools, std::time::SystemTime::now());
    // Per process: two Prepares at once each set up their own, and the
    // first to finish is kept.
    let pid = std::process::id();
    let archive = tools.join(format!("llvm-{LLVM_VERSION}-{pid}.tar.zst"));
    let partial = tools.join(format!("llvm-{LLVM_VERSION}.partial-{pid}"));
    let result = (|| {
        download(&archive, progress)?;
        verify(&archive)?;
        let _ = std::fs::remove_dir_all(&partial);
        unpack(&archive, &partial, progress)?;
        finish(&partial, &dir)
    })();
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&partial);
    result?;
    installed_clang_cl().ok_or_else(|| "the fast compiler wasn't there after setting it up".into())
}

fn download(to: &Path, progress: crate::Progress) -> Result<(), String> {
    let url = std::env::var("SWRC_LLVM_URL").unwrap_or_else(|_| ARCHIVE_URL.to_string());
    let _ = std::fs::remove_file(to);
    progress("compiler.fast", 0, ARCHIVE_SIZE);
    // Windows 10 and 11 have curl. -q: none of this computer's curl
    // settings. Stops when slower than 20 KB/s for a minute.
    let mut c = crate::compile::quiet(std::process::Command::new(if cfg!(windows) { "curl.exe" } else { "curl" }));
    c.args(["-q", "-f", "-s", "-S", "-L", "--retry", "3", "--connect-timeout", "30", "--speed-limit", "20000", "--speed-time", "60", "-o"])
        .arg(to)
        .arg(&url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("couldn't start curl ({e})"))?;
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| format!("curl: {e}"))? {
            break s;
        }
        let got = std::fs::metadata(to).map_or(0, |m| m.len());
        progress("compiler.fast", got.min(ARCHIVE_SIZE), ARCHIVE_SIZE);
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
    progress("compiler.fast", ARCHIVE_SIZE, ARCHIVE_SIZE);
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
        return Err(format!("the download didn't match LLVM {LLVM_VERSION}'s checksum ({len} bytes, SHA-256 {sum})"));
    }
    Ok(())
}

/// A tar reader that keeps the files `kept` names (GNU long names, as LLVM's
/// archive has them), reading no further than it must.
fn unpack(archive: &Path, to: &Path, progress: crate::Progress) -> Result<(), String> {
    let f = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(archive).map_err(|e| format!("couldn't open the download ({e})"))?);
    // LLVM packs with a 1 GB window (zstd --long); the decoder needs as much.
    let z = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(f, 1 << 31).map_err(|e| format!("couldn't unpack LLVM ({e})"))?;
    extract_tar(z, to, |done| progress("compiler.unpack", done.min(UNPACK_BYTES), UNPACK_BYTES))?;
    progress("compiler.unpack", UNPACK_BYTES, UNPACK_BYTES);
    Ok(())
}

/// The tar entries `kept` names, written below `to`. Stops once the last
/// wanted file (the builtins library) is out. `read`: bytes of tar read.
fn extract_tar(mut r: impl Read, to: &Path, mut read: impl FnMut(u64)) -> Result<(), String> {
    let bad = |e: std::io::Error| format!("couldn't unpack LLVM ({e})");
    let mut header = [0u8; 512];
    let mut long: Option<String> = None;
    let mut at = 0u64;
    let mut buf = vec![0u8; 1 << 20];
    let mut seen_builtins = false;
    let mut kept_files = 0usize;
    loop {
        r.read_exact(&mut header).map_err(bad)?;
        at += 512;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let field = |a: usize, b: usize| {
            let s = &header[a..b];
            String::from_utf8_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]).into_owned()
        };
        let size = u64::from_str_radix(field(124, 136).trim(), 8).map_err(|_| "couldn't unpack LLVM (a broken tar header)".to_string())?;
        let kind = header[156];
        let name = match long.take() {
            Some(n) => n,
            None => {
                let (prefix, name) = (field(345, 500), field(0, 100));
                if prefix.is_empty() { name } else { format!("{prefix}/{name}") }
            }
        };
        let padded = size.div_ceil(512) * 512;
        let mut left = padded;
        let mut out: Option<std::fs::File> = None;
        let mut text = Vec::new();
        if kind == b'L' {
            if size > 4096 {
                return Err("couldn't unpack LLVM (a long name too long)".into());
            }
        } else if (kind == b'0' || kind == 0)
            && let Some(rel) = kept(&name)
        {
            let path = to.join(&rel);
            if let Some(p) = path.parent() {
                std::fs::create_dir_all(p).map_err(bad)?;
            }
            out = Some(std::fs::File::create(&path).map_err(bad)?);
            seen_builtins |= rel.ends_with("clang_rt.builtins-x86_64.lib");
            kept_files += 1;
        }
        let mut data_left = size;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            r.read_exact(&mut buf[..n]).map_err(bad)?;
            let useful = (data_left.min(n as u64)) as usize;
            if let Some(o) = out.as_mut() {
                o.write_all(&buf[..useful]).map_err(bad)?;
            } else if kind == b'L' {
                text.extend_from_slice(&buf[..useful]);
            }
            data_left -= useful as u64;
            left -= n as u64;
            at += n as u64;
            read(at);
        }
        if kind == b'L' {
            let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
            long = Some(String::from_utf8_lossy(&text[..end]).into_owned());
        }
        if let Some(o) = out {
            o.sync_all().map_err(bad)?;
            // The headers come before the builtins library in LLVM's
            // archive; nothing wanted comes after it.
            if seen_builtins && kept_files > 1 && name.ends_with("clang_rt.builtins-x86_64.lib") {
                break;
            }
        }
    }
    Ok(())
}

/// Checks the unpacked folder, adds clang.exe, and puts it in place.
fn finish(partial: &Path, dir: &Path) -> Result<(), String> {
    let res = format!("lib/clang/{CLANG_MAJOR}");
    for need in ["bin/clang-cl.exe".to_string(), "bin/lld-link.exe".to_string(), format!("{res}/include/stdint.h"), format!("{res}/include/immintrin.h"), format!("{res}/lib/windows/clang_rt.builtins-x86_64.lib")] {
        if !partial.join(&need).is_file() {
            return Err(format!("LLVM's archive had no {need}"));
        }
    }
    // clang.exe is the same program (it acts by its name): a hard link
    // costs nothing; without one, a Linked Deck can't compile here.
    let _ = std::fs::hard_link(partial.join("bin/clang-cl.exe"), partial.join("bin/clang.exe"));
    std::fs::write(partial.join(MARKER), marker_text()).map_err(|e| format!("couldn't finish the setup ({e})"))?;
    if installed_clang_cl().is_some() {
        return Ok(()); // another Prepare finished first
    }
    // A security program scanning the new clang-cl.exe (or an old folder's)
    // holds it for a moment: a few tries before giving up.
    let mut tries = 0;
    loop {
        let _ = std::fs::remove_dir_all(dir);
        match std::fs::rename(partial, dir) {
            Ok(()) => return Ok(()),
            Err(_) if installed_clang_cl().is_some() => return Ok(()),
            Err(e) if tries >= 4 => return Err(format!("couldn't put the fast compiler in place ({e})")),
            Err(_) => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
    }
}

/// How old another Prepare's download or unpacked folder must be to count
/// as left over (a setup takes minutes).
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(3 * 3600);

/// Takes away what a setup stopped part way left (Prepare cancelled or
/// Homeport closed during it: a 276 MB download, a half-unpacked folder,
/// named by that process): 0.4.8 and 0.4.9 kept them for ever. Only names
/// of this module's own, older than `LEFTOVER_AGE` at `now`.
fn clean_leftovers(tools: &Path, now: std::time::SystemTime) {
    let archive = format!("llvm-{LLVM_VERSION}-");
    let partial = format!("llvm-{LLVM_VERSION}.partial-");
    let Ok(entries) = std::fs::read_dir(tools) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name.strip_prefix(&archive).and_then(|r| r.strip_suffix(".tar.zst")).or_else(|| name.strip_prefix(&partial));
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

    #[test]
    fn keeps_only_what_clang_cl_needs() {
        let t = |s: &str| kept(&format!("{TOP}{s}"));
        assert_eq!(t("bin/clang-cl.exe").as_deref(), Some("bin/clang-cl.exe"));
        assert_eq!(t("lib/clang/23/include/stdint.h").as_deref(), Some("lib/clang/23/include/stdint.h"));
        assert_eq!(t("lib/clang/23/include/cuda_wrappers/new").as_deref(), Some("lib/clang/23/include/cuda_wrappers/new"));
        assert_eq!(t("lib/clang/23/lib/windows/clang_rt.builtins-x86_64.lib").as_deref(), Some("lib/clang/23/lib/windows/clang_rt.builtins-x86_64.lib"));
        assert_eq!(t("bin/clang.exe"), None);
        assert_eq!(t("bin/lld-link.exe").as_deref(), Some("bin/lld-link.exe"));
        assert_eq!(t("bin/clangd.exe"), None);
        assert_eq!(t("lib/clang/23/lib/windows/clang_rt.asan_dynamic-x86_64.dll"), None);
        assert_eq!(t("lib/clang/23/include/../../../../evil.h"), None);
        assert_eq!(kept("other/bin/clang-cl.exe"), None);
    }

    fn header(name: &str, size: usize, kind: u8) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len().min(100)].copy_from_slice(&name.as_bytes()[..name.len().min(100)]);
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = kind;
        h
    }

    fn entry(tar: &mut Vec<u8>, name: &str, data: &[u8]) {
        if name.len() > 100 {
            let mut n = name.as_bytes().to_vec();
            n.push(0);
            tar.extend(header("././@LongLink", n.len(), b'L'));
            tar.extend(&n);
            tar.resize(tar.len().div_ceil(512) * 512, 0);
        }
        tar.extend(header(name, data.len(), b'0'));
        tar.extend(data);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }

    #[test]
    fn unpacks_long_names_and_skips_the_rest() {
        let mut tar = Vec::new();
        entry(&mut tar, &format!("{TOP}bin/clang-cl.exe"), b"MZ clang");
        entry(&mut tar, &format!("{TOP}bin/lld-link.exe"), &vec![7u8; 1500]);
        entry(&mut tar, &format!("{TOP}bin/clangd.exe"), &vec![8u8; 700]);
        let long = format!("{TOP}lib/clang/23/include/some/very/long/folder/names/to/pass/the/hundred/limit.h");
        assert!(long.len() > 100);
        entry(&mut tar, &long, b"#pragma once\n");
        entry(&mut tar, &format!("{TOP}lib/clang/23/lib/windows/clang_rt.builtins-x86_64.lib"), b"!<arch>\n");
        entry(&mut tar, &format!("{TOP}lib/never-read.txt"), b"x");
        tar.extend(vec![0u8; 1024]);
        let dir = std::env::temp_dir().join(format!("homeport-fastcc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        extract_tar(&tar[..], &dir, |_| {}).unwrap();
        assert_eq!(std::fs::read(dir.join("bin/clang-cl.exe")).unwrap(), b"MZ clang");
        assert!(dir.join("bin/lld-link.exe").is_file());
        assert_eq!(std::fs::read(dir.join("lib/clang/23/include/some/very/long/folder/names/to/pass/the/hundred/limit.h")).unwrap(), b"#pragma once\n");
        assert!(dir.join("lib/clang/23/lib/windows/clang_rt.builtins-x86_64.lib").is_file());
        assert!(!dir.join("lib/never-read.txt").exists());
        assert!(!dir.join("bin/clangd.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leftovers_of_a_stopped_setup_are_taken_away() {
        let tools = std::env::temp_dir().join(format!("homeport-fastcc-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tools);
        std::fs::create_dir_all(tools.join(format!("llvm-{LLVM_VERSION}.partial-4242/bin"))).unwrap();
        std::fs::create_dir_all(tools.join(format!("llvm-{LLVM_VERSION}/bin"))).unwrap();
        for f in [format!("llvm-{LLVM_VERSION}-4242.tar.zst"), format!("llvm-{LLVM_VERSION}-{}.tar.zst", std::process::id()), "notes.txt".into(), format!("llvm-{LLVM_VERSION}-x.tar.zst")] {
            std::fs::write(tools.join(f), b"x").unwrap();
        }
        // Fresh: another Prepare may be setting up now.
        clean_leftovers(&tools, std::time::SystemTime::now());
        assert!(tools.join(format!("llvm-{LLVM_VERSION}-4242.tar.zst")).exists());
        // Hours later: only the other process's download and folder go.
        clean_leftovers(&tools, std::time::SystemTime::now() + LEFTOVER_AGE * 2);
        assert!(!tools.join(format!("llvm-{LLVM_VERSION}-4242.tar.zst")).exists());
        assert!(!tools.join(format!("llvm-{LLVM_VERSION}.partial-4242")).exists());
        assert!(tools.join(format!("llvm-{LLVM_VERSION}-{}.tar.zst", std::process::id())).exists());
        assert!(tools.join(format!("llvm-{LLVM_VERSION}/bin")).is_dir() && tools.join("notes.txt").exists() && tools.join(format!("llvm-{LLVM_VERSION}-x.tar.zst")).exists());
        let _ = std::fs::remove_dir_all(&tools);
    }

    #[test]
    fn a_wrong_download_is_refused() {
        let p = std::env::temp_dir().join(format!("homeport-fastcc-bad-{}.tar.zst", std::process::id()));
        std::fs::write(&p, b"not llvm").unwrap();
        assert!(verify(&p).unwrap_err().contains("checksum"));
        let _ = std::fs::remove_file(&p);
    }
}
